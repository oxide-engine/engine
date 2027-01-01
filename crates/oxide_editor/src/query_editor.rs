//! The window of an AI query (`.oxquery`, `docs/ai.md`): on the left what makes the
//! candidates and what judges them, on the right the answer, from above and as a list with
//! the reason of each one. While it is open the viewport shows the same candidates in the
//! level; every change is written to the file at once.

use std::rc::Rc;
use std::time::Duration;

use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::session::Session;
use crate::ui;
use crate::{actions, icons};
use gpui::{
    AnyElement, App, Bounds, Context, EventEmitter, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, Pixels, Render, ScrollHandle, SharedString, Window, canvas, div,
    fill, point, prelude::*, px, rgb, size,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use oxide_protocol::ai::{AiQuery, Around, Curve, Generator, Keep, Measure, Pick, QueryPreview, QueryResult, QueryTest, Score, methods};
use oxide_protocol::icon_colors::AI;

pub const PANEL_NAME: &str = "oxide.ai_query_editor";

/// How often the answer is read again: the level can change under the query.
const REFRESH: Duration = Duration::from_millis(250);
/// The candidates listed; the others are counted.
const LISTED: usize = 200;
const MAP_HEIGHT: f32 = 260.;

/// What a field changes in the query.
type Change = Rc<dyn Fn(&mut AiQuery, &FieldEdit)>;
/// What a choice of a menu does.
type Choose = Rc<dyn Fn(&mut AiQuery)>;
/// Where an [`Around`] is in the query.
type AroundOf = Rc<dyn Fn(&mut AiQuery) -> Option<&mut Around>>;

/// Says to the compiler that what is found lives as long as the query.
fn around_of(find: impl Fn(&mut AiQuery) -> Option<&mut Around> + 'static) -> AroundOf {
    Rc::new(find)
}

struct Choice {
    label: SharedString,
    tip: SharedString,
    chosen: bool,
    choose: Choose,
}

pub struct QueryPanel {
    focus: FocusHandle,
    path: String,
    query: Result<AiQuery, String>,
    fields: Fields<Change>,
    /// The query when the drag of a number began.
    before: Option<AiQuery>,
    undo: Vec<AiQuery>,
    redo: Vec<AiQuery>,
    /// Why the last change was not taken.
    refused: Option<String>,
    result: Option<QueryResult>,
    /// A candidate of the result, looked at in the viewport too.
    chosen: Option<u32>,
    settings_scroll: ScrollHandle,
    list_scroll: ScrollHandle,
}

impl QueryPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        let query = crate::control_ai::read_query(&path, cx).map_err(|error| format!("{error:#}"));
        cx.on_release(|_, cx| {
            // The candidates leave the viewport with the window.
            if let Some(client) = Session::global(cx).read(cx).client() {
                cx.background_executor().spawn(async move { client.call(methods::QUERY_PREVIEW, Some(serde_json::json!({ "query": null }))).ok() }).detach();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(ask) = this.update(cx, |this: &mut Self, cx| this.question(cx)) else { return };
                if let Some((client, ask)) = ask {
                    let answer = cx.background_executor().spawn(async move { client.call(methods::QUERY_PREVIEW, Some(serde_json::to_value(ask)?)) }).await;
                    let result = answer.ok().and_then(|answer| serde_json::from_value::<Option<QueryResult>>(answer).ok()).flatten();
                    let told = this.update(cx, |this, cx| {
                        if this.result != result {
                            this.result = result;
                            cx.notify();
                        }
                    });
                    if told.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(REFRESH).await;
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            path,
            query,
            fields: Fields::default(),
            before: None,
            undo: Vec::new(),
            redo: Vec::new(),
            refused: None,
            result: None,
            chosen: None,
            settings_scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
        }
    }

    fn question(&self, cx: &App) -> Option<(std::sync::Arc<crate::brp::BrpClient>, QueryPreview)> {
        let query = self.query.as_ref().ok()?;
        let client = Session::global(cx).read(cx).client()?;
        Some((client, QueryPreview { query: Some(query.to_ron()), path: self.path.clone(), chosen: self.chosen }))
    }

    /// Changes the query. During a drag it is not written yet.
    fn change(&mut self, live: bool, cx: &mut Context<Self>, change: impl FnOnce(&mut AiQuery)) {
        let Ok(query) = &mut self.query else { return };
        let old = query.clone();
        change(query);
        // What the game would refuse is not kept: too many points, a size below zero.
        if let Err(error) = query.check() {
            *query = old;
            self.refused = Some(error);
            cx.notify();
            return;
        }
        self.refused = None;
        if !live {
            let before = self.before.take().unwrap_or(old);
            if before != *query {
                self.undo.push(before);
                self.redo.clear();
                self.save(cx);
            }
        }
        cx.notify();
    }

    /// Steps back, or forward again.
    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let Ok(query) = &mut self.query else { return };
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(other) = from.pop() {
            to.push(std::mem::replace(query, other));
            self.save(cx);
            cx.notify();
        }
    }

    fn save(&self, cx: &mut App) {
        let Ok(query) = &self.query else { return };
        if let Err(error) = crate::control_ai::write_query(&self.path, query, cx) {
            crate::toasts::Toast::error(trf("Cannot save {path}", &[("path", &self.path)])).text(format!("{error:#}")).show(cx);
        }
    }

    fn menu(&self, id: impl Into<SharedString>, label: impl Into<SharedString>, choices: Vec<Choice>, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let choices = Rc::new(choices);
        Button::new(id.into())
            .label(SharedString::from(format!("{} ▾", label.into())))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for choice in choices.iter() {
                    let (this, choose) = (this.clone(), choice.choose.clone());
                    let (label, tip) = (choice.label.clone(), choice.tip.clone());
                    let id = SharedString::from(format!("query-choice-{label}"));
                    let shown = label.clone();
                    let item = if tip.is_empty() {
                        PopupMenuItem::new(label)
                    } else {
                        PopupMenuItem::element(move |_, _| div().id(id.clone()).child(shown.clone()).tooltip(ui::tooltip(tip.clone()))).accessibility_label(label)
                    };
                    menu = menu.item(item.checked(choice.chosen).on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.change(false, cx, |query| choose(query))).ok();
                    }));
                }
                menu
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn number(&mut self, key: String, label: &str, value: f32, options: NumberOptions, set: impl Fn(&mut AiQuery, f32) + 'static, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let change: Change = Rc::new(move |query, edit| {
            if let FieldEdit::Number(value) = edit {
                set(query, *value as f32);
            }
        });
        let field = fields::number_field(self, &key, f64::from(value), None, options, change, window, cx);
        row(tr_owned(label), field).into_any_element()
    }

    fn text(&mut self, key: String, value: &str, placeholder: &str, set: impl Fn(&mut AiQuery, String) + 'static, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let change: Change = Rc::new(move |query, edit| {
            if let FieldEdit::Text(text) = edit {
                set(query, text.clone());
            }
        });
        fields::text_field(self, &key, value, placeholder, change, window, cx)
    }

    fn check(&self, id: String, label: &str, on: bool, set: impl Fn(&mut AiQuery, bool) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let set = Rc::new(set);
        let toggle = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
            let set = set.clone();
            this.change(false, cx, move |query| set(query, !on));
        });
        row(tr_owned(label), ui::checkbox(SharedString::from(id), on).on_click(toggle)).into_any_element()
    }

    /// Who or what a generator or a test is about.
    fn around(&mut self, key: &str, label: &str, now: &Around, of: AroundOf, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kinds = Around::PLAIN.into_iter().chain([Around::With(String::new()), Around::Named(String::new())]);
        let choices = kinds
            .map(|kind| {
                let (of, to) = (of.clone(), kind.clone());
                Choice {
                    label: tr(kind.label()),
                    tip: tr(kind.description()),
                    chosen: std::mem::discriminant(&kind) == std::mem::discriminant(now),
                    choose: Rc::new(move |query| {
                        if let Some(around) = of(query)
                            && std::mem::discriminant(around) != std::mem::discriminant(&to)
                        {
                            *around = to.clone();
                        }
                    }),
                }
            })
            .collect();
        let menu = self.menu(format!("{key}-around"), tr(now.label()), choices, cx);
        let mut rows = vec![row(tr_owned(label), menu).into_any_element()];
        if let Around::With(name) | Around::Named(name) = now {
            let is_component = matches!(now, Around::With(_));
            let (title, placeholder) = if is_component { ("Component", "PlayerStart") } else { ("Name", "doors") };
            let set = move |query: &mut AiQuery, text: String| {
                if let Some(around) = of(query) {
                    *around = if is_component { Around::With(text) } else { Around::Named(text) };
                }
            };
            let field = self.text(format!("{key}-around-name"), name, placeholder, set, window, cx);
            rows.push(row(tr_owned(title), field).into_any_element());
        }
        rows
    }

    /// The title of a generator or a test, with what moves it and takes it away.
    fn card(&self, key: String, title: SharedString, tip: SharedString, enabled: Option<bool>, index: usize, count: usize, edits: CardEdits, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let button = |name: &str, icon: &str, tip: SharedString, change: Choose, cx: &mut Context<Self>| {
            icon_action(SharedString::from(format!("{key}-{name}")), icon, tip, cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                let change = change.clone();
                this.change(false, cx, move |query| change(query));
            }))
        };
        let mut header = div().flex().items_center().gap_1().px_2().h(px(28.)).bg(rgb(ui::HEADER_BG));
        if let Some(on) = enabled {
            let toggle = edits.toggle.clone();
            header = header.child(
                ui::checkbox(SharedString::from(format!("{key}-on")), on)
                    .tooltip(ui::tooltip(tr("Off, the test does not count")))
                    .on_click(cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                        let toggle = toggle.clone();
                        this.change(false, cx, move |query| toggle(query));
                    })),
            );
        }
        header = header.child(div().id(SharedString::from(format!("{key}-title"))).flex_1().min_w(px(40.)).overflow_hidden().whitespace_nowrap().text_sm().child(title).tooltip(ui::tooltip(tip)));
        if index > 0 {
            header = header.child(button("up", "move-up", tr("Move Up"), edits.up, cx));
        }
        if index + 1 < count {
            header = header.child(button("down", "move-down", tr("Move Down"), edits.down, cx));
        }
        header = header.child(button("remove", "trash", tr("Remove"), edits.remove, cx));
        div()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(ui::BORDER))
            .overflow_hidden()
            .child(header)
            .child(div().flex().flex_col().py_1().when(enabled == Some(false), |this| this.opacity(0.5)).children(rows))
            .into_any_element()
    }

    fn generator(&mut self, index: usize, count: usize, generator: &Generator, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("generator-{index}");
        let mut rows = Vec::new();
        if let Some(around) = generator.around() {
            let of: AroundOf = Rc::new(move |query| match query.generators.get_mut(index)? {
                Generator::Grid { around, .. } | Generator::Ring { around, .. } | Generator::Navmesh { around, .. } | Generator::Objects { around, .. } => Some(around),
                Generator::Custom(_) => None,
            });
            rows.extend(self.around(&key, "Around", around, of, window, cx));
        }
        /// Writes a value of the generator, if it is still of that kind.
        macro_rules! set {
            ($kind:ident, $field:ident, $value:ident => $to:expr) => {
                move |query: &mut AiQuery, $value| {
                    if let Some(Generator::$kind { $field, .. }) = query.generators.get_mut(index) {
                        *$field = $to;
                    }
                }
            };
        }
        let metres = NumberOptions { min: Some(0.), unit: Some("m"), no_bar: true, ..Default::default() };
        let whole = NumberOptions { min: Some(1.), max: Some(AiQuery::MOST_CANDIDATES as f64), integer: true, no_bar: true, ..Default::default() };
        match generator {
            Generator::Grid { half_size, spacing, on_navmesh, .. } => {
                rows.push(self.number(format!("{key}-size"), "Half Size", *half_size, metres, set!(Grid, half_size, x => x), window, cx));
                rows.push(self.number(format!("{key}-spacing"), "Spacing", *spacing, NumberOptions { min: Some(0.1), ..metres }, set!(Grid, spacing, x => x), window, cx));
                rows.push(self.check(format!("{key}-navmesh"), "Only Where One Can Walk", *on_navmesh, set!(Grid, on_navmesh, on => on), cx));
            }
            Generator::Ring { inner, outer, rings, points, on_navmesh, .. } => {
                rows.push(self.number(format!("{key}-inner"), "Inner Radius", *inner, metres, set!(Ring, inner, x => x), window, cx));
                rows.push(self.number(format!("{key}-outer"), "Outer Radius", *outer, metres, set!(Ring, outer, x => x), window, cx));
                rows.push(self.number(format!("{key}-rings"), "Circles", *rings as f32, whole, set!(Ring, rings, x => x as u32), window, cx));
                rows.push(self.number(format!("{key}-points"), "Points per Circle", *points as f32, whole, set!(Ring, points, x => x as u32), window, cx));
                rows.push(self.check(format!("{key}-navmesh"), "Only Where One Can Walk", *on_navmesh, set!(Ring, on_navmesh, on => on), cx));
            }
            Generator::Navmesh { radius, count, .. } => {
                rows.push(self.number(format!("{key}-radius"), "Radius", *radius, metres, set!(Navmesh, radius, x => x), window, cx));
                rows.push(self.number(format!("{key}-count"), "Points", *count as f32, whole, set!(Navmesh, count, x => x as u32), window, cx));
            }
            Generator::Objects { component, radius, .. } => {
                let field = self.text(format!("{key}-component"), component, "PlayerStart", set!(Objects, component, text => text), window, cx);
                rows.insert(0, row(tr("Component"), field).into_any_element());
                rows.push(self.number(format!("{key}-radius"), "Within (0: Everywhere)", *radius, metres, set!(Objects, radius, x => x), window, cx));
            }
            Generator::Custom(name) => {
                let set = move |query: &mut AiQuery, text| {
                    if let Some(Generator::Custom(name)) = query.generators.get_mut(index) {
                        *name = text;
                    }
                };
                let field = self.text(format!("{key}-custom"), name, "zones", set, window, cx);
                rows.push(row(tr("Name"), field).into_any_element());
            }
        }
        let edits = CardEdits {
            toggle: Rc::new(|_| {}),
            up: Rc::new(move |query| query.generators.swap(index, index - 1)),
            down: Rc::new(move |query| query.generators.swap(index, index + 1)),
            remove: Rc::new(move |query| drop(query.generators.remove(index))),
        };
        self.card(key, tr(generator.label()), tr(generator.description()), None, index, count, edits, rows, cx)
    }

    fn test(&mut self, index: usize, count: usize, test: &QueryTest, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("test-{index}");
        let mut rows = Vec::new();
        /// Finds an `Around` of the measure, if it is still of that kind.
        macro_rules! of {
            ($kind:ident, $field:ident) => {
                around_of(move |query: &mut AiQuery| match &mut query.tests.get_mut(index)?.measure {
                    Measure::$kind { $field, .. } => Some($field),
                    _ => None,
                })
            };
        }
        macro_rules! set {
            ($kind:ident, $field:ident) => {
                move |query: &mut AiQuery, value| {
                    if let Some(QueryTest { measure: Measure::$kind { $field, .. }, .. }) = query.tests.get_mut(index) {
                        *$field = value;
                    }
                }
            };
        }
        let metres = NumberOptions { min: Some(0.), unit: Some("m"), no_bar: true, ..Default::default() };
        match &test.measure {
            Measure::Distance { to, flat } => {
                rows.extend(self.around(&key, "To", to, of!(Distance, to), window, cx));
                rows.push(self.check(format!("{key}-flat"), "Ignore the Height", *flat, set!(Distance, flat), cx));
            }
            Measure::Height { over } => rows.extend(self.around(&key, "Over", over, of!(Height, over), window, cx)),
            Measure::Crowding { of, radius } => {
                rows.extend(self.around(&key, "Of", of, of!(Crowding, of), window, cx));
                rows.push(self.number(format!("{key}-radius"), "Within", *radius, metres, set!(Crowding, radius), window, cx));
            }
            Measure::Direction { at, towards } => {
                rows.extend(self.around(&format!("{key}-at"), "Seen From", at, of!(Direction, at), window, cx));
                rows.extend(self.around(&format!("{key}-towards"), "Compared With", towards, of!(Direction, towards), window, cx));
            }
            Measure::Sight { to, eyes, aim } => {
                rows.extend(self.around(&key, "To", to, of!(Sight, to), window, cx));
                rows.push(self.number(format!("{key}-eyes"), "Height of the Eyes", *eyes, metres, set!(Sight, eyes), window, cx));
                rows.push(self.number(format!("{key}-aim"), "Height It Looks At", *aim, metres, set!(Sight, aim), window, cx));
            }
            Measure::Path { from } => rows.extend(self.around(&key, "From", from, of!(Path, from), window, cx)),
            Measure::Custom(name) => {
                let set = move |query: &mut AiQuery, text| {
                    if let Some(QueryTest { measure: Measure::Custom(name), .. }) = query.tests.get_mut(index) {
                        *name = text;
                    }
                };
                let field = self.text(format!("{key}-custom"), name, "losses", set, window, cx);
                rows.push(row(tr("Name"), field).into_any_element());
            }
        }
        rows.extend(self.keep(&key, index, test, window, cx));
        rows.extend(self.score(&key, index, test, window, cx));
        let edits = CardEdits {
            toggle: Rc::new(move |query| {
                if let Some(test) = query.tests.get_mut(index) {
                    test.enabled = !test.enabled;
                }
            }),
            up: Rc::new(move |query| query.tests.swap(index, index - 1)),
            down: Rc::new(move |query| query.tests.swap(index, index + 1)),
            remove: Rc::new(move |query| drop(query.tests.remove(index))),
        };
        self.card(key, tr(test.measure.label()), tr(test.measure.description()), Some(test.enabled), index, count, edits, rows, cx)
    }

    /// Which values a candidate may have: the ends of the range can be left open.
    fn keep(&mut self, key: &str, index: usize, test: &QueryTest, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (natural, unit) = (test.measure.natural_range().unwrap_or((0.0, 10.0)), test.measure.unit());
        let on = move |query: &mut AiQuery, on: bool| {
            if let Some(test) = query.tests.get_mut(index) {
                test.keep = on.then(|| Keep { min: Some(natural.0), max: Some(natural.1) });
            }
        };
        let mut rows = vec![self.check(format!("{key}-keep"), "Drop out of a Range", test.keep.is_some(), on, cx)];
        let Some(keep) = test.keep else { return rows };
        for (end, label, value) in [(0, "At Least", keep.min), (1, "At Most", keep.max)] {
            let default = if end == 0 { natural.0 } else { natural.1 };
            let set = move |query: &mut AiQuery, value: Option<f32>| {
                if let Some(keep) = query.tests.get_mut(index).and_then(|test| test.keep.as_mut()) {
                    *(if end == 0 { &mut keep.min } else { &mut keep.max }) = value;
                }
            };
            let toggle = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.change(false, cx, move |query| set(query, if value.is_some() { None } else { Some(default) }));
            });
            let mut editor = div().flex().flex_1().items_center().gap_2().child(ui::checkbox(SharedString::from(format!("{key}-keep-{end}-on")), value.is_some()).on_click(toggle));
            if let Some(value) = value {
                let change: Change = Rc::new(move |query, edit| {
                    if let FieldEdit::Number(value) = edit {
                        set(query, Some(*value as f32));
                    }
                });
                let options = NumberOptions { unit: Some(unit).filter(|unit| !unit.is_empty()), no_bar: true, ..Default::default() };
                editor = editor.child(fields::number_field(self, &format!("{key}-keep-{end}"), f64::from(value), None, options, change, window, cx));
            }
            rows.push(row(tr_owned(label), editor).into_any_element());
        }
        rows
    }

    /// How much a value is worth.
    fn score(&mut self, key: &str, index: usize, test: &QueryTest, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        fn of(query: &mut AiQuery, index: usize) -> Option<&mut Score> {
            query.tests.get_mut(index)?.score.as_mut()
        }
        let change = move |query: &mut AiQuery, set: &dyn Fn(&mut Score)| {
            if let Some(score) = of(query, index) {
                set(score);
            }
        };
        let on = move |query: &mut AiQuery, on: bool| {
            if let Some(test) = query.tests.get_mut(index) {
                test.score = on.then(Score::default);
            }
        };
        let mut rows = vec![self.check(format!("{key}-score"), "Give a Score", test.score.is_some(), on, cx)];
        let Some(score) = test.score else { return rows };
        let weight = NumberOptions { min: Some(0.), ..Default::default() }.slider(0., 5., 1.);
        rows.push(self.number(format!("{key}-weight"), "Weight", score.weight, weight, move |query, x| change(query, &|score| score.weight = x), window, cx));
        rows.push(self.check(format!("{key}-less"), "Less Is Better", score.less_is_better, move |query, on| change(query, &|score| score.less_is_better = on), cx));
        let natural = test.measure.natural_range().unwrap_or((0.0, 20.0));
        let fixed = move |query: &mut AiQuery, on: bool| {
            if let Some(score) = of(query, index) {
                score.range = on.then_some(if score.less_is_better { (natural.1, natural.0) } else { natural });
            }
        };
        rows.push(self.check(format!("{key}-range"), "Fixed Range", score.range.is_some(), fixed, cx));
        if let Some((zero, one)) = score.range {
            let unit = NumberOptions { unit: Some(test.measure.unit()).filter(|unit| !unit.is_empty()), no_bar: true, ..Default::default() };
            let zero_at = move |query: &mut AiQuery, x| change(query, &|score| score.range = score.range.map(|range| (x, range.1)));
            let one_at = move |query: &mut AiQuery, x| change(query, &|score| score.range = score.range.map(|range| (range.0, x)));
            rows.push(self.number(format!("{key}-zero"), "Worth 0 at", zero, unit, zero_at, window, cx));
            rows.push(self.number(format!("{key}-one"), "Worth 1 at", one, unit, one_at, window, cx));
        }
        let curves = Curve::ALL
            .into_iter()
            .map(|curve| Choice { label: tr(curve.label()), tip: SharedString::default(), chosen: curve == score.curve, choose: Rc::new(move |query| change(query, &|score| score.curve = curve)) })
            .collect();
        let menu = self.menu(format!("{key}-curve"), tr(score.curve.label()), curves, cx);
        let picture = curve_picture(score.curve, score.less_is_better && score.range.is_none());
        rows.push(row(tr("Curve"), div().flex().items_center().gap_2().child(menu).child(picture)).into_any_element());
        rows
    }

    fn settings(&mut self, query: &AiQuery, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let note = self.text("note".to_owned(), &query.note, &tr("What this query looks for"), |query, text| query.note = text, window, cx);
        let mut column = div().flex().flex_col().gap_2().p_2().child(div().flex().child(note));

        let add = |choice: Vec<Choice>, id: &'static str, this: &Self, cx: &mut Context<Self>| this.menu(id, tr("Add"), choice, cx);
        let kinds = Generator::kinds()
            .into_iter()
            .map(|kind| Choice { label: tr(kind.label()), tip: tr(kind.description()), chosen: false, choose: Rc::new(move |query| query.generators.push(kind.clone())) })
            .collect();
        let menu = add(kinds, "add-generator", self, cx);
        column = column.child(heading(tr("Where to Look"), tr("What makes the candidates: the places among which one is chosen"), menu));
        for (index, generator) in query.generators.iter().enumerate() {
            column = column.child(self.generator(index, query.generators.len(), generator, window, cx));
        }

        let kinds = Measure::kinds()
            .into_iter()
            .map(|kind| Choice {
                label: tr(kind.label()),
                tip: tr(kind.description()),
                chosen: false,
                choose: Rc::new(move |query| query.tests.push(QueryTest::new(kind.clone()).score(Score::default()))),
            })
            .collect();
        let menu = add(kinds, "add-test", self, cx);
        column = column.child(heading(tr("How to Judge"), tr("Each test measures something of every candidate: it can drop it, or give it a score"), menu));
        for (index, test) in query.tests.iter().enumerate() {
            column = column.child(self.test(index, query.tests.len(), test, window, cx));
        }

        let picks = [(Pick::Best, "The Best"), (Pick::AmongBest(0.1), "One of the Best"), (Pick::All, "All, in Order")];
        let label = picks.iter().find(|(pick, _)| std::mem::discriminant(pick) == std::mem::discriminant(&query.pick)).map_or("", |(_, label)| *label);
        let choices = picks
            .into_iter()
            .map(|(pick, label)| Choice {
                label: tr(label),
                tip: SharedString::default(),
                chosen: std::mem::discriminant(&pick) == std::mem::discriminant(&query.pick),
                choose: Rc::new(move |query| query.pick = pick),
            })
            .collect();
        let menu = self.menu("pick", tr(label), choices, cx);
        column = column.child(heading(tr("What to Pick"), tr("Which candidates answer the question"), menu));
        if let Pick::AmongBest(share) = query.pick {
            let options = NumberOptions::range(0., 1.);
            column = column.child(self.number("pick-share".to_owned(), "How Much Worse at Most", share, options, |query, x| query.pick = Pick::AmongBest(x), window, cx));
        }
        column.into_any_element()
    }

    /// The candidates from above: X goes up and Y right, as on a map.
    fn map(&self, result: &QueryResult, cx: &mut Context<Self>) -> AnyElement {
        let dots: Vec<(f32, f32, Option<f32>)> = result.candidates.iter().map(|candidate| (candidate.place[1], -candidate.place[0], candidate.score)).collect();
        let (picked, chosen) = (result.picked, self.chosen);
        let drawn = Rc::new(std::cell::Cell::new(None::<Bounds<Pixels>>));
        let (measured, dots) = (drawn.clone(), Rc::new(dots));
        let shown = dots.clone();
        let picture = canvas(
            move |bounds, _, _| measured.set(Some(bounds)),
            move |bounds, _, window, _| {
                let Some(view) = MapView::of(&shown, bounds) else { return };
                let mut dot = |index: usize, half: f32, color: Hsla| {
                    let centre = view.at(shown[index].0, shown[index].1);
                    window.paint_quad(fill(Bounds::new(point(centre.x - px(half), centre.y - px(half)), size(px(half * 2.), px(half * 2.))), color).corner_radii(px(half)));
                };
                // The best over the others.
                let mut order: Vec<usize> = (0..shown.len()).collect();
                order.sort_by(|a, b| shown[*a].2.unwrap_or(-1.).total_cmp(&shown[*b].2.unwrap_or(-1.)));
                for (index, color) in [(picked, gpui::white()), (chosen, rgb(ui::ACCENT).into())] {
                    if let Some(index) = index.map(|index| index as usize).filter(|index| *index < shown.len()) {
                        dot(index, 8., color);
                        dot(index, 6., rgb(ui::INPUT_BG).into());
                    }
                }
                for index in order {
                    match shown[index].2 {
                        Some(score) => dot(index, 4., score_color(score)),
                        None => dot(index, 2., rgb(ui::TEXT_DIM).into()),
                    }
                }
            },
        )
        .size_full();
        div()
            .id("query-map")
            .flex_none()
            .h(px(MAP_HEIGHT))
            .bg(rgb(ui::INPUT_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .cursor_pointer()
            .child(picture)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let Some(view) = drawn.get().and_then(|bounds| MapView::of(&dots, bounds)) else { return };
                    let distance = |dot: &(f32, f32, Option<f32>)| {
                        let at = view.at(dot.0, dot.1);
                        f32::from(at.x - event.position.x).hypot(f32::from(at.y - event.position.y))
                    };
                    let nearest = dots.iter().enumerate().map(|(index, dot)| (index, distance(dot))).filter(|(_, distance)| *distance < 12.).min_by(|a, b| a.1.total_cmp(&b.1));
                    this.chosen = nearest.map(|(index, _)| index as u32);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn list(&self, result: &QueryResult, cx: &mut Context<Self>) -> AnyElement {
        let mut titles = div().flex().flex_none().items_center().gap_2().px_2().h(px(24.)).border_b_1().border_color(rgb(ui::ROW_LINE));
        titles = titles.child(cell(56., tr("Score")));
        for test in &result.tests {
            titles = titles.child(cell(92., tr_owned(test)));
        }
        let mut order: Vec<usize> = (0..result.candidates.len()).collect();
        order.sort_by(|a, b| result.candidates[*b].score.unwrap_or(-1.).total_cmp(&result.candidates[*a].score.unwrap_or(-1.)));
        let more = order.len().saturating_sub(LISTED);
        let rows = order.into_iter().take(LISTED).map(|index| {
            let candidate = &result.candidates[index];
            let is_chosen = self.chosen == Some(index as u32);
            let score = match candidate.score {
                Some(score) => div().w(px(56.)).flex_none().text_xs().text_color(score_color(score)).child(format!("{score:.3}")),
                None => cell(56., "–"),
            };
            let mut row = div()
                .id(SharedString::from(format!("candidate-{index}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(22.))
                .border_b_1()
                .border_color(rgb(ui::ROW_LINE))
                .cursor_pointer()
                .when(is_chosen, |this| this.bg(rgb(ui::ACCENT)))
                .when(!is_chosen, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
                .child(score);
            for (test, measured) in candidate.measured.iter().enumerate() {
                let dropped = candidate.dropped_by == Some(test as u32);
                let text = match measured {
                    Some(measured) => format!("{:.2}{}", measured.value, measured.score.map(|score| format!(" → {score:.2}")).unwrap_or_default()),
                    None if dropped => tr("no way").to_string(),
                    None => String::new(),
                };
                row = row.child(cell(92., text).when(dropped, |this| this.text_color(rgb(ui::ERROR))));
            }
            let place = candidate.place.map(|x| format!("{x:.1}")).join(", ");
            row.tooltip(ui::tooltip(trf("At {place}. In red the test that dropped it; what is empty was not needed", &[("place", &place)])))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = Some(index as u32).filter(|_| !is_chosen);
                    cx.notify();
                }))
        });
        let rows: Vec<_> = rows.collect();
        let more = (more > 0).then(|| div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("and {count} more", &[("count", &more)])));
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(titles)
            .child(ui::scroll_column("query-candidates", &self.list_scroll, move |list| list.children(rows).children(more)))
            .into_any_element()
    }

    fn answer(&self, cx: &mut Context<Self>) -> AnyElement {
        let column = div().flex_1().min_w(px(240.)).h_full().flex().flex_col().border_l_1().border_color(rgb(ui::BORDER));
        let quiet = |text: SharedString| div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text);
        let Some(result) = &self.result else {
            return column.child(quiet(tr("The candidates appear here and in the viewport."))).into_any_element();
        };
        if !result.problem.is_empty() {
            return column.child(quiet(result.problem.clone().into()).text_color(rgb(ui::ERROR))).into_any_element();
        }
        let good = result.candidates.iter().filter(|candidate| candidate.score.is_some()).count();
        let ms = format!("{:.2}", result.micros as f32 / 1000.);
        let told = trf(
            "{good} of {count} good, {ms} ms, {rays} rays, {paths} paths",
            &[("good", &good), ("count", &result.candidates.len()), ("ms", &ms), ("rays", &result.rays), ("paths", &result.paths)],
        );
        column.child(div().flex_none().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(told)).child(self.map(result, cx)).child(self.list(result, cx)).into_any_element()
    }
}

struct CardEdits {
    toggle: Choose,
    up: Choose,
    down: Choose,
    remove: Choose,
}

fn row(label: SharedString, editor: impl IntoElement) -> gpui::Div {
    ui::property_row(ui::property_label(label, 0), editor)
}

/// A button with only an icon: the tooltip says what it does.
fn icon_action(id: impl Into<gpui::ElementId>, icon: &str, tip: impl Into<SharedString>, act: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    ui::icon_button(id, icon, None, false, act).tooltip(ui::tooltip(tip)).into_any_element()
}

/// Labels that come as `&str` from a table.
fn tr_owned(text: &str) -> SharedString {
    crate::i18n::tr_dyn(text)
}

fn heading(title: SharedString, tip: SharedString, action: AnyElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .pt_2()
        .child(div().id(SharedString::from(format!("heading-{title}"))).text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(title).tooltip(ui::tooltip(tip)))
        .child(action)
}

fn cell(width: f32, text: impl Into<SharedString>) -> gpui::Div {
    div().w(px(width)).flex_none().overflow_hidden().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text.into())
}

/// From red (0) through yellow to green (1), as in the viewport.
pub fn score_color(score: f32) -> Hsla {
    gpui::hsla(score.clamp(0., 1.) * 125. / 360., 0.9, 0.5, 1.)
}

/// What a value is worth, from the left end of the range to the right one.
fn curve_picture(curve: Curve, turned: bool) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            const BARS: usize = 24;
            let width = bounds.size.width / BARS as f32;
            for bar in 0..BARS {
                let x = (bar as f32 + 0.5) / BARS as f32;
                let y = curve.at(if turned { 1. - x } else { x });
                let height = (bounds.size.height * y).max(px(1.));
                let corner = point(bounds.origin.x + width * bar as f32, bounds.origin.y + bounds.size.height - height);
                window.paint_quad(fill(Bounds::new(corner, size(width - px(0.5), height)), score_color(y)));
            }
        },
    )
    .w(px(72.))
    .h(px(20.))
}

/// How the places of the candidates fit in the map.
struct MapView {
    centre: (f32, f32),
    scale: f32,
    middle: gpui::Point<Pixels>,
}

impl MapView {
    fn of(dots: &[(f32, f32, Option<f32>)], bounds: Bounds<Pixels>) -> Option<Self> {
        let first = dots.first()?;
        let ends = dots.iter().fold((first.0, first.0, first.1, first.1), |ends, dot| (ends.0.min(dot.0), ends.1.max(dot.0), ends.2.min(dot.1), ends.3.max(dot.1)));
        let room = (f32::from(bounds.size.width) - 24., f32::from(bounds.size.height) - 24.);
        let scale = (room.0 / (ends.1 - ends.0).max(1.)).min(room.1 / (ends.3 - ends.2).max(1.)).max(0.01);
        Some(Self { centre: ((ends.0 + ends.1) / 2., (ends.2 + ends.3) / 2.), scale, middle: bounds.center() })
    }

    fn at(&self, x: f32, y: f32) -> gpui::Point<Pixels> {
        point(self.middle.x + px((x - self.centre.0) * self.scale), self.middle.y + px((y - self.centre.1) * self.scale))
    }
}

impl FieldHost for QueryPanel {
    type Target = Change;

    fn fields(&mut self) -> &mut Fields<Change> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Change, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let target = target.clone();
        self.change(live, cx, move |query| target(query, &edit));
    }

    fn begin_scrub(&mut self, _: &Change, _: &mut Context<Self>) {
        self.before = self.query.as_ref().ok().cloned();
    }
}

impl EventEmitter<PanelEvent> for QueryPanel {}

impl Focusable for QueryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl gpui_component::dock::Panel for QueryPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("AI Query"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("AI Query")
    }
}

impl BasePanel for QueryPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for QueryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div()
            .track_focus(&self.focus)
            .key_context("AiQueryEditor")
            .size_full()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| this.save(cx)));
        let query = match &self.query {
            Ok(query) => query.clone(),
            Err(error) => {
                return base
                    .p_3()
                    .gap_2()
                    .child(div().text_sm().text_color(rgb(ui::ERROR)).child(trf("Cannot open {path}", &[("path", &self.path)])))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(error.clone()));
            }
        };
        let undo = icon_action("query-undo", "undo", actions::tip(&tr("Undo"), "edit.undo", cx), cx.listener(|this, _, _, cx| this.step(true, cx)));
        let redo = icon_action("query-redo", "redo", actions::tip(&tr("Redo"), "edit.redo", cx), cx.listener(|this, _, _, cx| this.step(false, cx)));
        let tester = Button::new("query-tester")
            .label(tr("Add a Query Tester"))
            .icon(icons::component("ai-query"))
            .ghost()
            .small()
            .on_click(cx.listener(|this, _, _, cx| crate::control_ai::add_tester(&this.path, cx)));
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_owned();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(icons::icon("ai-query", AI, 18.))
            .child(div().flex_1().min_w(px(60.)).overflow_hidden().whitespace_nowrap().text_sm().child(name))
            .child(undo)
            .child(redo)
            .child(ui::with_tooltip("query-tester-tip", tester, tr("Puts in the level an object that asks this query from where it stands: move it to try other places. Without one it is asked from what the camera looks at")));
        let settings = self.settings(&query, window, cx);
        let refused = self.refused.clone().map(|why| div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(why));
        let settings = div()
            .w(px(380.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .children(refused)
            .child(ui::scroll_column("query-settings", &self.settings_scroll, move |column| column.child(settings)));
        base.child(bar)
            .child(div().flex_1().min_h(px(0.)).flex().child(settings).child(self.answer(cx)))
            .child(fields::scrub_listeners(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_holds_every_candidate() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(200.)));
        let dots = [(-5., -3., None), (5., 3., Some(1.)), (0., 0., Some(0.5))];
        let view = MapView::of(&dots, bounds).unwrap();
        for (x, y, _) in dots {
            assert!(bounds.contains(&view.at(x, y)), "{x} {y}");
        }
        assert_eq!(view.at(0., 0.), bounds.center());
        // One alone is in the middle, not infinitely large.
        assert_eq!(MapView::of(&dots[2..], bounds).unwrap().at(0., 0.), bounds.center());
        assert!(MapView::of(&[], bounds).is_none());
    }
}
