//! Several players at one machine, each with a picture of their own.
//!
//! With two or more [`LocalPlayers`](crate::player::LocalPlayers) the window is divided:
//! the first player keeps the camera of the game, and every other one gets a copy of it
//! that follows their character. Nothing has to be written for it, and a level needs no
//! second camera.
//!
//! Each camera draws into an image as large as its part of the window, and the images are
//! put side by side ([`SplitScreen`]). So every view is a whole one for the renderer: the
//! antialiasing that rebuilds the picture, the indirect light and the effects over the whole
//! screen work as in a game for one, and four views cost the pixels of one window.
//!
//! [`PlayerView`] is on the camera of each player. The input, the HUD and what follows a
//! character ask it whose the camera is. The menus are over the whole window.
//!
//! While the game looks through another camera (a [`CameraRail`](crate::camera_rail::CameraRail),
//! a shot) the picture is one for everybody.

use bevy::camera::{CameraUpdateSystems, ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::window::PrimaryWindow;
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EditorState, PartOfWindow};

use crate::flow::GameState;
use crate::player::{LocalPlayer, PlayerState};
use crate::view::{GameView, GameViewSystems};

/// How the window is divided when several people play at this machine.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct SplitScreen {
    /// Off: everybody is seen through the camera of the first player.
    pub enabled: bool,
    pub layout: SplitLayout,
    /// The black line between two pictures, in pixels of the interface.
    pub gap: f32,
}

impl Default for SplitScreen {
    fn default() -> Self {
        Self { enabled: true, layout: SplitLayout::Automatic, gap: 4.0 }
    }
}

/// Where the pictures of two players are. Three and more are in rows of two.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum SplitLayout {
    /// Side by side in a wide window, else one above the other.
    #[default]
    Automatic,
    SideBySide,
    Stacked,
}

/// On the camera of a player, while the window is divided.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct PlayerView {
    /// The entity with their [`PlayerState`].
    pub player: Entity,
    /// Where the picture is in the window, in logical pixels.
    pub area: Rect,
}

impl PlayerView {
    /// A point of the window as `camera` counts it; `None` outside this picture.
    pub fn point(&self, camera: &Camera, in_window: Vec2) -> Option<Vec2> {
        let size = camera.logical_viewport_size()?;
        (self.area.contains(in_window) && self.area.size().min_element() > 0.0).then(|| (in_window - self.area.min) / self.area.size() * size)
    }
}

/// More are never drawn: each would be too small to play in.
pub const MOST_VIEWS: usize = 4;

/// A picture and the camera that draws it.
#[derive(Debug)]
struct Picture {
    player: Entity,
    camera: Entity,
    image: Handle<Image>,
    size: UVec2,
    scale: f32,
    node: Entity,
}

/// What was made to divide the window.
#[derive(Resource, Default, Debug)]
pub struct SplitPictures {
    pictures: Vec<Picture>,
    /// The camera that puts the pictures together, and the menus over them.
    canvas: Option<Entity>,
    /// Where the pictures are. Of nobody: a node below a camera is not laid out.
    sheet: Option<Entity>,
}

impl SplitPictures {
    /// Whether the window is divided now.
    pub fn is_split(&self) -> bool {
        self.canvas.is_some()
    }
}

/// The window is divided here, in `PostUpdate`, once it is known which the camera of the game
/// is.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct SplitScreenSystems;

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<SplitScreen>()
        .init_resource::<SplitScreen>()
        .init_resource::<SplitPictures>()
        .configure_sets(PostUpdate, SplitScreenSystems.after(GameViewSystems).before(CameraUpdateSystems).before(TransformSystems::Propagate))
        .add_systems(PostUpdate, (divide, fit).chain().in_set(SplitScreenSystems));
}

/// The parts of a window of `size` pixels for this many players, in whole pixels.
pub fn areas(players: usize, size: UVec2, layout: SplitLayout, gap: u32) -> Vec<URect> {
    let columns = match players {
        0 | 1 => 1,
        2 => match layout {
            SplitLayout::Automatic => 1 + (size.x as f32 >= size.y as f32 * 1.4) as usize,
            SplitLayout::SideBySide => 2,
            SplitLayout::Stacked => 1,
        },
        _ => 2,
    };
    let rows = players.max(1).div_ceil(columns);
    // Part `index` of `count` along a side.
    let part = |index: usize, count: usize, side: u32| {
        let free = side.saturating_sub(gap * (count as u32 - 1));
        let at = |index: usize| (free as u64 * index as u64 / count as u64) as u32 + gap * index as u32;
        (at(index), (at(index + 1).saturating_sub(gap * (index + 1 < count) as u32)).min(side))
    };
    (0..players)
        .map(|index| {
            let row = index / columns;
            // The last one alone in its row has all of it.
            let in_row = columns.min(players - row * columns);
            let (left, right) = part(index % columns, in_row, size.x);
            let (top, bottom) = part(row, rows, size.y);
            URect::new(left, top, right.max(left + 1), bottom.max(top + 1))
        })
        .collect()
}

/// How much smaller the HUD is in a part of the window: between the size it has in the whole
/// window, too large there, and the one that would make it a small copy, too small to read.
fn hud_scale(part: UVec2, window: UVec2) -> f32 {
    let ratio = part.as_vec2() / window.max(UVec2::ONE).as_vec2();
    ratio.min_element().clamp(0.05, 1.0).sqrt()
}

fn picture(size: UVec2) -> Image {
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::TEXTURE_BINDING;
    image
}

/// Starts and ends the division.
#[allow(clippy::too_many_arguments)]
fn divide(
    wanted: Res<SplitScreen>,
    mut split: ResMut<SplitPictures>,
    view: Option<Res<GameView>>,
    editor: Option<Res<EditorState>>,
    state: Option<Res<State<GameState>>>,
    windows: Query<(), With<PrimaryWindow>>,
    players: Query<(Entity, &PlayerState), With<LocalPlayer>>,
    mut cameras: Query<&mut Camera>,
    images: Option<ResMut<Assets<Image>>>,
    mut commands: Commands,
) {
    let mut seats: Vec<(u32, Entity)> = players.iter().map(|(entity, player)| (player.number, entity)).collect();
    seats.sort_unstable();
    seats.truncate(MOST_VIEWS);
    // The menu of the start is for everybody, and so is a shot through another camera.
    let in_match = state.is_none_or(|state| *state.get() != GameState::MainMenu);
    let running = editor.as_ref().is_none_or(|editor| editor.playing);
    let own = view.filter(|view| view.is_own()).and_then(|view| view.own_camera()).filter(|own| cameras.contains(*own));
    let divided = wanted.enabled && running && in_match && seats.len() > 1 && !windows.is_empty();
    let own = own.filter(|_| divided && images.is_some());

    if split.canvas.is_some() {
        let same = split.pictures.len() == seats.len()
            && split.pictures.iter().zip(&seats).all(|(picture, (_, player))| picture.player == *player && cameras.contains(picture.camera))
            && split.pictures.first().map(|picture| picture.camera) == own;
        if !same {
            join(&mut split, &mut commands);
            return;
        }
        // Detached from the game (F8) the editor draws, with its own camera.
        let seen = editor.is_none_or(|editor| editor.viewing_game());
        for entity in split.pictures.iter().skip(1).map(|picture| picture.camera).chain(split.canvas) {
            if let Ok(mut camera) = cameras.get_mut(entity)
                && camera.is_active != seen
            {
                camera.is_active = seen;
            }
        }
        return;
    }
    let (Some(own), Some(mut images)) = (own, images) else { return };
    let Ok(camera) = cameras.get(own) else { return };
    let canvas = commands
        .spawn((
            Name::new("Split Screen"),
            EditorOnly,
            Camera2d,
            // Over the pictures it shows, and whatever else draws on the window.
            Camera { order: camera.order + 50, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() },
            Msaa::Off,
        ))
        .id();
    let whole = Node { position_type: PositionType::Absolute, width: percent(100), height: percent(100), ..default() };
    let sheet = commands.spawn((Name::new("Split Screen Pictures"), EditorOnly, whole, GlobalZIndex(i32::MIN), UiTargetCamera(canvas), Pickable::IGNORE)).id();
    for (index, (number, player)) in seats.iter().enumerate() {
        let image = images.add(picture(UVec2::splat(16)));
        let node = commands
            .spawn((Node { position_type: PositionType::Absolute, ..default() }, ImageNode { image: image.clone(), image_mode: NodeImageMode::Stretch, ..default() }, Pickable::IGNORE, ChildOf(sheet)))
            .id();
        let target = RenderTarget::Image(ImageRenderTarget { handle: image.clone(), scale_factor: 1.0 });
        let part = (PlayerView { player: *player, area: Rect::default() }, PartOfWindow, target);
        let camera = if index == 0 {
            commands.entity(own).insert(part);
            own
        } else {
            let mut own = commands.entity(own);
            let mut copy = own.clone_and_spawn_with_opt_out(|copy| {
                copy.deny::<(Name, ChildOf, Children, oxide_net::ObjectId)>();
                // It is of this machine only, and not the object that the others know.
                #[cfg(feature = "online")]
                copy.deny::<(oxide_net::online::replicon::prelude::Replicated, oxide_net::online::replicon::prelude::Signature)>();
            });
            copy.insert((Name::new(format!("Camera of Player {number}")), EditorOnly, part));
            copy.id()
        };
        split.pictures.push(Picture { player: *player, camera, image, size: UVec2::splat(16), scale: 1.0, node });
    }
    (split.canvas, split.sheet) = (Some(canvas), Some(sheet));
}

/// The window is one again.
fn join(split: &mut SplitPictures, commands: &mut Commands) {
    for (index, picture) in std::mem::take(&mut split.pictures).into_iter().enumerate() {
        let Ok(mut camera) = commands.get_entity(picture.camera) else { continue };
        if index == 0 {
            camera.try_remove::<(PlayerView, PartOfWindow)>().try_insert(RenderTarget::default());
        } else {
            camera.try_despawn();
        }
    }
    for entity in split.canvas.take().into_iter().chain(split.sheet.take()) {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_despawn();
        }
    }
}

/// The pictures follow the size of the window.
fn fit(
    wanted: Res<SplitScreen>,
    mut split: ResMut<SplitPictures>,
    windows: Query<&Window, With<PrimaryWindow>>,
    interface: Option<Res<UiScale>>,
    images: Option<ResMut<Assets<Image>>>,
    mut nodes: Query<(&mut Node, &mut ImageNode)>,
    mut views: Query<(&mut PlayerView, &mut RenderTarget)>,
) {
    if !split.is_split() {
        return;
    }
    let (Ok(window), Some(mut images)) = (windows.single(), images) else { return };
    let size = window.physical_size();
    // Minimized: what there is stays.
    if size.min_element() == 0 {
        return;
    }
    let dpi = window.scale_factor().max(0.01);
    let pixel = dpi * interface.map_or(1.0, |scale| scale.0.max(0.01));
    let gap = (wanted.gap.max(0.0) * pixel).round() as u32;
    let areas = areas(split.pictures.len(), size, wanted.layout, gap);
    for (picture_of, area) in split.pictures.iter_mut().zip(areas) {
        let scale = dpi * hud_scale(area.size(), size);
        let Ok((mut view, mut target)) = views.get_mut(picture_of.camera) else { continue };
        let logical = Rect { min: area.min.as_vec2() / dpi, max: area.max.as_vec2() / dpi };
        if view.area != logical {
            view.area = logical;
        }
        if picture_of.size != area.size() || picture_of.scale != scale {
            if picture_of.size != area.size() {
                picture_of.image = images.add(picture(area.size()));
            }
            (picture_of.size, picture_of.scale) = (area.size(), scale);
            *target = RenderTarget::Image(ImageRenderTarget { handle: picture_of.image.clone(), scale_factor: scale });
        }
        let Ok((mut node, mut shown)) = nodes.get_mut(picture_of.node) else { continue };
        if shown.image != picture_of.image {
            shown.image = picture_of.image.clone();
        }
        let [left, top] = area.min.to_array().map(|pixels| px(pixels as f32 / pixel));
        let [width, height] = area.size().to_array().map(|pixels| px(pixels as f32 / pixel));
        if (node.left, node.top, node.width, node.height) != (left, top, width, height) {
            (node.left, node.top, node.width, node.height) = (left, top, width, height);
        }
    }
}

/// The camera a player looks through: their own when the window is divided, else the one
/// of the game.
pub(crate) fn is_view_of(view: Option<&PlayerView>, player: Entity) -> bool {
    view.is_none_or(|view| view.player == player)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cameraman::Cameraman;
    use crate::player::LocalPlayers;
    use oxide_axes::look;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(divide).initialize(&mut world);
        IntoSystem::into_system(fit).initialize(&mut world);
    }

    #[test]
    fn the_parts_fill_the_window() {
        let wide = UVec2::new(1921, 1080);
        for players in 1..=MOST_VIEWS {
            for layout in [SplitLayout::Automatic, SplitLayout::SideBySide, SplitLayout::Stacked] {
                let parts = areas(players, wide, layout, 4);
                assert_eq!(parts.len(), players);
                // Nobody over somebody else, and nothing outside.
                for (index, part) in parts.iter().enumerate() {
                    assert!(part.max.x <= wide.x && part.max.y <= wide.y && part.width() > 400, "{parts:?}");
                    assert!(parts[index + 1..].iter().all(|other| part.intersect(*other).is_empty()), "{parts:?}");
                }
                // All of it but the lines between them.
                let drawn: u32 = parts.iter().map(|part| part.width() * part.height()).sum();
                assert!(drawn + 4 * (wide.x + wide.y) >= wide.x * wide.y, "{parts:?}");
                assert_eq!(parts.last().unwrap().max, wide);
            }
        }
        // Side by side in a wide window, one above the other in a tall one.
        assert_eq!(areas(2, wide, SplitLayout::Automatic, 0)[1].min.y, 0);
        assert_eq!(areas(2, UVec2::new(900, 1000), SplitLayout::Automatic, 0)[1].min.x, 0);
    }

    fn game() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::transform::TransformPlugin, bevy::asset::AssetPlugin::default(), bevy::input::InputPlugin))
            .init_asset::<Image>()
            .add_plugins((crate::input::plugin, crate::player::plugin, crate::view::plugin, plugin));
        app.world_mut().spawn((Window { resolution: (1600, 900).into(), ..default() }, PrimaryWindow));
        app
    }

    fn views(app: &mut App) -> Vec<(Entity, PlayerView, UVec2)> {
        let mut query = app.world_mut().query::<(Entity, &PlayerView, &RenderTarget)>();
        let found: Vec<_> = query.iter(app.world()).map(|(entity, view, target)| (entity, *view, target.as_image().unwrap().clone())).collect();
        let images = app.world().resource::<Assets<Image>>();
        let mut views: Vec<_> = found.into_iter().map(|(entity, view, image)| (entity, view, images.get(&image).unwrap().size())).collect();
        views.sort_by(|a, b| a.1.area.min.x.total_cmp(&b.1.area.min.x));
        views
    }

    #[test]
    fn a_second_player_divides_the_window_and_leaves_it_whole() {
        let mut app = game();
        let own = app
            .world_mut()
            .spawn((Name::new("Camera"), Cameraman::default(), Transform::from_xyz(0.0, 0.0, 3.0).with_rotation(look(Vec3::X))))
            .id();
        app.update();
        app.update();
        assert!(views(&mut app).is_empty(), "alone there is nothing to divide");

        app.world_mut().resource_mut::<LocalPlayers>().0 = 2;
        for _ in 0..3 {
            app.update();
        }
        let two = views(&mut app);
        assert_eq!(two.len(), 2, "{two:?}");
        assert_eq!(two[0].0, own, "the first player keeps the camera of the level");
        assert_ne!(two[0].1.player, two[1].1.player);
        assert_eq!(two.iter().map(|(.., size)| *size).collect::<Vec<_>>(), [UVec2::new(798, 900); 2]);
        // The copy is a camera of the same kind, and not a part of the level.
        assert!(app.world().get::<Cameraman>(two[1].0).is_some() && app.world().get::<EditorOnly>(two[1].0).is_some());
        assert_eq!(app.world().resource::<GameView>().own_camera(), Some(own), "it is still the camera of the game");

        // The window changes size.
        app.world_mut().query::<&mut Window>().single_mut(app.world_mut()).unwrap().resolution.set_physical_resolution(800, 1200);
        app.update();
        let two = views(&mut app);
        assert_eq!(two.iter().map(|(.., size)| *size).collect::<Vec<_>>(), [UVec2::new(800, 598); 2]);

        app.world_mut().resource_mut::<LocalPlayers>().0 = 1;
        for _ in 0..3 {
            app.update();
        }
        assert!(views(&mut app).is_empty());
        assert!(matches!(app.world().get::<RenderTarget>(own), Some(RenderTarget::Window(_))), "the camera draws on the window again");
        let cameras = app.world_mut().query::<&Camera>().iter(app.world()).count();
        assert_eq!(cameras, 1, "nothing is left behind");
        assert_eq!(app.world_mut().query::<&Node>().iter(app.world()).count(), 0);
    }

    #[test]
    fn a_click_is_in_the_picture_it_falls_on() {
        let mut camera = Camera::default();
        camera.computed.target_info = Some(bevy::camera::RenderTargetInfo { physical_size: UVec2::new(800, 900), scale_factor: 1.0 });
        let view = PlayerView { player: Entity::PLACEHOLDER, area: Rect::new(800.0, 0.0, 1600.0, 900.0) };
        assert_eq!(view.point(&camera, Vec2::new(1200.0, 450.0)), Some(Vec2::new(400.0, 450.0)));
        assert_eq!(view.point(&camera, Vec2::new(10.0, 450.0)), None);
    }
}
