//! The Weather Preset editor (`.oxweather`, `docs/weather.md`): a double click in the
//! Content Browser opens it. One slider per weather value and the icon of the preset;
//! every change is written to the file at once (the game hot-reloads it), and while
//! the document is open the viewport previews the preset (*Preview Weather*).

use std::collections::HashMap;

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::ui;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_weather_core::{WeatherField, WeatherIcon, WeatherPreset};

pub const PANEL_NAME: &str = "oxide.weather_preset_editor";

/// The values edited here, with the end of their slider.
const FIELDS: [(WeatherField, f32, &str); 8] = [
    (WeatherField::CloudCoverage, 1.0, "Fraction of the sky covered by clouds"),
    (WeatherField::Fog, 1.0, "Extra fog: 1 is a thick fog"),
    (WeatherField::Rain, 1.0, "0.25 drizzle, 0.6 steady rain, 1 downpour"),
    (WeatherField::Snow, 1.0, "0.25 flurries, 1 heavy snowfall"),
    (WeatherField::Dust, 1.0, "Sand and dust in the air"),
    (WeatherField::Thunder, 1.0, "How often lightning strikes"),
    (WeatherField::Wind, 30.0, "Wind speed on the ground, m/s. Its direction is the Sky's"),
    (WeatherField::Gusts, 1.0, "How much the wind swings around its speed"),
];

pub struct WeatherPresetPanel {
    focus: FocusHandle,
    path: String,
    preset: Result<WeatherPreset, String>,
    sliders: HashMap<WeatherField, Entity<SliderState>>,
    _subscriptions: Vec<Subscription>,
}

impl WeatherPresetPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir());
        let preset = crate::control_weather::read_preset(content.as_deref(), &path).map_err(|error| format!("{error:#}"));
        let mut panel = Self { focus: cx.focus_handle(), path: path.clone(), preset, sliders: HashMap::new(), _subscriptions: Vec::new() };
        if let Ok(preset) = panel.preset.clone() {
            let values = preset.values(0.0);
            for (field, max, _) in FIELDS {
                let state = cx.new(|_| SliderState::new().min(0.0).max(max).step(max / 100.0).default_value(values.get(field).clamp(0.0, max)));
                let subscription = cx.subscribe(&state, move |this: &mut Self, _, event: &SliderEvent, cx| {
                    let (value, release) = match event {
                        SliderEvent::Change(value) => (value.start(), false),
                        SliderEvent::Release(value) => (value.start(), true),
                    };
                    this.set(field, value, release, cx);
                });
                panel.sliders.insert(field, state);
                panel._subscriptions.push(subscription);
            }
            // The viewport shows the preset while the document is open.
            crate::panels::viewport::send_weather_preview(Some(path.clone()), cx);
            cx.on_release(|_, cx| crate::panels::viewport::send_weather_preview(None, cx)).detach();
        }
        panel
    }

    fn set(&mut self, field: WeatherField, value: f32, save: bool, cx: &mut Context<Self>) {
        let Ok(preset) = self.preset.as_mut() else { return };
        let mut values = preset.values(0.0);
        values.set(field, value);
        preset.set_values(&values);
        if save {
            self.save(cx);
        }
        cx.notify();
    }

    fn set_icon(&mut self, icon: WeatherIcon, cx: &mut Context<Self>) {
        if let Ok(preset) = self.preset.as_mut() {
            preset.icon = icon;
            self.save(cx);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut App) {
        let (Ok(preset), Some(content)) = (&self.preset, ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir())) else { return };
        if let Err(error) = std::fs::write(content.join(&self.path), preset.to_ron() + "\n") {
            crate::toasts::Toast::error(trf("Cannot save {path}", &[("path", &self.path)])).text(error.to_string()).show(cx);
        }
    }
}

impl EventEmitter<PanelEvent> for WeatherPresetPanel {}

impl Focusable for WeatherPresetPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl gpui_component::dock::Panel for WeatherPresetPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("Weather Preset"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("Weather Preset")
    }
}

impl BasePanel for WeatherPresetPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for WeatherPresetPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).text_color(rgb(ui::TEXT)).p_3().flex().flex_col().gap_2();
        let preset = match &self.preset {
            Ok(preset) => preset.clone(),
            Err(error) => {
                return base
                    .child(div().text_sm().text_color(rgb(ui::ERROR)).child(trf("Cannot open {path}", &[("path", &self.path)])))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(error.clone()));
            }
        };
        let values = preset.values(0.0);
        // The icon: one of the thirteen of the engine.
        let mut icons = div().flex().flex_wrap().gap_1();
        for icon in WeatherIcon::ALL {
            let selected = preset.icon == icon;
            icons = icons.child(
                div()
                    .id(SharedString::from(format!("weather-icon-{}", icon.id())))
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |this| this.bg(rgb(ui::ACCENT)))
                    .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
                    .child(crate::icons::icon(&format!("weather-{}", icon.id()), oxide_protocol::icon_colors::SKY, 20.))
                    .tooltip(ui::tooltip(tr(icon.label())))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_icon(icon, cx))),
            );
        }
        let mut rows = div().flex().flex_col().gap_2();
        for (field, max, tip) in FIELDS {
            let Some(slider) = self.sliders.get(&field) else { continue };
            let value = values.get(field);
            let shown = if field == WeatherField::Wind { format!("{value:.1} m/s") } else { format!("{value:.2}") };
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("weather-row-{}", field.name())))
                    .flex()
                    .items_center()
                    .gap_2()
                    .tooltip(ui::tooltip(tr(tip)))
                    .child(div().w(px(120.)).text_sm().child(tr(field.label())))
                    .child(div().flex_1().child(Slider::new(slider)))
                    .child(div().w(px(70.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(shown)),
            );
            let _ = max;
        }
        base.child(div().flex().items_center().gap_2().child(crate::icons::icon(&format!("weather-{}", preset.icon.id()), oxide_protocol::icon_colors::SKY, 28.)).child(div().text_lg().child(preset.name.clone())))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("The viewport shows this weather while the preset is open. Changes are saved at once.")))
            .child(div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Icon")))
            .child(icons)
            .child(rows)
    }
}
