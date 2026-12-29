//! The actor icons of the viewport: the actors that
//! have nothing to see (lights, cameras, sounds, effects, Player Start…) get
//! an icon where they are, the same size at any distance. A click on it
//! selects the actor; the selected ones have a yellow ring. Lights take the
//! colour of their light.
//!
//! Icons are hidden during Play, in Game View (G) and with Show › Actor
//! Icons off. They are UI nodes over the editor camera's picture
//! ([`super::ViewportOverlay`]), so they are never lit, fogged or exposed.
//!
//! The pictures are the editor's SVGs (`crates/oxide_editor/assets/icons`),
//! turned into masks by `build.rs` and embedded in the game: nothing is read
//! from disk and nothing travels from the editor.

use super::{AssetPart, EditorCamera, EditorOnly, EditorState};
use bevy::asset::RenderAssetUsages;
use bevy::ecs::archetype::ArchetypeId;
use bevy::prelude::*;
use bevy::reflect::TypeRegistry;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use std::collections::HashMap;

/// Size of the icon on screen, in logical pixels: the round badge.
const BADGE: f32 = 30.0;
/// The picture inside the badge.
const GLYPH_INSET: f32 = 4.0;
/// Closer than this to the camera an icon would cover the view: it is hidden.
const NEAREST: f32 = 0.3;
const MASK_SIZE: u32 = 64;

/// The actors that get an icon, in order of precedence: an entity with a
/// point light and a sound shows the light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorIcon {
    PointLight,
    SpotLight,
    DirectionalLight,
    Cameraman,
    CameraRail,
    PlayerStart,
    Camera,
    Audio,
    Particles,
    Splat,
    Decal,
    ReflectionProbe,
    Fog,
    Sky,
    Zone,
    ZoneRegion,
    FlowDomain,
    FlowModifier,
    RenderSettings,
    LevelSettings,
    Fixture,
    Projector,
    Laser,
    FirstPersonPlayer,
    Procedural,
    Trigger,
    /// An instance of an actor, when nothing of it can be seen.
    Actor,
}

impl ActorIcon {
    pub const ALL: [Self; 27] = [
        Self::PointLight,
        Self::SpotLight,
        Self::DirectionalLight,
        Self::Cameraman,
        Self::CameraRail,
        Self::PlayerStart,
        Self::Camera,
        Self::Audio,
        Self::Particles,
        Self::Splat,
        Self::Decal,
        Self::ReflectionProbe,
        Self::Fog,
        Self::Sky,
        Self::Zone,
        Self::ZoneRegion,
        Self::FlowDomain,
        Self::FlowModifier,
        Self::RenderSettings,
        Self::LevelSettings,
        Self::Fixture,
        Self::Projector,
        Self::Laser,
        Self::FirstPersonPlayer,
        Self::Procedural,
        Self::Trigger,
        Self::Actor,
    ];

    /// The component that gives the icon (its type name without the path).
    /// Names, not types: most of them live in crates this one does not know.
    pub fn component(self) -> &'static str {
        match self {
            Self::PointLight => "PointLight",
            Self::SpotLight => "SpotLight",
            Self::DirectionalLight => "DirectionalLight",
            Self::Cameraman => "Cameraman",
            Self::CameraRail => "CameraRail",
            Self::PlayerStart => "PlayerStart",
            Self::Camera => "Camera3d",
            Self::Audio => "AudioEmitter",
            Self::Particles => "ParticleEffect",
            Self::Splat => "GaussianSplat",
            Self::Decal => "Decal",
            Self::ReflectionProbe => "ReflectionProbe",
            Self::Fog => "FogVolume",
            Self::Sky => "Sky",
            Self::Zone => "ZoneSphere",
            Self::ZoneRegion => "ZoneRegion",
            Self::FlowDomain => "FlowDomain",
            Self::FlowModifier => "FlowModifier",
            Self::RenderSettings => "RenderSettings",
            Self::LevelSettings => "LevelMusic",
            Self::Fixture => "Fixture",
            Self::Projector => "Projector",
            Self::Laser => "LaserProjector",
            Self::FirstPersonPlayer => "FirstPersonController",
            Self::Procedural => "ProceduralContent",
            Self::Trigger => "Sensor",
            Self::Actor => "Actor",
        }
    }

    /// The SVG of the editor it is drawn from (also in `build.rs`).
    pub fn svg(self) -> &'static str {
        match self {
            Self::PointLight => "light-point",
            Self::SpotLight => "light-spot",
            Self::DirectionalLight => "light-directional",
            Self::Cameraman => "cameraman",
            Self::CameraRail => "camera-rail",
            Self::PlayerStart => "player-start",
            Self::Camera => "camera",
            Self::Audio => "audio",
            Self::Particles => "particles",
            Self::Splat => "splat",
            Self::Decal => "decal",
            Self::ReflectionProbe => "probe",
            Self::Fog => "fog",
            Self::Sky => "sky",
            Self::Zone => "zone-sphere",
            Self::ZoneRegion => "zone-region",
            Self::FlowDomain => "flow-domain",
            Self::FlowModifier => "flow-source",
            Self::RenderSettings => "render-settings",
            Self::LevelSettings => "level-settings",
            Self::Fixture => "fixture",
            Self::Projector => "projector",
            Self::Laser => "laser",
            Self::FirstPersonPlayer => "player-first-person",
            Self::Procedural => "procedural-graph",
            Self::Trigger => "actor-trigger",
            Self::Actor => "actor",
        }
    }

    fn mask(self) -> &'static [u8] {
        macro_rules! mask {
            ($name:literal) => {
                include_bytes!(concat!(env!("OUT_DIR"), "/actor_icons/", $name, ".rgba"))
            };
        }
        match self {
            Self::PointLight => mask!("light-point"),
            Self::SpotLight => mask!("light-spot"),
            Self::DirectionalLight => mask!("light-directional"),
            Self::Cameraman => mask!("cameraman"),
            Self::CameraRail => mask!("camera-rail"),
            Self::PlayerStart => mask!("player-start"),
            Self::Camera => mask!("camera"),
            Self::Audio => mask!("audio"),
            Self::Particles => mask!("particles"),
            Self::Splat => mask!("splat"),
            Self::Decal => mask!("decal"),
            Self::ReflectionProbe => mask!("probe"),
            Self::Fog => mask!("fog"),
            Self::Sky => mask!("sky"),
            Self::Zone => mask!("zone-sphere"),
            Self::ZoneRegion => mask!("zone-region"),
            Self::FlowDomain => mask!("flow-domain"),
            Self::FlowModifier => mask!("flow-source"),
            Self::RenderSettings => mask!("render-settings"),
            Self::LevelSettings => mask!("level-settings"),
            Self::Fixture => mask!("fixture"),
            Self::Projector => mask!("projector"),
            Self::Laser => mask!("laser"),
            Self::FirstPersonPlayer => mask!("player-first-person"),
            Self::Procedural => mask!("procedural-graph"),
            Self::Trigger => mask!("actor-trigger"),
            Self::Actor => mask!("actor"),
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::PointLight | Self::SpotLight | Self::DirectionalLight)
    }

    /// Actors whose mesh is only the box they project into (a decal), not
    /// something to see and click.
    fn mesh_is_not_geometry(self) -> bool {
        matches!(self, Self::Decal)
    }

    /// The colour of the icon, the family colour of the Outliner and the Add
    /// menu (`oxide_protocol::icon_colors`); lights take their own.
    fn color(self) -> Color {
        use oxide_protocol::icon_colors as colors;
        let rgb = match self {
            Self::PointLight | Self::SpotLight | Self::DirectionalLight => colors::LIGHT,
            Self::Camera | Self::Cameraman | Self::CameraRail => colors::CAMERA,
            Self::PlayerStart | Self::FirstPersonPlayer => colors::PLAYER_START,
            Self::Audio => colors::AUDIO,
            Self::Particles => colors::PARTICLES,
            Self::Splat => colors::SPLAT,
            Self::Decal => colors::DECAL,
            Self::ReflectionProbe => colors::REFLECTION_PROBE,
            Self::Fog => colors::FOG,
            Self::Sky => colors::SKY,
            Self::Zone | Self::ZoneRegion => colors::ZONE,
            Self::FlowDomain | Self::FlowModifier => colors::WATER,
            Self::RenderSettings => colors::RENDER_SETTINGS,
            Self::LevelSettings => colors::LEVEL_SETTINGS,
            Self::Fixture | Self::Projector | Self::Laser => colors::LIVE,
            Self::Procedural => colors::PROCEDURAL,
            Self::Trigger | Self::Actor => colors::ACTOR,
        };
        Color::srgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }
}

/// The components that make an actor visible by itself: no icon then (but
/// lights keep theirs, as a lamp is a mesh with a light).
const GEOMETRY: &[&str] = &["Mesh3d", "Shape", "SceneRoot", "WorldAssetRoot", "ImportedScene", "AssetInstance", "Terrain"];

/// The icon of an entity with these components (short type names).
pub fn classify<'a>(components: impl IntoIterator<Item = &'a str> + Clone) -> Option<ActorIcon> {
    let has = |name: &str| components.clone().into_iter().any(|component| component == name);
    let icon = ActorIcon::ALL.into_iter().find(|icon| has(icon.component()))?;
    (icon.is_light() || icon.mesh_is_not_geometry() || !GEOMETRY.iter().any(|name| has(name))).then_some(icon)
}

/// Where the icons are on screen, for the click that selects.
#[derive(Resource, Default)]
pub struct IconHits(Vec<(Entity, Rect, f32)>);

impl IconHits {
    /// The actor whose icon is under `point` (logical pixels), the nearest one first.
    pub fn at(&self, point: Vec2) -> Option<Entity> {
        self.0
            .iter()
            .filter(|(_, rect, _)| rect.contains(point))
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(entity, ..)| *entity)
    }
}

/// The actors with an icon in this frame: entity, icon, position, colour.
#[derive(Resource, Default)]
struct Actors(Vec<(Entity, ActorIcon, Vec3, Color)>);

/// The icon node of an actor.
#[derive(Component)]
struct IconOf(Entity);

/// The node that holds the icons.
#[derive(Component)]
struct IconLayer;

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<IconHits>()
        .init_resource::<Actors>()
        .add_systems(PostUpdate, (collect, place).chain().after(TransformSystems::Propagate).before(bevy::ui::UiSystems::Prepare));
}

/// The icons are shown in the editor's view, not in Game View nor in Play.
fn shown(state: &EditorState) -> bool {
    state.show.icons && !state.show.game_view && !state.viewing_game()
}

/// Finds the actors with an icon, archetype by archetype (each archetype is
/// looked at once: they never change).
fn collect(world: &mut World, mut kinds: Local<HashMap<ArchetypeId, Option<ActorIcon>>>) {
    let visible = world.get_resource::<EditorState>().is_some_and(shown);
    let mut actors = std::mem::take(&mut world.resource_mut::<Actors>().0);
    actors.clear();
    if visible {
        let (Some(editor_only), Some(part), Some(placed)) = (
            world.components().component_id::<EditorOnly>(),
            world.components().component_id::<AssetPart>(),
            world.components().component_id::<GlobalTransform>(),
        ) else {
            world.resource_mut::<Actors>().0 = actors;
            return;
        };
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        for archetype in world.archetypes().iter() {
            let icon = *kinds.entry(archetype.id()).or_insert_with(|| {
                if archetype.contains(editor_only) || archetype.contains(part) || !archetype.contains(placed) {
                    return None;
                }
                let names: Vec<&str> = archetype
                    .components()
                    .iter()
                    .filter_map(|id| world.components().get_info(*id)?.type_id())
                    .filter_map(|type_id| registry.get(type_id))
                    .filter_map(|registration| registration.type_info().type_path_table().ident())
                    .collect();
                classify(names.iter().copied())
            });
            let Some(icon) = icon else { continue };
            for entity in archetype.entities() {
                let entity = entity.id();
                if icon == ActorIcon::Actor && has_geometry(world, entity, &registry) {
                    continue;
                }
                let Some(place) = world.get::<GlobalTransform>(entity) else { continue };
                let color = match icon {
                    ActorIcon::PointLight => world.get::<PointLight>(entity).map(|light| light.color),
                    ActorIcon::SpotLight => world.get::<SpotLight>(entity).map(|light| light.color),
                    ActorIcon::DirectionalLight => world.get::<DirectionalLight>(entity).map(|light| light.color),
                    _ => None,
                };
                actors.push((entity, icon, place.translation(), color.map_or(icon.color(), readable)));
            }
        }
    }
    world.resource_mut::<Actors>().0 = actors;
}

/// Something below `entity` can be seen.
fn has_geometry(world: &World, entity: Entity, registry: &TypeRegistry) -> bool {
    let below = world.get::<Children>(entity).into_iter().flat_map(|children| children.iter());
    below.into_iter().any(|child| {
        let seen = world.inspect_entity(child).is_ok_and(|mut components| {
            components.any(|(_, info)| {
                let kind = info.type_id().and_then(|id| registry.get(id)).and_then(|kind| kind.type_info().type_path_table().ident());
                kind.is_some_and(|kind| GEOMETRY.contains(&kind))
            })
        });
        seen || has_geometry(world, child, registry)
    })
}

/// The colour of a light as an icon colour: as bright as it can be, so a
/// dim light or a dark one still shows.
fn readable(color: Color) -> Color {
    let linear = color.to_linear();
    let top = linear.red.max(linear.green).max(linear.blue);
    if top <= 1e-4 {
        return Color::WHITE;
    }
    // Toward white a little, so saturated colours stay readable on dark scenes.
    Color::from(LinearRgba::rgb(linear.red / top, linear.green / top, linear.blue / top)).mix(&Color::WHITE, 0.25)
}

#[allow(clippy::too_many_arguments)]
fn place(
    actors: Res<Actors>,
    state: Res<EditorState>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    layer: Query<Entity, With<IconLayer>>,
    mut icons: Query<(Entity, &IconOf, &mut Node, &mut ZIndex, &mut BorderColor, &mut Visibility), Without<IconLayer>>,
    mut glyphs: Query<&mut ImageNode>,
    children: Query<&Children>,
    mut hits: ResMut<IconHits>,
    mut images: ResMut<Assets<Image>>,
    mut masks: Local<HashMap<ActorIcon, Handle<Image>>>,
    scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    hits.0.clear();
    let Ok((camera, view)) = camera.single() else { return };
    let layer = match layer.single() {
        Ok(layer) => layer,
        Err(_) => {
            commands.spawn((
                Name::new("Actor Icons"),
                EditorOnly,
                IconLayer,
                super::ViewportOverlay,
                Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                // Under the viewport captions.
                GlobalZIndex(i32::MAX - 2),
                bevy::picking::Pickable::IGNORE,
            ));
            return;
        }
    };
    // The game's interface may be scaled: the icons are not.
    let ui_scale = scale.map_or(1.0, |scale| scale.0.max(0.01));
    let mut existing: HashMap<Entity, Entity> = icons.iter().map(|(node, of, ..)| (of.0, node)).collect();
    for &(actor, icon, position, color) in &actors.0 {
        let distance = (position - view.translation()).dot(view.forward().as_vec3());
        let at = (distance > NEAREST).then(|| camera.world_to_viewport(view, position).ok()).flatten();
        let selected = state.selection.contains(&actor);
        let ring = if selected { Color::srgb(1.0, 0.85, 0.05) } else { Color::srgba(0.0, 0.0, 0.0, 0.0) };
        // Nearer icons in front of farther ones.
        let order = ZIndex(-(distance * 100.0).clamp(0.0, 1e8) as i32);
        let Some(at) = at else {
            if let Some(node) = existing.remove(&actor)
                && let Ok((.., mut visibility)) = icons.get_mut(node)
            {
                *visibility = Visibility::Hidden;
            }
            continue;
        };
        let corner = at - Vec2::splat(BADGE / 2.0);
        hits.0.push((actor, Rect::from_corners(corner, corner + Vec2::splat(BADGE)), distance));
        let (left, top) = (Val::Px(corner.x / ui_scale), Val::Px(corner.y / ui_scale));
        match existing.remove(&actor).and_then(|node| icons.get_mut(node).ok()) {
            Some((node, _, mut style, mut z, mut border, mut visibility)) => {
                style.left = left;
                style.top = top;
                *z = order;
                *border = BorderColor::all(ring);
                *visibility = Visibility::Inherited;
                if let Some(glyph) = children.get(node).ok().and_then(|children| children.first().copied())
                    && let Ok(mut image) = glyphs.get_mut(glyph)
                {
                    image.color = color;
                }
            }
            None => {
                let mask = masks.entry(icon).or_insert_with(|| images.add(mask_image(icon))).clone();
                let side = Val::Px(BADGE / ui_scale);
                commands.spawn((
                    Name::new("Actor Icon"),
                    EditorOnly,
                    IconOf(actor),
                    ChildOf(layer),
                    Node {
                        position_type: PositionType::Absolute,
                        left,
                        top,
                        width: side,
                        height: side,
                        padding: UiRect::all(Val::Px(GLYPH_INSET / ui_scale)),
                        border: UiRect::all(Val::Px(2.0 / ui_scale)),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    order,
                    BackgroundColor(Color::srgba(0.05, 0.05, 0.06, 0.55)),
                    BorderColor::all(ring),
                    bevy::picking::Pickable::IGNORE,
                    children![(
                        ImageNode::new(mask).with_color(color),
                        Node { width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                        bevy::picking::Pickable::IGNORE,
                    )],
                ));
            }
        }
    }
    // Actors that are gone, or icons that are hidden now.
    for node in existing.into_values() {
        commands.entity(node).try_despawn();
    }
}

fn mask_image(icon: ActorIcon) -> Image {
    Image::new(
        Extent3d { width: MASK_SIZE, height: MASK_SIZE, depth_or_array_layers: 1 },
        TextureDimension::D2,
        icon.mask().to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actors_without_geometry_get_their_icon() {
        assert_eq!(classify(["Transform", "GlobalTransform", "PointLight", "Name"]), Some(ActorIcon::PointLight));
        assert_eq!(classify(["Transform", "PlayerStart"]), Some(ActorIcon::PlayerStart));
        // A sound on a light: the light wins.
        assert_eq!(classify(["AudioEmitter", "SpotLight"]), Some(ActorIcon::SpotLight));
        // A lamp (mesh and light) keeps the light icon, a speaker mesh with a sound has none.
        assert_eq!(classify(["Mesh3d", "PointLight"]), Some(ActorIcon::PointLight));
        assert_eq!(classify(["Shape", "AudioEmitter"]), None);
        // A decal's mesh is the box it projects into.
        assert_eq!(classify(["Decal", "Mesh3d", "ForwardDecal"]), Some(ActorIcon::Decal));
        assert_eq!(classify(["Transform", "Name"]), None);
    }

    /// An instance of an actor keeps its icon only while nothing of it is seen.
    #[test]
    fn an_actor_with_something_to_see_has_no_icon() {
        assert_eq!(classify(["Transform", "Actor"]), Some(ActorIcon::Actor));
        assert_eq!(classify(["Transform", "Actor", "FirstPersonController"]), Some(ActorIcon::FirstPersonPlayer));
        let mut world = World::new();
        let mut registry = TypeRegistry::new();
        registry.register::<Mesh3d>();
        let root = world.spawn(Transform::default()).id();
        let middle = world.spawn((Transform::default(), ChildOf(root))).id();
        assert!(!has_geometry(&world, root, &registry));
        world.spawn((Mesh3d::default(), ChildOf(middle)));
        assert!(has_geometry(&world, root, &registry));
    }

    #[test]
    fn every_icon_has_a_full_mask() {
        for icon in ActorIcon::ALL {
            let mask = icon.mask();
            assert_eq!(mask.len(), (MASK_SIZE * MASK_SIZE * 4) as usize, "{icon:?}");
            assert!(mask.chunks_exact(4).any(|pixel| pixel[3] > 200), "{icon:?} is empty");
        }
    }

    #[test]
    fn the_nearest_icon_is_hit() {
        let (near, far) = (Entity::from_raw_u32(1).unwrap(), Entity::from_raw_u32(2).unwrap());
        let square = |x: f32| Rect::new(x, 0.0, x + 30.0, 30.0);
        let hits = IconHits(vec![(far, square(0.0), 20.0), (near, square(10.0), 5.0)]);
        assert_eq!(hits.at(Vec2::new(15.0, 15.0)), Some(near));
        assert_eq!(hits.at(Vec2::new(5.0, 15.0)), Some(far));
        assert_eq!(hits.at(Vec2::new(100.0, 15.0)), None);
    }

    #[test]
    fn dark_lights_still_show() {
        let icon = readable(Color::srgb(0.02, 0.01, 0.0)).to_linear();
        assert!(icon.red > 0.9);
        assert_eq!(readable(Color::BLACK), Color::WHITE);
    }

    #[test]
    fn systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(collect).initialize(&mut world);
        IntoSystem::into_system(place).initialize(&mut world);
    }
}
