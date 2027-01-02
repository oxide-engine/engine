//! Which camera the game is seen through, and the smooth way from one to the
//! other (`docs/camera-rail.md`).
//!
//! A level can hold several cameras: the player's, a [`CameraRail`], fixed
//! ones. The game draws with **one**, its own camera ([`GameView::own_camera`]:
//! the [`Cameraman`], else the first-person one, else any other). Looking
//! through another camera moves the picture of the own camera to where the
//! other one is, with its field of view; the others never draw. So going from
//! one camera to another is a movement, not a switch: nothing the renderer
//! gathers over the frames (antialiasing, global illumination) starts again.
//!
//! A [`ViewCommand`] asks for the change, over some seconds and along an
//! [`EaseCurve`]. Both cameras stay alive during the blend: a player who walks
//! or a rail that runs keep moving under it.
//!
//! When there is no good way through (a wall, a valley), a [`ViewTransition`]
//! through black hides the change instead of travelling: the picture darkens,
//! changes camera while it is black, and comes back. There, and where the view
//! is cut, the antialiasing is told to forget the frames of the other place.
//!
//! The own camera is only borrowed: at the start of every frame it gets its
//! own place back, so the Cameraman, the controllers and the game's code never
//! see the borrowed one in its `Transform`. `GlobalTransform` is what is drawn.

use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::camera::{CameraUpdateSystems, RenderTarget};
use bevy::prelude::*;
use bevy::window::WindowRef;
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EditorCamera, PartOfWindow, StandbyCamera};
use oxide_spline::EaseCurve;

use crate::camera_rail::CameraRail;
use crate::cameraman::{BlendTurn, Cameraman, Pose, blend_pose};
use crate::character::{FirstPersonCamera, game_running};

/// What is seen between one camera and the other.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum ViewTransition {
    /// The picture travels there.
    #[default]
    Glide,
    /// The picture goes black, and comes back from the other camera.
    FadeToBlack,
}

impl ViewTransition {
    /// By name, however it is written: `Glide`, `fade_to_black`, `fade`.
    pub fn parse(text: &str) -> Option<Self> {
        let plain: String = text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        match plain.as_str() {
            "glide" => Some(Self::Glide),
            "fadetoblack" | "fade" | "black" => Some(Self::FadeToBlack),
            _ => None,
        }
    }
}

/// How the view goes from one camera to another.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct ViewBlend {
    pub transition: ViewTransition,
    /// 0: a cut.
    pub seconds: f32,
    pub curve: EaseCurve,
}

impl Default for ViewBlend {
    fn default() -> Self {
        Self { transition: ViewTransition::Glide, seconds: 1.0, curve: EaseCurve::SMOOTH }
    }
}

impl ViewBlend {
    pub const CUT: Self = Self { transition: ViewTransition::Glide, seconds: 0.0, curve: EaseCurve::LINEAR };

    pub fn new(seconds: f32, curve: EaseCurve) -> Self {
        Self { transition: ViewTransition::Glide, seconds, curve }
    }

    /// Through black, there and back in `seconds`.
    pub fn fade_to_black(seconds: f32) -> Self {
        Self { transition: ViewTransition::FadeToBlack, seconds, curve: EaseCurve::SMOOTH }
    }
}

/// The camera to look through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewChoice {
    /// The game's own: back to the player.
    Own,
    Camera(Entity),
    /// A camera by the name of its entity.
    Named(String),
}

/// Looks through another camera. What it leaves out (`transition`, `seconds`, `curve`) comes
/// from the [`CameraRail`] it goes to or comes back from, else from
/// [`ViewBlend::default`].
#[derive(Message, Clone, Debug, PartialEq)]
pub struct ViewCommand {
    pub to: ViewChoice,
    pub transition: Option<ViewTransition>,
    pub seconds: Option<f32>,
    pub curve: Option<EaseCurve>,
}

impl ViewCommand {
    pub fn to(choice: ViewChoice) -> Self {
        Self { to: choice, transition: None, seconds: None, curve: None }
    }

    pub fn through(camera: Entity) -> Self {
        Self::to(ViewChoice::Camera(camera))
    }

    pub fn named(name: impl Into<String>) -> Self {
        Self::to(ViewChoice::Named(name.into()))
    }

    /// Back to the game's own camera.
    pub fn back() -> Self {
        Self::to(ViewChoice::Own)
    }

    /// The length of the way there (0: a cut).
    pub fn over(mut self, seconds: f32) -> Self {
        self.seconds = Some(seconds);
        self
    }

    /// Travelling there, or through black.
    pub fn by(mut self, transition: ViewTransition) -> Self {
        self.transition = Some(transition);
        self
    }

    /// How it goes there: `EaseCurve::named("Back Out")`…
    pub fn along(mut self, curve: impl Into<EaseCurve>) -> Self {
        self.curve = Some(curve.into());
        self
    }
}

/// Where a blend starts from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum From {
    /// A camera, which may go on moving; `None`: the own one.
    Camera(Option<Entity>),
    /// Where the picture was when another blend was cut short.
    Place(Pose),
}

#[derive(Clone, Copy, Debug)]
struct Blend {
    from: From,
    transition: ViewTransition,
    elapsed: f32,
    seconds: f32,
    curve: EaseCurve,
    turn: BlendTurn,
    /// How dark the picture was when this started (a fade cut short).
    black: f32,
}

/// The parts of a fade: the picture is all black between these two moments.
/// The camera changes in the middle, and what the renderer gathers over the
/// frames has the rest of the black to settle.
const BLACK: (f32, f32) = (0.4, 0.6);

impl Blend {
    /// 0..1 of its time.
    fn moment(&self) -> f32 {
        self.elapsed / self.seconds.max(1e-6)
    }

    /// The picture is still that of the camera it comes from.
    fn shows_from(&self) -> bool {
        self.transition == ViewTransition::FadeToBlack && self.moment() < 0.5
    }

    /// How dark the picture is.
    fn darkness(&self) -> f32 {
        let time = self.moment();
        let along = |time: f32| self.curve.at(time.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        match self.transition {
            ViewTransition::Glide => self.black * (1.0 - along(time)),
            ViewTransition::FadeToBlack if time < 0.5 => self.black + (1.0 - self.black) * along(time / BLACK.0),
            ViewTransition::FadeToBlack => 1.0 - along((time - BLACK.1) / (1.0 - BLACK.1)),
        }
    }
}

/// What the own camera had before the view moved it, and what was written.
#[derive(Clone, Copy, Debug)]
struct Borrowed {
    camera: Entity,
    own: Transform,
    own_fov: Option<f32>,
    written: Transform,
    written_fov: Option<f32>,
}

/// The camera the game is seen through.
#[derive(Resource, Default, Debug)]
pub struct GameView {
    own: Option<Entity>,
    through: Option<Entity>,
    blend: Option<Blend>,
    borrowed: Option<Borrowed>,
    /// The camera that drew the last picture from somewhere else, and where that was.
    drawn: Option<(Entity, GlobalTransform)>,
    pose: Option<Pose>,
    black: f32,
}

impl GameView {
    /// The camera that draws: the player's, when there is one.
    pub fn own_camera(&self) -> Option<Entity> {
        self.own
    }

    /// The camera looked through (during a blend, the one it goes to).
    pub fn camera(&self) -> Option<Entity> {
        self.through.or(self.own)
    }

    /// Whether the picture is that of the own camera, with no blend left.
    pub fn is_own(&self) -> bool {
        self.through.is_none() && self.blend.is_none()
    }

    /// How far a blend is, 0..1 of its time; `None` when there is none.
    pub fn blending(&self) -> Option<f32> {
        self.blend.map(|blend| (blend.elapsed / blend.seconds.max(1e-6)).clamp(0.0, 1.0))
    }

    /// The picture is of this camera, or on its way there. When the view leaves
    /// it, that is from the moment it moves off, or from the black of a fade.
    pub fn is_on(&self, camera: Entity) -> bool {
        self.camera() == Some(camera)
            || self.blend.is_some_and(|blend| blend.shows_from() && matches!(blend.from, From::Camera(from) if from.or(self.own) == Some(camera)))
    }

    /// How dark the picture is, 0..1 (1: all black, in the middle of a fade).
    pub fn black(&self) -> f32 {
        self.black
    }

    /// What is drawn.
    pub fn pose(&self) -> Option<Pose> {
        self.pose
    }
}

/// The view is decided and written here, in `PostUpdate`: after the cameras
/// have their own place, before transforms propagate and before Bevy turns the
/// field of view into a matrix. Without the last one a frame now and then was
/// drawn with the field of view of the own camera: the picture jumped.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameViewSystems;

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<GameView>()
        .add_message::<ViewCommand>()
        .add_systems(First, give_back)
        .add_systems(RunFixedMainLoop, stay_where_drawn.in_set(RunFixedMainLoopSystems::AfterFixedMainLoop))
        .configure_sets(
            PostUpdate,
            GameViewSystems.after(crate::cameraman::CameramanPoseSystems).before(TransformSystems::Propagate).before(CameraUpdateSystems),
        )
        .add_systems(PostUpdate, (direct_view.run_if(game_running), leave_view.run_if(not(game_running))).in_set(GameViewSystems))
        .add_systems(PostUpdate, draw_black.after(GameViewSystems).before(bevy::ui::UiSystems::Prepare));
}

/// The black of a fade: over the level, under the HUD and the menus.
#[derive(Component)]
struct ViewBlack;

const BLACK_LAYER: i32 = -1;

fn draw_black(view: Res<GameView>, mut black: Query<(Entity, &mut BackgroundColor, &mut UiTargetCamera), With<ViewBlack>>, mut commands: Commands) {
    let shown = view.own.filter(|_| view.black > 0.0);
    let Some(camera) = shown else {
        for (entity, ..) in &black {
            commands.entity(entity).despawn();
        }
        return;
    };
    let color = Color::BLACK.with_alpha(view.black);
    if let Ok((_, mut background, mut target)) = black.single_mut() {
        background.0 = color;
        target.set_if_neq(UiTargetCamera(camera));
        return;
    }
    commands.spawn((
        ViewBlack,
        EditorOnly,
        Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
        BackgroundColor(color),
        GlobalZIndex(BLACK_LAYER),
        UiTargetCamera(camera),
        Pickable::IGNORE,
    ));
}

fn fov_of(projection: Option<&Projection>) -> Option<f32> {
    match projection {
        Some(Projection::Perspective(perspective)) => Some(perspective.fov),
        _ => None,
    }
}

/// Writes the field of view, without touching the projection when it has it already.
fn set_fov(projection: Option<Mut<Projection>>, fov: f32) {
    if let Some(mut projection) = projection
        && fov_of(Some(&projection)).is_some_and(|now| (now - fov).abs() > 1e-6)
        && let Projection::Perspective(perspective) = projection.as_mut()
    {
        perspective.fov = fov;
    }
}

/// The own camera gets its own place back before anything of the game runs. A
/// camera something else has moved since keeps where that put it.
fn give_back(mut view: ResMut<GameView>, mut cameras: Query<(&mut Transform, Option<&mut Projection>)>) {
    if view.borrowed.is_none() {
        return;
    }
    let Some(borrowed) = view.borrowed.take() else { return };
    let Ok((mut transform, projection)) = cameras.get_mut(borrowed.camera) else { return };
    if *transform == borrowed.written {
        *transform = borrowed.own;
    }
    if let (Some(own), Some(written)) = (borrowed.own_fov, borrowed.written_fov)
        && fov_of(projection.as_deref()) == Some(written)
    {
        set_fov(projection, own);
    }
}

/// Until the next picture the `GlobalTransform` of the own camera is that of the last
/// one. The physics propagates transforms at each of its steps, and by then
/// [`give_back`] has put the camera back: whoever asks where the game is seen from
/// (what streams in, the light, the sound) found the player in the frames with a step
/// and the shot in the others. In the flyover of a valley the indirect light threw the
/// trees around away and photographed them again, every second, all the way.
fn stay_where_drawn(mut view: ResMut<GameView>, mut places: Query<&mut GlobalTransform>) {
    if view.drawn.is_none() {
        return;
    }
    if let Some((camera, drawn)) = view.drawn.take()
        && let Ok(mut place) = places.get_mut(camera)
    {
        place.set_if_neq(drawn);
    }
}

/// Play stopped: every camera is on its own again.
fn leave_view(mut view: ResMut<GameView>, mut asked: MessageReader<ViewCommand>, standby: Query<Entity, With<StandbyCamera>>, mut commands: Commands) {
    asked.clear();
    if view.own.is_some() || view.through.is_some() || view.borrowed.is_some() {
        *view = GameView::default();
    }
    for camera in &standby {
        commands.entity(camera).remove::<StandbyCamera>();
    }
}

/// How much a camera is the one of the player.
fn rank(cameraman: bool, first_person: bool, rail: bool) -> u8 {
    match (cameraman, first_person, rail) {
        (true, ..) => 3,
        (_, true, _) => 2,
        (_, _, false) => 1,
        _ => 0,
    }
}

type Cameras<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Camera,
        Option<&'static RenderTarget>,
        Has<Cameraman>,
        Has<FirstPersonCamera>,
        Has<StandbyCamera>,
        Option<&'static CameraRail>,
        Option<&'static mut Projection>,
        Has<PartOfWindow>,
    ),
    (With<Camera3d>, Without<EditorOnly>, Without<EditorCamera>),
>;

#[allow(clippy::type_complexity)]
fn direct_view(
    time: Res<Time>,
    mut view: ResMut<GameView>,
    mut asked: MessageReader<ViewCommand>,
    names: Query<(Entity, &Name), With<Camera3d>>,
    parents: Query<&ChildOf>,
    mut cameras: Cameras,
    mut places: ParamSet<(TransformHelper, Query<&mut Transform>)>,
    mut gathered: Query<&mut TemporalAntiAliasing>,
    mut commands: Commands,
) {
    // The cameras that draw on the whole window: one of them draws. The ones
    // with an order of their own (a layer over the picture), a part of the
    // window or an image are somebody else's. The one of the first player stays
    // the own one while the window is divided (`crate::split_screen`).
    let on_window = |camera: &Camera, target: Option<&RenderTarget>, part: bool| {
        part || (camera.viewport.is_none() && matches!(target, None | Some(RenderTarget::Window(WindowRef::Primary))))
    };
    let own = cameras
        .iter()
        .filter(|(entity, camera, target, _, _, standby, rail, _, part)| {
            // The own camera stays the own one while the editor turns it off (Eject).
            on_window(camera, *target, *part) && (camera.is_active || *standby || rail.is_some() || view.own == Some(*entity))
        })
        .max_by_key(|(entity, _, _, cameraman, first_person, _, rail, ..)| {
            (rank(*cameraman, *first_person, rail.is_some()), view.own == Some(*entity), std::cmp::Reverse(*entity))
        })
        .map(|(entity, camera, ..)| (entity, camera.order));
    let Some((own, order)) = own else {
        asked.clear();
        *view = GameView::default();
        return;
    };
    // Another own camera (the first frame, another level): nothing to blend from.
    let fresh = view.own != Some(own);
    if fresh {
        *view = GameView { own: Some(own), ..default() };
    }
    for (entity, mut camera, target, _, _, standby, rail, _, part) in &mut cameras {
        if entity == own {
            if standby {
                commands.entity(entity).remove::<StandbyCamera>();
                camera.is_active = true;
            }
        } else if rail.is_some() || (on_window(&camera, target, part) && camera.order == order && (camera.is_active || standby)) {
            if !standby {
                commands.entity(entity).insert(StandbyCamera);
            }
            if camera.is_active {
                camera.is_active = false;
            }
        }
    }

    // The camera looked through is gone: back, from where the picture was.
    let last = view.pose;
    if let Some(through) = view.through
        && !cameras.contains(through)
    {
        view.through = None;
        let ViewBlend { transition, seconds, curve } = ViewBlend::default();
        let black = view.black;
        view.blend = last.map(|pose| Blend { from: From::Place(pose), transition, elapsed: 0.0, seconds, curve, turn: BlendTurn::default(), black });
    }
    // The picture is of another place, all at once.
    let mut cut = false;
    for command in asked.read() {
        let to = match &command.to {
            ViewChoice::Own => None,
            ViewChoice::Camera(camera) => Some(*camera),
            ViewChoice::Named(name) => match names.iter().find(|(entity, found)| found.as_str() == name && cameras.contains(*entity)) {
                Some((entity, _)) => Some(entity),
                None => {
                    warn!("view: the level has no camera named \"{name}\"");
                    continue;
                }
            },
        };
        let to = to.filter(|camera| *camera != own);
        if to.is_some_and(|camera| !cameras.contains(camera)) {
            warn!("view: entity {:?} is not a camera", command.to);
            continue;
        }
        if to == view.through {
            continue;
        }
        let rail = |camera: Option<Entity>| camera.and_then(|camera| cameras.get(camera).ok()).and_then(|(.., rail, _, _)| rail);
        let planned = match (rail(to), rail(view.through)) {
            (Some(rail), _) => rail.blend_in,
            (None, Some(rail)) => rail.blend_out,
            _ => ViewBlend::default(),
        };
        let seconds = command.seconds.unwrap_or(planned.seconds);
        let from = match (view.blend, last) {
            (Some(_), Some(pose)) => From::Place(pose),
            _ => From::Camera(view.through),
        };
        view.through = to;
        view.blend = (seconds > 0.0 && !fresh).then_some(Blend {
            from,
            transition: command.transition.unwrap_or(planned.transition),
            elapsed: 0.0,
            seconds,
            curve: command.curve.unwrap_or(planned.curve),
            turn: BlendTurn::default(),
            black: view.black,
        });
        cut |= view.blend.is_none();
    }

    let helper = places.p0();
    let pose_of = |camera: Entity| -> Option<Pose> {
        let place = helper.compute_global_transform(camera).ok()?;
        let fov = cameras.get(camera).ok().and_then(|(.., projection, _)| fov_of(projection)).unwrap_or(45f32.to_radians());
        Some(Pose { translation: place.translation(), rotation: place.rotation(), fov })
    };
    let Some(mut pose) = pose_of(view.through.unwrap_or(own)) else { return };
    view.black = 0.0;
    if let Some(mut blend) = view.blend {
        let (starts, was_from) = (blend.elapsed == 0.0, blend.shows_from());
        blend.elapsed += time.delta_secs();
        let time = blend.moment();
        let from = match blend.from {
            From::Place(pose) => Some(pose),
            From::Camera(camera) => pose_of(camera.unwrap_or(own)),
        };
        match from.filter(|_| time < 1.0) {
            Some(from) => {
                match blend.transition {
                    ViewTransition::Glide => pose = blend_pose(from, pose, blend.curve.at(time), &mut blend.turn),
                    ViewTransition::FadeToBlack if blend.shows_from() => pose = from,
                    ViewTransition::FadeToBlack => {}
                }
                pose.fov = pose.fov.clamp(0.01, 3.1);
                cut |= was_from && !blend.shows_from();
                view.black = blend.darkness();
                view.blend = Some(blend);
            }
            None => {
                // Over within a frame, or the camera it came from is gone.
                cut |= starts || was_from || time < 1.0;
                view.blend = None;
            }
        }
    }
    view.pose = Some(pose);
    // Bevy takes it back once the frame has it.
    if cut && let Ok(mut gathered) = gathered.get_mut(own) {
        gathered.reset = true;
    }
    if view.is_own() {
        return;
    }

    // The own camera goes there, for this frame. Its place is written in the
    // space of what it hangs from.
    let parent = parents.get(own).ok().and_then(|parent| helper.compute_global_transform(parent.parent()).ok());
    let Ok(mut transform) = places.p1().get_mut(own).map(|transform| *transform) else { return };
    let kept = transform;
    (transform.translation, transform.rotation) = local_place(parent.as_ref(), pose.translation, pose.rotation);
    if let Ok(mut place) = places.p1().get_mut(own) {
        *place = transform;
    }
    let mut fov = (None, None);
    if let Ok((.., projection, _)) = cameras.get_mut(own) {
        let own_fov = fov_of(projection.as_deref());
        fov = (own_fov, own_fov.map(|_| pose.fov));
        set_fov(projection, pose.fov);
        // What `set_fov` leaves alone is what `give_back` will find.
        if let (Ok((.., projection, _)), Some(_)) = (cameras.get(own), own_fov) {
            fov.1 = fov_of(projection);
        }
    }
    let there = Transform { translation: pose.translation, rotation: pose.rotation, ..transform };
    view.drawn = Some((own, there.into()));
    view.borrowed = Some(Borrowed { camera: own, own: kept, own_fov: fov.0, written: transform, written_fov: fov.1 });
}

/// A place in the world as the `Transform` of something that hangs from `parent`.
pub(crate) fn local_place(parent: Option<&GlobalTransform>, translation: Vec3, rotation: Quat) -> (Vec3, Quat) {
    match parent {
        Some(parent) => (parent.affine().inverse().transform_point3(translation), (parent.rotation().inverse() * rotation).normalize()),
        None => (translation, rotation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{look, look_direction};
    use std::time::Duration;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(give_back).initialize(&mut world);
        IntoSystem::into_system(stay_where_drawn).initialize(&mut world);
        IntoSystem::into_system(leave_view).initialize(&mut world);
        IntoSystem::into_system(direct_view).initialize(&mut world);
        IntoSystem::into_system(draw_black).initialize(&mut world);
    }

    #[test]
    fn a_fade_changes_camera_in_the_black() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::Y, 0.5);
        step(&mut app, 0.1);
        let blend = ViewCommand::through(shot).by(ViewTransition::FadeToBlack).over(1.0).along(EaseCurve::LINEAR);
        app.world_mut().write_message(blend);
        let mut seen = Vec::new();
        for _ in 0..10 {
            step(&mut app, 0.0999);
            let view = app.world().resource::<GameView>();
            seen.push((view.black(), view.is_on(player), drawn(&app, player).0.z));
        }
        // Never halfway between the two: there or here, and changed in the black.
        assert!(seen.iter().all(|(_, _, height)| *height == 0.0 || (*height - 10.0).abs() < 1e-4), "{seen:?}");
        assert!((seen[1].0 - 0.5).abs() < 0.01 && seen[1].2 == 0.0, "{seen:?}");
        assert!(seen[4].0 == 1.0 && seen[4].2 == 0.0 && seen[5].0 > 0.99 && seen[5].2 > 9.9, "{seen:?}");
        assert!((seen[7].0 - 0.5).abs() < 0.01, "{seen:?}");
        let mut black = app.world_mut().query_filtered::<&UiTargetCamera, With<ViewBlack>>();
        assert_eq!(black.single(app.world()).unwrap().0, player, "on the camera that draws");
        step(&mut app, 0.1);
        step(&mut app, 0.1);
        assert_eq!(app.world().resource::<GameView>().black(), 0.0);
        assert_eq!(app.world_mut().query_filtered::<(), With<ViewBlack>>().iter(app.world()).count(), 0);
        // Leaving a camera, the picture is still its own until the black.
        app.world_mut().write_message(ViewCommand::back().by(ViewTransition::FadeToBlack).over(1.0));
        step(&mut app, 0.1);
        assert!(app.world().resource::<GameView>().is_on(shot) && app.world().resource::<GameView>().camera() == Some(player));
        step(&mut app, 0.5);
        assert!(!app.world().resource::<GameView>().is_on(shot) && drawn(&app, player).0 == Vec3::ZERO);
    }

    #[test]
    fn a_cut_forgets_the_frames_of_the_other_place() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert((FirstPersonCamera::default(), TemporalAntiAliasing { reset: false }));
        let shot = camera(&mut app, Vec3::Z, Vec3::Y, 0.5);
        step(&mut app, 0.1);
        // Whether the frame starts again; the extraction takes the flag back.
        let frame = |app: &mut App, seconds: f32| {
            step(app, seconds);
            std::mem::take(&mut app.world_mut().get_mut::<TemporalAntiAliasing>(player).unwrap().reset)
        };
        assert!(!frame(&mut app, 0.1));
        app.world_mut().write_message(ViewCommand::through(shot).over(0.0));
        assert_eq!([0.1; 2].map(|seconds| frame(&mut app, seconds)), [true, false], "a cut");
        app.world_mut().write_message(ViewCommand::back().over(0.0));
        assert_eq!([0.1; 2].map(|seconds| frame(&mut app, seconds)), [true, false], "and back");

        app.world_mut().write_message(ViewCommand::through(shot).over(0.35));
        assert_eq!([0.1; 5].map(|seconds| frame(&mut app, seconds)), [false; 5], "a glide is a movement");
        app.world_mut().write_message(ViewCommand::back().over(0.05));
        assert_eq!([0.1; 2].map(|seconds| frame(&mut app, seconds)), [true, false], "but not one that is over in a frame");

        app.world_mut().write_message(ViewCommand::through(shot).by(ViewTransition::FadeToBlack).over(0.5));
        let fade = [0.1; 6].map(|seconds| (frame(&mut app, seconds), drawn(&app, player).0 == Vec3::Z));
        assert_eq!(fade, [(false, false), (false, false), (true, true), (false, true), (false, true), (false, true)]);

        // The camera it leaves is gone halfway.
        app.world_mut().write_message(ViewCommand::back().over(1.0));
        assert!(!frame(&mut app, 0.1));
        app.world_mut().write_message(ViewCommand::through(shot).over(0.0));
        assert!(frame(&mut app, 0.1));
        let other = camera(&mut app, Vec3::Y, Vec3::Y, 0.5);
        app.world_mut().write_message(ViewCommand::through(other).over(1.0));
        assert!(!frame(&mut app, 0.1));
        app.world_mut().entity_mut(shot).despawn();
        assert_eq!([0.1; 2].map(|seconds| frame(&mut app, seconds)), [true, false]);
    }

    #[test]
    fn a_fade_cut_short_comes_back_from_where_it_was() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::Y, 0.5);
        step(&mut app, 0.1);
        app.world_mut().write_message(ViewCommand::through(shot).by(ViewTransition::FadeToBlack).over(1.0).along(EaseCurve::LINEAR));
        step(&mut app, 0.2);
        let before = app.world().resource::<GameView>().black();
        app.world_mut().write_message(ViewCommand::back().over(1.0).along(EaseCurve::LINEAR));
        step(&mut app, 0.01);
        let after = app.world().resource::<GameView>().black();
        assert!((before - 0.5).abs() < 0.01 && (after - before).abs() < 0.02, "{before} {after}");
    }

    #[test]
    fn transitions_by_name() {
        for name in ["Fade", "FadeToBlack", "fade_to_black", "Fade To Black"] {
            assert_eq!(ViewTransition::parse(name), Some(ViewTransition::FadeToBlack), "{name}");
        }
        assert_eq!((ViewTransition::parse("glide"), ViewTransition::parse("wipe")), (Some(ViewTransition::Glide), None));
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::transform::TransformPlugin)).init_resource::<Time>().add_plugins(plugin);
        app
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    fn camera(app: &mut App, at: Vec3, towards: Vec3, fov: f32) -> Entity {
        app.world_mut()
            .spawn((
                Camera3d::default(),
                Projection::Perspective(PerspectiveProjection { fov, ..default() }),
                Transform::from_translation(at).with_rotation(look(towards)),
            ))
            .id()
    }

    fn drawn(app: &App, camera: Entity) -> (Vec3, f32) {
        let fov = fov_of(app.world().get::<Projection>(camera)).unwrap();
        (app.world().get::<GlobalTransform>(camera).unwrap().translation(), fov)
    }

    #[test]
    fn a_step_of_the_physics_does_not_take_the_view_back_to_the_player() {
        #[derive(Resource, Default)]
        struct Asked(Vec<Vec3>);
        let mut app = app();
        // What the physics does at each step, and somebody who asks where the view is.
        let step_of_physics = bevy::transform::systems::sync_simple_transforms.in_set(RunFixedMainLoopSystems::FixedMainLoop);
        app.init_resource::<Asked>().add_systems(RunFixedMainLoop, step_of_physics);
        app.add_systems(Update, |view: Res<GameView>, places: Query<&GlobalTransform>, mut asked: ResMut<Asked>| {
            asked.0.extend(view.own_camera().and_then(|own| places.get(own).ok()).map(GlobalTransform::translation));
        });
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::Y, 0.5);
        step(&mut app, 0.1);
        app.world_mut().write_message(ViewCommand::through(shot).over(0.0));
        step(&mut app, 0.1);
        app.world_mut().resource_mut::<Asked>().0.clear();
        for _ in 0..4 {
            step(&mut app, 0.1);
        }
        assert!(app.world().resource::<Asked>().0.iter().all(|place| place.z == 10.0), "{:?}", app.world().resource::<Asked>().0);
        // Back to the player, and there it stays.
        app.world_mut().write_message(ViewCommand::back().over(0.0));
        step(&mut app, 0.1);
        assert_eq!(drawn(&app, player).0, Vec3::ZERO);
        step(&mut app, 0.1);
        step(&mut app, 0.1);
        assert_eq!(app.world().resource::<Asked>().0.last(), Some(&Vec3::ZERO));
    }

    #[test]
    fn the_view_glides_to_another_camera_and_back() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::Y, 0.5);
        step(&mut app, 0.1);
        // One camera draws.
        assert!(app.world().get::<Camera>(player).unwrap().is_active && !app.world().get::<Camera>(shot).unwrap().is_active);
        app.world_mut().write_message(ViewCommand::through(shot).over(1.0).along(EaseCurve::LINEAR));
        let mut heights = Vec::new();
        for _ in 0..5 {
            step(&mut app, 0.1);
            heights.push(drawn(&app, player).0.z);
        }
        for (index, height) in heights.iter().enumerate() {
            assert!((height - (index + 1) as f32).abs() < 1e-3, "{heights:?}");
        }
        assert!((drawn(&app, player).1 - 0.75).abs() < 1e-4, "the field of view too");
        assert_eq!(app.world().resource::<GameView>().camera(), Some(shot));
        for _ in 0..6 {
            step(&mut app, 0.1);
        }
        assert!((drawn(&app, player).0.z - 10.0).abs() < 1e-4);
        assert!(app.world().resource::<GameView>().blending().is_none());
        // Back with a curve that starts gently.
        app.world_mut().write_message(ViewCommand::back().over(1.0).along(EaseCurve::named("Ease In").unwrap()));
        step(&mut app, 0.25);
        let height = drawn(&app, player).0.z;
        assert!(height > 9.0 && height < 9.9, "{height}");
        for _ in 0..4 {
            step(&mut app, 0.25);
        }
        assert_eq!(drawn(&app, player), (Vec3::ZERO, 1.0), "exactly as it was");
    }

    /// Between two systems without an order either may go first, and the wrong one did only
    /// now and then: what is checked is that there is an order, not one lucky run.
    #[test]
    fn the_field_of_view_is_written_before_bevy_reads_it() {
        fn matrix_of_the_picture(_: Query<&Projection>) {}
        let mut app = app();
        app.add_systems(PostUpdate, matrix_of_the_picture.in_set(CameraUpdateSystems));
        step(&mut app, 0.1);
        let schedule = app.get_schedule(PostUpdate).unwrap();
        let (reader, _) = schedule.systems().unwrap().find(|(_, system)| system.name().to_string().contains("matrix_of_the_picture")).unwrap();
        let unordered = &schedule.graph().conflicting_systems().0;
        assert!(!unordered.iter().any(|(a, b, _)| [a, b].contains(&&reader)), "the view and Bevy's camera systems have no order");
    }

    #[test]
    fn the_own_camera_keeps_its_place_while_the_view_is_elsewhere() {
        #[derive(Resource, Default)]
        struct Seen(Vec<Transform>);
        let mut app = app();
        // It hangs from a turned and moved parent, as the camera of a vehicle.
        let body = app.world_mut().spawn(Transform::from_xyz(5.0, 0.0, 0.0).with_rotation(Quat::from_rotation_z(1.0))).id();
        let own = Transform::from_xyz(0.0, 0.0, 1.0).with_rotation(look(Vec3::X));
        let player = app.world_mut().spawn((Camera3d::default(), Projection::default(), own, FirstPersonCamera::default(), ChildOf(body))).id();
        let shot = camera(&mut app, Vec3::new(1.0, 2.0, 3.0), Vec3::NEG_Y, 0.5);
        app.init_resource::<Seen>().add_systems(Update, move |mut seen: ResMut<Seen>, cameras: Query<&Transform>| {
            seen.0.push(*cameras.get(player).unwrap());
        });
        step(&mut app, 0.1);
        app.world_mut().write_message(ViewCommand::through(shot).over(0.0));
        for _ in 0..3 {
            step(&mut app, 0.1);
        }
        assert!(app.world().resource::<Seen>().0.iter().all(|seen| *seen == own), "the game's code never sees the borrowed place");
        let place = app.world().get::<GlobalTransform>(player).unwrap();
        assert!(place.translation().distance(Vec3::new(1.0, 2.0, 3.0)) < 1e-4, "{place:?}");
        assert!(look_direction(place.rotation()).distance(Vec3::NEG_Y) < 1e-4);
    }

    #[test]
    fn the_camera_it_leaves_goes_on_moving_and_a_new_change_starts_from_the_picture() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::X, 1.0);
        step(&mut app, 0.1);
        app.world_mut().write_message(ViewCommand::through(shot).over(1.0).along(EaseCurve::LINEAR));
        step(&mut app, 0.25);
        // The player walks away during the blend: the picture follows for the part that is still theirs.
        app.world_mut().get_mut::<Transform>(player).unwrap().translation = Vec3::new(4.0, 0.0, 0.0);
        step(&mut app, 0.25);
        let (picture, _) = drawn(&app, player);
        assert!(picture.distance(Vec3::new(2.0, 0.0, 5.0)) < 1e-3, "{picture}");
        // Changed its mind halfway: no jump.
        app.world_mut().write_message(ViewCommand::back().over(1.0));
        step(&mut app, 0.001);
        assert!(drawn(&app, player).0.distance(picture) < 0.01, "{}", drawn(&app, player).0);
        for _ in 0..5 {
            step(&mut app, 0.25);
        }
        assert_eq!(drawn(&app, player).0, Vec3::new(4.0, 0.0, 0.0));
    }

    #[test]
    fn names_that_are_not_cameras_and_lost_cameras_do_not_break_the_view() {
        let mut app = app();
        let player = camera(&mut app, Vec3::ZERO, Vec3::X, 1.0);
        let shot = camera(&mut app, Vec3::new(0.0, 0.0, 10.0), Vec3::X, 1.0);
        app.world_mut().entity_mut(shot).insert(Name::new("Shot"));
        app.world_mut().entity_mut(player).insert(FirstPersonCamera::default());
        app.world_mut().spawn((Name::new("Rock"), Transform::default()));
        step(&mut app, 0.1);
        app.world_mut().write_message(ViewCommand::named("Rock"));
        step(&mut app, 0.1);
        assert!(app.world().resource::<GameView>().is_own());
        app.world_mut().write_message(ViewCommand::named("Shot").over(0.0));
        step(&mut app, 0.1);
        assert_eq!(app.world().resource::<GameView>().camera(), Some(shot));
        app.world_mut().despawn(shot);
        step(&mut app, 0.1);
        assert!(drawn(&app, player).0.z > 5.0, "it glides back, it does not jump");
        for _ in 0..12 {
            step(&mut app, 0.1);
        }
        assert_eq!(drawn(&app, player).0, Vec3::ZERO);
    }
}
