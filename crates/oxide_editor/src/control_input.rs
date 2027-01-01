//! The mouse and the keyboard of the editor's own windows from the control API
//! (`editor.mouse`, `editor.key`): to try a panel as a person would. The events go
//! to the window directly: the pointer and the keyboard of the computer are not touched.

use crate::control::Step;
use crate::win32;
use anyhow::{Context as _, Result, bail};
use gpui::{
    AnyWindowHandle, App, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Window, point, px,
};
use serde_json::{Value, json};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

/// Between an event and the next: the window is drawn again in the meantime, as
/// with a hand.
const STEP: Duration = Duration::from_millis(40);
/// Moves that make a drag.
const DRAG_MOVES: usize = 6;
const ONLY_THE_USER: &str = "the window asks something that only the user can answer";

/// The window that is asked for, and where its client area begins in the pixels of
/// `editor.screenshot`.
fn window(params: &Value, cx: &mut App) -> Result<(AnyWindowHandle, (f32, f32))> {
    let hwnd = match params.get("window").and_then(Value::as_str) {
        Some(name @ ("addons" | "addon_dialog")) => {
            let own = crate::addons::window::handle(name, cx).context("the window is not open: addon.open")?;
            own.update(cx, |_, window, _| win32::hwnd_of(window)).ok().flatten().context("the window is closed")?
        }
        _ => crate::control::target_hwnd(params.get("window"), cx)?,
    };
    let handle = cx.windows().into_iter().find(|handle| handle.update(cx, |_, window, _| win32::hwnd_of(window)).ok().flatten() == Some(hwnd));
    if handle.is_some_and(|handle| is_for_the_user(handle, cx)) {
        bail!(ONLY_THE_USER);
    }
    let (x, y) = win32::client_origin(hwnd).context("the window has no place on screen")?;
    let (left, top) = win32::window_origin(hwnd).context("the window has no place on screen")?;
    Ok((handle.context("the window is closed")?, ((x - left) as f32, (y - top) as f32)))
}

/// Installing a program, accepting a licence and removing are answers of a person.
fn is_for_the_user(window: AnyWindowHandle, cx: &App) -> bool {
    let addons = crate::addons::window::handle("addons", cx);
    addons.is_some_and(|addons| addons.window_id() == window.window_id()) && crate::addons::window::asks_the_user(cx)
}

/// Sends the events one after the other; the answer comes when they are over.
fn send<E: 'static>(window: AnyWindowHandle, events: Vec<E>, mut dispatch: impl FnMut(E, &mut Window, &mut App) + 'static, cx: &mut App) -> Step {
    let (over, wait) = sync_channel(1);
    cx.spawn(async move |cx| {
        let mut sent = 0;
        for event in events {
            let done = window.update(cx, |_, own, cx| {
                // Before each one: a question may have come up since the last, and a click that
                // began before it would answer.
                let refused = is_for_the_user(window, cx);
                if !refused {
                    dispatch(event, own, cx);
                }
                !refused
            });
            match done {
                Ok(true) => sent += 1,
                Ok(false) => {
                    let _ = over.send(Err(sent));
                    return;
                }
                // It closed: that is what a click may do.
                Err(_) => break,
            }
            cx.background_executor().timer(STEP).await;
        }
        let _ = over.send(Ok(sent));
    })
    .detach();
    Step::Offload {
        work: Box::new(move || match wait.recv() {
            Ok(Ok(sent)) => {
                // The window is drawn again.
                std::thread::sleep(STEP * 2);
                Ok(json!({ "events": sent }))
            }
            Ok(Err(sent)) => bail!("stopped after {sent} events: {ONLY_THE_USER}"),
            Err(_) => bail!("the editor is closing"),
        }),
        after: None,
    }
}

fn place(value: &Value) -> Result<(f32, f32)> {
    serde_json::from_value(value.clone()).context("a place is [x, y], in the pixels of editor.screenshot")
}

/// The events of a request, in window pixels before the scale.
fn mouse_events(params: &Value) -> Result<Vec<(&'static str, (f32, f32))>> {
    let at = place(params.get("at").context("at: [x, y] required")?)?;
    let clicks = params.get("clicks").and_then(Value::as_u64).unwrap_or(1).clamp(1, 3);
    let press = params.get("press").and_then(Value::as_str).unwrap_or("tap");
    let mut events = vec![("move", at)];
    if params.get("scroll").is_some() {
        events.push(("scroll", at));
    } else if let Some(to) = params.get("to") {
        let to = place(to)?;
        events.push(("down", at));
        for i in 1..=DRAG_MOVES {
            let k = i as f32 / DRAG_MOVES as f32;
            events.push(("drag", (at.0 + (to.0 - at.0) * k, at.1 + (to.1 - at.1) * k)));
        }
        events.push(("up", to));
    } else {
        match press {
            "tap" => (0..clicks).for_each(|_| events.extend([("down", at), ("up", at)])),
            "down" => events.push(("down", at)),
            "up" => events.push(("up", at)),
            "none" => {}
            other => bail!("press: tap, down, up or none, not {other:?}"),
        }
    }
    Ok(events)
}

fn modifiers(params: &Value) -> Modifiers {
    let held = |name: &str| params.get("held").and_then(Value::as_array).is_some_and(|held| held.iter().any(|key| key.as_str() == Some(name)));
    Modifiers { control: held("ctrl"), shift: held("shift"), alt: held("alt"), ..Default::default() }
}

/// `editor.mouse`.
pub fn mouse(params: &Value, cx: &mut App) -> Result<Step> {
    let button = match params.get("button").and_then(Value::as_str).unwrap_or("Left") {
        "Left" => MouseButton::Left,
        "Right" => MouseButton::Right,
        "Middle" => MouseButton::Middle,
        other => bail!("button: Left, Right or Middle, not {other:?}"),
    };
    let events = mouse_events(params)?;
    let scroll = params.get("scroll").map(place).transpose()?.unwrap_or_default();
    let modifiers = modifiers(params);
    let (handle, border) = window(params, cx)?;
    let mut clicks = 0;
    let dispatch = move |(what, (x, y)): (&'static str, (f32, f32)), window: &mut Window, cx: &mut App| {
        if what == "down" {
            clicks += 1;
        }
        let scale = window.scale_factor();
        let position: Point<Pixels> = point(px((x - border.0) / scale), px((y - border.1) / scale));
        crate::workspace::pointer::told(position);
        let event = match what {
            "down" => PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: clicks, first_mouse: false }),
            "up" => PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: clicks }),
            "scroll" => PlatformInput::Scroll(ScrollEvent { position, delta: ScrollDelta::Lines(point(scroll.0, scroll.1)), modifiers, ..Default::default() }),
            _ => PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: (what == "drag").then_some(button), modifiers }),
        };
        window.dispatch_event(event, cx);
    };
    Ok(send(handle, events, dispatch, cx))
}

/// `editor.key`.
pub fn key(params: &Value, cx: &mut App) -> Result<Step> {
    let mut keys = Vec::new();
    if let Some(key) = params.get("key").and_then(Value::as_str) {
        let key = Keystroke::parse_with_os(key, gpui::OperatingSystem::Windows).map_err(|err| anyhow::anyhow!("{err}"))?;
        keys.push(key);
    }
    for letter in params.get("text").and_then(Value::as_str).unwrap_or_default().chars() {
        let name = if letter == ' ' { "space".to_owned() } else { letter.to_lowercase().to_string() };
        keys.push(Keystroke { modifiers: Modifiers { shift: letter.is_uppercase(), ..Default::default() }, key: name, key_char: Some(letter.to_string()), ..Default::default() });
    }
    if keys.is_empty() {
        bail!("key (\"ctrl-z\", \"delete\", \"f\") or text required");
    }
    let (handle, _) = window(params, cx)?;
    let dispatch = |keystroke: Keystroke, window: &mut Window, cx: &mut App| {
        // What is typed in a field goes through its input, the rest is a key.
        if keystroke.key_char.is_some() {
            window.dispatch_keystroke(keystroke, cx);
        } else {
            window.dispatch_event(PlatformInput::KeyDown(KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false }), cx);
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        }
    };
    Ok(send(handle, keys, dispatch, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_becomes_events() {
        let names = |params: Value| mouse_events(&params).unwrap().into_iter().map(|(what, _)| what).collect::<Vec<_>>();
        assert_eq!(names(json!({ "at": [10, 20] })), ["move", "down", "up"]);
        assert_eq!(names(json!({ "at": [10, 20], "clicks": 2 })), ["move", "down", "up", "down", "up"]);
        let drag = mouse_events(&json!({ "at": [0, 0], "to": [60, 30] })).unwrap();
        assert_eq!(drag.first().unwrap().1, (0.0, 0.0));
        assert_eq!(*drag.last().unwrap(), ("up", (60.0, 30.0)));
        assert!(drag.iter().filter(|(what, _)| *what == "drag").count() >= 3);
        assert!(mouse_events(&json!({})).is_err() && mouse_events(&json!({ "at": [1, 1], "press": "smash" })).is_err());
    }
}
