//! The light controls in the viewport: next to the selected light, a small
//! bar with its intensity (dragged right or left, Shift fine) and its colour
//! (a click opens the colour picker), so a light is tuned while looking at
//! it, without going to Details. Every change is one undo step, like in Details.

use crate::i18n::tr;
use crate::number_box;
use crate::reflect;
use crate::session::Session;
use crate::ui;
use crate::undo::Edit;
use gpui::{AnyElement, App, CursorStyle, DispatchPhase, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div, point, prelude::*, px, rgb};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

/// The lights that have the controls: component, intensity field, unit, icon.
const LIGHTS: [(&str, &str, &str, &str); 3] = [
    ("PointLight", ".intensity", "lm", "light-point"),
    ("SpotLight", ".intensity", "lm", "light-spot"),
    ("DirectionalLight", ".illuminance", "lx", "light-directional"),
];

/// Pixels of drag that double the intensity.
const DOUBLING_PIXELS: f32 = 60.;
/// Away from the light's icon, so the icon stays clickable.
const OFFSET: (f32, f32) = (22., 14.);

/// The selected light, as Details last read it.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedLight {
    pub entity: u64,
    /// Full type name of the light component.
    pub component: String,
    pub intensity_path: &'static str,
    pub unit: &'static str,
    pub icon: &'static str,
    pub intensity: f64,
    /// The whole component, for undo and to write the colour in its own space.
    pub raw: Value,
    /// Linear RGBA.
    pub color: Option<[f32; 4]>,
}

/// The light among the components of an entity, if it is one.
pub fn light_of(entity: u64, components: &[(String, Value)]) -> Option<SelectedLight> {
    LIGHTS.iter().find_map(|(name, path, unit, icon)| {
        let (component, raw) = components.iter().find(|(component, _)| short(component) == *name)?;
        let intensity = raw.get(path.trim_start_matches('.'))?.as_f64()?;
        let color = raw.get("color").and_then(reflect::color_linear);
        Some(SelectedLight { entity, component: component.clone(), intensity_path: path, unit, icon, intensity, raw: raw.clone(), color })
    })
}

fn short(type_path: &str) -> &str {
    type_path.rsplit("::").next().unwrap_or(type_path)
}

/// The intensity after `dx` pixels of drag from `start`: it doubles every
/// [`DOUBLING_PIXELS`] (Shift: ten times slower), from zero it starts at 1.
pub fn dragged_intensity(start: f64, dx: f32, fine: bool) -> f64 {
    let travel = f64::from(dx / DOUBLING_PIXELS) * if fine { 0.1 } else { 1. };
    let value = if start <= 1e-3 { if dx > 0. { 2f64.powf(travel) - 1. } else { 0. } } else { start * 2f64.powf(travel) };
    // Three significant digits are enough while dragging.
    let magnitude = 10f64.powf(value.abs().max(1e-3).log10().floor() - 2.);
    ((value / magnitude).round() * magnitude).max(0.)
}

/// A drag of the intensity.
struct Scrub {
    light: SelectedLight,
    start_x: Pixels,
    current: f64,
    moved: bool,
    last_sent: Option<std::time::Instant>,
}

/// The state of the controls, kept by the viewport panel.
#[derive(Clone, Default)]
pub struct LightControls(Rc<RefCell<Option<Scrub>>>);

impl LightControls {
    /// The bar for the selected light, placed next to it, or nothing.
    pub fn render(&self, cx: &App) -> Option<AnyElement> {
        let session = Session::global(cx);
        let state = session.read(cx);
        if state.playing || state.selection.len() != 1 || state.shows(crate::session::ShowItem::GameView) {
            return None;
        }
        let [x, y] = state.selected_on_screen?;
        let details = state.details.as_ref().filter(|details| Some(details.entity) == state.selected)?;
        let light = light_of(details.entity, &details.components.values)?;
        let scrubbing = self.0.borrow().as_ref().filter(|scrub| scrub.moved && scrub.light.entity == light.entity).map(|scrub| scrub.current);
        let intensity = scrubbing.unwrap_or(light.intensity);
        let swatch = light.color.map(crate::material::fields::swatch_color);
        let icon_color = light.color.map_or(0xf0c95a, |rgba| {
            let srgb = rgba.map(crate::material::fields::linear_to_srgb);
            ((srgb[0] * 255.) as u32) << 16 | ((srgb[1] * 255.) as u32) << 8 | (srgb[2] * 255.) as u32
        });

        let press = {
            let controls = self.clone();
            let light = light.clone();
            move |event: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                *controls.0.borrow_mut() = Some(Scrub { light: light.clone(), start_x: event.position.x, current: light.intensity, moved: false, last_sent: None });
            }
        };
        let number = div()
            .id("light-intensity")
            .flex()
            .items_center()
            .gap(px(3.))
            .h(px(number_box::FIELD_HEIGHT))
            .px(px(6.))
            .rounded(px(number_box::FIELD_RADIUS))
            .bg(rgb(ui::INPUT_BG))
            .border_1()
            .border_color(rgb(if scrubbing.is_some() { ui::ACCENT } else { number_box::BORDER }))
            .cursor(CursorStyle::ResizeLeftRight)
            .child(div().text_color(rgb(0xe6e6e6)).child(number_box::format_with(intensity, if intensity >= 100. { 0 } else { 2 })))
            .child(div().text_color(rgb(ui::TEXT_DIM)).child(light.unit))
            .on_mouse_down(MouseButton::Left, press)
            .tooltip(ui::tooltip(tr("Intensity: drag right or left (Shift for small steps)")));
        let color = swatch.map(|swatch| {
            let (entity, component) = (light.entity, light.component.clone());
            div()
                .id("light-color")
                .size(px(number_box::FIELD_HEIGHT))
                .flex_none()
                .rounded(px(number_box::FIELD_RADIUS))
                .border_1()
                .border_color(rgb(0x555555))
                .hover(|this| this.border_color(rgb(0xffffff)))
                .cursor_pointer()
                .bg(swatch)
                .tooltip(ui::tooltip(tr("Light color")))
                .on_click(move |event, _, cx| {
                    let at = event.position() + point(px(0.), px(number_box::FIELD_HEIGHT + 6.));
                    let target = Some((entity, component.clone(), ".color".to_owned()));
                    if let Err(err) = crate::panels::DetailsPanel::control_picker(target, at, false, cx) {
                        Session::global(cx).update(cx, |session, cx| {
                            session.log.editor(crate::log::Level::Warn, format!("{err:#}"));
                            cx.notify();
                        });
                    }
                })
        });
        let bar = div()
            .id("light-controls")
            .occlude()
            .absolute()
            .left(px(x + OFFSET.0))
            .top(px(y + OFFSET.1))
            .flex()
            .items_center()
            .gap(px(5.))
            .p(px(4.))
            .rounded(px(5.))
            .bg(ui::with_alpha(ui::HEADER_BG, 0.92))
            .border_1()
            .border_color(rgb(ui::BORDER))
            .text_xs()
            .child(crate::icons::icon(light.icon, icon_color, 14.))
            .child(number)
            .children(color)
            .child(self.listeners());
        Some(bar.into_any_element())
    }

    /// While dragging, the mouse is followed across the whole window.
    fn listeners(&self) -> AnyElement {
        let (moved, released) = (self.clone(), self.clone());
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = moved.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        moved.drag(event, cx);
                    }
                });
                let released = released.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        released.release(cx);
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    fn drag(&self, event: &MouseMoveEvent, cx: &mut App) {
        let mut scrub = self.0.borrow_mut();
        let Some(scrub) = scrub.as_mut() else { return };
        let dx = f32::from(event.position.x - scrub.start_x);
        if !scrub.moved && dx.abs() < number_box::SCRUB_THRESHOLD {
            return;
        }
        scrub.moved = true;
        let value = dragged_intensity(scrub.light.intensity, dx, event.modifiers.shift);
        if value == scrub.current {
            return;
        }
        scrub.current = value;
        let due = scrub.last_sent.is_none_or(|sent| sent.elapsed() >= std::time::Duration::from_millis(30));
        if due {
            scrub.last_sent = Some(std::time::Instant::now());
            let light = &scrub.light;
            let (entity, component, path) = (light.entity, light.component.clone(), light.intensity_path.to_owned());
            Session::global(cx).update(cx, |session, cx| session.preview_field(entity, component, path, json!(value), cx));
        }
        cx.refresh_windows();
    }

    fn release(&self, cx: &mut App) {
        let Some(scrub) = self.0.borrow_mut().take() else { return };
        if !scrub.moved || scrub.current == scrub.light.intensity {
            return;
        }
        let light = scrub.light;
        let edit = Edit {
            label: format!("{} › {}", short(&light.component), tr("Intensity")),
            entity: light.entity,
            component: light.component.clone(),
            path: light.intensity_path.to_owned(),
            before: json!(light.intensity),
            after: json!(scrub.current),
        };
        Session::global(cx).update(cx, |session, cx| session.edit_field(edit, cx));
        cx.refresh_windows();
    }
}

/// `viewport.light`: the light controls of the selected light, and its
/// intensity changed like a drag of them (`intensity`), for the control API.
pub fn control(params: &Value, cx: &mut App) -> anyhow::Result<Value> {
    let session = Session::global(cx);
    let state = session.read(cx);
    let light = state
        .details
        .as_ref()
        .filter(|details| Some(details.entity) == state.selected)
        .and_then(|details| light_of(details.entity, &details.components.values))
        .ok_or_else(|| anyhow::anyhow!("select one light first (point, spot or directional)"))?;
    let shown = LightControls::default().render(cx).is_some();
    let on_screen = state.selected_on_screen;
    if let Some(intensity) = params.get("intensity") {
        let intensity = intensity.as_f64().filter(|value| value.is_finite() && *value >= 0.).ok_or_else(|| anyhow::anyhow!("`intensity` must be a number, 0 or more"))?;
        let edit = Edit {
            label: format!("{} › {}", short(&light.component), tr("Intensity")),
            entity: light.entity,
            component: light.component.clone(),
            path: light.intensity_path.to_owned(),
            before: json!(light.intensity),
            after: json!(intensity),
        };
        session.update(cx, |session, cx| session.edit_field(edit, cx));
    }
    Ok(json!({
        "entity": light.entity,
        "component": light.component,
        "intensity": params.get("intensity").and_then(Value::as_f64).unwrap_or(light.intensity),
        "unit": light.unit,
        "color": light.color,
        "shown": shown,
        "at": on_screen,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_intensity_doubles_with_the_drag() {
        assert_eq!(dragged_intensity(1000., 0., false), 1000.);
        assert_eq!(dragged_intensity(1000., DOUBLING_PIXELS, false), 2000.);
        assert_eq!(dragged_intensity(1000., -DOUBLING_PIXELS, false), 500.);
        // Shift: ten times slower.
        assert!((dragged_intensity(1000., DOUBLING_PIXELS, true) - 1070.).abs() < 1.);
        // From zero it grows, and never goes below zero.
        assert!(dragged_intensity(0., 120., false) > 0.);
        assert_eq!(dragged_intensity(0., -120., false), 0.);
    }

    #[test]
    fn lights_are_found_among_the_components() {
        let components = vec![
            ("bevy_transform::components::transform::Transform".to_owned(), json!({})),
            ("bevy_light::point_light::PointLight".to_owned(), json!({ "intensity": 800000.0, "color": { "LinearRgba": { "red": 1.0, "green": 0.5, "blue": 0.25, "alpha": 1.0 } } })),
        ];
        let light = light_of(7, &components).unwrap();
        assert_eq!((light.entity, light.intensity_path, light.unit, light.intensity), (7, ".intensity", "lm", 800000.));
        assert!(light.color.is_some());
        let sun = vec![("bevy_light::directional_light::DirectionalLight".to_owned(), json!({ "illuminance": 10000.0 }))];
        assert_eq!(light_of(1, &sun).unwrap().unit, "lx");
        assert!(light_of(1, &[("Transform".to_owned(), json!({}))]).is_none());
    }
}
