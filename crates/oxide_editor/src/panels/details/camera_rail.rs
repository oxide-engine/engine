//! The Camera Rail in Details: the run with its moment to drag, Play, and Look
//! Through to see the shot in the viewport (`docs/camera-rail.md`).
//!
//! What is played here is a preview: the `distance` of the level stays the one
//! it was. The state comes from the game (`oxide.camera_rail.state`), read
//! back to back while it runs.

use super::DetailsPanel;
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, canvas, div, prelude::*, px, relative, rgb};
use oxide_protocol::gameplay::{CameraRailAction, CameraRailParams, CameraRailState, CameraRailStates, methods};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How often the state is read while nothing moves.
const SLOW: Duration = Duration::from_millis(500);
/// How often, at most, a dragged moment is sent to the game.
const SEEK_EVERY: Duration = Duration::from_millis(16);

#[derive(Default)]
pub struct RailPreview {
    entity: Option<u64>,
    state: Option<CameraRailState>,
    in_flight: bool,
    last: Option<Instant>,
    bar: Rc<Cell<Bounds<Pixels>>>,
    /// The moment being dragged.
    dragged: Option<f32>,
    sent: Option<Instant>,
}

/// Asks something of the rail of `entity`.
pub fn ask(entity: u64, action: CameraRailAction, seconds: Option<f32>, cx: &mut gpui::App) {
    let request = CameraRailParams { action, entity: Some(entity), name: None, seconds };
    Session::global(cx).update(cx, |session, cx| {
        session.run_brp("Camera Rail", cx, move |client| client.call(methods::CAMERA_RAIL_CONTROL, Some(serde_json::to_value(request)?)).map(|_| ()), |_, (), _| {});
    });
}

fn clock(seconds: f32) -> String {
    let minutes = (seconds / 60.).floor();
    if minutes >= 1. { format!("{minutes:.0}:{:04.1}", seconds - minutes * 60.) } else { format!("{seconds:.1} s") }
}

impl DetailsPanel {
    fn poll_rail(&mut self, entity: u64, cx: &mut Context<Self>) {
        let rail = &mut self.rail;
        if rail.entity != Some(entity) {
            *rail = RailPreview { entity: Some(entity), in_flight: rail.in_flight, ..Default::default() };
        }
        let every = if rail.state.as_ref().is_some_and(|state| state.playing) { Duration::ZERO } else { SLOW };
        if rail.in_flight || rail.last.is_some_and(|last| last.elapsed() < every) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        rail.in_flight = true;
        rail.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(methods::CAMERA_RAIL_STATE, None) }).await;
            this.update(cx, |this, cx| {
                this.rail.in_flight = false;
                let states = result.ok().and_then(|value| serde_json::from_value::<CameraRailStates>(value).ok()).unwrap_or_default();
                if let Some(wanted) = this.rail.entity {
                    this.rail.state = states.rails.into_iter().find(|state| state.entity == wanted);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        if !every.is_zero() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(every).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

    fn drag_rail(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let rail = &mut self.rail;
        let (Some(entity), Some(seconds)) = (rail.entity, rail.state.as_ref().map(|state| state.seconds)) else { return };
        let bar = rail.bar.get();
        let part = (f32::from(x - bar.origin.x) / f32::from(bar.size.width).max(1.)).clamp(0., 1.);
        let moment = part * seconds;
        rail.dragged = Some(moment);
        if rail.sent.is_none_or(|sent| sent.elapsed() >= SEEK_EVERY) {
            rail.sent = Some(Instant::now());
            ask(entity, CameraRailAction::Seek, Some(moment), cx);
        }
        cx.notify();
    }

    fn drop_rail(&mut self, cx: &mut Context<Self>) {
        let Some(moment) = self.rail.dragged.take() else { return };
        if let (Some(entity), Some(state)) = (self.rail.entity, self.rail.state.as_mut()) {
            state.time = moment;
            self.rail.last = None;
            ask(entity, CameraRailAction::Seek, Some(moment), cx);
        }
        cx.notify();
    }

    /// The strip above the fields of a `CameraRail`.
    pub(super) fn rail_transport(&mut self, entity: u64, cx: &mut Context<Self>) -> AnyElement {
        self.poll_rail(entity, cx);
        let looking = Session::global(cx).read(cx).look_through == Some(entity);
        let in_play = Session::global(cx).read(cx).playing;
        let shell = div().flex().flex_col().gap(px(5.)).px_2().py(px(6.)).border_b_1().border_color(rgb(ui::ROW_LINE));
        let Some(state) = self.rail.state.clone() else { return shell.child(div().h(px(22.))).into_any_element() };
        let Some(length) = state.length else {
            let text = tr("No rail to follow: put this camera under an entity with a Spline, or write the name of one in Spline.");
            return shell.child(div().text_xs().text_color(rgb(ui::WARN)).child(text)).into_any_element();
        };
        let moment = self.rail.dragged.unwrap_or(state.time);
        // Back and forth, the moment goes on: the bar shows where on the rail.
        let part = if state.seconds > 0. {
            let turn = moment % (state.seconds * 2.);
            if moment <= state.seconds { moment / state.seconds } else if self.rail.dragged.is_none() && length > 0. { state.distance / length } else { turn / state.seconds }
        } else {
            0.
        }
        .clamp(0., 1.);
        let playing = state.playing;
        let play = ui::icon_button("rail-play", if playing { "pause" } else { "play" }, None, playing, move |_, _, cx| {
            ask(entity, if playing { CameraRailAction::Pause } else { CameraRailAction::Play }, None, cx)
        })
        .tooltip(ui::tooltip(if playing { tr("Pause") } else { tr("Play the run of the camera here, without starting the game") }));
        let stop = ui::icon_button("rail-stop", "stop", None, false, move |_, _, cx| ask(entity, CameraRailAction::Stop, None, cx))
            .tooltip(ui::tooltip(tr("Stop: the camera goes back to its Distance")));
        let look_tip = crate::actions::tip(&tr("See in the viewport what this camera sees; again to go back"), "viewport.look_through", cx);
        let look = ui::icon_button("rail-look", "look-through", Some(tr("Look Through")), looking, move |_, _, cx| {
            Session::global(cx).update(cx, |session, cx| session.set_look_through(if looking { None } else { Some(entity) }, cx))
        })
        .tooltip(ui::tooltip(look_tip));
        let track = self.rail.bar.clone();
        let bar = div()
            .id("rail-bar")
            .relative()
            .flex_1()
            .h(px(16.))
            .cursor_pointer()
            .child(canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .child(div().absolute().top(px(6.)).left_0().right_0().h(px(4.)).rounded_full().bg(rgb(0x3c3c3c)))
            .child(div().absolute().top(px(6.)).left_0().w(relative(part)).h(px(4.)).rounded_full().bg(rgb(ui::ACCENT)))
            .child(div().absolute().top(px(2.)).left(relative(part)).ml(px(-6.)).size(px(12.)).rounded_full().bg(rgb(0xe8e8e8)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag_rail(event.position.x, cx);
                }),
            )
            .tooltip(ui::tooltip(tr("Drag to see any moment of the run")));
        let panel = cx.entity().downgrade();
        let listeners = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = panel.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| {
                            if this.rail.dragged.is_some() {
                                this.drag_rail(event.position.x, cx);
                            }
                        });
                    }
                });
                let released = panel.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.drop_rail(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let distance = trf("{distance} of {length} m", &[("distance", &format!("{:.1}", state.distance)), ("length", &format!("{length:.1}"))]);
        shell
            .child(div().flex().items_center().gap_1().child(play).child(stop).child(div().w(px(6.))).child(bar).child(div().w(px(6.))).when(!in_play, |row| row.child(look)))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(format!("{} / {}", clock(moment), clock(state.seconds)))
                    .child(distance),
            )
            .child(listeners)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn moments_read_as_a_clock() {
        assert_eq!(super::clock(7.25), "7.2 s");
        assert_eq!(super::clock(75.5), "1:15.5");
    }
}
