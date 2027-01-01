//! The Inspector of the animation editor: what is chosen in the graph, in a state
//! machine or in the tables (`anim_document.rs`), with its fields. Nothing chosen:
//! the parameters of the graph.

use super::anim_canvas::{motion_label, remove_point, set_point};
use super::anim_document::{AnimSession, INSPECTOR_NAME, Selection, anim_panel};
use super::anim_edit::{self, Inside, Place};
use super::animation::{ParamSliders, ParamTarget, params_view};
use crate::i18n::{tr, tr_dyn, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::{actions, icons, ui};
use gpui::{AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::Sizable as _;
use gpui_component::button::Button;
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use oxide_protocol::animation::{
    ANY_STATE, AnimGraphDef, ClipDef, CurveDef, EventDef, IkTarget, LegDef, Motion, MotionMatchingDef, MotionSetDef, NodeKind, ParamValue, SetClipDef,
    SetTagDef, SetWeights, StateDef, TAG_NEVER, TagRule, Test, TipRotation, TransitionBlend, TransitionDef, TwoBoneIkDef,
};
use serde_json::Value;
use std::rc::Rc;

/// What a field changes in the definition; an error refuses it.
type Change = Rc<dyn Fn(&mut AnimGraphDef, &FieldEdit) -> Result<(), String>>;

pub struct AnimInspectorPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    fields: Fields<Change>,
    sliders: ParamSliders,
    /// What the fields were drawn for.
    shown: (Place, Selection),
    scroll: ScrollHandle,
    _observe: Subscription,
}

anim_panel!(AnimInspectorPanel, INSPECTOR_NAME, "Inspector");

pub fn test_label(test: Test) -> &'static str {
    match test {
        Test::IsTrue => "is true",
        Test::IsFalse => "is false",
        Test::Greater(_) => ">",
        Test::Less(_) => "<",
        Test::Triggered => "triggered",
    }
}

/// When a transition fires, in words.
pub fn transition_label(t: &TransitionDef) -> String {
    let mut parts: Vec<String> = t
        .when
        .iter()
        .map(|c| match c.test {
            Test::Greater(value) | Test::Less(value) => format!("{} {} {value}", c.param, test_label(c.test)),
            test => format!("{} {}", c.param, test_label(test)),
        })
        .collect();
    if let Some(e) = t.exit_time {
        parts.push(format!("after {:.0}%", e * 100.0));
    }
    parts.join(" and ")
}

fn quiet(text: SharedString) -> AnyElement {
    div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}

fn title(text: impl Into<SharedString>) -> AnyElement {
    ui::section_title(text).into_any_element()
}

fn row_with(label: SharedString, hint: Option<SharedString>, field: impl IntoElement) -> AnyElement {
    let name = ui::property_label(label.clone(), 0);
    let row = ui::property_row(name, field);
    match hint {
        Some(hint) => div().id(SharedString::from(format!("anim-row-{label}"))).child(row).tooltip(ui::tooltip(hint)).into_any_element(),
        None => row.into_any_element(),
    }
}

fn row(label: SharedString, field: impl IntoElement) -> AnyElement {
    row_with(label, None, field)
}

fn seconds() -> NumberOptions {
    NumberOptions { min: Some(0.0), unit: Some("s"), step: Some(0.005), no_bar: true, ..Default::default() }
}

fn unit() -> NumberOptions {
    NumberOptions::range(0.0, 1.0)
}

fn free() -> NumberOptions {
    NumberOptions { no_bar: true, ..Default::default() }
}

fn metres() -> NumberOptions {
    NumberOptions { min: Some(0.0), unit: Some("m"), step: Some(0.005), no_bar: true, ..Default::default() }
}

/// A change to the node `name` of the graph at `place`.
fn on_node(place: &Place, name: &str, change: impl Fn(&mut NodeKind, &FieldEdit) + 'static) -> Change {
    let (place, name) = (place.clone(), name.to_owned());
    Rc::new(move |def, edit| {
        if let Some(node) = place.graph_mut(def).and_then(|graph| graph.node_mut(&name)) {
            change(&mut node.node, edit);
        }
        Ok(())
    })
}

fn on_state(place: &Place, name: &str, change: impl Fn(&mut StateDef, &FieldEdit) + 'static) -> Change {
    let (place, name) = (place.clone(), name.to_owned());
    Rc::new(move |def, edit| {
        if let Some(state) = place.states_mut(def).and_then(|machine| machine.states.iter_mut().find(|s| s.name == name)) {
            change(state, edit);
        }
        Ok(())
    })
}

fn on_transition(place: &Place, index: usize, change: impl Fn(&mut TransitionDef, &FieldEdit) + 'static) -> Change {
    let place = place.clone();
    Rc::new(move |def, edit| {
        if let Some(transition) = place.states_mut(def).and_then(|machine| machine.transitions.get_mut(index)) {
            change(transition, edit);
            anim_edit::ensure_fires(transition);
        }
        Ok(())
    })
}

fn on_clip(index: usize, change: impl Fn(&mut ClipDef, &FieldEdit) + 'static) -> Change {
    Rc::new(move |def, edit| {
        if let Some(clip) = def.clips.get_mut(index) {
            change(clip, edit);
        }
        Ok(())
    })
}

fn on_set(index: usize, change: impl Fn(&mut MotionSetDef, &FieldEdit) + 'static) -> Change {
    Rc::new(move |def, edit| {
        if let Some(set) = def.motion_sets.get_mut(index) {
            change(set, edit);
        }
        Ok(())
    })
}

/// `0.33, 0.67, 1`: some seconds.
fn parse_moments(text: &str) -> Result<Vec<f32>, String> {
    let moments: Result<Vec<f32>, _> = text.split([',', ' ']).filter(|part| !part.is_empty()).map(str::parse).collect();
    moments.map_err(|_| "Write the moments as seconds: 0.33, 0.67, 1".into())
}

/// What the costs of a pose are made of, in the order of the engine.
const COSTS: [&str; 5] = ["Feet Position", "Feet Speed", "Hips Speed", "Path", "Direction"];

fn number(edit: &FieldEdit) -> f32 {
    match edit {
        FieldEdit::Number(value) => *value as f32,
        FieldEdit::Text(_) => 0.0,
    }
}

fn text(edit: &FieldEdit) -> String {
    match edit {
        FieldEdit::Text(text) => text.clone(),
        FieldEdit::Number(_) => String::new(),
    }
}

/// `0.4 1, 0.9 0`: the keys of a curve, second and value.
fn keys_text(keys: &[(f32, f32)]) -> String {
    keys.iter().map(|(t, v)| format!("{t} {v}")).collect::<Vec<_>>().join(", ")
}

fn parse_keys(text: &str) -> Result<Vec<(f32, f32)>, String> {
    let mut keys = Vec::new();
    for part in text.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        let numbers: Vec<f32> = part.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        let [t, v] = numbers[..] else { return Err("The keys of a curve are written as \"second value, second value\": 0 1, 0.5 0".into()) };
        keys.push((t, v));
    }
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    keys.dedup_by(|b, a| b.0 == a.0);
    Ok(keys)
}

impl AnimInspectorPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, fields: Fields::default(), sliders: ParamSliders::default(), shown: Default::default(), scroll: ScrollHandle::new(), _observe: observe }
    }

    fn apply(&mut self, change: &Change, edit: FieldEdit, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.try_edit(|def| change(def, &edit), cx));
    }

    // ----- fields ---------------------------------------------------------------

    fn number(&mut self, key: &str, value: f32, options: NumberOptions, change: Change, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fields::number_field(self, key, f64::from(value), None, options, change, window, cx)
    }

    fn text(&mut self, key: &str, value: &str, placeholder: &str, change: Change, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fields::text_field(self, key, value, placeholder, change, window, cx)
    }

    fn vector(&mut self, key: &str, value: (f32, f32, f32), options: NumberOptions, place: &Place, name: &str, slot: fn(&mut NodeKind) -> Option<&mut (f32, f32, f32)>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut out = div().flex().flex_1().min_w(px(0.)).gap_1();
        for (axis, value) in [value.0, value.1, value.2].into_iter().enumerate() {
            let change = on_node(place, name, move |node, edit| {
                if let Some(vector) = slot(node) {
                    *[&mut vector.0, &mut vector.1, &mut vector.2][axis] = number(edit);
                }
            });
            let letter = Some((["X", "Y", "Z"][axis], ui::axis_color(axis).into()));
            out = out.child(fields::number_field(self, &format!("{key}-{axis}"), f64::from(value), letter, options, change, window, cx));
        }
        out.into_any_element()
    }

    fn check(&self, key: &str, on: bool, change: Change, cx: &mut Context<Self>) -> AnyElement {
        let toggle = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.apply(&change, FieldEdit::Number(if on { 0.0 } else { 1.0 }), cx));
        ui::checkbox(SharedString::from(key.to_owned()), on).on_click(toggle).into_any_element()
    }

    /// A list to choose a text from: label and value.
    fn choice(&self, key: &str, now: &str, choices: Vec<(SharedString, String)>, change: Change, cx: &mut Context<Self>) -> AnyElement {
        let label = choices.iter().find(|(_, value)| value == now).map_or_else(|| if now.is_empty() { tr("Choose…") } else { now.to_owned().into() }, |(label, _)| SharedString::from(label.trim().to_owned()));
        let (this, now) = (cx.entity().downgrade(), now.to_owned());
        Button::new(SharedString::from(key.to_owned()))
            .label(SharedString::from(format!("{label} ▾")))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, value) in choices.clone() {
                    let (this, change) = (this.clone(), change.clone());
                    menu = menu.item(PopupMenuItem::new(label).checked(value == now).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.apply(&change, FieldEdit::Text(value.clone()), cx));
                    }));
                }
                menu.scrollable(true)
            })
            .into_any_element()
    }

    fn button(&self, key: &str, icon: &str, tip: SharedString, change: Change, cx: &mut Context<Self>) -> AnyElement {
        let click = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.apply(&change, FieldEdit::Number(0.0), cx));
        ui::icon_button(SharedString::from(key.to_owned()), icon, None, false, click).tooltip(ui::tooltip(tip)).into_any_element()
    }

    fn add_button(&self, key: &str, label: SharedString, change: Change, cx: &mut Context<Self>) -> AnyElement {
        let click = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.apply(&change, FieldEdit::Number(0.0), cx));
        div().px_2().py_1().child(Button::new(SharedString::from(key.to_owned())).label(label).small().on_click(click)).into_any_element()
    }

    fn def(&self, cx: &App) -> AnimGraphDef {
        self.session.read(cx).def().cloned().unwrap_or_default()
    }

    fn params_of(&self, kinds: &[&str], none: Option<SharedString>, cx: &App) -> Vec<(SharedString, String)> {
        let def = self.def(cx);
        let params = def.parameters.iter().filter(|p| kinds.contains(&p.default.kind())).map(|p| (SharedString::from(p.name.clone()), p.name.clone()));
        none.map(|label| (label, String::new())).into_iter().chain(params).collect()
    }

    fn clips_of(&self, cx: &App) -> Vec<(SharedString, String)> {
        self.def(cx).clips.iter().map(|clip| (SharedString::from(clip.name.clone()), clip.name.clone())).collect()
    }

    /// The bones of the model, moved in as much as they are deep.
    fn bones_of(&self, none: Option<SharedString>, cx: &App) -> Vec<(SharedString, String)> {
        let session = self.session.read(cx);
        let bones = session.info.as_ref().map(|info| info.bones.clone()).unwrap_or_default();
        let depth = |mut bone: usize| {
            let mut depth = 0;
            while let Some(parent) = bones[bone].1.filter(|_| depth < 64) {
                (bone, depth) = (parent, depth + 1);
            }
            depth
        };
        let named = bones.iter().enumerate().map(|(i, (name, _))| (SharedString::from(format!("{}{name}", "  ".repeat(depth(i)))), name.clone()));
        none.map(|label| (label, String::new())).into_iter().chain(named).collect()
    }

    /// A list of bones, each with a button that takes it away, and one that adds.
    fn bone_list(&self, key: &str, bones: &[String], place: &Place, name: &str, slot: fn(&mut NodeKind) -> Option<&mut Vec<String>>, cx: &mut Context<Self>) -> AnyElement {
        let mut column = div().flex().flex_col().flex_1().min_w(px(0.)).gap_1();
        for (index, bone) in bones.iter().enumerate() {
            let pick = on_node(place, name, move |node, edit| {
                if let Some(bone) = slot(node).and_then(|bones| bones.get_mut(index)) {
                    *bone = text(edit);
                }
            });
            let remove = on_node(place, name, move |node, _| {
                if let Some(bones) = slot(node).filter(|bones| index < bones.len()) {
                    bones.remove(index);
                }
            });
            let field = self.choice(&format!("{key}-{index}"), bone, self.bones_of(None, cx), pick, cx);
            column = column.child(div().flex().items_center().gap_1().child(field).child(self.button(&format!("{key}-{index}-x"), "trash", tr("Remove"), remove, cx)));
        }
        let add = on_node(place, name, move |node, edit| {
            if let Some(bones) = slot(node) {
                bones.push(text(edit));
            }
        });
        let mut choices = self.bones_of(None, cx);
        choices.retain(|(_, bone)| !bones.contains(bone));
        column.child(self.choice(&format!("{key}-add"), "", choices, add, cx)).into_any_element()
    }

    // ----- what is chosen ---------------------------------------------------------

    /// The weight of a node: its number, what multiplies it, how fast it follows.
    fn weight_rows(&mut self, key: &str, (value, by, fade): (f32, &str, Option<f32>), place: &Place, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        fn slots(node: &mut NodeKind) -> Option<(&mut f32, &mut String, Option<&mut f32>)> {
            Some(match node {
                NodeKind::Blend(n) => (&mut n.weight, &mut n.weight_by, Some(&mut n.fade)),
                NodeKind::Additive(n) => (&mut n.weight, &mut n.weight_by, Some(&mut n.fade)),
                NodeKind::TwoBoneIk(n) => (&mut n.weight, &mut n.weight_by, Some(&mut n.fade)),
                NodeKind::LookAt(n) => (&mut n.weight, &mut n.weight_by, Some(&mut n.smoothing)),
                NodeKind::FootIk(n) => (&mut n.weight, &mut n.weight_by, Some(&mut n.smoothing)),
                _ => return None,
            })
        }
        let weight = on_node(place, name, |node, edit| slots(node).into_iter().for_each(|(w, ..)| *w = number(edit)));
        let source = on_node(place, name, |node, edit| slots(node).into_iter().for_each(|(_, by, _)| *by = text(edit)));
        let mut choices = self.params_of(&["float", "bool"], Some(tr("Nothing")), cx);
        choices.extend(self.def(cx).curve_names().into_iter().map(|curve| (SharedString::from(trf("{curve} (curve)", &[("curve", &curve)])), curve)));
        let mut rows = vec![
            title(tr("Weight")),
            row_with(tr("Weight"), Some(tr("0: nothing of this node, 1: all of it")), self.number(&format!("{key}-weight"), value, unit(), weight, window, cx)),
            row_with(tr("Times"), Some(tr("A number between 0 and 1, an on/off parameter, or a curve of the clips")), self.choice(&format!("{key}-by"), by, choices, source, cx)),
        ];
        if let Some(fade) = fade {
            let change = on_node(place, name, |node, edit| slots(node).and_then(|(.., fade)| fade).into_iter().for_each(|fade| *fade = number(edit)));
            rows.push(row_with(tr("Follows in"), Some(tr("How long it takes to follow a change")), self.number(&format!("{key}-fade"), fade, seconds(), change, window, cx)));
        }
        rows
    }

    fn mask_rows(&mut self, key: &str, (mask, exclude, steps): (&[String], &[String], u32), place: &Place, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        fn slots(node: &mut NodeKind) -> Option<(&mut Vec<String>, &mut Vec<String>, &mut u32)> {
            match node {
                NodeKind::Blend(n) => Some((&mut n.mask, &mut n.mask_exclude, &mut n.mask_steps)),
                NodeKind::Additive(n) => Some((&mut n.mask, &mut n.mask_exclude, &mut n.mask_steps)),
                _ => None,
            }
        }
        let mut rows = vec![
            title(tr("Bones")),
            row_with(tr("From"), Some(tr("These bones and all those below them; none: the whole body")), self.bone_list(&format!("{key}-mask"), mask, place, name, |n| slots(n).map(|s| s.0), cx)),
            row_with(tr("Without"), Some(tr("These bones and all those below them stay out")), self.bone_list(&format!("{key}-without"), exclude, place, name, |n| slots(n).map(|s| s.1), cx)),
        ];
        if !mask.is_empty() {
            let change = on_node(place, name, |node, edit| slots(node).into_iter().for_each(|(.., steps)| *steps = number(edit).max(1.0) as u32));
            let options = NumberOptions { integer: true, min: Some(1.0), max: Some(16.0), ..Default::default() };
            rows.push(row_with(tr("Soft over"), Some(tr("Bones over which it grows to full: 1 is a sharp edge, 3 a softer back")), self.number(&format!("{key}-steps"), steps as f32, options, change, window, cx)));
        }
        rows
    }

    /// What a node or a state plays. `set` changes its motion.
    fn motion_rows(&mut self, key: &str, motion: &Motion, inside: Option<Place>, set: impl Fn(&mut AnimGraphDef, &dyn Fn(&mut Motion)) + Clone + 'static, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let with = {
            let set = set.clone();
            move |change: fn(&mut Motion, &FieldEdit)| -> Change {
                let set = set.clone();
                Rc::new(move |def: &mut AnimGraphDef, edit: &FieldEdit| {
                    set(def, &|motion| change(motion, edit));
                    Ok(())
                })
            }
        };
        match motion {
            Motion::Clip(clip) => {
                let pick = with(|motion, edit| *motion = Motion::Clip(text(edit)));
                rows.push(row(tr("Clip"), self.choice(&format!("{key}-clip"), clip, self.clips_of(cx), pick, cx)));
                let first = clip.clone();
                let param = self.params_of(&["float"], None, cx).first().map(|(_, name)| name.clone());
                let set = set.clone();
                let to_space: Change = Rc::new(move |def, _| {
                    let param = param.clone().unwrap_or_else(|| anim_edit::float_param(def, "speed"));
                    set(def, &|motion| *motion = Motion::BlendSpace1D { param: param.clone(), points: vec![(0.0, first.clone())] });
                    Ok(())
                });
                rows.push(self.add_button(&format!("{key}-to-space"), tr("Turn into a Blend Space"), to_space, cx));
            }
            Motion::BlendSpace1D { param, points } => {
                let pick = with(|motion, edit| {
                    if let Motion::BlendSpace1D { param, .. } = motion {
                        *param = text(edit);
                    }
                });
                rows.push(row(tr("Along"), self.choice(&format!("{key}-x"), param, self.params_of(&["float"], None, cx), pick, cx)));
                rows.push(quiet(trf("{count} clips", &[("count", &points.len())]).into()));
                let flat = with(|motion, _| {
                    if let Motion::BlendSpace1D { param, points } = motion {
                        *motion = Motion::BlendSpace2D { x: param.clone(), y: param.clone(), points: points.iter().map(|(x, clip)| ((*x, 0.0), clip.clone())).collect() };
                    }
                });
                rows.push(self.add_button(&format!("{key}-to-2d"), tr("Add a Second Axis"), flat, cx));
            }
            Motion::BlendSpace2D { x, y, points } => {
                let pick_x = with(|motion, edit| {
                    if let Motion::BlendSpace2D { x, .. } = motion {
                        *x = text(edit);
                    }
                });
                let pick_y = with(|motion, edit| {
                    if let Motion::BlendSpace2D { y, .. } = motion {
                        *y = text(edit);
                    }
                });
                rows.push(row(tr("Horizontal"), self.choice(&format!("{key}-x"), x, self.params_of(&["float"], None, cx), pick_x, cx)));
                rows.push(row(tr("Vertical"), self.choice(&format!("{key}-y"), y, self.params_of(&["float"], None, cx), pick_y, cx)));
                rows.push(quiet(trf("{count} clips", &[("count", &points.len())]).into()));
            }
            Motion::Graph(_) => rows.push(quiet(motion_label(motion).into())),
        }
        if let Some(inside) = inside {
            let session = self.session.clone();
            let label = if matches!(motion, Motion::Graph(_)) { tr("Open the Graph") } else { tr("Open the Blend Space") };
            let open = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| session.update(cx, |s, cx| s.go(inside.clone(), cx));
            rows.push(div().px_2().py_1().child(Button::new(SharedString::from(format!("{key}-open"))).label(label).small().on_click(open)).into_any_element());
        }
        let _ = window;
        rows
    }

    fn speed_rows(&mut self, key: &str, (speed, param, sync): (f32, &str, Option<&str>), set: impl Fn(&mut AnimGraphDef, &dyn Fn(&mut f32, &mut String, &mut String)) + Clone + 'static, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let with = |change: fn(&mut f32, &mut String, &mut String, &FieldEdit)| -> Change {
            let set = set.clone();
            Rc::new(move |def: &mut AnimGraphDef, edit: &FieldEdit| {
                set(def, &|speed, param, sync| change(speed, param, sync, edit));
                Ok(())
            })
        };
        let options = NumberOptions { min: Some(0.0), ..Default::default() }.slider(0.0, 3.0, 1.0);
        let field = self.number(&format!("{key}-speed"), speed, options, with(|speed, _, _, edit| *speed = number(edit)), window, cx);
        let times = self.choice(&format!("{key}-speed-param"), param, self.params_of(&["float"], Some(tr("Nothing")), cx), with(|_, param, _, edit| *param = text(edit)), cx);
        let mut rows = vec![title(tr("Time")), row(tr("Speed"), field), row_with(tr("Times"), Some(tr("A parameter that multiplies the speed")), times)];
        if let Some(sync) = sync {
            let group = self.text(&format!("{key}-sync"), sync, &tr("None"), with(|_, _, sync, edit| *sync = text(edit).trim().to_owned()), window, cx);
            let hint = tr("Everything with the same group keeps the same point of the cycle, also in other layers and states: the steps land together");
            rows.push(row_with(tr("In step with"), Some(hint), group));
        }
        rows
    }

    fn node_rows(&mut self, place: &Place, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let Some(node) = place.graph(&def).and_then(|graph| graph.node(name)).cloned() else { return Vec::new() };
        let key = format!("node-{}-{name}", place.text());
        let mut rows = vec![title(tr_dyn(node.node.title()))];
        let rename: Change = {
            let (place, old) = (place.clone(), name.to_owned());
            Rc::new(move |def, edit| anim_edit::rename_node(def, &place, &old, &text(edit)))
        };
        rows.push(row(tr("Name"), self.text(&format!("{key}-name"), name, "", rename, window, cx)));
        let bone = |this: &Self, id: &str, now: &str, change: Change, cx: &mut Context<Self>| this.choice(&format!("{key}-{id}"), now, this.bones_of(None, cx), change, cx);
        match &node.node {
            NodeKind::RestPose => rows.push(quiet(tr("The model as it is in its file."))),
            NodeKind::Play(play) => {
                let motion = {
                    let (place, name) = (place.clone(), name.to_owned());
                    move |def: &mut AnimGraphDef, change: &dyn Fn(&mut Motion)| {
                        if let Some(NodeKind::Play(play)) = place.graph_mut(def).and_then(|g| g.node_mut(&name)).map(|n| &mut n.node) {
                            change(&mut play.motion);
                        }
                    }
                };
                rows.extend(self.motion_rows(&key, &play.motion, place.enter(&def, name), motion, window, cx));
                let time = {
                    let (place, name) = (place.clone(), name.to_owned());
                    move |def: &mut AnimGraphDef, change: &dyn Fn(&mut f32, &mut String, &mut String)| {
                        if let Some(NodeKind::Play(play)) = place.graph_mut(def).and_then(|g| g.node_mut(&name)).map(|n| &mut n.node) {
                            change(&mut play.speed, &mut play.speed_param, &mut play.sync);
                        }
                    }
                };
                rows.extend(self.speed_rows(&key, (play.speed, &play.speed_param, Some(&play.sync)), time, window, cx));
            }
            NodeKind::StateMachine(machine) => {
                rows.push(quiet(trf("{states} states, {transitions} transitions. It starts in {first}.", &[("states", &machine.states.len()), ("transitions", &machine.transitions.len()), ("first", &machine.default_state)]).into()));
                if let Some(inside) = place.enter(&def, name) {
                    let session = self.session.clone();
                    let open = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| session.update(cx, |s, cx| s.go(inside.clone(), cx));
                    rows.push(div().px_2().py_1().child(Button::new("anim-open-machine").label(tr("Open the State Machine")).small().on_click(open)).into_any_element());
                }
            }
            NodeKind::Blend(blend) => {
                rows.extend(self.weight_rows(&key, (blend.weight, &blend.weight_by, Some(blend.fade)), place, name, window, cx));
                rows.extend(self.mask_rows(&key, (&blend.mask, &blend.mask_exclude, blend.mask_steps), place, name, window, cx));
            }
            NodeKind::Additive(additive) => {
                rows.extend(self.weight_rows(&key, (additive.weight, &additive.weight_by, Some(additive.fade)), place, name, window, cx));
                rows.extend(self.mask_rows(&key, (&additive.mask, &additive.mask_exclude, additive.mask_steps), place, name, window, cx));
                rows.push(title(tr("Reference")));
                let mut clips = self.clips_of(cx);
                clips.insert(0, (tr("First frame of each clip"), String::new()));
                let pick = on_node(place, name, |node, edit| {
                    if let NodeKind::Additive(additive) = node {
                        let clip = text(edit);
                        additive.reference = (!clip.is_empty()).then(|| (clip, additive.reference.as_ref().map_or(0.0, |r| r.1)));
                    }
                });
                let now = additive.reference.as_ref().map(|r| r.0.clone()).unwrap_or_default();
                rows.push(row_with(tr("Pose"), Some(tr("What differs from this pose is added")), self.choice(&format!("{key}-ref"), &now, clips, pick, cx)));
                if let Some((_, second)) = &additive.reference {
                    let at = on_node(place, name, |node, edit| {
                        if let NodeKind::Additive(additive) = node {
                            additive.reference.iter_mut().for_each(|r| r.1 = number(edit));
                        }
                    });
                    rows.push(row(tr("At"), self.number(&format!("{key}-ref-at"), *second, seconds(), at, window, cx)));
                }
            }
            NodeKind::Inertialization(inertia) => {
                let change = on_node(place, name, |node, edit| {
                    if let NodeKind::Inertialization(inertia) = node {
                        inertia.duration = number(edit);
                    }
                });
                rows.push(row(tr("Absorbs in"), self.number(&format!("{key}-duration"), inertia.duration, seconds(), change, window, cx)));
                rows.push(quiet(tr("For the transitions of 0 seconds and the blends without a fade that come before it.")));
            }
            NodeKind::SavedPose(saved) => {
                let nodes = def.graph.nodes.iter().map(|n| (SharedString::from(n.name.clone()), n.name.clone())).collect();
                let pick = on_node(place, name, |node, edit| {
                    if let NodeKind::SavedPose(saved) = node {
                        saved.node = text(edit);
                    }
                });
                rows.push(row(tr("Pose of"), self.choice(&format!("{key}-of"), &saved.node, nodes, pick, cx)));
            }
            NodeKind::MotionMatching(matching) => {
                fn of(node: &mut NodeKind) -> Option<&mut MotionMatchingDef> {
                    if let NodeKind::MotionMatching(matching) = node { Some(matching) } else { None }
                }
                let sets = def.motion_sets.iter().map(|set| (SharedString::from(set.name.clone()), set.name.clone())).collect();
                let pick = on_node(place, name, |node, edit| of(node).into_iter().for_each(|m| m.set = text(edit)));
                rows.push(row_with(tr("Motion set"), Some(tr("The recorded movement it searches")), self.choice(&format!("{key}-set"), &matching.set, sets, pick, cx)));
                if let Some(index) = def.motion_sets.iter().position(|set| set.name == matching.set) {
                    let open = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.session.update(cx, |s, cx| s.select(Selection::MotionSet(index), cx)));
                    rows.push(div().px_2().py_1().child(Button::new("anim-open-set").label(tr("Edit the Motion Set")).small().on_click(open)).into_any_element());
                }
                rows.push(title(tr("Search")));
                type Slot = fn(&mut MotionMatchingDef) -> &mut f32;
                let measures: [(&str, SharedString, SharedString, f32, NumberOptions, Slot); 4] = [
                    ("every", tr("Every"), tr("How often it looks for a better pose. A sudden change of direction does not wait"), matching.every, seconds(), |m| &mut m.every),
                    ("blend", tr("Blend"), tr("How long it takes to go from a pose to another"), matching.blend, seconds(), |m| &mut m.blend),
                    ("keep", tr("Keep"), tr("How much better another pose must be to leave the one that plays: more jumps less, and answers later"), matching.keep, unit(), |m| &mut m.keep),
                    ("stretch", tr("Stretch"), tr("How much slower or faster the clips can go to follow the speed of the character, when they do not move it themselves"), matching.stretch, unit(), |m| &mut m.stretch),
                ];
                for (id, label, hint, value, options, slot) in measures {
                    let change = on_node(place, name, move |node, edit| of(node).into_iter().for_each(|m| *slot(m) = number(edit)));
                    rows.push(row_with(label, Some(hint), self.number(&format!("{key}-{id}"), value, options, change, window, cx)));
                }
                let tags: Vec<(SharedString, String)> =
                    def.motion_set(&matching.set).map(|set| set.tags().into_iter().map(|tag| (SharedString::from(tag.to_owned()), tag.to_owned())).collect()).unwrap_or_default();
                rows.push(title(tr("Tags")));
                if tags.is_empty() {
                    rows.push(quiet(tr("Give a tag to a part of a clip in the motion set, then a parameter can ask for it: a crouch, a tired walk.")));
                }
                for (index, rule) in matching.rules.iter().enumerate() {
                    let tag = on_node(place, name, move |node, edit| of(node).and_then(|m| m.rules.get_mut(index)).into_iter().for_each(|r| r.tag = text(edit)));
                    let param = on_node(place, name, move |node, edit| of(node).and_then(|m| m.rules.get_mut(index)).into_iter().for_each(|r| r.param = text(edit)));
                    let remove = on_node(place, name, move |node, _| of(node).filter(|m| index < m.rules.len()).into_iter().for_each(|m| drop(m.rules.remove(index))));
                    let tag = self.choice(&format!("{key}-rule-{index}-tag"), &rule.tag, tags.clone(), tag, cx);
                    let param = self.choice(&format!("{key}-rule-{index}-param"), &rule.param, self.params_of(&["bool", "float"], None, cx), param, cx);
                    let remove = self.button(&format!("{key}-rule-{index}-x"), "trash", tr("Remove"), remove, cx);
                    rows.push(div().flex().items_center().gap_1().px_2().py(px(2.)).child(tag).child(div().text_xs().child(tr("while"))).child(param).child(remove).into_any_element());
                }
                if let Some((_, first)) = tags.first().cloned() {
                    let param = self.params_of(&["bool"], None, cx).first().map(|(_, name)| name.clone());
                    let (place, name) = (place.clone(), name.to_owned());
                    let add: Change = Rc::new(move |def, _| {
                        let param = param.clone().unwrap_or_else(|| {
                            let index = anim_edit::add_param(def, ParamValue::Bool(false));
                            def.parameters[index].name.clone()
                        });
                        let node = place.graph_mut(def).and_then(|graph| graph.node_mut(&name));
                        node.and_then(|node| of(&mut node.node)).into_iter().for_each(|m| m.rules.push(TagRule { tag: first.clone(), param: param.clone() }));
                        Ok(())
                    });
                    rows.push(self.add_button(&format!("{key}-rule-add"), tr("Ask for a Tag"), add, cx));
                }
                let path = if place.text().is_empty() { name.to_owned() } else { format!("{}/{name}", place.text()) };
                rows.extend(self.matching_rows(&path, cx));
            }
            NodeKind::TwoBoneIk(ik) => {
                rows.push(title(tr("Chain")));
                for (id, label, now, slot) in [("root", tr("First bone"), &ik.root, 0), ("mid", tr("Middle bone"), &ik.mid, 1), ("tip", tr("End"), &ik.tip, 2)] {
                    let pick = on_node(place, name, move |node, edit| {
                        if let NodeKind::TwoBoneIk(ik) = node {
                            *[&mut ik.root, &mut ik.mid, &mut ik.tip][slot] = text(edit);
                        }
                    });
                    rows.push(row(label, bone(self, id, now, pick, cx)));
                }
                rows.push(title(tr("Target")));
                let mut targets: Vec<(SharedString, String)> = self.params_of(&["target"], None, cx).into_iter().map(|(label, name)| (label, format!("param {name}"))).collect();
                targets.extend(self.bones_of(None, cx).into_iter().map(|(label, name)| (trf("Bone: {bone}", &[("bone", &label.trim())]).into(), format!("bone {name}"))));
                let now = match &ik.target {
                    IkTarget::Param(param) => format!("param {param}"),
                    IkTarget::Bone { bone, .. } => format!("bone {bone}"),
                };
                let pick = on_node(place, name, |node, edit| {
                    if let (NodeKind::TwoBoneIk(ik), Some((what, name))) = (node, text(edit).split_once(' ')) {
                        ik.target = if what == "param" { IkTarget::Param(name.to_owned()) } else { IkTarget::Bone { bone: name.to_owned(), offset: (0.0, 0.0, 0.0) } };
                    }
                });
                rows.push(row_with(tr("Reaches"), Some(tr("A Target parameter that the game sets, or another bone of the character")), self.choice(&format!("{key}-target"), &now, targets, pick, cx)));
                if let IkTarget::Bone { offset, .. } = &ik.target {
                    fn slot(node: &mut NodeKind) -> Option<&mut (f32, f32, f32)> {
                        match node {
                            NodeKind::TwoBoneIk(TwoBoneIkDef { target: IkTarget::Bone { offset, .. }, .. }) => Some(offset),
                            _ => None,
                        }
                    }
                    rows.push(row(tr("Offset"), self.vector(&format!("{key}-offset"), *offset, free(), place, name, slot, window, cx)));
                }
                fn pole(node: &mut NodeKind) -> Option<&mut (f32, f32, f32)> {
                    if let NodeKind::TwoBoneIk(ik) = node { Some(&mut ik.pole) } else { None }
                }
                rows.push(row_with(tr("Bends to"), Some(tr("Where the elbow or the knee points, from the character: X forward, Y right, Z up")), self.vector(&format!("{key}-pole"), ik.pole, free(), place, name, pole, window, cx)));
                let turns = [("Follow", tr("With the chain")), ("Keep", tr("As in the animation")), ("Target", tr("As the target"))];
                let pick = on_node(place, name, |node, edit| {
                    if let NodeKind::TwoBoneIk(ik) = node {
                        ik.tip_rotation = match text(edit).as_str() {
                            "Keep" => TipRotation::Keep,
                            "Target" => TipRotation::Target,
                            _ => TipRotation::Follow,
                        };
                    }
                });
                let now = format!("{:?}", ik.tip_rotation);
                rows.push(row(tr("The end turns"), self.choice(&format!("{key}-tip-rotation"), &now, turns.map(|(value, label)| (label, value.to_owned())).to_vec(), pick, cx)));
                rows.extend(self.weight_rows(&key, (ik.weight, &ik.weight_by, Some(ik.fade)), place, name, window, cx));
            }
            NodeKind::LookAt(look) => {
                fn of(node: &mut NodeKind) -> Option<&mut oxide_protocol::animation::LookAtDef> {
                    if let NodeKind::LookAt(look) = node { Some(look) } else { None }
                }
                let pick = on_node(place, name, |node, edit| of(node).into_iter().for_each(|look| look.target = text(edit)));
                rows.push(row_with(tr("Target"), Some(tr("A Target parameter that the game sets")), self.choice(&format!("{key}-target"), &look.target, self.params_of(&["target"], None, cx), pick, cx)));
                rows.push(row(tr("Offset"), self.vector(&format!("{key}-offset"), look.offset, free(), place, name, |n| of(n).map(|l| &mut l.offset), window, cx)));
                let angle = on_node(place, name, |node, edit| of(node).into_iter().for_each(|look| look.max_angle = number(edit)));
                rows.push(row_with(tr("At most"), Some(tr("The largest angle from the front of the character")), self.number(&format!("{key}-angle"), look.max_angle, NumberOptions { unit: Some("°"), ..NumberOptions::range(0.0, 180.0) }, angle, window, cx)));
                rows.push(title(tr("Bones")));
                rows.push(quiet(tr("From the back to the head, each with its part of the turn.")));
                for (index, (bone_name, share)) in look.bones.iter().enumerate() {
                    let pick = on_node(place, name, move |node, edit| of(node).and_then(|l| l.bones.get_mut(index)).into_iter().for_each(|b| b.0 = text(edit)));
                    let part = on_node(place, name, move |node, edit| of(node).and_then(|l| l.bones.get_mut(index)).into_iter().for_each(|b| b.1 = number(edit)));
                    let remove = on_node(place, name, move |node, _| of(node).filter(|l| index < l.bones.len()).into_iter().for_each(|l| drop(l.bones.remove(index))));
                    let label = bone(self, &format!("bone-{index}"), bone_name, pick, cx);
                    let share = self.number(&format!("{key}-share-{index}"), *share, unit(), part, window, cx);
                    let remove = self.button(&format!("{key}-bone-{index}-x"), "trash", tr("Remove"), remove, cx);
                    rows.push(div().flex().items_center().gap_1().px_2().py(px(2.)).child(label).child(share).child(remove).into_any_element());
                }
                let add = on_node(place, name, |node, edit| of(node).into_iter().for_each(|l| l.bones.push((text(edit), 0.5))));
                rows.push(row(tr("Add"), bone(self, "bone-add", "", add, cx)));
                rows.extend(self.weight_rows(&key, (look.weight, &look.weight_by, Some(look.smoothing)), place, name, window, cx));
            }
            NodeKind::FootIk(feet) => {
                fn of(node: &mut NodeKind) -> Option<&mut oxide_protocol::animation::FootIkDef> {
                    if let NodeKind::FootIk(feet) = node { Some(feet) } else { None }
                }
                rows.push(title(tr("Bones")));
                let pick = on_node(place, name, |node, edit| of(node).into_iter().for_each(|f| f.pelvis = text(edit)));
                rows.push(row(tr("Pelvis"), bone(self, "pelvis", &feet.pelvis, pick, cx)));
                for (index, leg) in feet.legs.iter().enumerate() {
                    for (part, (label, now)) in [(tr("Thigh"), &leg.thigh), (tr("Calf"), &leg.calf), (tr("Foot"), &leg.foot)].into_iter().enumerate() {
                        let pick = on_node(place, name, move |node, edit| {
                            if let Some(leg) = of(node).and_then(|f| f.legs.get_mut(index)) {
                                *[&mut leg.thigh, &mut leg.calf, &mut leg.foot][part] = text(edit);
                            }
                        });
                        let label: SharedString = format!("{label} {}", index + 1).into();
                        rows.push(row(label, bone(self, &format!("leg-{index}-{part}"), now, pick, cx)));
                    }
                }
                let add = on_node(place, name, |node, _| of(node).into_iter().for_each(|f| f.legs.push(LegDef::default())));
                let remove = on_node(place, name, |node, _| of(node).into_iter().for_each(|f| drop(f.legs.pop())));
                rows.push(div().flex().child(self.add_button(&format!("{key}-leg-add"), tr("Add a Leg"), add, cx)).when(!feet.legs.is_empty(), |d| d.child(self.add_button(&format!("{key}-leg-x"), tr("Remove the Last"), remove, cx))).into_any_element());
                rows.push(title(tr("Ground")));
                type Slot = fn(&mut oxide_protocol::animation::FootIkDef) -> &mut f32;
                let measures: [(&str, SharedString, SharedString, f32, Slot); 6] = [
                    ("above", tr("Steps up to"), tr("How far above the foot the ground is searched from: higher steps are not seen"), feet.ray_above, |f| &mut f.ray_above),
                    ("below", tr("Holes down to"), tr("How far below the feet the ground is searched"), feet.ray_below, |f| &mut f.ray_below),
                    ("drop", tr("Pelvis down by"), tr("How much the pelvis can go down for the lower foot"), feet.max_pelvis_drop, |f| &mut f.max_pelvis_drop),
                    ("raise", tr("Foot up by"), tr("How much a foot can go up from the animation"), feet.max_foot_raise, |f| &mut f.max_foot_raise),
                    ("hold", tr("Hold within"), tr("A foot that stands still in the animation stays where it is on the ground, until it is this far from the pose. 0: it slides with the pose"), feet.hold, |f| &mut f.hold),
                    ("tilt", tr("Foot turns by"), tr("The largest angle of the foot on a slope"), feet.max_foot_angle, |f| &mut f.max_foot_angle),
                ];
                for (id, label, hint, value, slot) in measures {
                    let change = on_node(place, name, move |node, edit| of(node).into_iter().for_each(|f| *slot(f) = number(edit)));
                    let options = if id == "tilt" { NumberOptions { unit: Some("°"), ..NumberOptions::range(0.0, 90.0) } } else { metres() };
                    rows.push(row_with(label, Some(hint), self.number(&format!("{key}-{id}"), value, options, change, window, cx)));
                }
                rows.extend(self.weight_rows(&key, (feet.weight, &feet.weight_by, Some(feet.smoothing)), place, name, window, cx));
            }
        }
        rows
    }

    fn state_rows(&mut self, place: &Place, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let Some(machine) = place.states(&def) else { return Vec::new() };
        let Some(state) = machine.state(name).cloned() else { return Vec::new() };
        let key = format!("state-{}-{name}", place.text());
        let rename: Change = {
            let (place, old) = (place.clone(), name.to_owned());
            Rc::new(move |def, edit| place.states_mut(def).map_or(Ok(()), |machine| anim_edit::rename_state(machine, &old, &text(edit))))
        };
        let mut rows = vec![title(tr("State")), row(tr("Name"), self.text(&format!("{key}-name"), name, "", rename, window, cx))];
        let is_first = machine.default_state == name;
        let first: Change = {
            let (place, name) = (place.clone(), name.to_owned());
            Rc::new(move |def, _| {
                place.states_mut(def).into_iter().for_each(|machine| machine.default_state.clone_from(&name));
                Ok(())
            })
        };
        rows.push(row_with(tr("Starts here"), Some(tr("The state machine begins with this state")), self.check(&format!("{key}-first"), is_first, first, cx)));
        rows.push(title(tr("Plays")));
        let set = {
            let (place, name) = (place.clone(), name.to_owned());
            move |def: &mut AnimGraphDef, change: &dyn Fn(&mut Motion)| {
                if let Some(state) = place.states_mut(def).and_then(|m| m.states.iter_mut().find(|s| s.name == name)) {
                    change(&mut state.motion);
                }
            }
        };
        rows.extend(self.motion_rows(&key, &state.motion, place.enter(&def, name), set, window, cx));
        if !matches!(state.motion, Motion::Graph(_)) {
            let change = on_state(place, name, |state, _| anim_edit::state_to_graph(state));
            rows.push(self.add_button(&format!("{key}-to-graph"), tr("Turn into a Graph"), change, cx));
        }
        let time = {
            let (place, name) = (place.clone(), name.to_owned());
            move |def: &mut AnimGraphDef, change: &dyn Fn(&mut f32, &mut String, &mut String)| {
                if let Some(state) = place.states_mut(def).and_then(|m| m.states.iter_mut().find(|s| s.name == name)) {
                    change(&mut state.speed, &mut state.speed_param, &mut state.sync);
                }
            }
        };
        let sync = (!matches!(state.motion, Motion::Graph(_))).then_some(state.sync.as_str());
        rows.extend(self.speed_rows(&key, (state.speed, &state.speed_param, sync), time, window, cx));
        for clip in state.motion.clips() {
            if let Some(index) = def.clips.iter().position(|c| c.name == clip) {
                rows.extend(self.clip_rows(index, &def.clips[index], false, window, cx));
            }
        }
        rows
    }

    fn transition_rows(&mut self, place: &Place, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let Some(machine) = place.states(&def) else { return Vec::new() };
        let Some(t) = machine.transitions.get(index).cloned() else { return Vec::new() };
        let key = format!("transition-{}-{index}", place.text());
        let states: Vec<(SharedString, String)> = machine.states.iter().map(|s| (SharedString::from(s.name.clone()), s.name.clone())).collect();
        let mut sources = states.clone();
        sources.insert(0, (tr("Any state"), ANY_STATE.to_owned()));
        let mut rows = vec![
            title(tr("Transition")),
            row(tr("From"), self.choice(&format!("{key}-from"), &t.from, sources, on_transition(place, index, |t, edit| t.from = text(edit)), cx)),
            row(tr("To"), self.choice(&format!("{key}-to"), &t.to, states, on_transition(place, index, |t, edit| t.to = text(edit)), cx)),
            title(tr("Fires When")),
        ];
        for (i, condition) in t.when.iter().enumerate() {
            let kind = def.param(&condition.param).map(|p| p.default);
            let pick: Change = {
                let place = place.clone();
                Rc::new(move |def, edit| {
                    let condition = def.param(&text(edit)).map(anim_edit::condition_for);
                    if let (Some(condition), Some(slot)) = (condition, place.states_mut(def).and_then(|m| m.transitions.get_mut(index)).and_then(|t| t.when.get_mut(i))) {
                        *slot = condition;
                    }
                    Ok(())
                })
            };
            let params = self.params_of(&["float", "bool", "trigger"], None, cx);
            let param = self.choice(&format!("{key}-when-{i}"), &condition.param, params, pick, cx);
            let tests = kind.map(anim_edit::tests_for).unwrap_or_default().into_iter().map(|test| (tr_dyn(test_label(test)), test_label(test).to_owned())).collect();
            let test = on_transition(place, index, move |t, edit| {
                if let Some(condition) = t.when.get_mut(i) {
                    // From one number to the other: the number stays.
                    let value = match condition.test {
                        Test::Greater(value) | Test::Less(value) => value,
                        _ => 0.5,
                    };
                    condition.test = match text(edit).as_str() {
                        ">" => Test::Greater(value),
                        "<" => Test::Less(value),
                        "is true" => Test::IsTrue,
                        "is false" => Test::IsFalse,
                        _ => Test::Triggered,
                    };
                }
            });
            let test = self.choice(&format!("{key}-test-{i}"), test_label(condition.test), tests, test, cx);
            let value = match condition.test {
                Test::Greater(value) | Test::Less(value) => {
                    let change = on_transition(place, index, move |t, edit| {
                        if let Some(Test::Greater(value) | Test::Less(value)) = t.when.get_mut(i).map(|c| &mut c.test) {
                            *value = number(edit);
                        }
                    });
                    Some(self.number(&format!("{key}-value-{i}"), value, free(), change, window, cx))
                }
                _ => None,
            };
            let remove = on_transition(place, index, move |t, _| {
                if i < t.when.len() {
                    anim_edit::remove_condition(t, i);
                }
            });
            let remove = self.button(&format!("{key}-when-{i}-x"), "trash", tr("Remove"), remove, cx);
            rows.push(div().flex().items_center().gap_1().px_2().py(px(2.)).child(param).child(test).children(value).child(remove).into_any_element());
        }
        let params = self.params_of(&["float", "bool", "trigger"], None, cx);
        if !params.is_empty() {
            let add: Change = {
                let place = place.clone();
                Rc::new(move |def, edit| {
                    let condition = def.param(&text(edit)).map(anim_edit::condition_for);
                    if let (Some(condition), Some(t)) = (condition, place.states_mut(def).and_then(|m| m.transitions.get_mut(index))) {
                        t.when.push(condition);
                    }
                    Ok(())
                })
            };
            rows.push(row(tr("Add"), self.choice(&format!("{key}-when-add"), "", params, add, cx)));
        }
        let exit = on_transition(place, index, |t, edit| t.exit_time = (number(edit) > 0.5).then_some(0.9));
        rows.push(row_with(tr("Exit time"), Some(tr("Waits until this part of the animation has played")), self.check(&format!("{key}-exit"), t.exit_time.is_some(), exit, cx)));
        if let Some(value) = t.exit_time {
            let change = on_transition(place, index, |t, edit| t.exit_time = Some(number(edit).clamp(0.0, 1.0)));
            rows.push(row(tr("After"), self.number(&format!("{key}-exit-at"), value, unit(), change, window, cx)));
        }
        rows.push(title(tr("How")));
        let duration = on_transition(place, index, |t, edit| t.duration = number(edit));
        rows.push(row(tr("Blend time"), self.number(&format!("{key}-duration"), t.duration, seconds(), duration, window, cx)));
        let how = on_transition(place, index, |t, edit| t.blend = if text(edit) == "Inertial" { TransitionBlend::Inertial } else { TransitionBlend::CrossFade });
        let choices = vec![(tr("Cross-fade"), "CrossFade".to_owned()), (tr("Inertial"), "Inertial".to_owned())];
        let hint = tr("Cross-fade plays both states, one into the other. Inertial plays only the new one and lets the old movement die out: better for quick changes");
        rows.push(row_with(tr("Blend"), Some(hint), self.choice(&format!("{key}-blend"), &format!("{:?}", t.blend), choices, how, cx)));
        rows.push(quiet(tr("The first transition of the list that can fire wins.")));
        let count = machine.transitions.len();
        let order = |by: isize| -> Change {
            let place = place.clone();
            Rc::new(move |def, _| {
                let to = index as isize + by;
                if let Some(machine) = place.states_mut(def).filter(|m| to >= 0 && (to as usize) < m.transitions.len()) {
                    machine.transitions.swap(index, to as usize);
                }
                Ok(())
            })
        };
        let up = (index > 0).then(|| self.add_button(&format!("{key}-up"), tr("Before"), order(-1), cx));
        let down = (index + 1 < count).then(|| self.add_button(&format!("{key}-down"), tr("After the Next"), order(1), cx));
        let place_told: SharedString = trf("Place {index} of {count}", &[("index", &(index + 1)), ("count", &count)]).into();
        rows.push(div().flex().items_center().child(quiet(place_told)).children(up).children(down).into_any_element());
        rows
    }

    fn point_rows(&mut self, place: &Place, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let key = format!("point-{}-{index}", place.text());
        let (axes, at, clip) = match place.motion(&def) {
            Some(Motion::BlendSpace1D { param, points }) if index < points.len() => (vec![param.clone()], [points[index].0, 0.0], points[index].1.clone()),
            Some(Motion::BlendSpace2D { x, y, points }) if index < points.len() => (vec![x.clone(), y.clone()], [points[index].0.0, points[index].0.1], points[index].1.clone()),
            _ => return Vec::new(),
        };
        let pick: Change = {
            let place = place.clone();
            Rc::new(move |def, edit| {
                match place.motion_mut(def) {
                    Some(Motion::BlendSpace1D { points, .. }) => points.get_mut(index).into_iter().for_each(|p| p.1 = text(edit)),
                    Some(Motion::BlendSpace2D { points, .. }) => points.get_mut(index).into_iter().for_each(|p| p.1 = text(edit)),
                    _ => {}
                }
                Ok(())
            })
        };
        let mut rows = vec![title(tr("Clip in the Blend Space")), row(tr("Clip"), self.choice(&format!("{key}-clip"), &clip, self.clips_of(cx), pick, cx))];
        for (axis, name) in axes.into_iter().enumerate() {
            let place = place.clone();
            let change: Change = Rc::new(move |def, edit| {
                let mut to = at;
                to[axis] = number(edit);
                place.motion_mut(def).into_iter().for_each(|motion| set_point(motion, index, to));
                Ok(())
            });
            rows.push(row(name.into(), self.number(&format!("{key}-{axis}"), at[axis], free(), change, window, cx)));
        }
        if let Some(clip) = def.clips.iter().position(|c| c.name == clip) {
            rows.extend(self.clip_rows(clip, &def.clips[clip], false, window, cx));
        }
        let remove: Change = {
            let place = place.clone();
            Rc::new(move |def, _| place.motion_mut(def).map_or(Ok(()), |motion| remove_point(motion, index)))
        };
        rows.push(self.add_button(&format!("{key}-x"), tr("Take It Out"), remove, cx));
        rows
    }

    /// `whole`: with its events and curves.
    fn clip_rows(&mut self, index: usize, clip: &ClipDef, whole: bool, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let key = format!("clip-{index}");
        let flag = |slot: fn(&mut ClipDef) -> &mut bool| on_clip(index, move |clip, edit| *slot(clip) = number(edit) > 0.5);
        let speed = NumberOptions { min: Some(0.01), ..Default::default() }.slider(0.1, 3.0, 1.0);
        let mut rows = vec![
            title(SharedString::from(trf("Clip: {name}", &[("name", &clip.name)]))),
            row(tr("Loop"), self.check(&format!("{key}-loop"), clip.looping, flag(|c| &mut c.looping), cx)),
            row_with(tr("Root motion"), Some(tr("The movement of the root bone moves the character")), self.check(&format!("{key}-root"), clip.root_motion, flag(|c| &mut c.root_motion), cx)),
            row_with(tr("Retarget"), Some(tr("The clip was made for another humanoid: it is adapted to this one")), self.check(&format!("{key}-retarget"), clip.retarget, flag(|c| &mut c.retarget), cx)),
            row(tr("Speed"), self.number(&format!("{key}-speed"), clip.speed, speed, on_clip(index, |c, edit| c.speed = number(edit)), window, cx)),
        ];
        if !whole {
            return rows;
        }
        rows.push(title(tr("Events")));
        for (i, event) in clip.events.iter().enumerate() {
            let time = on_clip(index, move |c, edit| c.events.get_mut(i).into_iter().for_each(|e| e.time = number(edit)));
            let name = on_clip(index, move |c, edit| c.events.get_mut(i).into_iter().for_each(|e| e.name = text(edit)));
            let remove = on_clip(index, move |c, _| if i < c.events.len() { drop(c.events.remove(i)) });
            let line = div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(2.))
                .child(div().w(px(90.)).flex_none().child(self.number(&format!("{key}-event-{i}-t"), event.time, seconds(), time, window, cx)))
                .child(self.text(&format!("{key}-event-{i}-n"), &event.name, &tr("Name"), name, window, cx))
                .child(self.button(&format!("{key}-event-{i}-x"), "trash", tr("Remove"), remove, cx));
            rows.push(line.into_any_element());
        }
        let now = self.session.read(cx).frame.as_ref().map_or(0.0, |frame| (frame.time * 1000.0).round() / 1000.0);
        let add = on_clip(index, move |c, _| c.events.push(EventDef { time: now, name: "event".into(), ..Default::default() }));
        rows.push(self.add_button(&format!("{key}-event-add"), tr("Add an Event Here"), add, cx));
        rows.push(title(tr("Curves")));
        rows.push(quiet(tr("Values that go with the clip: \"second value, second value\". The weight of a node can follow one.")));
        for (i, curve) in clip.curves.iter().enumerate() {
            let name = on_clip(index, move |c, edit| c.curves.get_mut(i).into_iter().for_each(|k| k.name = text(edit)));
            let keys: Change = Rc::new(move |def, edit| {
                let keys = parse_keys(&text(edit))?;
                if let Some(curve) = def.clips.get_mut(index).and_then(|c| c.curves.get_mut(i)) {
                    curve.keys = keys;
                }
                Ok(())
            });
            let remove = on_clip(index, move |c, _| if i < c.curves.len() { drop(c.curves.remove(i)) });
            let line = div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(2.))
                .child(self.text(&format!("{key}-curve-{i}-n"), &curve.name, &tr("Name"), name, window, cx))
                .child(self.text(&format!("{key}-curve-{i}-k"), &keys_text(&curve.keys), "0 0, 1 1", keys, window, cx))
                .child(self.button(&format!("{key}-curve-{i}-x"), "trash", tr("Remove"), remove, cx));
            rows.push(line.into_any_element());
        }
        let add = on_clip(index, |c, _| c.curves.push(CurveDef { name: "curve".into(), keys: vec![(0.0, 1.0)] }));
        rows.push(self.add_button(&format!("{key}-curve-add"), tr("Add a Curve"), add, cx));
        rows
    }

    /// What a motion matching node is doing, and where to send the character of the preview.
    fn matching_rows(&mut self, path: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let session = self.session.read(cx);
        let (steer, watching) = (session.steer, session.watch.is_some());
        let live = session.state().and_then(|state| state.matching.iter().find(|m| m.path == path)).cloned();
        let mut rows = Vec::new();
        if !watching {
            rows.push(title(tr("Try It")));
            let button = |id: &'static str, label: SharedString, to: [f32; 3], cx: &mut Context<Self>| {
                let click = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.session.update(cx, |s, cx| s.steer(to, cx)));
                ui::tool_button(id, label, steer == to, click)
            };
            let [speed, side, turn] = steer;
            let line = || div().flex().flex_wrap().gap_1().px_2().py(px(2.));
            // Another direction keeps the speed; the first one that is chosen walks.
            let moving = if speed > 0.0 { speed } else { 1.0 };
            let speeds = line()
                .child(button("mm-stand", tr("Stand"), [0.0, side, 0.0], cx))
                .child(button("mm-slow", tr("Slow Walk"), [0.8, side, turn], cx))
                .child(button("mm-walk", tr("Walk"), [1.4, side, turn], cx))
                .child(button("mm-run", tr("Run"), [3.5, side, turn], cx));
            let ways = line()
                .child(button("mm-ahead", tr("Ahead"), [moving, 0.0, turn], cx))
                .child(button("mm-right", tr("To the Right"), [moving, 90.0, turn], cx))
                .child(button("mm-back", tr("Back"), [moving, 180.0, turn], cx))
                .child(button("mm-left", tr("To the Left"), [moving, -90.0, turn], cx));
            let turns = line()
                .child(button("mm-turn-left", tr("Turn Left"), [speed, side, -90.0], cx))
                .child(button("mm-straight", tr("Straight"), [speed, side, 0.0], cx))
                .child(button("mm-turn-right", tr("Turn Right"), [speed, side, 90.0], cx));
            rows.extend([speeds, ways, turns].map(|line| line.into_any_element()));
        }
        let Some(live) = live else { return rows };
        rows.push(title(tr("Now")));
        rows.push(quiet(trf("{clip} at {time} s", &[("clip", &live.clip), ("time", &format!("{:.1}", live.time))]).into()));
        rows.push(quiet(trf("{jumps} jumps in {searches} searches", &[("jumps", &live.jumps), ("searches", &live.searches)]).into()));
        let all = live.costs.iter().sum::<f32>().max(1e-3);
        rows.push(row_with(
            tr("Distance"),
            Some(tr("How far the chosen pose was from what was wanted: 0 is the same. Under it, what it is made of")),
            div().text_xs().child(format!("{:.1}", live.cost)),
        ));
        for (label, cost) in COSTS.iter().zip(live.costs) {
            let bar = div().flex_1().h(px(8.)).rounded(px(2.)).bg(rgb(0x2a2a2a)).child(div().h_full().rounded(px(2.)).bg(rgb(0x2f8f7a)).w(gpui::relative((cost / all).clamp(0.0, 1.0))));
            rows.push(row(tr(label), div().flex().flex_1().items_center().gap_2().child(bar).child(div().w(px(34.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{cost:.1}")))));
        }
        rows
    }

    /// A motion set: its clips with their parts and tags, and what counts in the search.
    fn set_rows(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let Some(set) = def.motion_sets.get(index) else { return Vec::new() };
        let key = format!("set-{index}");
        let rename: Change = Rc::new(move |def, edit| anim_edit::rename_motion_set(def, index, &text(edit)));
        let mut rows = vec![title(tr("Motion Set")), row(tr("Name"), self.text(&format!("{key}-name"), &set.name, "", rename, window, cx))];
        let size = self.session.read(cx).info.as_ref().and_then(|info| info.motion_sets.iter().find(|size| size.name == set.name).cloned());
        if let Some(size) = size {
            let told = [("seconds", &format!("{:.0}", size.seconds) as &dyn std::fmt::Display), ("poses", &size.poses), ("size", &format!("{:.1}", size.bytes as f64 / 1e6))];
            rows.push(quiet(trf("{seconds} s, {poses} poses, {size} MB", &told).into()));
        }
        rows.push(title(tr("Clips")));
        if set.clips.is_empty() {
            rows.push(quiet(tr("Add the clips to search: some minutes of standing, walking, running, starts, stops and turns.")));
        }
        for (i, part) in set.clips.iter().enumerate() {
            let on = move |change: fn(&mut SetClipDef, &FieldEdit)| on_set(index, move |set, edit| set.clips.get_mut(i).into_iter().for_each(|part| change(part, edit)));
            let remove: Change = Rc::new(move |def, _| {
                anim_edit::remove_set_clip(def, index, i);
                Ok(())
            });
            let tag = on_set(index, move |set, _| set.clips.get_mut(i).into_iter().for_each(|part| part.tags.push(SetTagDef { name: TAG_NEVER.into(), from: 0.0, to: 0.0 })));
            let head = div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .pt_1()
                .child(div().flex_1().text_sm().overflow_hidden().text_ellipsis().child(part.clip.clone()))
                .child(self.button(&format!("{key}-{i}-tag-add"), "tag", tr("Tag a Part of It"), tag, cx))
                .child(self.button(&format!("{key}-{i}-x"), "trash", tr("Take Out of the Set"), remove, cx));
            rows.push(head.into_any_element());
            let from = self.number(&format!("{key}-{i}-from"), part.from, seconds(), on(|part, edit| part.from = number(edit)), window, cx);
            let to = self.number(&format!("{key}-{i}-to"), part.to, seconds(), on(|part, edit| part.to = number(edit)), window, cx);
            let span = div().flex().flex_1().items_center().gap_1().child(from).child(div().text_xs().child(tr("to"))).child(to);
            rows.push(row_with(tr("Part"), Some(tr("The seconds of the clip that are used. To 0: up to the end")), span));
            for (k, tag) in part.tags.iter().enumerate() {
                let on = move |change: fn(&mut SetTagDef, &FieldEdit)| {
                    on_set(index, move |set, edit| set.clips.get_mut(i).and_then(|part| part.tags.get_mut(k)).into_iter().for_each(|tag| change(tag, edit)))
                };
                let rename: Change = Rc::new(move |def, edit| anim_edit::rename_tag(def, index, i, k, &text(edit)));
                let remove: Change = Rc::new(move |def, _| {
                    anim_edit::remove_tag(def, index, i, k);
                    Ok(())
                });
                let line = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .child(self.text(&format!("{key}-{i}-tag-{k}-n"), &tag.name, &tr("Tag"), rename, window, cx))
                    .child(div().w(px(70.)).flex_none().child(self.number(&format!("{key}-{i}-tag-{k}-a"), tag.from, seconds(), on(|tag, edit| tag.from = number(edit)), window, cx)))
                    .child(div().w(px(70.)).flex_none().child(self.number(&format!("{key}-{i}-tag-{k}-b"), tag.to, seconds(), on(|tag, edit| tag.to = number(edit)), window, cx)))
                    .child(self.button(&format!("{key}-{i}-tag-{k}-x"), "trash", tr("Remove"), remove, cx));
                rows.push(line.into_any_element());
            }
        }
        rows.push(quiet(tr("The parts with the tag \"never\" are played through, but the search does not jump there.")));
        let mut others = self.clips_of(cx);
        others.retain(|(_, clip)| !set.clips.iter().any(|part| part.clip == *clip));
        if !others.is_empty() {
            let add = on_set(index, |set, edit| set.clips.push(SetClipDef { clip: text(edit), ..Default::default() }));
            rows.push(row(tr("Add"), self.choice(&format!("{key}-add"), "", others.clone(), add, cx)));
            let all = on_set(index, move |set, _| set.clips.extend(others.iter().map(|(_, clip)| SetClipDef { clip: clip.clone(), ..Default::default() })));
            rows.push(self.add_button(&format!("{key}-add-all"), tr("Add All the Others"), all, cx));
        }
        rows.push(title(tr("What Counts")));
        type Slot = fn(&mut SetWeights) -> &mut f32;
        let hints = [
            tr("The feet are where they were: more makes the jumps less visible"),
            tr("The feet go as fast as they went"),
            tr("The body goes as fast as it is wanted to"),
            tr("It goes where the character has to go: more answers sooner"),
            tr("It turns to where the character has to look"),
        ];
        let slots: [Slot; 5] = [|w| &mut w.feet_position, |w| &mut w.feet_velocity, |w| &mut w.hips_velocity, |w| &mut w.path_position, |w| &mut w.path_direction];
        for (((label, hint), value), slot) in COSTS.iter().zip(hints).zip(set.weights.all()).zip(slots) {
            let options = NumberOptions { min: Some(0.0), ..Default::default() }.slider(0.0, 3.0, 1.0);
            let change = on_set(index, move |set, edit| *slot(&mut set.weights) = number(edit));
            rows.push(row_with(tr(label), Some(hint), self.number(&format!("{key}-w-{label}"), value, options, change, window, cx)));
        }
        let ahead: Change = Rc::new(move |def, edit| {
            let moments = parse_moments(&text(edit))?;
            def.motion_sets.get_mut(index).into_iter().for_each(|set| set.ahead.clone_from(&moments));
            Ok(())
        });
        let now = set.ahead.iter().map(f32::to_string).collect::<Vec<_>>().join(", ");
        rows.push(row_with(tr("Looks ahead"), Some(tr("The moments, in seconds from now, when where it goes is compared")), self.text(&format!("{key}-ahead"), &now, "0.33, 0.67, 1", ahead, window, cx)));
        rows
    }

    fn param_rows(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let Some(param) = def.parameters.get(index) else { return Vec::new() };
        let key = format!("param-{index}");
        let rename: Change = Rc::new(move |def, edit| if index < def.parameters.len() { anim_edit::rename_param(def, index, &text(edit)) } else { Ok(()) });
        let mut rows = vec![title(tr("Parameter")), row(tr("Name"), self.text(&format!("{key}-name"), &param.name, "", rename, window, cx))];
        let set = |value: fn(&FieldEdit) -> ParamValue| -> Change {
            Rc::new(move |def, edit| {
                def.parameters.get_mut(index).into_iter().for_each(|p| p.default = value(edit));
                Ok(())
            })
        };
        match param.default {
            ParamValue::Float(value) => {
                let field = self.number(&format!("{key}-default"), value, free(), set(|edit| ParamValue::Float(number(edit))), window, cx);
                rows.push(row(tr("Default"), field));
            }
            ParamValue::Bool(on) => rows.push(row(tr("Default"), self.check(&format!("{key}-default"), on, set(|edit| ParamValue::Bool(number(edit) > 0.5)), cx))),
            ParamValue::Trigger => rows.push(quiet(tr("The game fires it: it lasts for one moment, and the first transition that waits for it takes it."))),
            ParamValue::Target => rows.push(quiet(tr("A point or an object that the game gives: until then, what uses it does nothing."))),
        }
        let used = anim_edit::users_of(&def, &param.name);
        let told = if used.is_empty() { tr("Nothing uses it yet.") } else { trf("Used by {who}", &[("who", &used.join(", "))]).into() };
        rows.push(quiet(told));
        rows
    }

    /// Nothing is chosen: the parameters, what can be added, and their live values.
    fn whole_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let def = self.def(cx);
        let mut rows = vec![title(tr("Parameters")), quiet(tr("What the game says to the animation: speed, on the ground, jump."))];
        for (index, param) in def.parameters.iter().enumerate() {
            let session = self.session.clone();
            rows.push(
                div()
                    .id(("anim-inspector-param", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(icons::icon("animation", param_color(param.default), 12.))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().text_xs().child(param.name.clone()))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr_dyn(param.default.kind())))
                    .on_click(move |_, _, cx| session.update(cx, |s, cx| s.select(Selection::Param(index), cx)))
                    .into_any_element(),
            );
        }
        let session = self.session.clone();
        let kinds = [(tr("Number"), ParamValue::Float(0.0)), (tr("On or off"), ParamValue::Bool(false)), (tr("Trigger"), ParamValue::Trigger), (tr("Target"), ParamValue::Target)];
        let add = Button::new("anim-inspector-add").label(SharedString::from(format!("{} ▾", tr("Add a Parameter")))).small().dropdown_menu(move |mut menu, _, _| {
            for (label, value) in kinds.clone() {
                let session = session.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| {
                        if let Some(index) = s.try_edit(|def| Ok(anim_edit::add_param(def, value)), cx) {
                            s.select(Selection::Param(index), cx);
                        }
                    })
                }));
            }
            menu
        });
        rows.push(div().px_2().py_1().child(add).into_any_element());
        let session = self.session.read(cx);
        if let Some(params) = session.state().map(|state| state.params.clone()).filter(|params| !params.is_empty()) {
            let info = session.info.clone();
            rows.push(title(tr("Try")));
            rows.push(div().px_2().py_1().child(params_view(self, &params, info.as_ref(), window, cx)).into_any_element());
        }
        rows
    }
}

impl ParamTarget for AnimInspectorPanel {
    fn sliders(&mut self) -> &mut ParamSliders {
        &mut self.sliders
    }

    fn send_param(&mut self, name: &str, value: Value, cx: &mut Context<Self>) {
        let params = [(name.to_owned(), value)].into_iter().collect();
        self.session.update(cx, |s, cx| s.set_params(params, cx));
    }

    fn points_from_character(&self, cx: &App) -> bool {
        self.session.read(cx).watch.is_none()
    }
}

fn param_color(value: ParamValue) -> u32 {
    match value {
        ParamValue::Float(_) => 0x8fce5a,
        ParamValue::Bool(_) => 0xd0503c,
        ParamValue::Trigger => 0xe8b04b,
        ParamValue::Target => 0x6cb6e8,
    }
}

impl FieldHost for AnimInspectorPanel {
    type Target = Change;

    fn fields(&mut self) -> &mut Fields<Change> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Change, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        if live {
            let target = target.clone();
            self.session.update(cx, |s, cx| s.drag_edit(|def| drop(target(def, &edit)), cx));
        } else {
            self.apply(target, edit, cx);
        }
    }
}

impl Render for AnimInspectorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(window, cx));
        let session = self.session.read(cx);
        let (place, selection, is_graph) = (session.place.clone(), session.selection.clone(), session.is_graph);
        let now = (place.clone(), selection.clone());
        if self.shown != now {
            self.shown = now;
            self.fields.retain(|_| false);
        }
        let mut rows = if session.def().is_none() {
            vec![quiet(tr("Loading…"))]
        } else {
            match &selection {
                Selection::Nodes(names) if names.len() == 1 => self.node_rows(&place, &names[0], window, cx),
                Selection::States(names) if names.len() == 1 => self.state_rows(&place, &names[0], window, cx),
                Selection::Nodes(names) | Selection::States(names) => vec![quiet(trf("{count} selected", &[("count", &names.len())]).into())],
                Selection::Transition(index) => self.transition_rows(&place, *index, window, cx),
                Selection::Point(index) => self.point_rows(&place, *index, window, cx),
                Selection::Param(index) => self.param_rows(*index, window, cx),
                Selection::Clip(index) => {
                    let clip = self.def(cx).clips.get(*index).cloned();
                    clip.map(|clip| self.clip_rows(*index, &clip, true, window, cx)).unwrap_or_default()
                }
                Selection::MotionSet(index) => self.set_rows(*index, window, cx),
                Selection::Comment(index) => {
                    let index = *index;
                    let comment = place.graph(&self.def(cx)).and_then(|graph| graph.comments.get(index)).map(|c| c.title.clone()).unwrap_or_default();
                    let at = place.clone();
                    let change: Change = Rc::new(move |def, edit| {
                        at.graph_mut(def).and_then(|g| g.comments.get_mut(index)).into_iter().for_each(|c| c.title = text(edit));
                        Ok(())
                    });
                    vec![title(tr("Comment")), row(tr("Title"), self.text(&format!("comment-{index}"), &comment, "", change, window, cx))]
                }
                Selection::Nothing if is_graph => self.whole_rows(window, cx),
                Selection::Nothing => vec![quiet(tr("Create a graph from this model to edit its animations."))],
            }
        };
        if let (Inside::Space { .. }, Selection::Nothing) = (&place.inside, &selection)
            && let Some(motion) = place.motion(&self.def(cx))
        {
            rows.insert(0, quiet(motion_label(motion).into()));
        }
        let can_delete = is_graph && !matches!(selection, Selection::Nothing | Selection::Point(_));
        if can_delete {
            let delete = cx.listener(|this: &mut Self, _: &gpui::ClickEvent, _, cx| this.session.update(cx, |s, cx| s.delete_selected(cx)));
            let button = Button::new("anim-inspector-delete").label(tr("Delete")).icon(icons::component("trash")).small().on_click(delete);
            rows.push(div().px_2().py_2().child(ui::with_tooltip("anim-inspector-delete-tip", button, actions::tip(&tr("Delete"), "edit.delete", cx))).into_any_element());
        }
        let refused = self.session.read(cx).refused.clone().filter(|text| !text.is_empty());
        div()
            .track_focus(&self.focus)
            .key_context("AnimGraph")
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.session.update(cx, |s, cx| s.undo(cx))))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.session.update(cx, |s, cx| s.redo(cx))))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| this.session.update(cx, |s, cx| s.save(cx))))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .children(refused.map(|text| div().px_2().py_1().text_xs().text_color(rgb(ui::WARN)).child(tr_dyn(&text))))
            .child(ui::scroll_column("anim-inspector", &self.scroll, move |column| column.children(rows)))
            .child(fields::scrub_listeners(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_of_a_curve_are_written_and_read() {
        let keys = vec![(0.0, 1.0), (0.4, 0.25)];
        assert_eq!(keys_text(&keys), "0 1, 0.4 0.25");
        assert_eq!(parse_keys("0.4 0.25,  0 1").unwrap(), keys, "in order of time");
        assert!(parse_keys("0.4").is_err() && parse_keys("a b").is_err());
        assert!(parse_keys("").unwrap().is_empty());
    }

    #[test]
    fn a_transition_is_told_in_words() {
        let condition = |param: &str, test| oxide_protocol::animation::Condition { param: param.into(), test };
        let t = TransitionDef { when: vec![condition("speed", Test::Greater(1.0)), condition("grounded", Test::IsFalse)], exit_time: Some(0.5), ..Default::default() };
        assert_eq!(transition_label(&t), "speed > 1 and grounded is false and after 50%");
    }

    #[test]
    fn a_change_to_what_is_gone_does_nothing() {
        let mut def = AnimGraphDef::default();
        let place = Place::machine(Vec::new(), "Body");
        for change in [on_node(&Place::default(), "Body", |_, _| panic!()), on_state(&place, "Idle", |_, _| panic!()), on_transition(&place, 0, |_, _| panic!()), on_clip(0, |_, _| panic!())] {
            change(&mut def, &FieldEdit::Number(1.0)).unwrap();
        }
        assert_eq!(def, AnimGraphDef::default());
    }
}
