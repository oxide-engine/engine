//! Gli avvisi dell'editor, in basso a destra, e la campanellina con lo storico.
//!
//! ```ignore
//! Toast::error(tr("Cannot save the scene")).text(reason).show_log().show(cx);
//! let id = Toast::info(tr("Packaging…")).progress(None).show(cx);
//! Toast::success(tr("Package ready")).action(tr("Open Folder"), open).replace(id, cx);
//! ```
//!
//! Un'attività in corso si vede anche accanto alla campanellina, e da lì si
//! può interrompere ([`Toast::cancel`]).
//!
//! Un avviso con la barra di avanzamento resta finché non viene sostituito. Si
//! può chiudere sempre: continua a vedersi, e ad aggiornarsi, nella campanellina.

use gpui_component::scroll::ScrollableElement as _;
use crate::i18n::{tr, trf};
use crate::panels::{LogView, OutputLogPanel};
use crate::{icons, ui};
use anyhow::{Context as _, Result, bail};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, Global, SharedString, div, prelude::*, px, relative, rgb,
};
use serde_json::{Value, json};
use gpui_component::Sizable as _;
use gpui_component::spinner::Spinner;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Success,
    Warning,
    Error,
}

impl Kind {
    const ALL: [Kind; 4] = [Self::Info, Self::Success, Self::Warning, Self::Error];

    fn key(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Info => ui::ACCENT,
            Self::Success => ui::OK,
            Self::Warning => ui::WARN,
            Self::Error => ui::ERROR,
        }
    }

    /// Quanto resta a schermo prima di passare nella campanellina.
    fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::Info | Self::Success => 6,
            Self::Warning => 9,
            Self::Error => 14,
        })
    }
}

#[derive(Clone)]
struct Action {
    label: SharedString,
    run: Rc<dyn Fn(&mut App)>,
}

#[derive(Clone)]
pub struct Toast {
    kind: Kind,
    title: Option<SharedString>,
    text: Option<SharedString>,
    actions: Vec<Action>,
    /// Attività in corso: da 0 a 1, o `None` se non si sa quanto manca.
    progress: Option<Option<f32>>,
    /// Interrompe l'attività in corso.
    cancel: Option<Rc<dyn Fn(&mut App)>>,
    /// Stays on screen with no close button until the code that showed it
    /// replaces or removes it (a long wait the user must not miss).
    persistent: bool,
    /// The looping building animation in place of the icon.
    building: bool,
}

pub type ToastId = u64;

impl Toast {
    pub fn new(kind: Kind) -> Self {
        Self { kind, title: None, text: None, actions: Vec::new(), progress: None, cancel: None, persistent: false, building: false }
    }

    pub fn info(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Info).title(title)
    }

    pub fn success(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Success).title(title)
    }

    pub fn warning(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Warning).title(title)
    }

    pub fn error(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Error).title(title)
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Un pulsante; al massimo due.
    pub fn action(mut self, label: impl Into<SharedString>, run: impl Fn(&mut App) + 'static) -> Self {
        debug_assert!(self.actions.len() < 2, "a toast has at most two buttons");
        self.actions.push(Action { label: label.into(), run: Rc::new(run) });
        self
    }

    /// Il pulsante che porta all'Output Log.
    pub fn show_log(self) -> Self {
        self.action(tr("Show Log"), |cx| OutputLogPanel::reveal(LogView::Editor, cx))
    }

    pub fn progress(mut self, fraction: Option<f32>) -> Self {
        self.progress = Some(fraction);
        self
    }

    /// No close button: the toast stays until it is replaced or removed.
    pub fn persistent(mut self) -> Self {
        self.persistent = true;
        self
    }

    /// The building animation (`crate::build_animation`) instead of the icon.
    pub fn building(mut self) -> Self {
        self.building = true;
        self
    }

    /// Il pulsante Cancel di un'attività in corso.
    pub fn cancel(mut self, run: impl Fn(&mut App) + 'static) -> Self {
        self.cancel = Some(Rc::new(run));
        self
    }

    pub fn show(self, cx: &mut App) -> ToastId {
        Toasts::global(cx).update(cx, |toasts, cx| toasts.push(self, cx))
    }

    /// Prende il posto di un avviso. Se era un'attività in corso ed è finita,
    /// torna a schermo anche se l'utente l'aveva chiuso.
    pub fn replace(self, id: ToastId, cx: &mut App) {
        Toasts::global(cx).update(cx, |toasts, cx| toasts.replace(id, self, cx));
    }
}

struct Entry {
    id: ToastId,
    toast: Toast,
    at: Instant,
    /// A schermo; altrimenti solo nella campanellina.
    visible: bool,
    /// Non ancora visto nella campanellina.
    unread: bool,
}

/// Gli avvisi dell'editor, dal più vecchio.
#[derive(Default)]
pub struct Toasts {
    entries: Vec<Entry>,
    next: ToastId,
    open: bool,
    /// Quando un click fuori ha chiuso la lista: se è quello sulla campanellina
    /// non deve riaprirla.
    closed_at: Option<Instant>,
}

struct GlobalToasts(Entity<Toasts>);
impl Global for GlobalToasts {}

const HISTORY: usize = 50;
/// Di più coprirebbero il viewport: i più vecchi passano nella campanellina.
const MAX_VISIBLE: usize = 4;
const WIDTH: f32 = 340.;

impl Toasts {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(toasts) = cx.try_global::<GlobalToasts>() {
            return toasts.0.clone();
        }
        let toasts = cx.new(|_| Self::default());
        cx.set_global(GlobalToasts(toasts.clone()));
        toasts
    }

    fn push(&mut self, toast: Toast, cx: &mut Context<Self>) -> ToastId {
        // Lo stesso avviso ripetuto non si accumula.
        let same = |entry: &Entry| entry.toast.progress.is_none() && (entry.toast.kind, &entry.toast.title, &entry.toast.text) == (toast.kind, &toast.title, &toast.text);
        self.entries.retain(|entry| !same(entry));
        self.next += 1;
        let id = self.next;
        self.entries.push(Entry { id, toast, at: Instant::now(), visible: true, unread: true });
        if self.entries.len() > HISTORY
            && let Some(old) = self.entries.iter().position(|entry| entry.toast.progress.is_none())
        {
            self.entries.remove(old);
        }
        self.settle(id, cx);
        id
    }

    fn replace(&mut self, id: ToastId, toast: Toast, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            self.push(toast, cx);
            return;
        };
        let finished = entry.toast.progress.is_some() && toast.progress.is_none();
        entry.toast = toast;
        if finished {
            entry.at = Instant::now();
            entry.visible = true;
            entry.unread = true;
        }
        // L'esito di un'attività lunga resta finché non lo si chiude: chi la
        // aspettava può essere altrove.
        cx.notify();
    }

    /// Quanti restano a schermo, e fino a quando.
    fn settle(&mut self, id: ToastId, cx: &mut Context<Self>) {
        let extra = self.entries.iter().filter(|entry| entry.visible).count().saturating_sub(MAX_VISIBLE);
        for entry in self.entries.iter_mut().filter(|entry| entry.visible && entry.toast.progress.is_none()).take(extra) {
            entry.visible = false;
        }
        cx.notify();
        let Some(entry) = self.entries.iter().find(|entry| entry.id == id && entry.toast.progress.is_none()) else { return };
        let (at, duration) = (entry.at, entry.toast.kind.duration());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            this.update(cx, |this, cx| {
                // Sostituito nel frattempo: conta il suo nuovo tempo.
                if this.entries.iter().any(|entry| entry.id == id && entry.at == at) {
                    this.dismiss(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes the toast away for good, from the screen and from the bell list.
    pub fn remove(&mut self, id: ToastId, cx: &mut Context<Self>) {
        self.entries.retain(|entry| entry.id != id);
        cx.notify();
    }

    pub fn dismiss(&mut self, id: ToastId, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id && !entry.toast.persistent) {
            entry.visible = false;
            cx.notify();
        }
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        if open {
            // Quello che si vede nella lista non serve anche a schermo.
            for entry in &mut self.entries {
                entry.visible = false;
                entry.unread = false;
            }
        } else {
            // A persistent toast comes back when the list closes.
            for entry in self.entries.iter_mut().filter(|entry| entry.toast.persistent) {
                entry.visible = true;
            }
        }
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let just_closed = self.closed_at.take().is_some_and(|at| at.elapsed() < Duration::from_millis(300));
        self.set_open(!self.open && !just_closed, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.retain(|entry| entry.toast.progress.is_some());
        cx.notify();
    }
}

/// Interrompe l'attività dell'avviso.
fn run_cancel(id: ToastId, cx: &mut App) -> bool {
    let run = Toasts::global(cx).read(cx).entries.iter().find(|entry| entry.id == id).and_then(|entry| entry.toast.cancel.clone());
    let Some(run) = run else { return false };
    run(cx);
    true
}

fn run_action(id: ToastId, index: usize, cx: &mut App) -> bool {
    let toasts = Toasts::global(cx);
    let run = toasts.read(cx).entries.iter().find(|entry| entry.id == id).and_then(|entry| entry.toast.actions.get(index)).map(|action| action.run.clone());
    let Some(run) = run else { return false };
    toasts.update(cx, |toasts, cx| {
        toasts.dismiss(id, cx);
        toasts.open = false;
    });
    run(cx);
    true
}

// ---- Interfaccia ------------------------------------------------------------

fn ago(at: Instant) -> SharedString {
    match at.elapsed().as_secs() / 60 {
        0 => tr("just now"),
        minutes @ 1..60 => trf("{minutes} min ago", &[("minutes", &minutes)]).into(),
        minutes => trf("{hours} h ago", &[("hours", &(minutes / 60))]).into(),
    }
}

/// Un avviso, a schermo o nella lista della campanellina.
fn card(entry: &Entry, listed: bool) -> AnyElement {
    let (id, toast) = (entry.id, &entry.toast);
    let color = toast.kind.color();
    let prefix = if listed { "listed" } else { "toast" };
    let key = move |part: &str| SharedString::from(format!("{prefix}-{part}-{id}"));
    let bar = toast.progress.map(|fraction| {
        let bar = div().h_full().rounded_full().bg(rgb(color));
        let track = div().h(px(4.)).flex_1().rounded_full().overflow_hidden().bg(rgb(0x141414)).child(match fraction {
            Some(fraction) => bar.w(relative(fraction.clamp(0.02, 1.))).into_any_element(),
            None => bar
                .w(relative(0.3))
                .with_animation(key("bar"), Animation::new(Duration::from_millis(1600)).repeat(), |bar, delta| bar.ml(relative(delta * 1.3 - 0.3)))
                .into_any_element(),
        });
        let percent = fraction.map(|fraction| div().flex_none().w(px(32.)).text_right().text_xs().child(percent(fraction)));
        div().mt_1().flex().items_center().gap_2().child(track).children(percent)
    });
    let actions = (!toast.actions.is_empty() || toast.cancel.is_some()).then(|| {
        let cancel = toast.cancel.is_some().then(|| {
            ui::tool_button(key("cancel"), tr("Cancel"), false, move |_, _, cx| {
                cx.stop_propagation();
                run_cancel(id, cx);
            })
        });
        div().flex().gap_2().mt_1().children(toast.actions.iter().enumerate().map(|(index, action)| {
            ui::tool_button(key(if index == 0 { "first" } else { "second" }), action.label.clone(), index == 0, move |_, _, cx| {
                cx.stop_propagation();
                run_action(id, index, cx);
            })
        }))
        .children(cancel)
    });
    let close = (!listed && !toast.persistent).then(|| {
        div()
            .id(key("close"))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .cursor_pointer()
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .hover(|this| this.bg(rgb(0x444444)).text_color(rgb(0xffffff)))
            .child("✕")
            .on_click(move |_, _, cx| Toasts::global(cx).update(cx, |toasts, cx| toasts.dismiss(id, cx)))
    });
    let time = listed.then(|| div().flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if toast.progress.is_some() { tr("in progress") } else { ago(entry.at) }));
    let heading = toast.title.clone();
    let text = toast.text.clone().map(|text| {
        div()
            .id(key("text"))
            .text_xs()
            .max_h(px(96.))
            .overflow_y_scrollbar()
            .text_color(rgb(if heading.is_some() { 0xa8a8a8 } else { ui::TEXT }))
            .child(text)
    });
    div()
        .w_full()
        .flex()
        .gap_2()
        .px_3()
        .py_2()
        .border_l_3()
        .border_color(rgb(color))
        .child(if toast.building && !listed {
            div().flex_none().p_1().child(crate::build_animation::element(52.)).into_any_element()
        } else {
            div().pt(px(2.)).child(icons::icon(if toast.kind == Kind::Info { "info" } else { toast.kind.key() }, color, 15.)).into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(heading.map(|title| div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(title)))
                .children(text)
                .children(bar)
                .children(actions),
        )
        .children(time)
        .children(close)
        .into_any_element()
}

/// Gli avvisi a schermo, o la lista della campanellina se è aperta, sopra tutto il resto della finestra principale.
pub fn render_visible(bottom: f32, cx: &mut App) -> Option<AnyElement> {
    let toasts = Toasts::global(cx);
    if toasts.read(cx).open {
        return Some(history(bottom, cx).into_any_element());
    }
    let cards: Vec<AnyElement> = toasts
        .read(cx)
        .entries
        .iter()
        .filter(|entry| entry.visible)
        .map(|entry| {
            div()
                .id(SharedString::from(format!("toast-{}", entry.id)))
                .occlude()
                .bg(rgb(0x2a2a2a))
                .border_1()
                .border_color(rgb(0x4a4a4a))
                .overflow_hidden()
                .child(card(entry, false))
                .into_any_element()
        })
        .collect();
    (!cards.is_empty())
        .then(|| div().absolute().right(px(12.)).bottom(px(bottom + 10.)).w(px(WIDTH)).flex().flex_col().gap_2().children(cards).into_any_element())
}

fn percent(fraction: f32) -> String {
    format!("{:.0}%", fraction.clamp(0., 1.) * 100.)
}

/// Accanto alla campanellina: che cosa sta lavorando, a che punto è, e il
/// pulsante per interromperlo. Un click apre la lista.
pub fn activity(cx: &mut App) -> Option<impl IntoElement + use<>> {
    let toasts = Toasts::global(cx);
    let state = toasts.read(cx);
    let entry = state.entries.iter().rev().find(|entry| entry.toast.progress.is_some())?;
    let (id, title, fraction) = (entry.id, entry.toast.title.clone().or(entry.toast.text.clone()), entry.toast.progress.flatten());
    let stop = entry.toast.cancel.is_some().then(|| {
        div()
            .id("activity-cancel")
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .text_color(rgb(ui::TEXT_DIM))
            .hover(|this| this.bg(rgb(0x7a2e2e)).text_color(rgb(0xffffff)))
            .child("✕")
            .tooltip(ui::tooltip(tr("Cancel")))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                run_cancel(id, cx);
            })
    });
    Some(
        div()
            .id("activity")
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(20.))
            .px_2()
            .rounded(px(3.))
            .cursor_pointer()
            .text_color(rgb(ui::TEXT))
            .bg(rgb(0x1d3d5e))
            .hover(|this| this.bg(rgb(0x27507a)))
            .child(Spinner::new().xsmall())
            .children(title)
            .children(fraction.map(percent))
            .children(stop)
            .on_click(move |_, _, cx| toasts.update(cx, |toasts, cx| toasts.toggle(cx))),
    )
}

/// La campanellina della barra di stato.
pub fn bell(cx: &mut App) -> impl IntoElement + use<> {
    let toasts = Toasts::global(cx);
    let state = toasts.read(cx);
    let open = state.open;
    let unread = state.entries.iter().filter(|entry| entry.unread && !entry.visible).map(|entry| entry.toast.kind).collect::<Vec<_>>();
    let running = state.entries.iter().any(|entry| entry.toast.progress.is_some());
    let badge = [Kind::Error, Kind::Warning, Kind::Success, Kind::Info].into_iter().find(|kind| unread.contains(kind)).map(Kind::color);
    let tooltip = if running { tr("Notifications: something is in progress") } else { tr("Notifications") };
    div()
        .id("notifications")
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .w(px(26.))
        .rounded(px(3.))
        .cursor_pointer()
        .border_1()
        .border_color(rgb(if open { ui::ACCENT } else { 0x3a3a3a }))
        .bg(rgb(if open { 0x1d3d5e } else { 0x262626 }))
        .hover(|this| this.bg(rgb(0x3a3a3a)))
        .child(icons::icon("bell", if running { ui::ACCENT } else { 0xc8c8c8 }, 12.))
        .children(badge.map(|color| div().absolute().top(px(1.)).right(px(3.)).size(px(7.)).rounded_full().bg(rgb(color))))
        .when(!open, |this| this.tooltip(ui::tooltip(tooltip)))
        .on_click(move |_, _, cx| toasts.update(cx, |toasts, cx| toasts.toggle(cx)))
}

fn history(bottom: f32, cx: &mut App) -> impl IntoElement + use<> {
    let toasts = Toasts::global(cx);
    let rows: Vec<AnyElement> = toasts
        .read(cx)
        .entries
        .iter()
        .rev()
        .map(|entry| div().w_full().border_b_1().border_color(rgb(0x1c1c1c)).child(card(entry, true)).into_any_element())
        .collect();
    let empty = rows.is_empty();
    let clear = toasts.clone();
    div()
        .id("notifications-list")
        .absolute()
        .right(px(12.))
        .bottom(px(bottom + 10.))
        .occlude()
        .w(px(WIDTH + 40.))
        .flex()
        .flex_col()
        .bg(rgb(0x262626))
        .border_1()
        .border_color(rgb(0x4a4a4a))
        .text_color(rgb(ui::TEXT))
        .on_mouse_down_out(move |_, _, cx| {
            toasts.update(cx, |toasts, cx| {
                toasts.closed_at = Some(Instant::now());
                toasts.set_open(false, cx);
            })
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_3()
                .h(px(30.))
                .bg(rgb(ui::HEADER_BG))
                .text_sm()
                .child(tr("Notifications"))
                .when(!empty, |this| {
                    this.child(ui::tool_button("notifications-clear", tr("Clear"), false, move |_, _, cx| clear.update(cx, |toasts, cx| toasts.clear(cx))))
                }),
        )
        .child(
            div()
                .id("notifications-rows")
                .max_h(px(420.))
                .overflow_y_scrollbar()
                .children(rows)
                .when(empty, |this| this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No notifications")))),
        )
}

// ---- Control API --------------------------------------------------------------

/// `toast.*`; `Some` se il metodo è di questo modulo.
pub fn control(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    use oxide_protocol::editor_control::methods;
    let id = || params.get("id").and_then(Value::as_u64).context("missing integer parameter \"id\"");
    let result = match method {
        methods::TOAST_LIST => Ok(()),
        methods::TOAST_SHOW => show_from(params, cx),
        methods::TOAST_DISMISS => id().map(|id| Toasts::global(cx).update(cx, |toasts, cx| toasts.dismiss(id, cx))),
        methods::TOAST_ACTION => id().and_then(|id| {
            let index = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if run_action(id, index, cx) { Ok(()) } else { bail!("toast {id} has no button {index}") }
        }),
        _ => return None,
    };
    Some(result.map(|()| {
        let toasts = Toasts::global(cx).read(cx);
        toasts
            .entries
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "kind": entry.toast.kind.key(),
                    "title": entry.toast.title.as_deref(),
                    "text": entry.toast.text.as_deref(),
                    "actions": entry.toast.actions.iter().map(|action| action.label.to_string()).collect::<Vec<_>>(),
                    "in_progress": entry.toast.progress.is_some(),
                    "progress": entry.toast.progress.flatten(),
                    "cancelable": entry.toast.cancel.is_some(),
                    "persistent": entry.toast.persistent,
                    "visible": entry.visible,
                })
            })
            .collect()
    }))
}

fn show_from(params: &Value, cx: &mut App) -> Result<()> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    let kind = text("kind").unwrap_or_else(|| "info".to_owned());
    let mut toast = Toast::new(Kind::ALL.into_iter().find(|item| item.key() == kind).context("`kind`: info, success, warning or error")?);
    toast.title = text("title").map(Into::into);
    toast.text = text("text").map(Into::into);
    if toast.title.is_none() && toast.text.is_none() {
        bail!("a toast needs a `title` or a `text`");
    }
    toast.progress = params.get("progress").map(|value| value.as_f64().map(|value| value as f32));
    match params.get("id").and_then(Value::as_u64) {
        Some(id) => toast.replace(id, cx),
        None => {
            toast.show(cx);
        }
    }
    Ok(())
}
