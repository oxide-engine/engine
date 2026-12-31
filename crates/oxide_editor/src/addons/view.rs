//! Small pictures shared by the panels of the add-ons, their notices and their window.

use crate::i18n::trf;
use crate::ui;
use gpui::{IntoElement, ParentElement as _, Styled as _, div, px, relative, rgb};

/// "about 4 s left", "about 3 min left".
pub fn time_left(seconds: f32) -> String {
    let time = if seconds < 90. { format!("{seconds:.0} s") } else { format!("{:.0} min", seconds / 60.) };
    trf("about {time} left", &[("time", &time)])
}

/// How far something is; `None`: it is not known, and the bar is only a light band.
pub fn bar(fraction: Option<f32>) -> impl IntoElement {
    let filled = fraction.unwrap_or(1.).clamp(0., 1.);
    div()
        .h(px(4.))
        .w_full()
        .rounded(px(2.))
        .bg(rgb(0x3a3a3a))
        .overflow_hidden()
        .child(div().h_full().w(relative(filled)).bg(ui::with_alpha(ui::ACCENT, if fraction.is_some() { 1. } else { 0.35 })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_time_left_is_short() {
        crate::i18n::set_language("en");
        assert_eq!(super::time_left(4.2), "about 4 s left");
        assert_eq!(super::time_left(200.), "about 3 min left");
    }
}
