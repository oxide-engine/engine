//! Landscape: create, shape and paint the terrain
//! same name. The tool chosen here is used with the mouse in the
//! viewport; the game does the painting (`oxide_terrain::tool`) and sends back
//! every finished stroke for undo.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::brp::BrpClient;
use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::material::picker::{ColorPicker, PickerEvent};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, PathPromptOptions, Pixels, Point, Render, ScrollHandle, SharedString, Subscription, Window, div, prelude::*,
    px, rgb,
};
use gpui_component::dock::BasePanel;
use oxide_project::{AssetKind, TextureRole, TextureSettings};
use oxide_protocol::terrain::{
    CHUNK_QUADS, CreateTerrain, FoliageType, ImportHeightmap, MAX_CHUNKS, MAX_LAYERS, SetTerrain, TerrainDef, TerrainEdit, TerrainInfo, TerrainLayer, TerrainList,
    TerrainVirtualTexture, Tool, ToolBrush, ToolState, methods,
};
use oxide_protocol::editing::{EntityKind, ViewMode};
use oxide_protocol::visualization::Visualization;
use oxide_render::material_graph::core::Value;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(500);
const SCULPT: [Tool; 6] = [Tool::Raise, Tool::Lower, Tool::Smooth, Tool::Flatten, Tool::Noise, Tool::Ramp];
/// Side of the new terrain, in meters.
const SIZES: [(&str, u32); 4] = [("Small", 256), ("Medium", 512), ("Large", 1024), ("Huge", 2048)];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Sculpt,
    Paint,
    Foliage,
    Manage,
}

impl Page {
    const ALL: [(Self, &'static str, &'static str, &'static str); 4] = [
        (Self::Sculpt, "Sculpt", "terrain-raise", "Shape the ground"),
        (Self::Paint, "Paint", "terrain-paint", "Paint grass, rock, sand and other materials on the ground"),
        (Self::Foliage, "Foliage", "foliage", "Paint trees, bushes, grass and rocks"),
        (Self::Manage, "Manage", "terrain", "Size of the terrain, heights from an image, virtual texture"),
    ];

    fn of(tool: Tool) -> Self {
        match tool {
            Tool::Paint => Self::Paint,
            Tool::Foliage => Self::Foliage,
            _ => Self::Sculpt,
        }
    }
}

fn tool_icon(tool: Tool) -> &'static str {
    match tool {
        Tool::Raise => "terrain-raise",
        Tool::Lower => "terrain-lower",
        Tool::Smooth => "terrain-smooth",
        Tool::Flatten => "terrain-flatten",
        Tool::Noise => "terrain-noise",
        Tool::Ramp => "terrain-ramp",
        Tool::Paint => "terrain-paint",
        Tool::Foliage => "foliage",
    }
}

fn tool_tip(tool: Tool) -> &'static str {
    match tool {
        Tool::Raise => "Raise the ground. Hold Shift to lower it.",
        Tool::Lower => "Lower the ground. Hold Shift to raise it.",
        Tool::Smooth => "Soften bumps and edges.",
        Tool::Flatten => "Level the ground to the height where you start.",
        Tool::Noise => "Add natural-looking bumps.",
        Tool::Ramp => "Drag from one point to another to build a slope between them.",
        Tool::Paint => "Paint the selected layer. Hold Shift to erase it.",
        Tool::Foliage => "Paint the selected plants. Hold Shift to erase them.",
    }
}

/// Which texture slot on a terrain layer an asset picker writes to.
#[derive(Clone, Copy)]
pub enum LayerTextureSlot {
    Albedo,
    Normal,
    Surface,
    Height,
}

impl LayerTextureSlot {
    fn role(self) -> TextureRole {
        match self {
            Self::Albedo => TextureRole::Color,
            Self::Normal => TextureRole::Normal,
            Self::Surface | Self::Height => TextureRole::Linear,
        }
    }
}

/// Where what is typed into a field ends up.
#[derive(Clone)]
pub enum Target {
    Brush(fn(&mut ToolBrush, f32)),
    Def(Rc<dyn Fn(&mut TerrainDef, &FieldEdit)>),
    Color { layer: usize, component: usize },
    Texture { layer: usize, slot: LayerTextureSlot },
}

/// A brush value: name, explanation, limits, and how it is read and written.
struct Dial {
    key: &'static str,
    label: &'static str,
    tip: &'static str,
    range: [f32; 2],
    log: bool,
    get: fn(&ToolBrush) -> f32,
    set: fn(&mut ToolBrush, f32),
}

const SIZE: Dial = Dial {
    key: "brush-size",
    label: "Size",
    tip: "Radius of the brush, in meters ([ and ] in the viewport)",
    range: [0.5, 250.],
    log: true,
    get: |b| b.radius,
    set: |b, v| b.radius = v,
};
const STRENGTH: Dial = Dial {
    key: "brush-strength",
    label: "Strength",
    tip: "How quickly the brush works",
    range: [0., 1.],
    log: false,
    get: |b| b.strength,
    set: |b, v| b.strength = v,
};
const FALLOFF: Dial = Dial {
    key: "brush-falloff",
    label: "Falloff",
    tip: "How soft the edge of the brush is",
    range: [0., 1.],
    log: false,
    get: |b| b.falloff,
    set: |b, v| b.falloff = v,
};
const BUMPS: Dial = Dial {
    key: "brush-noise",
    label: "Bump Size",
    tip: "Width of the bumps, in meters",
    range: [1., 200.],
    log: true,
    get: |b| b.noise_size,
    set: |b, v| b.noise_size = v,
};

pub struct LandscapePanel {
    focus: FocusHandle,
    scroll: ScrollHandle,
    page: Page,
    list: Option<TerrainList>,
    in_flight: bool,
    last: Option<Instant>,
    stale: bool,
    /// The game being talked to: if it restarts it no longer knows which tool was chosen.
    client: Option<Arc<BrpClient>>,

    brush: ToolBrush,
    active: bool,
    /// The tool changed here and the game does not know yet.
    tool_changed: bool,
    /// The mouse is over the brush values: the game shows its preview at the
    /// center of the viewport. `preview_sent` is what the game knows.
    brush_hovered: bool,
    preview_sent: bool,
    tool_sending: bool,
    /// A read started before a change does not erase it.
    revision: u64,

    /// The terrain being edited.
    asset: Option<String>,
    def: Option<TerrainDef>,
    def_changed: bool,
    def_sending: bool,
    /// The edit in progress while dragging: a single undo step.
    edit: Option<TerrainEdit>,
    dragging: bool,

    plant: usize,
    fields: Fields<Target>,
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
}

impl LandscapePanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            page: Page::Sculpt,
            list: None,
            in_flight: false,
            last: None,
            stale: false,
            client: None,
            brush: ToolBrush::default(),
            active: false,
            tool_changed: false,
            brush_hovered: false,
            preview_sent: false,
            tool_sending: false,
            revision: 0,
            asset: None,
            def: None,
            def_changed: false,
            def_sending: false,
            edit: None,
            dragging: false,
            plant: 0,
            fields: Fields::default(),
            picker: None,
        }
    }

    fn talking_to(&self, client: &Option<Arc<BrpClient>>) -> bool {
        match (client, &self.client) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// A new game: it is given the chosen tool again.
    fn reconnect(&mut self, cx: &mut Context<Self>) {
        let client = Session::global(cx).read(cx).client();
        if self.talking_to(&client) {
            return;
        }
        self.client = client;
        self.tool_changed = self.active;
        self.tool_sending = false;
        self.def_sending = false;
        self.def_changed = false;
        self.edit = None;
        self.last = None;
        self.in_flight = false;
        self.list = None;
        self.push_tool(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reconnect(cx);
        let Some(client) = self.client.clone() else { return };
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        self.in_flight = true;
        self.last = Some(Instant::now());
        let revision = self.revision;
        let asked = Some(client.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Ok::<TerrainList, anyhow::Error>(serde_json::from_value(client.call(methods::STATE, None)?)?) })
                .await;
            this.update(cx, |this, cx| {
                if !this.talking_to(&asked) {
                    return;
                }
                this.in_flight = false;
                match result {
                    Ok(list) => {
                        this.stale = false;
                        if this.revision == revision {
                            this.adopt(&list);
                        }
                        this.list = Some(list);
                    }
                    Err(_) => this.stale = true,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// What the game knows wins over what is shown, if nothing changed here.
    fn adopt(&mut self, list: &TerrainList) {
        if !self.tool_changed && !self.tool_sending {
            self.active = list.tool.brush.is_some();
            if let Some(brush) = &list.tool.brush {
                self.brush = brush.clone();
            }
        }
        if !self.def_changed && !self.def_sending && !self.dragging {
            let current = list.terrains.iter().find(|t| Some(&t.asset) == self.asset.as_ref()).or(list.terrains.first());
            self.asset = current.map(|t| t.asset.clone());
            self.def = current.and_then(|t| t.def.clone());
        }
    }

    /// Changes the tool and tells the game.
    fn change_tool(&mut self, active: bool, change: impl FnOnce(&mut ToolBrush), cx: &mut Context<Self>) {
        change(&mut self.brush);
        self.active = active;
        self.tool_changed = true;
        self.revision += 1;
        self.push_tool(cx);
        cx.notify();
    }

    fn push_tool(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| self.tool_changed && !self.tool_sending) else { return };
        self.tool_changed = false;
        self.tool_sending = true;
        let state = ToolState { brush: self.active.then(|| self.brush.clone()), preview_at_center: self.preview_sent };
        let asked = Some(client.clone());
        cx.spawn(async move |this, cx| {
            let _ = cx.background_executor().spawn(async move { client.call(methods::TOOL, Some(serde_json::to_value(state)?)) }).await;
            this.update(cx, |this, cx| {
                if this.talking_to(&asked) {
                    this.tool_sending = false;
                    this.revision += 1;
                    this.push_tool(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The tool chosen from outside (control API).
    pub fn choose(&mut self, brush: Option<ToolBrush>, cx: &mut Context<Self>) {
        self.reconnect(cx);
        let active = brush.is_some();
        if let Some(brush) = &brush {
            self.page = Page::of(brush.tool);
        }
        self.change_tool(active, |current| *current = brush.unwrap_or_else(|| current.clone()), cx);
    }

    fn pick_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        // A second click on the tool leaves it.
        let active = !(self.active && self.brush.tool == tool);
        self.page = Page::of(tool);
        self.change_tool(active, |brush| brush.tool = tool, cx);
    }

    /// Changes the terrain; with `live` the edit continues (dragging).
    fn change_def(&mut self, live: bool, change: impl FnOnce(&mut TerrainDef), cx: &mut Context<Self>) {
        let Some(def) = &mut self.def else { return };
        change(def);
        self.def_changed = true;
        self.dragging = live;
        self.revision += 1;
        self.push_def(cx);
        cx.notify();
    }

    fn push_def(&mut self, cx: &mut Context<Self>) {
        if self.def_sending {
            return;
        }
        if !self.def_changed {
            if !self.dragging
                && let Some(edit) = self.edit.take()
            {
                Session::global(cx).update(cx, |session, cx| session.record_terrain(edit, cx));
            }
            return;
        }
        let (Some(client), Some(asset), Some(def)) = (self.client.clone(), self.asset.clone(), self.def.clone()) else { return };
        self.def_changed = false;
        self.def_sending = true;
        let asked = Some(client.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let reply = client.call(methods::SET, Some(serde_json::to_value(SetTerrain { asset, def })?))?;
                    Ok::<Option<TerrainEdit>, anyhow::Error>(serde_json::from_value(reply)?)
                })
                .await;
            this.update(cx, |this, cx| {
                if !this.talking_to(&asked) {
                    return;
                }
                this.def_sending = false;
                this.revision += 1;
                match result {
                    Ok(Some(edit)) => match &mut this.edit {
                        Some(whole) if whole.asset == edit.asset && whole.epoch == edit.epoch => whole.after = edit.after,
                        _ => this.edit = Some(edit),
                    },
                    Ok(None) => {}
                    Err(err) => {
                        Toast::error(tr("Cannot change the terrain")).text(format!("{err:#}")).show(cx);
                    }
                }
                this.push_def(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create(&mut self, size: u32, heightmap: Option<String>, cx: &mut Context<Self>) {
        let chunks = (size / CHUNK_QUADS).max(1);
        let def = TerrainDef { chunks: [chunks, chunks], ..Default::default() };
        self.last = None;
        Session::global(cx).update(cx, |session, cx| session.create_terrain(CreateTerrain { asset: String::new(), def: Some(def), heightmap }, cx));
    }

    /// Chooses a heights image: for the open terrain, or for a new one.
    fn choose_heightmap(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Import Heightmap")) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(file) = paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()) else { return };
            this.update(cx, |this, cx| match this.asset.clone() {
                Some(asset) => Session::global(cx).update(cx, |session, cx| session.import_heightmap(ImportHeightmap { asset, file }, cx)),
                None => this.create(512, Some(file), cx),
            })
            .ok();
        })
        .detach();
    }

    // ---- Drawing ------------------------------------------------------------

    /// A brush value: the field with the bar.
    fn dial(&mut self, dial: &'static Dial, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let value = (dial.get)(&self.brush);
        // Values on a wide scale give more room to the small ones.
        let options = NumberOptions::range(dial.range[0].into(), dial.range[1].into()).slider(dial.range[0].into(), dial.range[1].into(), if dial.log { 3. } else { 1. });
        let number = fields::number_field(self, dial.key, value.into(), None, options, Target::Brush(dial.set), window, cx);
        row(dial.key, dial.label, dial.tip, number)
    }

    fn number(
        &mut self,
        key: &'static str,
        value: f32,
        options: NumberOptions,
        set: impl Fn(&mut TerrainDef, f32) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = Target::Def(Rc::new(move |def, edit| {
            if let FieldEdit::Number(value) = edit {
                set(def, *value as f32);
            }
        }));
        fields::number_field(self, key, value.into(), None, options, target, window, cx)
    }

    fn toggle(&self, key: &'static str, on: bool, set: impl Fn(&mut TerrainDef, bool) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let label = if on { tr("On") } else { tr("Off") };
        ui::tool_button(key, label, on, cx.listener(move |this, _, _, cx| this.change_def(false, |def| set(def, !on), cx))).into_any_element()
    }

    fn brush_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tool = self.brush.tool;
        // While the mouse is here (or drags a value) the brush is shown at the
        // center of the viewport: it is adjusted by looking at it.
        let previewing = self.active && (self.brush_hovered || self.fields.scrubbing());
        if previewing != self.preview_sent {
            self.preview_sent = previewing;
            self.tool_changed = true;
            self.push_tool(cx);
        }
        let mut out = div()
            .id("landscape-brush")
            .flex()
            .flex_col()
            .child(title(tr("Brush")))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.brush_hovered = *hovered;
                cx.notify();
            }));
        let dials: [(&'static Dial, bool); 4] = [(&SIZE, true), (&STRENGTH, tool != Tool::Ramp), (&FALLOFF, true), (&BUMPS, tool == Tool::Noise)];
        for (dial, _) in dials.into_iter().filter(|(_, shown)| *shown) {
            out = out.child(self.dial(dial, window, cx));
        }
        out.into_any_element()
    }

    fn add_layer(&mut self, cx: &mut Context<Self>) {
        let Some(count) = self.def.as_ref().map(|def| def.layers.len()) else { return };
        self.change_def(
            false,
            |def| {
                let name = unique(&tr("Layer"), &def.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>());
                def.layers.push(TerrainLayer { name, color: [0.5; 3], ..Default::default() });
            },
            cx,
        );
        self.change_tool(true, |brush| (brush.tool, brush.layer) = (Tool::Paint, count), cx);
    }

    fn layers(&mut self, def: &TerrainDef, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.brush.layer.min(def.layers.len().saturating_sub(1));
        let mut out = div().flex().flex_col().child(title(tr("Layers")).child(div().flex_1()).when(def.layers.len() < MAX_LAYERS, |this| {
            this.child(
                ui::icon_button("layer-add", "create", Some(tr("Add")), false, cx.listener(|this, _, _, cx| this.add_layer(cx)))
                    .tooltip(ui::tooltip(tr("Add a layer to paint"))),
            )
        }));
        for (i, layer) in def.layers.iter().enumerate() {
            let picture = if layer.material.is_empty() { &layer.albedo } else { &layer.material };
            let thumbnail = (!picture.is_empty()).then(|| ProjectState::global(cx).update(cx, |state, _| state.thumbnail(picture))).flatten();
            let color = fields::swatch_color([layer.color[0], layer.color[1], layer.color[2], 1.]);
            out = out.child(
                list_row(SharedString::from(format!("layer-{i}")), i == selected)
                    .child(match thumbnail {
                        Some(file) => gpui::img(file).size(px(22.)).rounded(px(3.)).into_any_element(),
                        None => div().size(px(22.)).rounded(px(3.)).bg(color).into_any_element(),
                    })
                    .child(list_name(&layer.name))
                    .when(i == 0, |this| this.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Base"))))
                    .when(i == selected && def.layers.len() > 1, |this| {
                        this.child(
                            ui::icon_button(
                                "layer-remove",
                                "trash",
                                None,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.change_def(false, |def| drop(def.layers.remove(i)), cx);
                                    this.change_tool(this.active, |brush| brush.layer = brush.layer.saturating_sub(1), cx);
                                }),
                            )
                            .tooltip(ui::tooltip(tr("Remove this layer"))),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.change_tool(true, |brush| (brush.tool, brush.layer) = (Tool::Paint, i), cx))),
            );
        }
        match def.layers.get(selected) {
            Some(layer) => out.child(self.layer(selected, layer, window, cx)).into_any_element(),
            None => out.into_any_element(),
        }
    }

    /// The properties of the chosen layer.
    fn layer(&mut self, i: usize, layer: &TerrainLayer, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut out = div().flex().flex_col().child(title(layer.name.clone().into()));
        let rename = Target::Def(Rc::new(move |def, edit| {
            let FieldEdit::Text(name) = edit else { return };
            if name.is_empty() {
                return;
            }
            let others: Vec<&str> = def.layers.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, l)| l.name.as_str()).collect();
            let name = unique(name, &others);
            let old = std::mem::replace(&mut def.layers[i].name, name.clone());
            // The plants that grow on this layer look it up by name.
            def.foliage.iter_mut().filter(|kind| kind.layer == old).for_each(|kind| kind.layer = name.clone());
        }));
        let name = fields::text_field(self, &format!("layer{i}|name"), &layer.name, "", rename, window, cx);
        out = out.child(row("l-name", "Name", "", name));
        let material = Target::Def(Rc::new(move |def, edit| {
            if let FieldEdit::Text(path) = edit {
                def.layers[i].material = path.clone();
            }
        }));
        let kinds = vec![AssetKind::Material, AssetKind::MaterialInstance];
        let material = fields::asset_field(&format!("layer{i}|material"), &layer.material, kinds, material, cx);
        out = out.child(row("l-material", "Material", "The material of this layer. Without one, the textures and the color below are used.", material));
        let range = |max: f64| NumberOptions { min: Some(0.), max: Some(max), ..Default::default() };
        if layer.material.is_empty() {
            for (key, label, tip, path, slot) in [
                ("l-albedo", "Color Texture", "The colors of the surface", &layer.albedo, LayerTextureSlot::Albedo),
                ("l-normal", "Normal Map", "The small bumps of the surface", &layer.normal, LayerTextureSlot::Normal),
                ("l-surface", "Surface Map", "Shadows in the cracks, roughness and metal (red, green and blue)", &layer.surface, LayerTextureSlot::Surface),
                ("l-height", "Height Map", "Grayscale relief used for height-based layer blending at borders", &layer.height, LayerTextureSlot::Height),
            ] {
                let field = fields::asset_field(&format!("layer{i}|{key}"), path, vec![AssetKind::Texture], Target::Texture { layer: i, slot }, cx);
                out = out.child(row(key, label, tip, field));
            }
            let options = NumberOptions { color: true, ..Default::default() };
            let target = |component| Target::Color { layer: i, component };
            if let Some(color) = fields::value_numbers(self, &format!("layer{i}|color"), &Value::Vec3(layer.color), options, target, window, cx) {
                out = out.child(row("l-color", "Color", "", color));
            }
            let roughness = self.number("l-roughness", layer.roughness, range(1.), move |def, v| def.layers[i].roughness = v, window, cx);
            let metallic = self.number("l-metallic", layer.metallic, range(1.), move |def, v| def.layers[i].metallic = v, window, cx);
            let normal = self.number("l-strength", layer.normal_strength, range(4.), move |def, v| def.layers[i].normal_strength = v, window, cx);
            out = out
                .child(row("l-roughness-row", "Roughness", "0 is polished, 1 is rough", roughness))
                .child(row("l-metallic-row", "Metallic", "", metallic))
                .child(row("l-strength-row", "Bump Strength", "How deep the normal map looks", normal));
        }
        let options = NumberOptions::range(0.1, 1000.).slider(0.1, 50., 2.);
        let tiling = self.number("l-tiling", layer.tiling, options, move |def, v| def.layers[i].tiling = v, window, cx);
        let options = NumberOptions::range(0., 2.).slider(0., 0.5, 0.01);
        let displacement = self.number("l-displacement", layer.displacement, options, move |def, v| def.layers[i].displacement = v, window, cx);
        let triplanar = self.toggle("l-triplanar", layer.triplanar, move |def, on| def.layers[i].triplanar = on, cx);
        let options = NumberOptions::range(0., 20000.).slider(0., 3000., 1.);
        let canopy = self.number("l-canopy", layer.canopy_distance, options, move |def, v| def.layers[i].canopy_distance = v, window, cx);
        let options = NumberOptions::range(0., 100.).slider(0., 30., 1.);
        let canopy_height = self.number("l-canopy-height", layer.canopy_height, options, move |def, v| def.layers[i].canopy_height = v, window, cx);
        let anti_tiling = self.toggle("l-anti-tiling", layer.anti_tiling, move |def, on| def.layers[i].anti_tiling = on, cx);
        out.child(row("l-tiling-row", "Tile Size", "Meters covered by one repetition of the textures", tiling))
            .child(row("l-displacement-row", "Displacement", "Meters between the lowest and the highest point of the ground near the camera, from the height texture. Who walks touches the ground without it (0 is off)", displacement))
            .child(row("l-triplanar-row", "Cliffs", "Keeps the textures from stretching on steep slopes", triplanar))
            .child(row("l-anti-tiling-row", "Anti-Tiling", "Rotates a distant macro copy and adds world-space breakup so flat ground does not tile", anti_tiling))
            .child(row("l-canopy-row", "Canopy Distance", "For woods: from here on the layer looks like the crowns of its trees, which are too far to be drawn (0 is off)", canopy))
            .child(row("l-canopy-height-row", "Canopy Height", "Meters the wood rises above the ground where its trees are too far to be drawn", canopy_height))
            .into_any_element()
    }

    fn add_plant(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(def) = self.def.as_ref().filter(|_| !path.is_empty()) else { return };
        let name = unique(crate::asset_picker::display_name(&path), &def.foliage.iter().map(|kind| kind.name.as_str()).collect::<Vec<_>>());
        self.plant = def.foliage.len();
        self.change_def(
            false,
            |def| {
                def.add_foliage(FoliageType { name: name.clone(), mesh: path, ..Default::default() });
            },
            cx,
        );
        self.change_tool(true, |brush| (brush.tool, brush.foliage) = (Tool::Foliage, vec![name]), cx);
    }

    /// Adds or removes a plant from the ones the brush paints.
    fn use_plant(&mut self, name: String, cx: &mut Context<Self>) {
        let all: Vec<String> = self.def.iter().flat_map(|def| &def.foliage).map(|kind| kind.name.clone()).collect();
        self.change_tool(
            self.active,
            |brush| {
                if brush.foliage.is_empty() {
                    brush.foliage = all;
                }
                match brush.foliage.iter().position(|n| *n == name) {
                    // At least one stays: with none, all of them would be painted.
                    Some(i) if brush.foliage.len() > 1 => drop(brush.foliage.remove(i)),
                    Some(_) => {}
                    None => brush.foliage.push(name),
                }
            },
            cx,
        );
    }

    fn remove_plant(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(name) = self.def.as_ref().and_then(|def| def.foliage.get(i)).map(|kind| kind.name.clone()) else { return };
        self.change_def(false, |def| drop(def.foliage.remove(i)), cx);
        self.plant = self.plant.saturating_sub(1);
        self.change_tool(self.active, |brush| brush.foliage.retain(|n| *n != name), cx);
    }

    fn plants(&mut self, def: &TerrainDef, info: Option<&TerrainInfo>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut out = div().flex().flex_col().child(title(tr("Plants")));
        for (i, kind) in def.foliage.iter().enumerate() {
            let painting = self.brush.foliage.is_empty() || self.brush.foliage.contains(&kind.name);
            let thumbnail = ProjectState::global(cx).update(cx, |state, _| state.thumbnail(&kind.mesh));
            let count = info.and_then(|info| info.painted.get(&kind.name)).copied().unwrap_or(0);
            let name = kind.name.clone();
            let check = ui::tool_button(
                SharedString::from(format!("plant-use-{i}")),
                if painting { "✓" } else { "" },
                painting,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.use_plant(name.clone(), cx);
                }),
            );
            out = out.child(
                list_row(SharedString::from(format!("plant-{i}")), i == self.plant)
                    .child(check.w(px(22.)).h(px(20.)).px_1().tooltip(ui::tooltip(tr("Paint this plant with the brush"))))
                    .children(thumbnail.map(|file| gpui::img(file).size(px(22.)).rounded(px(3.))))
                    .child(list_name(&kind.name))
                    .when(count > 0, |this| this.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(count.to_string())))
                    .when(i == self.plant, |this| {
                        this.child(
                            ui::icon_button(
                                "plant-remove",
                                "trash",
                                None,
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_plant(i, cx);
                                }),
                            )
                            .tooltip(ui::tooltip(tr("Remove this plant from the terrain"))),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plant = i;
                        cx.notify();
                    })),
            );
        }
        let panel = cx.entity().downgrade();
        let add = move |path: String, _: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |this, cx| this.add_plant(path, cx));
        };
        let picker = crate::asset_picker::field(format!("{}|plant-add", cx.entity_id()), "", vec![AssetKind::Gltf], add, cx);
        out = out.child(row("plant-add-row", "Add Plant", "Choose a tree, a bush, a rock or any other model", picker));
        match def.foliage.get(self.plant) {
            Some(kind) => out.child(self.plant(self.plant, kind, def, window, cx)).into_any_element(),
            None => out.into_any_element(),
        }
    }

    /// The properties of the chosen plant.
    fn plant(&mut self, i: usize, kind: &FoliageType, def: &TerrainDef, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mesh = Target::Def(Rc::new(move |def, edit| {
            if let FieldEdit::Text(path) = edit {
                def.foliage[i].mesh = path.clone();
            }
        }));
        let mesh = fields::asset_field(&format!("plant{i}|mesh"), &kind.mesh, vec![AssetKind::Gltf], mesh, cx);
        let material = Target::Def(Rc::new(move |def, edit| {
            if let FieldEdit::Text(path) = edit {
                def.foliage[i].material = path.clone();
            }
        }));
        let material = fields::asset_field(
            &format!("plant{i}|material"),
            &kind.material,
            vec![AssetKind::Material, AssetKind::MaterialInstance],
            material,
            cx,
        );
        let range = |max: f64| NumberOptions { min: Some(0.), max: Some(max), ..Default::default() };
        let free = NumberOptions::default();
        let degrees = NumberOptions { angle: true, unit: Some("°"), ..range(90.) };
        let density = self.number("p-density", kind.density, range(10_000.).slider(0., 500., 2.), move |def, v| def.foliage[i].density = v, window, cx);
        let low = self.number("p-scale-low", kind.scale[0], range(100.).slider(0., 4., 1.), move |def, v| def.foliage[i].scale[0] = v, window, cx);
        let high = self.number("p-scale-high", kind.scale[1], range(100.).slider(0., 4., 1.), move |def, v| def.foliage[i].scale[1] = v, window, cx);
        let gentle = self.number("p-slope-low", kind.slope[0], degrees, move |def, v| def.foliage[i].slope[0] = v, window, cx);
        let steep = self.number("p-slope-high", kind.slope[1], degrees, move |def, v| def.foliage[i].slope[1] = v, window, cx);
        let bottom = self.number("p-altitude-low", kind.altitude[0], free, move |def, v| def.foliage[i].altitude[0] = v, window, cx);
        let top = self.number("p-altitude-high", kind.altitude[1], free, move |def, v| def.foliage[i].altitude[1] = v, window, cx);
        let align = self.number("p-align", kind.align, range(1.), move |def, v| def.foliage[i].align = v, window, cx);
        let offset = self.number("p-offset", kind.offset, free, move |def, v| def.foliage[i].offset = v, window, cx);
        let distance = self.number("p-distance", kind.draw_distance, range(10_000.).slider(0., 2000., 2.), move |def, v| def.foliage[i].draw_distance = v, window, cx);
        let wind = self.number("p-wind", kind.wind, range(2.), move |def, v| def.foliage[i].wind = v, window, cx);
        let variation = self.number("p-variation", kind.color_variation, range(0.5), move |def, v| def.foliage[i].color_variation = v, window, cx);
        let subsurface = self.number("p-subsurface", kind.subsurface, range(1.), move |def, v| def.foliage[i].subsurface = v, window, cx);
        let ground = self.number("p-ground", kind.ground_blend, range(1.5), move |def, v| def.foliage[i].ground_blend = v, window, cx);
        let patches = self.number("p-patches", kind.patches, range(1.), move |def, v| def.foliage[i].patches = v, window, cx);
        let patch_size = self.number("p-patch-size", kind.patch_size, range(1000.).slider(1., 200., 2.), move |def, v| def.foliage[i].patch_size = v, window, cx);
        let patch_gaps = self.toggle("p-patch-gaps", kind.patch_gaps, move |def, on| def.foliage[i].patch_gaps = on, cx);
        let yaw = self.toggle("p-yaw", kind.random_yaw, move |def, on| def.foliage[i].random_yaw = on, cx);
        let shadows = self.toggle("p-shadows", kind.cast_shadows, move |def, on| def.foliage[i].cast_shadows = on, cx);
        // Where it grows by itself.
        let nowhere = cx.listener(move |this, _, _, cx| this.change_def(false, |def| def.foliage[i].layer.clear(), cx));
        let mut grows = div().flex().flex_wrap().flex_1().min_w(px(0.)).gap_1().child(ui::tool_button("p-layer-none", tr("Only where painted"), kind.layer.is_empty(), nowhere));
        for (j, layer) in def.layers.iter().enumerate() {
            let name = layer.name.clone();
            let on = kind.layer == name;
            let pick = cx.listener({
                let name = name.clone();
                move |this, _, _, cx| {
                    let name = name.clone();
                    this.change_def(false, |def| def.foliage[i].layer = name, cx);
                }
            });
            grows = grows.child(ui::tool_button(SharedString::from(format!("p-layer-{j}")), name, on, pick));
        }
        div()
            .flex()
            .flex_col()
            .child(title(kind.name.clone().into()))
            .child(row("p-mesh", "Model", "", mesh))
            .child(row("p-material", "Material", "Optional graph material overriding the model's material", material))
            .child(row("p-density-row", "Density", "Plants every 10 × 10 meters", density))
            .child(row("p-layer-row", "Grows On", "Fills every place painted with this layer by itself", grows.into_any_element()))
            .child(row("p-patches-row", "Patches", "0 spreads it evenly, 1 gathers it in patches with bare ground between them", patches))
            .child(row("p-patch-size-row", "Patch Size", "Width of a patch, in meters. Plants with the same size share their patches", patch_size))
            .child(row("p-patch-gaps-row", "In The Gaps", "Grows between the patches instead, so two plants take turns over the ground", patch_gaps))
            .child(row("p-scale-row", "Scale", "Smallest and largest size", pair(low, high)))
            .child(row("p-yaw-row", "Random Rotation", "", yaw))
            .child(row("p-align-row", "Follow Slope", "0 grows straight up, 1 follows the ground", align))
            .child(row("p-offset-row", "Height Offset", "Sinks the plant in the ground (negative) or lifts it, in meters", offset))
            .child(row("p-ground-row", "Ground Blend", "How far up it takes the look of the ground it stands on, in meters: rocks and trunks grow out of it", ground))
            .child(row("p-slope-row", "Slope", "Gentlest and steepest slope where it grows, in degrees", pair(gentle, steep)))
            .child(row("p-altitude-row", "Altitude", "Lowest and highest point where it grows, in meters", pair(bottom, top)))
            .child(row("p-distance-row", "Visible Within", "Farther than this it disappears, in meters (0 is never)", distance))
            .child(row("p-shadows-row", "Shadows", "", shadows))
            .child(row("p-wind-row", "Wind", "How much the wind bends it", wind))
            .child(row("p-variation-row", "Color Variation", "Per-instance brightness and tint variation", variation))
            .child(row("p-subsurface-row", "Subsurface", "How much sun and sky light shines through thin leaves", subsurface))
            .into_any_element()
    }

    fn manage(&mut self, def: &TerrainDef, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let [x, y] = def.extent();
        let spacing = def.spacing;
        let chunk = CHUNK_QUADS as f32 * spacing;
        let count = move |meters: f32| ((meters / chunk).round() as u32).clamp(1, MAX_CHUNKS);
        let options = NumberOptions {
            min: Some(chunk.into()),
            max: Some((MAX_CHUNKS as f32 * chunk).into()),
            step: Some((chunk / 8.).into()),
            no_bar: true,
            ..Default::default()
        };
        let x = self.number("t-width", x, options, move |def, v| def.chunks[0] = count(v), window, cx);
        let y = self.number("t-depth", y, options, move |def, v| def.chunks[1] = count(v), window, cx);
        let options = NumberOptions::range(0.1, 20.).slider(0.1, 20., 2.);
        let detail = self.number("t-spacing", spacing, options, |def, v| def.spacing = v, window, cx);
        let low = self.number("t-low", def.min_height, NumberOptions::default(), |def, v| def.min_height = v, window, cx);
        let high = self.number("t-high", def.max_height, NumberOptions::default(), |def, v| def.max_height = v, window, cx);
        let blend = self.number("t-blend", def.height_blend, NumberOptions::range(0., 1.), |def, v| def.height_blend = v, window, cx);
        let horizon = self.toggle("t-horizon", def.horizon, |def, on| def.horizon = on, cx);
        div()
            .flex()
            .flex_col()
            .child(title(tr("Terrain")))
            .child(row("t-size", "Size", "Length along X (forward) and Y (right), in meters", pair(x, y)))
            .child(row("t-detail", "Point Distance", "Meters between two points of the ground: more makes the whole terrain wider and less detailed", detail))
            .child(row("t-heights", "Height Range", "Lowest and highest point the ground can reach, in meters: changing them stretches the hills", pair(low, high)))
            .child(row("t-blend", "Height Blend", "0 blends layers linearly, higher values make raised rocks and roots poke through borders", blend))
            .child(row("t-horizon", "Distant Horizon", "Extends rolling distant foothills smoothly around the terrain border", horizon))
            .child(div().flex().p_2().child(heightmap_button("t-import", tr("Import Heightmap…"), cx)))
            .child(self.virtual_texture(def, window, cx))
            .into_any_element()
    }

    /// The runtime virtual texture: one button turns it on, the rest is ready.
    fn virtual_texture(&mut self, def: &TerrainDef, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let texture = &def.virtual_texture;
        let on = self.toggle("t-rvt", texture.enabled, |def, on| def.virtual_texture.enabled = on, cx);
        let mut out = div().flex().flex_col().child(title(tr("Runtime Virtual Texture"))).child(row(
            "t-rvt-row",
            "Enabled",
            "Draws the layers once, with the paths and the ground decals on them, and reads them back: a ground with many layers costs as much as one, and rocks and plants can blend with it",
            on,
        ));
        if !texture.enabled {
            return out.into_any_element();
        }
        let [finest, coarsest] = TerrainVirtualTexture::TEXEL_SIZES.map(|meters| f64::from(meters) * 1000.);
        let millimeters = NumberOptions { unit: Some("mm"), ..NumberOptions::range(finest, coarsest).slider(finest, 20., 2.) };
        let detail = self.number("t-rvt-texel", texture.texel_size * 1000., millimeters, |def, v| def.virtual_texture.texel_size = v / 1000., window, cx);
        let unit = if texture.memory == 0 { "MiB (Auto)" } else { "MiB" };
        let memory = NumberOptions { unit: Some(unit), integer: true, ..NumberOptions::range(0., TerrainVirtualTexture::MAX_MEMORY.into()).slider(0., 512., 1.) };
        let memory = self.number("t-rvt-memory", texture.memory as f32, memory, |def, v| def.virtual_texture.memory = v.round() as u32, window, cx);
        let whole = {
            let [x, y] = def.extent();
            [-x * 0.5, -y * 0.5, x * 0.5, y * 0.5]
        };
        let part = self.toggle("t-rvt-part", texture.area.is_some(), move |def, on| def.virtual_texture.area = on.then_some(whole), cx);
        out = out
            .child(row("t-rvt-texel-row", "Texel Size", "How fine it is near the camera. Nearer than this the ground draws its layers, as without it", detail))
            .child(row("t-rvt-memory-row", "Memory", "Video memory it may take. 0 follows the Textures quality of the game", memory))
            .child(row("t-rvt-part-row", "Only A Part", "Covers only a rectangle of the terrain instead of all of it", part));
        if let Some([x0, y0, x1, y1]) = texture.area {
            let mut side = |key, value, i: usize| {
                let options = NumberOptions { unit: Some("m"), ..Default::default() };
                let set = move |def: &mut TerrainDef, v: f32| {
                    if let Some(area) = &mut def.virtual_texture.area {
                        area[i] = v;
                    }
                };
                self.number(key, value, options, set, window, cx)
            };
            let (from_x, to_x) = (side("t-rvt-x0", x0, 0), side("t-rvt-x1", x1, 2));
            let (from_y, to_y) = (side("t-rvt-y0", y0, 1), side("t-rvt-y1", y1, 3));
            out = out
                .child(row("t-rvt-x", "From / To X", "Forward, in meters from the middle of the terrain", pair(from_x, to_x)))
                .child(row("t-rvt-y", "From / To Y", "To the right, in meters from the middle of the terrain", pair(from_y, to_y)));
        }
        let problem = self.asset.as_ref().and_then(|asset| {
            let list = self.list.as_ref()?;
            list.terrains.iter().find(|info| &info.asset == asset).map(|info| info.virtual_texture_problem.clone())
        });
        if let Some(problem) = problem.filter(|problem| !problem.is_empty()) {
            out = out.child(div().px_2().py_1().text_xs().text_color(rgb(ui::WARN)).child(problem));
        }
        let pages = ViewMode::Visualize(Visualization::VirtualTexturePages);
        let session = Session::global(cx);
        let shown = session.read(cx).view_mode == pages;
        let show = ui::icon_button("t-rvt-show", "visualize", Some(tr("Show Pages")), shown, cx.listener(move |_, _, _, cx| {
            Session::global(cx).update(cx, |session, cx| session.set_view_mode(if shown { ViewMode::Lit } else { pages }, cx));
        }));
        let add = |id, icon, kind: EntityKind, tip| {
            ui::icon_button(id, icon, Some(tr(kind.label())), false, cx.listener(move |_, _, _, cx| {
                Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, None, cx));
            }))
            .tooltip(ui::tooltip(tr(tip)))
        };
        out.child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .p_2()
                .child(add("t-rvt-path", "landscape-path", EntityKind::LandscapePath, "A path or a road along a spline, drawn on the ground"))
                .child(add("t-rvt-decal", "decal", EntityKind::GroundDecal, "A picture drawn on the ground: leaves, stains, tracks"))
                .child(show.tooltip(ui::tooltip(tr("Colors the ground by page: what is kept, and how fine")))),
        )
        .into_any_element()
    }

    /// The level has no terrain: start here.
    fn empty(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut sizes = div().flex().flex_wrap().justify_center().gap_2();
        for (label, size) in SIZES {
            sizes = sizes.child(
                ui::tool_button(label, "", false, cx.listener(move |this, _, _, cx| this.create(size, None, cx)))
                    .flex()
                    .flex_col()
                    .items_center()
                    .px_3()
                    .py_2()
                    .child(div().text_sm().child(tr(label)))
                    .child(div().text_color(rgb(ui::TEXT_DIM)).child(format!("{size} m")))
                    .tooltip(ui::tooltip(trf("Create a terrain {size} meters wide", &[("size", &size)]))),
            );
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .p_4()
            .child(crate::icons::icon("terrain", 0x8fb86a, 40.))
            .child(div().text_sm().child(tr("Create a terrain")))
            .child(sizes)
            .child(heightmap_button("new-from-heightmap", tr("From Heightmap…"), cx))
            .into_any_element()
    }

    fn sculpt_tools(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut tools = div().flex().flex_wrap().gap_1().px_2().pb_1();
        for tool in SCULPT {
            let active = self.active && self.brush.tool == tool;
            tools = tools.child(
                ui::tool_button(tool.label(), "", active, cx.listener(move |this, _, _, cx| this.pick_tool(tool, cx)))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .w(px(62.))
                    .px_0()
                    .py_1()
                    .text_xs()
                    .child(crate::icons::icon(tool_icon(tool), if active { 0xffffff } else { 0xc8c8c8 }, 22.))
                    .child(tr(tool.label()))
                    .tooltip(ui::tooltip(tr(tool_tip(tool)))),
            );
        }
        tools.into_any_element()
    }

    fn open_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        let tool = match page {
            Page::Sculpt if Page::of(self.brush.tool) == Page::Sculpt => Some(self.brush.tool),
            Page::Sculpt => Some(Tool::Raise),
            Page::Paint => Some(Tool::Paint),
            Page::Foliage => Some(Tool::Foliage),
            Page::Manage => None,
        };
        self.change_tool(tool.is_some(), |brush| brush.tool = tool.unwrap_or(brush.tool), cx);
    }

    /// The terrain to edit, with its tools.
    fn editing(&mut self, def: &TerrainDef, terrains: &[TerrainInfo], window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col();
        // Several terrains: choose which one to edit.
        if terrains.len() > 1 {
            let mut tabs = div().flex().flex_wrap().gap_1().p_2();
            for info in terrains {
                let asset = info.asset.clone();
                let current = Some(&asset) == self.asset.as_ref();
                let pick = cx.listener(move |this, _, _, cx| {
                    this.def = this.list.as_ref().and_then(|list| list.terrains.iter().find(|info| info.asset == asset)).and_then(|info| info.def.clone());
                    this.asset = Some(asset.clone());
                    this.revision += 1;
                    cx.notify();
                });
                tabs = tabs.child(ui::tool_button(SharedString::from(format!("terrain-{}", info.entity)), info.name.clone(), current, pick));
            }
            body = body.child(tabs);
        }
        let mut pages = div().flex().flex_wrap().gap_1().p_2();
        for (page, label, icon, tip) in Page::ALL {
            let open = cx.listener(move |this, _, _, cx| this.open_page(page, cx));
            pages = pages.child(ui::icon_button(label, icon, Some(tr(label)), self.page == page, open).tooltip(ui::tooltip(tr(tip))));
        }
        body = body.child(pages);
        if self.page == Page::Sculpt {
            body = body.child(self.sculpt_tools(cx));
        }
        if self.page != Page::Manage {
            let hint = if self.active { tr(tool_tip(self.brush.tool)) } else { tr("Choose a tool, then paint in the viewport.") };
            body = body.child(div().px_2().pb_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(hint)).child(self.brush_section(window, cx));
        }
        let info = terrains.iter().find(|info| Some(&info.asset) == self.asset.as_ref());
        match self.page {
            Page::Sculpt => body,
            Page::Paint => body.child(self.layers(def, window, cx)),
            Page::Foliage => body.child(self.plants(def, info, window, cx)),
            Page::Manage => body.child(self.manage(def, window, cx)),
        }
        .into_any_element()
    }
}

fn heightmap_button(id: &'static str, label: SharedString, cx: &mut Context<LandscapePanel>) -> impl IntoElement {
    ui::icon_button(id, "open", Some(label), false, cx.listener(|this, _, _, cx| this.choose_heightmap(cx)))
        .tooltip(ui::tooltip(tr("Take the heights from a grayscale image (16-bit PNG, R16 or RAW)")))
}

fn title(text: SharedString) -> gpui::Div {
    ui::section_title(text).gap_2().mt_1()
}

fn row(id: &'static str, label: &'static str, tip: &'static str, field: AnyElement) -> AnyElement {
    let label = ui::property_label(tr(label), 0).id(SharedString::from(format!("label|{id}"))).when(!tip.is_empty(), |this| this.tooltip(ui::tooltip(tr(tip))));
    ui::property_row(label, field).into_any_element()
}

fn pair(a: AnyElement, b: AnyElement) -> AnyElement {
    div().flex().flex_1().min_w(px(0.)).gap_1().child(a).child(b).into_any_element()
}

fn list_name(name: &str) -> impl IntoElement {
    div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name.to_owned())
}

fn list_row(id: SharedString, selected: bool) -> gpui::Stateful<gpui::Div> {
    let base = div().id(id).flex().items_center().gap_2().px_2().h(px(30.)).text_sm().cursor_pointer();
    if selected { base.bg(rgb(ui::SELECTED)) } else { base.hover(|this| this.bg(rgb(ui::ROW_HOVER))) }
}

/// A name nobody else has: "Grass", "Grass 2"…
fn unique(name: &str, taken: &[&str]) -> String {
    let mut free = name.to_owned();
    let mut number = 2;
    while taken.contains(&free.as_str()) {
        free = format!("{name} {number}");
        number += 1;
    }
    free
}

impl FieldHost for LandscapePanel {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        match (target.clone(), edit) {
            (Target::Brush(set), FieldEdit::Number(value)) => self.change_tool(self.active, |brush| set(brush, value as f32), cx),
            (Target::Def(set), edit) => self.change_def(live, |def| set(def, &edit), cx),
            (Target::Color { layer, component }, FieldEdit::Number(value)) => self.change_def(live, |def| def.layers[layer].color[component] = value as f32, cx),
            (Target::Texture { layer, slot }, FieldEdit::Text(path)) => {
                prepare_texture(&path, slot.role(), cx);
                let change = |def: &mut TerrainDef| {
                    let layer = &mut def.layers[layer];
                    match slot {
                        LayerTextureSlot::Normal => layer.normal = path,
                        LayerTextureSlot::Surface => layer.surface = path,
                        LayerTextureSlot::Height => layer.height = path,
                        LayerTextureSlot::Albedo => {
                            // The color of a new layer would tint the texture.
                            if layer.albedo.is_empty() && !path.is_empty() {
                                layer.color = [1.0; 3];
                            }
                            layer.albedo = path;
                        }
                    }
                };
                self.change_def(false, change, cx);
            }
            _ => {}
        }
    }

    fn open_color(&mut self, target: &Target, value: &Value, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(rgba), Target::Color { layer, .. }) = (fields::as_rgba(value), target.clone()) else { return };
        let picker = cx.new(|cx| ColorPicker::new(rgba, false, cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| match event {
            PickerEvent::Begin => {}
            PickerEvent::Change(rgba) => this.change_def(true, |def| def.layers[layer].color = [rgba[0], rgba[1], rgba[2]], cx),
            PickerEvent::End => this.change_def(false, |_| {}, cx),
            PickerEvent::Close => {
                this.picker = None;
                cx.notify();
            }
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }
}

/// A texture that nobody used has not been prepared for the game yet.
fn prepare_texture(path: &str, role: TextureRole, cx: &mut App) {
    let project = ProjectState::global(cx);
    let unused = project
        .read(cx)
        .current
        .as_ref()
        .is_some_and(|open| open.record(path).is_some_and(|record| !open.manifest.entries.values().any(|entry| entry.source == record.guid)));
    if !unused {
        return;
    }
    let result = project.update(cx, |state, cx| {
        let settings = move |meta: &mut oxide_project::AssetMeta| {
            meta.texture.get_or_insert_with(TextureSettings::default).role = Some(role);
        };
        state.update_settings(path, settings, cx)
    });
    crate::asset_actions::report(result, tr("Cannot use the texture"), cx);
}

panel_presentation!(LandscapePanel, PanelKind::Landscape);

impl BasePanel for LandscapePanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Landscape.name()
    }

    // Whoever looks at another panel expects the mouse to select.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if !active && self.active {
            self.change_tool(false, |_| {}, cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.active {
            self.change_tool(false, |_| {}, cx);
        }
    }
}

impl Render for LandscapePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let playing = Session::global(cx).read(cx).playing;
        let terrains = self.list.as_ref().map(|list| list.terrains.clone()).unwrap_or_default();
        let message = |text: SharedString| div().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element();
        let failed = terrains.iter().any(|info| Some(&info.asset) == self.asset.as_ref() && info.failed);
        let body = if self.list.is_none() {
            message(tr("The level is loading…"))
        } else if playing {
            message(tr("Stop playing to edit the terrain."))
        } else if terrains.is_empty() {
            self.empty(cx)
        } else if let Some(def) = self.def.clone() {
            self.editing(&def, &terrains, window, cx)
        } else if failed {
            message(tr("The file of this terrain is missing or damaged."))
        } else {
            message(tr("The terrain is loading…"))
        };
        let scroll = self.scroll.clone();
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Landscape))
            .child(fields::scrub_listeners(cx))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(ui::scroll_column("landscape", &scroll, |this| this.pr_3().child(body)))
            .children(self.picker.as_ref().map(|(picker, at, _)| crate::material::editor::picker_overlay(picker.clone(), *at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_unique() {
        assert_eq!(unique("Grass", &["Rock"]), "Grass");
        assert_eq!(unique("Grass", &["Grass", "Grass 2"]), "Grass 3");
    }

    #[test]
    fn every_tool_has_its_icon() {
        let icons: std::collections::HashSet<_> = Tool::ALL.into_iter().map(tool_icon).collect();
        assert_eq!(icons.len(), Tool::ALL.len());
    }
}
