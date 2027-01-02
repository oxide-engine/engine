use alloc::sync::Arc;
use bevy_app::AppExit;
use bevy_ecs::{
    resource::Resource,
    world::{Mut, World},
};
use core::{
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::Duration,
};
use std::sync::{Mutex, OnceLock};
use wgpu::ErrorSource;
pub use wgpu_types::error::ErrorType;

use crate::{
    insert_future_resources,
    render_resource::PipelineCache,
    renderer::{wgpu_wrapper, RenderDevice},
    settings::RenderCreation,
    FutureRenderResources, RenderStartup,
};

/// Resource to indicate renderer behavior upon error.
pub enum RenderErrorPolicy {
    /// Pretends nothing happened and continues rendering.
    /// This discards the error after logging it to console.
    /// WARNING: Using this policy could cause hazardous rapid flashing
    /// if the conditions causing the error remain unaddressed, since
    /// rendering will attempt to continue executing.
    /// When choosing to use this policy, be sure to test that the application
    /// remains safe to use.
    Ignore,
    /// Keeps the app alive, but stops rendering further.
    /// This keeps the error state, and will continue polling the [`RenderErrorHandler`]
    /// every frame until some other policy is returned.
    StopRendering,
    /// Attempt renderer recovery with the given [`RenderCreation`].
    Recover(RenderCreation),
}

/// Determines what [`RenderErrorPolicy`] should be used to respond to a given [`RenderError`].
///
/// The handler has access to both the main world and the render world in that order.
/// By the time this is invoked, the error has already been logged. The error is provided
/// for the decision-making reason of how to appropriately respond to it.
///
/// Note that failing to address the source of an error and continuing to render may cause rapid flashing.
/// Be sure to thoroughly test your error handler to ensure you application remains safe
/// to use.
#[derive(Resource)]
pub struct RenderErrorHandler(
    pub for<'a> fn(&'a RenderError, &'a mut World, &'a mut World) -> RenderErrorPolicy,
);

impl RenderErrorHandler {
    fn handle(&self, error: &RenderError, main_world: &mut World, render_world: &mut World) {
        match self.0(error, main_world, render_world) {
            RenderErrorPolicy::Ignore => {
                // Pretend that didn't happen.
                render_world.insert_resource(RenderState::Ready);
            }
            RenderErrorPolicy::StopRendering => {
                // do nothing
            }
            RenderErrorPolicy::Recover(render_creation) => {
                assert!(insert_future_resources(&render_creation, main_world));
                render_world.insert_resource(RenderState::Reinitializing);
            }
        }
    }
}

impl Default for RenderErrorHandler {
    fn default() -> Self {
        // Quit the application for any RenderError. This is overzealous at the moment,
        // but requires more extensive use of the non-fatal error handling pattern in
        // upstream wgpu. RenderErrors are issued when wgpu is used incorrectly.
        // Ignoring a wgpu OutOfMemory or Validation error without addressing the
        // root cause (via hiding or deleting entities or changing rendering settings) will
        // likely hit the same error repeatedly, resulting in hazardous strobing effects.
        // The parameters to this function are (error, main_world, render_world).
        Self(|error, main_world, _| {
            // Oxide: not before the player knows why.
            if LOSS.load(Ordering::Acquire) == BEING_TOLD {
                return RenderErrorPolicy::StopRendering;
            }
            // Oxide: here the game closes for this error, and not before.
            if LOSS.load(Ordering::Acquire) == NONE
                && error.ty != ErrorType::DeviceLost
                && let Some(on_error) = ON_RENDER_ERROR.get()
                && !CLOSING.swap(true, Ordering::AcqRel)
            {
                (on_error.closes)(error);
            }
            bevy_log::error!("Quitting the application due to {:?} RenderError", error.ty);
            main_world.write_message(AppExit::error());
            RenderErrorPolicy::StopRendering
        })
    }
}

wgpu_wrapper! {
    #[derive(Debug)]
    pub struct WgpuErrorSource(ErrorSource);
}

/// An error encountered during rendering. These are errors reported by wgpu validation layers,
/// and typically indicate problems in the way it is being used.
#[derive(Debug)]
pub struct RenderError {
    pub ty: ErrorType,
    pub description: String,
    pub source: Option<WgpuErrorSource>,
}

/// The current state of the renderer.
#[derive(Resource, Debug)]
pub(crate) enum RenderState {
    /// Just started, [`crate::RenderStartup`] will run in this state.
    Initializing,
    /// Everything is okay and we are rendering stuff every frame.
    Ready,
    /// An error was encountered, and we may decide how to handle it.
    Errored(RenderError),
    /// We are recreating the render context after an error to recover.
    Reinitializing,
}

wgpu_wrapper!(struct WgpuError(wgpu::Error));

/// Oxide: what the program does when it loses its graphics card. Bevy only closes the game, from
/// a place that a system in wait for the card never lets it reach: the game stays there, still.
pub struct OnDeviceLost {
    /// Tells the player, and comes back when they have read it. On a thread of its own, at once:
    /// until then the game does not close.
    pub tell: fn(description: &str),
    /// Ends the program, if five seconds later it has not closed by itself.
    pub end: fn(),
}

/// Oxide: without it everything is as in Bevy. A game that recovers from the loss with a
/// [`RenderErrorHandler`] of its own must leave it empty.
pub static ON_DEVICE_LOST: OnceLock<OnDeviceLost> = OnceLock::new();

/// Oxide: what the program does with an error that is not the loss of its graphics card: something
/// wgpu does not accept, or no memory left. Bevy closes the game with a line in the log.
pub struct OnRenderError {
    /// An error was found. At once and on the thread it comes from, which is known only here. The
    /// game may well go on: it is for its [`RenderErrorHandler`] to say.
    pub found: fn(description: &str),
    /// The game closes because of it: tells the player, and comes back when they have read it.
    pub closes: fn(&RenderError),
}

/// Oxide: without it everything is as in Bevy. `closes` is called by the handler that Bevy gives:
/// a game with a [`RenderErrorHandler`] of its own says what it wants.
pub static ON_RENDER_ERROR: OnceLock<OnRenderError> = OnceLock::new();

/// Oxide: `closes` was called. The handler is asked at every frame, until the game is closed.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Oxide: how long the game has to close by itself.
const TO_CLOSE: Duration = Duration::from_secs(5);

/// Oxide: one of those below.
static LOSS: AtomicU8 = AtomicU8::new(NONE);
const NONE: u8 = 0;
const BEING_TOLD: u8 = 1;
const TOLD: u8 = 2;

std::thread_local! {
    /// Oxide: this is the thread that tells the player.
    static TELLS: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Oxide: whether the graphics card was lost, and [`ON_DEVICE_LOST`] took care of it. What fails
/// from then on fails because of that. It comes back when the player has been told: who would
/// close the program must ask.
pub fn device_was_lost() -> bool {
    while LOSS.load(Ordering::Acquire) == BEING_TOLD && !TELLS.get() {
        std::thread::sleep(Duration::from_millis(20));
    }
    LOSS.load(Ordering::Acquire) != NONE
}

/// Oxide: wgpu says that the device is gone, for whatever reason.
fn tell_and_end(reason: wgpu::DeviceLostReason, description: &str) {
    // Destroyed: the program let go of it, as when it closes.
    if reason != wgpu::DeviceLostReason::Unknown {
        return;
    }
    let Some(on_lost) = ON_DEVICE_LOST.get() else {
        return;
    };
    if LOSS
        .compare_exchange(NONE, BEING_TOLD, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let description = description.to_string();
    let thread = std::thread::Builder::new()
        .name("Graphics card lost".into())
        .spawn(move || {
            TELLS.set(true);
            // Whatever happens there, the program ends.
            let _ = std::panic::catch_unwind(|| (on_lost.tell)(&description));
            LOSS.store(TOLD, Ordering::Release);
            std::thread::sleep(TO_CLOSE);
            bevy_log::error!("The game did not close by itself after its graphics card was lost");
            (on_lost.end)();
        });
    if thread.is_err() {
        LOSS.store(TOLD, Ordering::Release);
    }
}

/// Resource to allow polling wgpu error handlers.
#[derive(Resource)]
pub(crate) struct DeviceErrorHandler {
    device_lost: Arc<Mutex<Option<(wgpu::DeviceLostReason, String)>>>,
    uncaptured: Arc<Mutex<Option<WgpuError>>>,
}

impl DeviceErrorHandler {
    /// Creates and registers error handlers on the given device and stores them to later be polled.
    pub(crate) fn new(device: &RenderDevice) -> Self {
        let device_lost = Arc::new(Mutex::new(None));
        let uncaptured = Arc::new(Mutex::new(None));
        {
            // scoped clone to move into closures
            let device_lost = device_lost.clone();
            let uncaptured = uncaptured.clone();
            let device = device.wgpu_device();
            // we log errors as soon as they are captured so they stay chronological in logs
            // and only keep the first error, as it often causes other errors downstream
            device.set_device_lost_callback(move |reason, str| {
                bevy_log::error!("Caught DeviceLost error: {reason:?} {str}");
                tell_and_end(reason, &str);
                assert!(device_lost.lock().unwrap().replace((reason, str)).is_none());
            });
            device.on_uncaptured_error(Arc::new(move |e| {
                bevy_log::error!("Caught rendering error: {e}");
                if let Some(on_error) = ON_RENDER_ERROR.get() {
                    (on_error.found)(&e.to_string());
                }
                uncaptured.lock().unwrap().get_or_insert(WgpuError::new(e));
            }));
        }
        Self {
            device_lost,
            uncaptured,
        }
    }

    /// Checks to see if any errors have been caught, and returns an appropriate `RenderState`
    pub(crate) fn poll(&self) -> Option<RenderError> {
        // Device lost is more important so we let it take precedence; every error gets logged anyways.
        if let Some((_, description)) = self.device_lost.lock().unwrap().take() {
            return Some(RenderError {
                ty: ErrorType::DeviceLost,
                description,
                source: None,
            });
        }
        if let Some(error) = self.uncaptured.lock().unwrap().take() {
            let (ty, description, source) = match error.into_inner() {
                wgpu::Error::OutOfMemory { source } => {
                    (ErrorType::OutOfMemory, "".to_string(), source)
                }
                wgpu::Error::Validation {
                    source,
                    description,
                } => (ErrorType::Validation, description, source),
                wgpu::Error::Internal {
                    source,
                    description,
                } => (ErrorType::Internal, description, source),
            };
            return Some(RenderError {
                ty,
                description,
                source: Some(WgpuErrorSource::new(source)),
            });
        }
        None
    }
}

/// Updates the state machine that handles the renderer and device lifecycle.
/// Polls the [`DeviceErrorHandler`] and fires the [`RenderErrorHandler`] if needed.
///
/// Runs [`crate::RenderStartup`] after every time a [`RenderDevice`] is acquired.
///
/// We need both the main and render world to properly handle errors, so we wedge ourselves into [extract](bevy_app::SubApp::set_extract).
pub(crate) fn update_state(main_world: &mut World, render_world: &mut World) {
    if let Some(error) = render_world.resource::<DeviceErrorHandler>().poll() {
        render_world.insert_resource(RenderState::Errored(error));
    };

    // Remove the render state so we can provide both worlds to the `RenderErrorHandler`.
    let state = render_world.remove_resource::<RenderState>().unwrap();

    match &state {
        RenderState::Initializing => {
            render_world.run_schedule(RenderStartup);
            render_world.insert_resource(RenderState::Ready);
        }
        RenderState::Ready => {
            // all is well
        }
        RenderState::Errored(error) => {
            main_world.resource_scope(|main_world, error_handler: Mut<RenderErrorHandler>| {
                error_handler.handle(error, main_world, render_world);
            });
        }
        RenderState::Reinitializing => {
            if let Some(render_resources) = main_world
                .get_resource::<FutureRenderResources>()
                .unwrap()
                .clone()
                .lock()
                .unwrap()
                .take()
            {
                let synchronous_pipeline_compilation = render_world
                    .resource::<PipelineCache>()
                    .synchronous_pipeline_compilation;
                render_resources.unpack_into(
                    main_world,
                    render_world,
                    synchronous_pipeline_compilation,
                );
                render_world.insert_resource(RenderState::Initializing);
            }
        }
    }

    // Put the state back if we didn't set a new one
    if render_world.get_resource::<RenderState>().is_none() {
        render_world.insert_resource(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Instant;

    type Ends = (Sender<&'static str>, Mutex<Receiver<&'static str>>);

    fn events() -> &'static Ends {
        static EVENTS: OnceLock<Ends> = OnceLock::new();
        EVENTS.get_or_init(|| {
            let (sender, receiver) = channel();
            (sender, Mutex::new(receiver))
        })
    }

    static READ: Mutex<()> = Mutex::new(());

    /// What is lost stays lost: all in one test, because the state is of the program.
    #[test]
    fn a_game_that_loses_its_card_says_it_and_ends() {
        let next = || events().1.lock().unwrap().recv_timeout(Duration::from_secs(60));
        let (mut main, mut render) = (World::new(), World::new());
        main.init_resource::<bevy_ecs::message::Messages<AppExit>>();
        let handler = RenderErrorHandler::default();
        let lost = RenderError {
            ty: ErrorType::DeviceLost,
            description: "gone".into(),
            source: None,
        };
        let closing = |main: &World| main.resource::<bevy_ecs::message::Messages<AppExit>>().len();

        // An error that is not a loss: it is told once, by the handler that closes the game.
        let refused = |description: &str| RenderError {
            ty: ErrorType::Validation,
            description: description.into(),
            source: None,
        };
        handler.handle(&refused("before anybody listens"), &mut main, &mut render);
        assert!(ON_RENDER_ERROR
            .set(OnRenderError {
                found: |description| {
                    let here = std::thread::current().name().unwrap_or_default().to_string();
                    assert!(here.contains("a_game_that_loses_its_card"), "on the thread it comes from");
                    events().0.send(if description.contains("usage") { "found" } else { "?" }).unwrap();
                },
                closes: |error| events().0.send(if error.description == "refused" { "closes" } else { "?" }).unwrap(),
            })
            .is_ok());
        let (device, _queue) = crate::test_utils::create_dummy_device();
        let errors = DeviceErrorHandler::new(&device);
        assert!(errors.poll().is_none());
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::empty(),
            mapped_at_creation: false,
        });
        assert_eq!(next(), Ok("found"));
        assert_eq!(errors.poll().unwrap().ty, ErrorType::Validation);
        handler.handle(&refused("refused"), &mut main, &mut render);
        handler.handle(&refused("refused"), &mut main, &mut render);
        assert_eq!(next(), Ok("closes"));
        assert_eq!(closing(&main), 3);
        main.resource_mut::<bevy_ecs::message::Messages<AppExit>>().clear();

        // Nobody asked for it: as in Bevy.
        tell_and_end(wgpu::DeviceLostReason::Unknown, "gone");
        assert!(!device_was_lost());
        assert!(ON_DEVICE_LOST
            .set(OnDeviceLost {
                tell: |description| {
                    assert!(device_was_lost(), "who tells does not wait for itself");
                    events().0.send(if description == "gone" { "told" } else { "?" }).unwrap();
                    drop(READ.lock());
                },
                end: || events().0.send("ended").unwrap(),
            })
            .is_ok());
        // An ordinary close.
        tell_and_end(wgpu::DeviceLostReason::Destroyed, "");
        assert!(!device_was_lost());

        let reading = READ.lock().unwrap();
        tell_and_end(wgpu::DeviceLostReason::Unknown, "gone");
        tell_and_end(wgpu::DeviceLostReason::Unknown, "again");
        assert_eq!(next(), Ok("told"));
        // The player is reading: the game does not close under their eyes.
        handler.handle(&lost, &mut main, &mut render);
        assert_eq!(closing(&main), 0);
        let read = Instant::now();
        drop(reading);
        assert!(device_was_lost());
        handler.handle(&lost, &mut main, &mut render);
        assert_eq!(closing(&main), 1);
        // This one did not.
        assert_eq!(next(), Ok("ended"));
        assert!(read.elapsed() >= TO_CLOSE);
    }
}
