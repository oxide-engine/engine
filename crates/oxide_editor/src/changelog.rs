//! What changed in each release, told with pictures: a window that opens by
//! itself the first time a new version starts, and any time from Help ›
//! Changelog or from About.
//!
//! The texts are written for who uses the editor, not taken from the release
//! notes: `assets/changelog/changelog.toml`, the newest release first. The
//! pictures (WebP, PNG, JPEG, GIF) and the clips (MP4) live next to it, and
//! everything is embedded in the editor.

mod clip;

use crate::i18n::tr;
use crate::settings::{self, Settings};
use crate::ui;
use anyhow::{Context as _, Result};
use clip::Clip;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Global, Image, ImageFormat, IntoElement, ObjectFit, Render, SharedString, Window, WindowHandle,
    div, img, prelude::*, px, rgb, rgba,
};
use gpui_component::Root;
use gpui_component::scroll::ScrollableElement as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

include!(concat!(env!("OUT_DIR"), "/changelog_media.rs"));

const DOCS: &str = "https://oxideengine.org/";
/// How a highlight is laid out.
#[derive(Clone, Copy, PartialEq)]
enum Card {
    /// The first of the latest release: across the page, not boxed.
    Lead,
    /// Half the page, the picture above the text.
    Half,
    /// Alone in its row: the picture beside the text.
    Wide,
}

/// The corners of the pictures.
const ROUNDING: f32 = 6.;
/// Text does not get wider than this, whatever the window.
const MAX_WIDTH: f32 = 960.;
const PADDING: f32 = 32.;
const GAP: f32 = 20.;
const BRAND: u32 = 0xdb4316;
const PAGE_BG: u32 = 0x1a1a1a;
const CARD_BG: u32 = 0x242424;
const TITLE: u32 = 0xf0f0f0;

// ---- the releases -----------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Changelog {
    release: Vec<Release>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    /// `2026-12-24`.
    date: String,
    title: String,
    /// One sentence under the title.
    summary: String,
    #[serde(default)]
    highlight: Vec<Highlight>,
    /// The rest, a line each.
    #[serde(default)]
    also: Vec<String>,
    #[serde(default)]
    fixed: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Highlight {
    title: String,
    text: String,
    /// A file of `assets/changelog`.
    #[serde(default)]
    media: Option<String>,
    /// A page of the documentation (`rendering/terrain`).
    #[serde(default)]
    docs: Option<String>,
}

fn releases() -> &'static [Release] {
    static RELEASES: OnceLock<Vec<Release>> = OnceLock::new();
    RELEASES.get_or_init(|| match toml::from_str::<Changelog>(include_str!("../assets/changelog/changelog.toml")) {
        Ok(changelog) => changelog.release,
        Err(error) => {
            eprintln!("the changelog is not readable: {error}");
            Vec::new()
        }
    })
}

fn media_bytes(name: &str) -> Option<&'static [u8]> {
    MEDIA.iter().find(|(known, _)| *known == name).map(|(_, bytes)| *bytes)
}

/// The picture a clip starts from: the same name, `.webp`.
fn poster(name: &str) -> String {
    format!("{}.webp", name.trim_end_matches(".mp4"))
}

fn image_format(name: &str) -> Option<ImageFormat> {
    match name.rsplit('.').next()? {
        "webp" => Some(ImageFormat::Webp),
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        _ => None,
    }
}

/// `2026-12-24` → `24 December 2026`.
fn long_date(date: &str) -> String {
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let month = match month {
        "01" => tr("January"),
        "02" => tr("February"),
        "03" => tr("March"),
        "04" => tr("April"),
        "05" => tr("May"),
        "06" => tr("June"),
        "07" => tr("July"),
        "08" => tr("August"),
        "09" => tr("September"),
        "10" => tr("October"),
        "11" => tr("November"),
        "12" => tr("December"),
        _ => return date.to_owned(),
    };
    format!("{} {month} {year}", day.trim_start_matches('0'))
}

// ---- the first start of a version ---------------------------------------------

/// How many releases there are to tell about: what `Settings::changelog_seen`
/// becomes once the window was shown.
pub fn count() -> usize {
    releases().len()
}

/// The releases not told about yet, given how many had been. Who comes from an
/// editor without this window (`None`) is told about the latest.
fn unseen(seen: Option<usize>) -> usize {
    seen.map_or(1, |seen| count().saturating_sub(seen)).min(count())
}

/// Opens the window if this version has something new to tell. Only in a
/// released editor: one built from the sources shares the preferences with it.
pub fn open_if_new(cx: &mut App) -> bool {
    crate::help::build_number().is_some() && unseen(Settings::global(cx).changelog_seen) > 0 && open(cx).is_ok()
}

// ---- the window ---------------------------------------------------------------

struct OpenChangelog(WindowHandle<Root>);
impl Global for OpenChangelog {}

/// Help › Changelog.
pub fn open_or_log(cx: &mut App) {
    if let Err(error) = open(cx) {
        eprintln!("{error:#}");
    }
}

pub fn open(cx: &mut App) -> Result<()> {
    if let Some(handle) = cx.try_global::<OpenChangelog>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return Ok(());
    }
    let fresh = unseen(Settings::global(cx).changelog_seen);
    let handle = cx
        .open_window(crate::help::window_options(tr("Changelog"), 980., 820., cx), |window, cx| {
            let view = cx.new(|cx| {
                // The README of the project waited for this window.
                cx.on_release(|view: &mut ChangelogView, cx| {
                    for image in view.images.values() {
                        image.clone().remove_asset(cx);
                    }
                    crate::readme::editor_shown(cx);
                })
                .detach();
                // The latest are open, and those not seen yet.
                ChangelogView { fresh, expanded: (0..fresh.max(2)).collect(), images: HashMap::new(), clips: HashMap::new(), enlarged: None }
            });
            let clips = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = clips.update(cx, |view, cx| view.release_clips(window, cx));
                true
            });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .context("cannot open the changelog")?;
    cx.set_global(OpenChangelog(handle));
    settings::update(cx, |settings| settings.changelog_seen = Some(count()));
    Ok(())
}

pub fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenChangelog>().map(|open| open.0) {
        cx.remove_global::<OpenChangelog>();
        // Deferred: the click may come from the window itself.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// The window, if it is open (for screenshots).
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenChangelog>()?.0;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

/// `changelog` and `changelog.open`; they need no project.
pub fn control(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    use oxide_protocol::editor_control::methods;
    match method {
        methods::CHANGELOG => {
            let unseen = unseen(Settings::global(cx).changelog_seen);
            Some(Ok(json!({ "releases": releases(), "unseen": unseen, "open": hwnd(cx).is_some() })))
        }
        methods::CHANGELOG_OPEN => Some(match params.get("open").and_then(Value::as_bool) {
            Some(false) => {
                close(cx);
                Ok(Value::Null)
            }
            _ => open(cx).map(|()| Value::Null),
        }),
        _ => None,
    }
}

struct ChangelogView {
    /// How many releases, from the top, were not seen before.
    fresh: usize,
    expanded: BTreeSet<usize>,
    images: HashMap<&'static str, Arc<Image>>,
    clips: HashMap<&'static str, Entity<Clip>>,
    /// The picture shown over the whole window.
    enlarged: Option<&'static str>,
}

impl ChangelogView {
    fn image(&mut self, name: &str) -> Option<Arc<Image>> {
        let (name, bytes) = MEDIA.iter().find(|(known, _)| *known == name)?;
        let format = image_format(name)?;
        Some(self.images.entry(name).or_insert_with(|| Arc::new(Image::from_bytes(format, bytes.to_vec()))).clone())
    }

    /// `ratio`: width over height of the place it fills (GPUI would keep that of the file).
    fn picture(&mut self, name: &'static str, ratio: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !name.ends_with(".mp4") {
            return Some(img(self.image(name)?).size_full().aspect_ratio(ratio).object_fit(ObjectFit::Cover).rounded(px(ROUNDING)).into_any_element());
        }
        if !self.clips.contains_key(name) {
            let (bytes, poster) = (media_bytes(name)?, self.image(&poster(name))?);
            self.clips.insert(name, cx.new(|_| Clip::new(bytes, poster)));
        }
        let clip = self.clips.get(name)?.clone();
        clip.update(cx, |clip, _| clip.ratio = ratio);
        Some(clip.into_any_element())
    }

    fn release_clips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for clip in self.clips.values() {
            clip.update(cx, |clip, _| clip.release(window));
        }
    }

    /// A picture in the page: a click enlarges it.
    fn media(&mut self, name: &'static str, width: f32, height: f32, cx: &mut Context<Self>) -> AnyElement {
        let frame = div().id(name).w(px(width)).h(px(height)).flex_shrink_0().rounded(px(ROUNDING)).bg(rgb(0x101010));
        // Enlarged, it is drawn there: a clip has one place at a time.
        if self.enlarged == Some(name) {
            return frame.into_any_element();
        }
        frame
            .cursor_pointer()
            .children(self.picture(name, width / height, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.enlarged = Some(name);
                cx.notify();
            }))
            .into_any_element()
    }

    fn highlight(&mut self, highlight: &'static Highlight, width: f32, card: Card, cx: &mut Context<Self>) -> AnyElement {
        let large = card == Card::Lead;
        let (media_width, media_height) = match card {
            // A little lower, so the text under it is in view when the window opens.
            Card::Lead => (width, width / 2.),
            Card::Half => (width, width * 9. / 16.),
            Card::Wide => (((width - GAP) / 2.).floor(), (width - GAP) / 2. * 9. / 16.),
        };
        let media = highlight.media.as_deref().map(|name| self.media(name, media_width, media_height, cx));
        let text = div()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_1()
            .when(!large, |this| this.px_4().pt_3().pb_4())
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TITLE))
                    .map(|this| if large { this.text_lg() } else { this.text_base() })
                    .child(highlight.title.as_str()),
            )
            .child(div().text_sm().line_height(px(21.)).text_color(rgb(ui::LABEL)).child(highlight.text.as_str()))
            .children(highlight.docs.as_deref().map(|page| {
                let url = format!("{DOCS}{page}");
                div()
                    .id(SharedString::from(format!("docs-{page}-{}", highlight.title)))
                    .pt_1()
                    .text_sm()
                    .text_color(rgb(ui::ACCENT))
                    .cursor_pointer()
                    .hover(|this| this.underline())
                    .child(tr("Read more"))
                    .on_click(move |_, _, cx| cx.open_url(&url))
            }));
        div()
            .w(px(width))
            .flex()
            .when(card != Card::Wide, |this| this.flex_col())
            .map(|this| if large { this.gap_3() } else { this.rounded(px(ROUNDING)).bg(rgb(CARD_BG)) })
            .children(media)
            .child(text)
            .into_any_element()
    }

    /// What a release brings. The first highlight takes the whole width when
    /// `large`; the others go two by two.
    fn contents(&mut self, release: &'static Release, width: f32, large: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(24.));
        let (first, rest) = release.highlight.split_at(usize::from(large).min(release.highlight.len()));
        for highlight in first {
            body = body.child(self.highlight(highlight, width, Card::Lead, cx));
        }
        let half = ((width - GAP) / 2.).floor();
        for pair in rest.chunks(2) {
            body = body.child(match pair {
                [alone] => self.highlight(alone, width, Card::Wide, cx),
                _ => {
                    let cards: Vec<_> = pair.iter().map(|highlight| self.highlight(highlight, half, Card::Half, cx)).collect();
                    div().flex().gap(px(GAP)).children(cards).into_any_element()
                }
            });
        }
        body.children(lines(tr("Also new"), &release.also)).children(lines(tr("Fixed"), &release.fixed)).into_any_element()
    }

    /// A release at the top of the page, with everything in view.
    fn latest(&mut self, index: usize, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let release = &releases()[index];
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .when(index < self.fresh, |this| this.child(new_badge()))
                            .child(div().text_color(rgb(ui::TEXT_DIM)).child(long_date(&release.date))),
                    )
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(rgb(TITLE)).child(release.title.as_str()))
                    .child(div().text_base().text_color(rgb(ui::LABEL)).child(release.summary.as_str())),
            )
            .child(self.contents(release, width, true, cx))
            .into_any_element()
    }

    /// A release of the history: a row that opens.
    fn earlier(&mut self, index: usize, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let release = &releases()[index];
        let open = self.expanded.contains(&index);
        let row = div()
            .id(("changelog-release", index))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py(px(10.))
            .rounded(px(ROUNDING))
            .cursor_pointer()
            .hover(|this| this.bg(rgb(CARD_BG)))
            .child(div().w(px(12.)).flex_shrink_0().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if open { "▾" } else { "▸" }))
            .child(div().w(px(130.)).flex_shrink_0().text_sm().text_color(rgb(ui::TEXT_DIM)).child(long_date(&release.date)))
            .child(div().flex_shrink_0().text_sm().font_weight(FontWeight::MEDIUM).text_color(rgb(TITLE)).child(release.title.as_str()))
            .when(index < self.fresh, |this| this.child(new_badge()))
            .child(div().flex_1().min_w(px(0.)).truncate().text_sm().text_color(rgb(ui::TEXT_DIM)).when(!open, |this| this.child(release.summary.as_str())))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&index) {
                    this.expanded.insert(index);
                }
                cx.notify();
            }));
        let contents = open.then(|| {
            let summary = div().text_sm().text_color(rgb(ui::LABEL)).child(release.summary.as_str());
            div().flex().flex_col().gap(px(20.)).pt_2().pb(px(28.)).child(summary).child(self.contents(release, width, false, cx))
        });
        div().flex().flex_col().child(row).children(contents).into_any_element()
    }
}

fn new_badge() -> impl IntoElement {
    div().px(px(6.)).py(px(1.)).rounded(px(3.)).bg(rgb(BRAND)).text_xs().font_weight(FontWeight::BOLD).text_color(rgb(0xffffff)).child(tr("NEW"))
}

/// A titled list, a dot before each line.
fn lines(title: SharedString, lines: &'static [String]) -> Option<impl IntoElement> {
    (!lines.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(div().pb_1().text_sm().font_weight(FontWeight::MEDIUM).text_color(rgb(TITLE)).child(title))
            .children(lines.iter().map(|line| {
                div()
                    .flex()
                    .gap_3()
                    .child(div().mt(px(8.)).size(px(4.)).flex_shrink_0().rounded_full().bg(rgb(BRAND)))
                    .child(div().flex_1().min_w(px(0.)).text_sm().line_height(px(20.)).text_color(rgb(ui::LABEL)).child(line.as_str()))
            }))
    })
}

impl Render for ChangelogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(settings::Settings::global(cx).rem_size()));
        let viewport = window.viewport_size();
        let (window_width, window_height) = (f32::from(viewport.width), f32::from(viewport.height));
        let width = (window_width - 2. * PADDING).clamp(240., MAX_WIDTH);
        let mut page = div().w(px(width)).flex().flex_col().gap(px(36.));
        if !releases().is_empty() {
            page = page.child(self.latest(0, width, cx));
        }
        if releases().len() > 1 {
            let earlier: Vec<_> = (1..releases().len()).map(|index| self.earlier(index, width, cx)).collect();
            page = page.child(div().w_full().h(px(1.)).bg(rgb(0x333333))).child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().pb_3().text_lg().font_weight(FontWeight::MEDIUM).text_color(rgb(TITLE)).child(tr("Previous versions")))
                    .children(earlier),
            );
        }
        // The picture over the page, as large as the window allows.
        let enlarged = self.enlarged.and_then(|name| {
            let width = (window_width - 48.).min((window_height - 48.) * 16. / 9.);
            let picture = self.picture(name, 16. / 9., cx)?;
            Some(
                div()
                    .id("changelog-enlarged")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0x000000d8))
                    .cursor_pointer()
                    .child(div().w(px(width)).h(px(width * 9. / 16.)).child(picture))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.enlarged = None;
                        cx.notify();
                    })),
            )
        });
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PAGE_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(settings::ui_font(cx))
            .child(crate::help::header("changelog", tr("Changelog"), "changelog-drag", window))
            .child(
                div()
                    .id("changelog-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(div().w_full().flex().justify_center().pt(px(28.)).pb(px(40.)).child(page)),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .bg(rgb(ui::HEADER_BG))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(crate::help::version_label())
                    .child(div().flex_1().child(tr("Help › Changelog opens this page at any time.")))
                    .child(ui::tool_button("changelog-close", tr("Close"), false, |_, window, cx| {
                        // As with the button of the title bar.
                        if let Some(Some(root)) = window.root::<Root>()
                            && let Ok(view) = root.read(cx).view().clone().downcast::<ChangelogView>()
                        {
                            view.update(cx, |view, cx| view.release_clips(window, cx));
                        }
                        window.remove_window();
                    }).px_3().py_1()),
            )
            .children(enlarged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_changelog_is_complete() {
        let changelog: Changelog = toml::from_str(include_str!("../assets/changelog/changelog.toml")).unwrap();
        let releases = changelog.release;
        assert!(!releases.is_empty());
        assert!(releases.windows(2).all(|pair| pair[0].date > pair[1].date), "the newest first, one a day");
        let mut used = BTreeSet::new();
        for release in &releases {
            assert_ne!(long_date(&release.date), release.date, "{}", release.date);
            assert!(!release.highlight.is_empty() || !release.also.is_empty() || !release.fixed.is_empty(), "{}", release.date);
            // Short enough to be read.
            assert!(release.summary.len() <= 160, "{}: the summary is long", release.date);
            for line in release.also.iter().chain(&release.fixed) {
                assert!(line.len() <= 180, "{}: {line}", release.date);
            }
            for highlight in &release.highlight {
                assert!(highlight.text.len() <= 320, "{}: {}", release.date, highlight.title);
                let Some(media) = &highlight.media else { continue };
                used.insert(media.clone());
                if media.ends_with(".mp4") {
                    used.insert(poster(media));
                }
            }
        }
        let embedded: BTreeSet<String> = MEDIA.iter().map(|(name, _)| (*name).to_owned()).collect();
        assert_eq!(used, embedded, "the files of assets/changelog are those the releases name (and the .webp each clip starts from)");
        let size: usize = MEDIA.iter().map(|(_, bytes)| bytes.len()).sum();
        assert!(size < 24 * 1024 * 1024, "{size} bytes of media in the editor");
        assert!(MEDIA.iter().all(|(name, _)| name.ends_with(".mp4") || image_format(name).is_some()));
    }

    #[test]
    fn a_version_is_told_once() {
        assert_eq!(unseen(None), 1);
        assert_eq!(unseen(Some(count())), 0);
        assert_eq!(unseen(Some(count() - 1)), 1);
        assert_eq!(unseen(Some(0)), count());
        // An older editor opened again.
        assert_eq!(unseen(Some(count() + 3)), 0);
    }
}
