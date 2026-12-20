//! The Sky's weather in Details (`docs/weather.md`): the preset as a grid of icons
//! with names, the engine's first and then the project's; a click picks it (with
//! undo). The values, their pins and the surface state follow as the Sky's fields.

use super::DetailsPanel;
use crate::i18n::tr;
use crate::project::ProjectState;
use crate::reflect::Field;
use crate::ui;
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px, rgb};
use serde_json::json;

/// What a click on a preset does.
pub(super) type Pick = Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)>;

impl DetailsPanel {
    pub(super) fn weather_presets(&mut self, entity: u64, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let current = field.raw.as_str().unwrap_or_default().to_string();
        let grid = self.preset_grid("sky", &current, cx, |path, cx| {
            Box::new(super::writes(entity, oxide_protocol::weather::SKY, field, json!(path), cx))
        });
        div()
            .flex()
            .flex_col()
            .child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Weather")))
            .child(grid)
            .into_any_element()
    }

    /// The presets as icons with names, the engine's first and then the project's.
    /// `pick` gives what a click on the preset of a path does.
    pub(super) fn preset_grid(
        &mut self,
        id: &str,
        current: &str,
        cx: &mut Context<Self>,
        pick: impl Fn(&str, &mut Context<Self>) -> Pick,
    ) -> gpui::Div {
        let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir());
        let rows = crate::control_weather::list_presets(content.as_deref());
        let mut grid = div().flex().flex_wrap().gap_1().px_2().py_1();
        for row in rows {
            let selected = row.path == current;
            let on_click = pick(&row.path, cx);
            let name: SharedString = if row.engine { tr(row.icon.label()) } else { row.name.clone().into() };
            let tip: SharedString = if row.engine { name.clone() } else { format!("{} ({})", row.name, row.path).into() };
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("{id}-weather-{}", row.path)))
                    .w(px(64.))
                    .h(px(54.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if selected { ui::ACCENT } else { ui::BORDER }))
                    .when(selected, |this| this.bg(rgb(0x2a3a4d)))
                    .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
                    .cursor_pointer()
                    .child(crate::icons::icon(&format!("weather-{}", row.icon.id()), oxide_protocol::icon_colors::SKY, 22.))
                    .child(div().w_full().text_center().text_size(px(10.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name))
                    .tooltip(ui::tooltip(tip))
                    .on_click(on_click),
            );
        }
        grid
    }
}
