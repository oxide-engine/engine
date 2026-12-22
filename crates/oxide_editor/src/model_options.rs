//! The import options of a model that the Import dialog, Import Settings and
//! the control API share: size, axes, what comes in, normals, collision.
//!
//! [`ModelChange`] reads them from JSON (`content.import`, `content.settings`,
//! `mesh.collision.set`); [`rows`] and [`collision_rows`] draw them, wherever
//! the settings live: the caller says how an [`Edit`] is applied.

use crate::i18n::{tr, trf};
use crate::ui;
use anyhow::{Context as _, Result, bail};
use gpui::{AnyElement, App, Entity, IntoElement, RenderOnce, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_project::collision::{DEFAULT_MAX_HULLS, MAX_HULLS_LIMIT};
use oxide_project::registry::DEFAULT_SMOOTHING_ANGLE;
use oxide_project::{CollisionMode, GltfSettings, ModelAxes, VectorSource};
use serde_json::Value;
use std::rc::Rc;

/// A change to the settings of a model.
pub type Edit = Rc<dyn Fn(&mut GltfSettings)>;
/// How whoever shows the options applies a change.
pub type Apply = Rc<dyn Fn(Edit, &mut App)>;

const SCALES: [f32; 5] = [0.01, 0.1, 1., 10., 100.];
const HULLS: [u32; 5] = [4, 8, 16, 32, 64];
const ANGLES: [f32; 4] = [30., 45., 60., 180.];
/// The smallest and the largest scale that can be asked for.
const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.0001..=10_000.;

/// The keys [`ModelChange::from_json`] reads.
pub const KEYS: [&str; 10] =
    ["scale", "axes", "turn", "animations", "materials", "normals", "smoothing_angle", "tangents", "collision", "max_hulls"];

/// A change of the options from the control API: outer `None` leaves an
/// option alone, inner `None` puts it back to its default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelChange {
    pub scale: Option<Option<f32>>,
    pub axes: Option<Option<ModelAxes>>,
    pub turn: Option<Option<u32>>,
    pub animations: Option<Option<bool>>,
    pub materials: Option<Option<bool>>,
    pub normals: Option<Option<VectorSource>>,
    pub smoothing_angle: Option<Option<f32>>,
    pub tangents: Option<Option<VectorSource>>,
    pub collision: Option<Option<CollisionMode>>,
    pub max_hulls: Option<Option<u32>>,
}

impl ModelChange {
    pub fn from_json(value: &Value) -> Result<Self> {
        /// The key with its parser: absent, null or a value.
        fn read<T>(value: &Value, key: &str, parse: impl Fn(&Value) -> Option<T>, wanted: &str) -> Result<Option<Option<T>>> {
            match value.get(key) {
                None => Ok(None),
                Some(Value::Null) => Ok(Some(None)),
                Some(found) => parse(found).map(|parsed| Some(Some(parsed))).with_context(|| format!("{key}: {wanted}, not {found}")),
            }
        }
        let number = |value: &Value| value.as_f64().map(|number| number as f32);
        let source = |value: &Value| VectorSource::from_key(value.as_str()?);
        let modes = CollisionMode::ALL.map(CollisionMode::key).join(", ");
        Ok(Self {
            scale: read(value, "scale", |v| number(v).filter(|scale| SCALE_RANGE.contains(scale)), "a number from 0.0001 to 10000")?
                .map(|scale| scale.filter(|scale| *scale != 1.)),
            axes: read(value, "axes", |v| ModelAxes::from_key(v.as_str()?), "y_up or z_up")?,
            turn: read(value, "turn", |v| v.as_u64().filter(|turn| matches!(turn, 0 | 90 | 180 | 270)).map(|turn| turn as u32), "0, 90, 180 or 270")?
                .map(|turn| turn.filter(|turn| *turn != 0)),
            animations: read(value, "animations", Value::as_bool, "true or false")?.map(|on| on.filter(|on| !on)),
            materials: read(value, "materials", Value::as_bool, "true or false")?.map(|on| on.filter(|on| !on)),
            normals: read(value, "normals", source, "file or compute")?.map(|from| from.filter(|from| *from != VectorSource::File)),
            smoothing_angle: read(value, "smoothing_angle", |v| number(v).filter(|angle| (0. ..=180.).contains(angle)), "degrees from 0 to 180")?,
            tangents: read(value, "tangents", source, "file or compute")?.map(|from| from.filter(|from| *from != VectorSource::File)),
            collision: read(value, "collision", |v| CollisionMode::from_key(v.as_str()?), &modes)?,
            max_hulls: read(
                value,
                "max_hulls",
                |v| v.as_u64().filter(|n| (1..=u64::from(MAX_HULLS_LIMIT)).contains(n)).map(|n| n as u32),
                &format!("a number from 1 to {MAX_HULLS_LIMIT}"),
            )?,
        })
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn apply(&self, gltf: &mut GltfSettings) {
        fn set<T: Clone>(slot: &mut T, value: &Option<T>) {
            if let Some(value) = value {
                *slot = value.clone();
            }
        }
        set(&mut gltf.scale, &self.scale);
        set(&mut gltf.axes, &self.axes);
        set(&mut gltf.turn, &self.turn);
        set(&mut gltf.animations, &self.animations);
        set(&mut gltf.materials, &self.materials);
        set(&mut gltf.normals, &self.normals);
        set(&mut gltf.smoothing_angle, &self.smoothing_angle);
        set(&mut gltf.tangents, &self.tangents);
        if self.collision.is_some() || self.max_hulls.is_some() {
            let collision = gltf.collision.get_or_insert_default();
            set(&mut collision.mode, &self.collision);
            set(&mut collision.max_hulls, &self.max_hulls);
        }
    }
}

/// The model options among `params`, for an asset of another kind: an error.
pub fn refuse(params: &Value) -> Result<()> {
    // `axes` belongs to splats too, with other values.
    if let Some(key) = KEYS.iter().find(|key| **key != "axes" && params.get(**key).is_some()) {
        bail!("{key} applies to models (glTF, GLB) only");
    }
    Ok(())
}

/// The name of a collision mode in the interface.
pub fn mode_label(mode: CollisionMode) -> SharedString {
    tr(match mode {
        CollisionMode::Auto => "Automatic",
        CollisionMode::File => "From the File",
        CollisionMode::Box => "Box",
        CollisionMode::Sphere => "Sphere",
        CollisionMode::Capsule => "Capsule",
        CollisionMode::Hull => "Convex Hull",
        CollisionMode::Hulls => "Convex Pieces",
        CollisionMode::Mesh => "Exact Triangles",
        CollisionMode::None => "None",
    })
}

fn mode_tooltip(mode: CollisionMode) -> SharedString {
    tr(match mode {
        CollisionMode::Auto => {
            "The collision made in the modelling program if there is one, else what suits the model: simple shapes for props, the exact triangles for buildings, nothing for characters"
        }
        CollisionMode::File => "Only the objects of the file named UCX_ (convex), UBX_ (box), USP_ (sphere) or UCP_ (capsule)",
        CollisionMode::Box => "One box around the model",
        CollisionMode::Sphere => "One sphere around the model",
        CollisionMode::Capsule => "One capsule along the longest side of the model",
        CollisionMode::Hull => "One convex solid wrapped around the model: hollows are filled",
        CollisionMode::Hulls => "Several convex solids that follow the shape of the model: good for things that move and have hollows",
        CollisionMode::Mesh => "The model collides exactly as it looks. For things that stay still: what moves uses its convex hull",
        CollisionMode::None => "Nothing touches the model",
    })
}

/// The mode a model has, as the interface shows it.
pub fn mode_of(settings: &GltfSettings) -> CollisionMode {
    settings.collision.as_ref().and_then(|collision| collision.mode).unwrap_or_default()
}

/// `0.01`, `2.5`, `100`.
fn number_text(value: f32) -> String {
    format!("{value}")
}

fn chips(children: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_1().children(children)
}

/// A button for one value of an option.
fn chip(id: String, label: SharedString, active: bool, tip: Option<SharedString>, apply: &Apply, edit: Edit) -> AnyElement {
    let apply = apply.clone();
    let button = ui::tool_button(SharedString::from(id), label, active, move |_, _, cx| apply(edit.clone(), cx));
    match tip {
        Some(tip) => button.tooltip(ui::tooltip(tip)).into_any_element(),
        None => button.into_any_element(),
    }
}

/// The rows from Scale to Tangents, as (label, control).
pub fn rows(prefix: &str, settings: &GltfSettings, apply: &Apply) -> Vec<(SharedString, AnyElement)> {
    let mut rows = Vec::new();
    let scale = settings.scale.unwrap_or(1.);
    let mut scales: Vec<AnyElement> = SCALES
        .into_iter()
        .map(|value| {
            let edit: Edit = Rc::new(move |gltf| gltf.scale = (value != 1.).then_some(value));
            chip(format!("{prefix}-scale-{value}"), format!("×{value}").into(), scale == value, None, apply, edit)
        })
        .collect();
    scales.push(
        NumberField {
            id: format!("{prefix}-scale").into(),
            value: scale,
            apply: apply.clone(),
            edit: |gltf, value| {
                let value = value.clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
                gltf.scale = (value != 1.).then_some(value);
            },
        }
        .into_any_element(),
    );
    rows.push((tr("Scale"), chips(scales).into_any_element()));

    let axes = [
        (None, "As in the File", "The file says which way is up"),
        (Some(ModelAxes::YUp), "Y Up", "The model comes in lying down: its Y axis is the one that goes up"),
        (Some(ModelAxes::ZUp), "Z Up", "The model comes in lying down: its Z axis is the one that goes up"),
    ];
    rows.push((
        tr("Up axis"),
        chips(axes.into_iter().map(|(value, label, tip)| {
            let key = value.map_or("file", ModelAxes::key);
            chip(format!("{prefix}-axes-{key}"), tr(label), settings.axes == value, Some(tr(tip)), apply, Rc::new(move |gltf| gltf.axes = value))
        }))
        .into_any_element(),
    ));
    rows.push((
        tr("Turn"),
        chips([0u32, 90, 180, 270].into_iter().map(|value| {
            let tip = tr("Turns the model around the vertical, for a front that looks the wrong way");
            let edit: Edit = Rc::new(move |gltf| gltf.turn = (value != 0).then_some(value));
            chip(format!("{prefix}-turn-{value}"), format!("{value}°").into(), settings.turn.unwrap_or(0) == value, Some(tip), apply, edit)
        }))
        .into_any_element(),
    ));

    let (materials, animations) = (settings.materials != Some(false), settings.animations != Some(false));
    rows.push((
        tr("Bring in"),
        chips([
            chip(
                format!("{prefix}-materials"),
                tr("Materials"),
                materials,
                Some(tr("Off, the model keeps its material slots but not their colours and textures: for models that get materials of the project")),
                apply,
                Rc::new(move |gltf| gltf.materials = materials.then_some(false)),
            ),
            chip(
                format!("{prefix}-animations"),
                tr("Animations"),
                animations,
                Some(tr("Off, the animations of the file stay out")),
                apply,
                Rc::new(move |gltf| gltf.animations = animations.then_some(false)),
            ),
        ])
        .into_any_element(),
    ));

    let normals = settings.normals.unwrap_or_default();
    rows.push((
        tr("Normals"),
        chips(VectorSource::ALL.into_iter().map(|value| {
            let (label, tip) = match value {
                VectorSource::File => (tr("Import"), tr("The normals of the file; computed only where it has none")),
                VectorSource::Compute => (tr("Compute"), tr("Smooths the surface again: edges sharper than the angle stay hard")),
            };
            let edit: Edit = Rc::new(move |gltf| {
                gltf.normals = (value != VectorSource::File).then_some(value);
                if value == VectorSource::File {
                    gltf.smoothing_angle = None;
                }
            });
            chip(format!("{prefix}-normals-{}", value.key()), label, normals == value, Some(tip), apply, edit)
        }))
        .into_any_element(),
    ));
    if normals == VectorSource::Compute {
        let angle = settings.smoothing_angle.unwrap_or(DEFAULT_SMOOTHING_ANGLE);
        rows.push((
            tr("Smoothing angle"),
            chips(ANGLES.into_iter().map(|value| {
                let edit: Edit = Rc::new(move |gltf| gltf.smoothing_angle = (value != DEFAULT_SMOOTHING_ANGLE).then_some(value));
                chip(format!("{prefix}-angle-{value}"), format!("{value}°").into(), angle == value, None, apply, edit)
            }))
            .into_any_element(),
        ));
    }
    let tangents = settings.tangents.unwrap_or_default();
    rows.push((
        tr("Tangents"),
        chips(VectorSource::ALL.into_iter().map(|value| {
            let (label, tip) = match value {
                VectorSource::File => (tr("Import"), tr("The tangents of the file, which the normal map was baked with")),
                VectorSource::Compute => (tr("Compute"), tr("Made again from the texture coordinates")),
            };
            let edit: Edit = Rc::new(move |gltf| gltf.tangents = (value != VectorSource::File).then_some(value));
            chip(format!("{prefix}-tangents-{}", value.key()), label, tangents == value, Some(tip), apply, edit)
        }))
        .into_any_element(),
    ));
    rows
}

/// The rows of the collision: how it is made and how many pieces it may use.
pub fn collision_rows(prefix: &str, settings: &GltfSettings, apply: &Apply) -> Vec<(SharedString, AnyElement)> {
    let mode = mode_of(settings);
    let mut rows = vec![(
        tr("Collision"),
        chips(CollisionMode::ALL.into_iter().map(|value| {
            let edit: Edit = Rc::new(move |gltf| gltf.collision.get_or_insert_default().mode = Some(value));
            chip(format!("{prefix}-collision-{}", value.key()), mode_label(value), mode == value, Some(mode_tooltip(value)), apply, edit)
        }))
        .into_any_element(),
    )];
    if matches!(mode, CollisionMode::Auto | CollisionMode::Hulls) {
        let current = settings.collision.as_ref().map_or(DEFAULT_MAX_HULLS, |collision| collision.max_hulls());
        rows.push((
            tr("Most pieces"),
            chips(HULLS.into_iter().map(|value| {
                let edit: Edit = Rc::new(move |gltf| gltf.collision.get_or_insert_default().max_hulls = (value != DEFAULT_MAX_HULLS).then_some(value));
                let tip = trf("Up to {count} convex solids: more follow the shape better, fewer are faster", &[("count", &value)]);
                chip(format!("{prefix}-hulls-{value}"), value.to_string().into(), current == value, Some(tip.into()), apply, edit)
            }))
            .into_any_element(),
        ));
    }
    rows
}

/// A number typed by hand, applied with Enter or when the field loses the focus.
#[derive(IntoElement)]
struct NumberField {
    id: SharedString,
    value: f32,
    apply: Apply,
    edit: fn(&mut GltfSettings, f32),
}

struct NumberFieldState {
    input: Entity<InputState>,
    /// The value and the callback of the last draw.
    shown: f32,
    apply: Apply,
    _typed: Subscription,
}

impl RenderOnce for NumberField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, value, apply, edit } = self;
        let first = apply.clone();
        let state = window.use_keyed_state(id, cx, move |window, cx| {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(number_text(value), window, cx);
                input
            });
            let typed = cx.subscribe_in(&input, window, move |this: &mut NumberFieldState, input, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                let typed = crate::number_box::evaluate(input.read(cx).value().trim(), f64::from(this.shown), &[]);
                match typed.map(|value| value as f32).filter(|value| value.is_finite() && *value > 0.) {
                    Some(value) if value != this.shown => {
                        this.shown = value;
                        let apply = this.apply.clone();
                        cx.defer(move |cx| apply(Rc::new(move |gltf| edit(gltf, value)), cx));
                    }
                    Some(_) => {}
                    // Not a number: the value in force comes back.
                    None => {
                        let text = number_text(this.shown);
                        input.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                }
            });
            NumberFieldState { input, shown: value, apply: first, _typed: typed }
        });
        let input = state.update(cx, |state, cx| {
            state.apply = apply;
            // Changed from elsewhere (a button, another asset): the text follows.
            if state.shown != value {
                state.shown = value;
                state.input.update(cx, |input, cx| input.set_value(number_text(value), window, cx));
            }
            state.input.clone()
        });
        div().w(px(76.)).child(Input::new(&input).xsmall().bg(rgb(ui::INPUT_BG)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn options_from_json_and_back_to_the_defaults() {
        let change = ModelChange::from_json(&json!({
            "scale": 0.01, "axes": "z_up", "turn": 90, "animations": false, "materials": false,
            "normals": "compute", "smoothing_angle": 45, "tangents": "compute", "collision": "hulls", "max_hulls": 8,
        }))
        .unwrap();
        let mut gltf = GltfSettings::for_new_model();
        change.apply(&mut gltf);
        assert_eq!((gltf.scale, gltf.axes, gltf.turn), (Some(0.01), Some(ModelAxes::ZUp), Some(90)));
        assert_eq!((gltf.animations, gltf.materials, gltf.normals), (Some(false), Some(false), Some(VectorSource::Compute)));
        let collision = gltf.collision.clone().unwrap();
        assert_eq!((collision.mode, collision.max_hulls), (Some(CollisionMode::Hulls), Some(8)));

        // Null and the default value both put an option back.
        let back = json!({
            "scale": 1, "axes": null, "turn": 0, "animations": true, "materials": null, "normals": "file",
            "smoothing_angle": null, "tangents": null, "collision": null, "max_hulls": null,
        });
        ModelChange::from_json(&back).unwrap().apply(&mut gltf);
        assert!(gltf.is_empty(), "{gltf:?}");
    }

    #[test]
    fn wrong_options_say_what_is_expected() {
        for wrong in [json!({ "scale": 0 }), json!({ "axes": "x_up" }), json!({ "turn": 45 }), json!({ "collision": "ucx" }), json!({ "max_hulls": 0 })] {
            let (key, _) = wrong.as_object().unwrap().iter().next().unwrap();
            let error = format!("{:#}", ModelChange::from_json(&wrong).unwrap_err());
            assert!(error.starts_with(key.as_str()), "{error}");
        }
        assert!(ModelChange::from_json(&json!({ "split": true })).unwrap().is_empty());
        assert!(refuse(&json!({ "axes": "y_down" })).is_ok());
        assert!(refuse(&json!({ "scale": 2 })).is_err());
    }
}
