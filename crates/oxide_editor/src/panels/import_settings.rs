//! Import Settings: the import settings of the asset selected in the
//! Content Browser, the ones `oxide_import` supports.
//!
//! - Texture: role (which decides BC7 sRGB, BC7 with alpha, BC5 for normals,
//!   linear BC7) and maximum side.
//! - glTF: pivot, size, axes, normals, collision, merging of point lights
//!   and their budget.
//! - Gaussian splat: up axis of the source and spherical harmonics kept.
//! - Project (`.oxideprj` file): the README when the project opens, compression
//!   quality, maximum side of the textures, light budget.
//!
//! The asset settings go into the asset registry (`Content/.oxassets`); every change starts
//! a reimport, and Reimport redoes the processed ones even if the cache is valid.

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::project::{self, OpenProject, ProjectState};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, App, Context, FocusHandle, Render, SharedString, Window, div, img, prelude::*, px, rgb};
use gpui::ObjectFit;
use gpui_component::dock::BasePanel;
use oxide_import::import::{DEFAULT_POINT_LIGHT_BUDGET, QUALITY_NAMES};
use oxide_project::{AssetKind, AssetMeta, AssetRecord, GltfSettings, Pivot, SplatAxes, SplatSettings, TextureRole, TextureSettings};

pub struct ImportSettingsPanel {
    focus: FocusHandle,
}

const SIZES: [u32; 5] = [256, 512, 1024, 2048, 4096];
const BUDGETS: [u32; 5] = [16, 64, 128, 256, 1024];

impl ImportSettingsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle() }
    }
}

pub(crate) fn section(title: SharedString) -> impl IntoElement {
    ui::section_title(title).mt_2()
}

pub(crate) fn row(label: SharedString, control: impl IntoElement) -> impl IntoElement {
    ui::property_row(ui::property_label(label, 0), div().flex().flex_wrap().gap_1().flex_1().min_w(px(0.)).child(control))
}

/// A read-only row. A long value (GUID, paths) ends with
/// "…", shows everything in the tooltip and is copied with a right click.
pub(crate) fn info(label: SharedString, value: String) -> impl IntoElement {
    let id = SharedString::from(format!("info-{label}"));
    let tip = value.clone();
    let copy = value.clone();
    row(
        label,
        div()
            .id(id)
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_sm()
            .child(value)
            .tooltip(crate::ui::tooltip(format!("{tip}

{}", tr("Right-click to copy"))))
            .on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
                Session::global(cx).update(cx, |session, cx| {
                    session.log.editor(Level::Info, trf("Copied to the clipboard: {value}", &[("value", &copy)]));
                    cx.notify();
                });
            }),
    )
}

/// Changes the asset settings in the registry and reimports; an error goes to the Output Log.
fn change_meta(path: String, change: impl FnOnce(&mut AssetMeta) + 'static, cx: &mut App) {
    let state = ProjectState::global(cx);
    let result = state.update(cx, |state, cx| state.update_settings(&path, change, cx));
    if let Err(err) = result {
        Session::global(cx).update(cx, |session, cx| {
            session.log.editor(Level::Error, trf("Cannot change the import settings: {error}", &[("error", &format!("{err:#}"))]));
            cx.notify();
        });
    }
}

fn change_project(change: impl FnOnce(&mut oxide_project::project::ImportSection) + 'static, cx: &mut App) {
    let state = ProjectState::global(cx);
    if let Err(err) = state.update(cx, |state, cx| state.update_project_import(change, cx)) {
        Session::global(cx).update(cx, |session, cx| {
            session.log.editor(Level::Error, format!("{err:#}"));
            cx.notify();
        });
    }
}

pub(crate) fn mib(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

pub(crate) fn texture_settings(open: &OpenProject, record: &AssetRecord) -> AnyElement {
    let settings = record.texture.clone().unwrap_or_default();
    let detected = open.roles.get(&record.guid).copied();
    let project_max = open.project.config.import.max_texture_size;
    let path = record.path.clone();

    let mut roles = div().flex().flex_wrap().gap_1();
    let auto_label = match detected {
        Some(role) => trf("Auto: {role}", &[("role", &tr(role.label()))]),
        None => tr("Auto: unused (not imported)").to_string(),
    };
    {
        let path = path.clone();
        roles = roles.child(ui::tool_button("role-auto", auto_label, settings.role.is_none(), move |_, _, cx| {
            change_meta(path.clone(), |meta| meta.texture.get_or_insert_with(TextureSettings::default).role = None, cx)
        }));
    }
    for role in TextureRole::ALL {
        let path = path.clone();
        roles = roles.child(ui::tool_button(
            SharedString::from(format!("role-{}", role.key())),
            tr(role.label()),
            settings.role == Some(role),
            move |_, _, cx| change_meta(path.clone(), move |meta| meta.texture.get_or_insert_with(TextureSettings::default).role = Some(role), cx),
        ));
    }

    let mut sizes = div().flex().flex_wrap().gap_1();
    {
        let path = path.clone();
        let label = match project_max {
            Some(max) => trf("Project ({max})", &[("max", &max)]),
            None => tr("Project (source size)").to_string(),
        };
        sizes = sizes.child(ui::tool_button("size-project", label, settings.max_size.is_none(), move |_, _, cx| {
            change_meta(path.clone(), |meta| meta.texture.get_or_insert_with(TextureSettings::default).max_size = None, cx)
        }));
    }
    for size in SIZES {
        let path = path.clone();
        sizes = sizes.child(ui::tool_button(
            SharedString::from(format!("size-{size}")),
            size.to_string(),
            settings.max_size == Some(size),
            move |_, _, cx| change_meta(path.clone(), move |meta| meta.texture.get_or_insert_with(TextureSettings::default).max_size = Some(size), cx),
        ));
    }
    div()
        .flex()
        .flex_col()
        .child(section(tr("Texture Compression")))
        .child(row(tr("Role"), roles))
        .child(row(tr("Max size"), sizes))
        .child(
            div()
                .px_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("KTX2 with mipmaps and zstd. Color: BC7 sRGB · Normal: BC5 · Linear: BC7.")),
        )
        .into_any_element()
}

pub(crate) fn gltf_settings(open: &OpenProject, record: &AssetRecord) -> AnyElement {
    let settings = record.gltf.clone().unwrap_or_default();
    let project_budget = open.project.config.import.max_point_lights.unwrap_or(DEFAULT_POINT_LIGHT_BUDGET);
    let path = record.path.clone();
    let merged = open
        .last_import
        .as_ref()
        .and_then(|last| last.lights_merged.iter().find(|(merged, _)| *merged == record.path))
        .map(|(_, merge)| merge.clone());

    let mut merge = div().flex().gap_1();
    for (id, label, value) in [("merge-default", "Default (on)", None), ("merge-on", "On", Some(true)), ("merge-off", "Off", Some(false))] {
        let path = path.clone();
        merge = merge.child(ui::tool_button(id, tr(label), settings.merge_point_lights == value, move |_, _, cx| {
            change_meta(path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).merge_point_lights = value, cx)
        }));
    }
    let mut budgets = div().flex().flex_wrap().gap_1();
    {
        let path = path.clone();
        budgets = budgets.child(ui::tool_button(
            "budget-project",
            trf("Project ({budget})", &[("budget", &project_budget)]),
            settings.max_point_lights.is_none(),
            move |_, _, cx| change_meta(path.clone(), |meta| meta.gltf.get_or_insert_with(GltfSettings::default).max_point_lights = None, cx),
        ));
    }
    for budget in BUDGETS {
        let path = path.clone();
        budgets = budgets.child(ui::tool_button(
            SharedString::from(format!("budget-{budget}")),
            budget.to_string(),
            settings.max_point_lights == Some(budget),
            move |_, _, cx| change_meta(path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).max_point_lights = Some(budget), cx),
        ));
    }
    let mut pivots = div().flex().flex_wrap().gap_1();
    for (value, label) in [(Pivot::File, "As in the File"), (Pivot::Center, "Center"), (Pivot::BottomCenter, "Bottom Center")] {
        let path = path.clone();
        pivots = pivots.child(
            ui::tool_button(SharedString::from(format!("pivot-{}", value.key())), tr(label), settings.pivot.unwrap_or_default() == value, move |_, _, cx| {
                change_meta(path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).pivot = (value != Pivot::File).then_some(value), cx)
            })
            .tooltip(ui::tooltip(match value {
                Pivot::File => tr("The origin stays where the file has it"),
                Pivot::Center => tr("The origin goes to the centre of the model"),
                Pivot::BottomCenter => tr("The origin goes to the centre of the bottom: the model stands on it"),
            })),
        );
    }
    let offset = settings.pivot_offset.map(|[x, y, z]| {
        let path = path.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().text_xs().child(format!("X {x:.3}  Y {y:.3}  Z {z:.3} m")))
            .child(ui::tool_button("pivot-offset-reset", tr("Reset"), false, move |_, _, cx| {
                change_meta(path.clone(), |meta| meta.gltf.get_or_insert_with(GltfSettings::default).pivot_offset = None, cx)
            }))
    });
    let split = record.path.to_ascii_lowercase().ends_with(".glb").then(|| {
        let path = path.clone();
        ui::tool_button("split-objects", tr("Split into Objects"), false, move |_, _, cx| {
            let path = path.clone();
            cx.defer(move |cx| {
                let split = crate::content_ops::split_model(&path, cx);
                crate::asset_actions::report(split, tr("Cannot split the model"), cx);
            })
        })
        .tooltip(ui::tooltip(tr("One model per object of this file, in a folder next to it")))
    });
    let vg = settings.virtual_geometry == Some(true);
    let virtual_geometry = {
        let path = path.clone();
        ui::facet_switch("virtual-geometry", tr("Virtual Geometry (Facet)"), vg, move |_, _, cx| {
            change_meta(
                path.clone(),
                move |meta| {
                    let gltf = meta.gltf.get_or_insert_with(GltfSettings::default);
                    gltf.virtual_geometry = (!vg).then_some(true);
                    // The foliage switches only work with virtual geometry.
                    if vg {
                        gltf.alpha_blend_as_mask = None;
                        gltf.ignore_vertex_colors = None;
                    }
                },
                cx,
            )
        })
        .tooltip(ui::tooltip(tr("Facet draws the model with clusters and streaming: millions of triangles, no LODs to make")))
    };
    let foliage = vg.then(|| {
        let mask = settings.alpha_blend_as_mask == Some(true);
        let colors = settings.ignore_vertex_colors == Some(true);
        let (mask_path, colors_path) = (path.clone(), path.clone());
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(
                ui::tool_button("alpha-blend-as-mask", tr("Transparent as Cutout"), mask, move |_, _, cx| {
                    change_meta(mask_path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).alpha_blend_as_mask = (!mask).then_some(true), cx)
                })
                .tooltip(ui::tooltip(tr("Transparent materials are drawn as an alpha cutout at 0.5: Facet does not draw transparency"))),
            )
            .child(
                ui::tool_button("ignore-vertex-colors", tr("Ignore Vertex Colors"), colors, move |_, _, cx| {
                    change_meta(colors_path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).ignore_vertex_colors = (!colors).then_some(true), cx)
                })
                .tooltip(ui::tooltip(tr("Vertex colors that hold data for another engine (wind, masks) are not used as a tint"))),
            )
    });
    // Facet meshes are as dense as the file: Displacement needs vertices, so
    // the clusters can be cut finer at import.
    let tessellation = vg.then(|| {
        let current = settings.facet_tessellation;
        let mut choices = div().flex().flex_wrap().gap_1();
        for (edge, label) in [(None, "Off"), (Some(0.05), "5 cm"), (Some(0.02), "2 cm"), (Some(0.01), "1 cm"), (Some(0.005), "5 mm")] {
            let path = path.clone();
            let active = current.map(|c| (c * 1000.0).round()) == edge.map(|e: f32| (e * 1000.0).round());
            let id = SharedString::from(format!("facet-tessellation-{}", edge.map_or(0, |e| (e * 1000.0).round() as u32)));
            choices = choices.child(
                ui::icon_button(id, "tessellation", Some(tr(label)), active, move |_, _, cx| {
                    change_meta(path.clone(), move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).facet_tessellation = edge, cx)
                })
                .tooltip(ui::tooltip(match edge {
                    None => tr("The clusters keep the triangles of the file"),
                    Some(_) => trf("Cut the triangles until no edge is longer than {length}, so the Displacement of a material has vertices to move", &[("length", &tr(label).to_string())]).into(),
                })),
            );
        }
        choices
    });
    // Triangle budget of the fallback mesh built for ray tracing, distance fields and GI cards.
    let fallback_triangles = vg.then(|| {
        let current = settings.facet_fallback_triangles;
        let mut choices = div().flex().flex_wrap().gap_1();
        for (budget, label) in [
            (None, "Auto"),
            (Some(2_000), "2K"),
            (Some(8_000), "8K"),
            (Some(32_000), "32K"),
            (Some(65_536), "64K"),
            (Some(131_072), "128K"),
        ] {
            let path = path.clone();
            let active = current == budget;
            let id = SharedString::from(format!("facet-fallback-{}", budget.unwrap_or(0)));
            choices = choices.child(
                ui::tool_button(id, tr(label), active, move |_, _, cx| {
                    change_meta(
                        path.clone(),
                        move |meta| meta.gltf.get_or_insert_with(GltfSettings::default).facet_fallback_triangles = budget,
                        cx,
                    )
                })
                .tooltip(ui::tooltip(match budget {
                    None => tr("Automatic fallback budget: 1/16 of the source triangles (128 to 65,536)"),
                    Some(_) => trf(
                        "Build the ray tracing and GI fallback mesh with up to {budget} triangles",
                        &[("budget", &tr(label).to_string())],
                    )
                    .into(),
                })),
            );
        }
        choices
    });
    let apply = crate::model_collision::apply_to(path.clone());
    div()
        .flex()
        .flex_col()
        .child(section(tr("Model")))
        .child(row(tr("Pivot"), pivots))
        .children(offset.map(|offset| row(tr("Pivot offset"), offset)))
        .children(split.map(|split| row(tr("Objects"), split)))
        .child(row(tr("Virtual geometry"), virtual_geometry))
        .children(foliage.map(|foliage| row(tr("Foliage"), foliage)))
        .children(tessellation.map(|tessellation| row(tr("Tessellation"), tessellation)))
        .children(fallback_triangles.map(|fallback| row(tr("RT fallback"), fallback)))
        .child(
            div()
                .px_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("Edit Pivot in the level moves the pivot by hand: select the model and press the Edit Pivot button in Details.")),
        )
        .child(section(tr("Geometry")))
        .children(crate::model_options::rows("settings", &settings, &apply).into_iter().map(|(label, control)| row(label, control)))
        .child(crate::model_collision::section(open, record, &settings, &apply))
        .child(section(tr("Point Light Clustering")))
        .child(row(tr("Merge point lights"), merge))
        .child(row(tr("Light budget"), budgets))
        .child(div().px_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(match merged {
            Some(merge) => trf("Last import: {before} point lights merged into {after} (cells of {cell} m)", &[
                ("before", &merge.before),
                ("after", &merge.after),
                ("cell", &merge.cell),
            ]),
            None => tr("Last import: within the budget, no lights merged.").to_string(),
        }))
        .into_any_element()
}

pub(crate) fn splat_settings(record: &AssetRecord) -> AnyElement {
    let settings = record.splat.clone().unwrap_or_default();
    let path = record.path.clone();
    let source_default = if record.path.to_ascii_lowercase().ends_with(".ply") { tr("Auto (Y down)") } else { tr("Auto (Y up)") };

    let mut axes = div().flex().flex_wrap().gap_1();
    {
        let path = path.clone();
        axes = axes.child(ui::tool_button("splat-axes-auto", source_default, settings.axes.is_none(), move |_, _, cx| {
            change_meta(path.clone(), |meta| meta.splat.get_or_insert_with(SplatSettings::default).axes = None, cx)
        }));
    }
    for (value, label) in [(SplatAxes::YUp, "Y up"), (SplatAxes::YDown, "Y down")] {
        let path = path.clone();
        axes = axes.child(ui::tool_button(
            SharedString::from(format!("splat-axes-{}", value.key())),
            tr(label),
            settings.axes == Some(value),
            move |_, _, cx| change_meta(path.clone(), move |meta| meta.splat.get_or_insert_with(SplatSettings::default).axes = Some(value), cx),
        ));
    }
    let mut detail = div().flex().flex_wrap().gap_1();
    for (value, label) in [(None, "All (3)"), (Some(2), "2"), (Some(1), "1"), (Some(0), "Color only")] {
        let path = path.clone();
        detail = detail.child(ui::tool_button(
            SharedString::from(format!("splat-sh-{}", value.map_or("all".to_owned(), |degree: u32| degree.to_string()))),
            tr(label),
            settings.max_sh_degree.filter(|degree| *degree < 3) == value,
            move |_, _, cx| change_meta(path.clone(), move |meta| meta.splat.get_or_insert_with(SplatSettings::default).max_sh_degree = value, cx),
        ));
    }
    div()
        .flex()
        .flex_col()
        .child(section(tr("Gaussian Splat")))
        .child(row(tr("Up axis"), axes))
        .child(row(tr("View-dependent color"), detail))
        .child(
            div()
                .px_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("Splats trained with 3DGS have Y down. Fewer color bands: smaller file, the color no longer changes with the view.")),
        )
        .into_any_element()
}

/// The project's own settings, whatever is selected.
fn project_section(open: &OpenProject) -> AnyElement {
    let show = open.project.config.project.show_readme_on_open == Some(true);
    let choices = [("project-readme-show", tr("Show"), true), ("project-readme-hide", tr("Don't show"), false)]
        .map(|(id, label, value)| ui::tool_button(id, label, show == value, move |_, _, cx| crate::readme::set_show_on_open(value, cx)));
    let open_now = ui::icon_button("project-readme-open", "readme", Some(tr("Open")), false, |_, _, cx| crate::readme::open_or_explain(cx))
        .tooltip(ui::tooltip(tr("Project README: what this project is about, from its README.md")));
    div()
        .flex()
        .flex_col()
        .child(section(tr("Project Settings")))
        .child(row(tr("README on open"), div().flex().flex_wrap().items_center().gap_1().children(choices).child(open_now)))
        .into_any_element()
}

fn project_settings(open: &OpenProject) -> AnyElement {
    let import = &open.project.config.import;
    let quality = import.quality.clone().unwrap_or_else(|| "basic".to_owned());
    let mut qualities = div().flex().flex_wrap().gap_1();
    for name in QUALITY_NAMES {
        qualities = qualities.child(ui::tool_button(SharedString::from(format!("quality-{name}")), name, quality == name, move |_, _, cx| {
            change_project(move |import| import.quality = Some(name.to_owned()), cx)
        }));
    }
    let mut sizes = div().flex().flex_wrap().gap_1();
    sizes = sizes.child(ui::tool_button("project-size-none", tr("Source"), import.max_texture_size.is_none(), |_, _, cx| {
        change_project(|import| import.max_texture_size = None, cx)
    }));
    for size in [1024u32, 2048, 4096] {
        sizes = sizes.child(ui::tool_button(
            SharedString::from(format!("project-size-{size}")),
            size.to_string(),
            import.max_texture_size == Some(size),
            move |_, _, cx| change_project(move |import| import.max_texture_size = Some(size), cx),
        ));
    }
    let budget = import.max_point_lights.unwrap_or(DEFAULT_POINT_LIGHT_BUDGET);
    let mut budgets = div().flex().flex_wrap().gap_1();
    for value in BUDGETS {
        budgets = budgets.child(ui::tool_button(
            SharedString::from(format!("project-budget-{value}")),
            value.to_string(),
            budget == value,
            move |_, _, cx| change_project(move |import| import.max_point_lights = Some(value), cx),
        ));
    }
    div()
        .flex()
        .flex_col()
        .child(project_section(open))
        .child(section(tr("Project Import Settings")))
        .child(row(tr("BCn quality"), qualities))
        .child(row(tr("Max texture size"), sizes))
        .child(row(tr("Point light budget"), budgets))
        .into_any_element()
}

panel_presentation!(ImportSettingsPanel, PanelKind::ImportSettings);

impl BasePanel for ImportSettingsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::ImportSettings.name()
    }
}

impl Render for ImportSettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = ProjectState::global(cx);
        let selected = state.read(cx).selected.clone();
        let thumbnail = selected.as_deref().and_then(|path| state.update(cx, |state, _| state.thumbnail(path)));
        let s = state.read(cx);
        let busy = s.busy.clone();
        let mut body = div().id("import-settings-body").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col().pb_3();

        match (&s.current, selected.as_deref().and_then(|path| s.current.as_ref()?.record(path))) {
            (None, _) => {
                body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No project open.")));
            }
            (Some(open), None) => {
                body = body
                    .child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Select an asset in the Content Browser.")))
                    .child(project_settings(open));
            }
            (Some(open), Some(record)) => {
                let outputs = open.outputs(record);
                let used_by = open.used_by(record);
                let uses: Vec<String> =
                    record.dependencies.iter().filter_map(|guid| open.db.get(*guid).map(|dep| dep.path.clone())).collect();
                let path = record.path.clone();
                body = body
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .p_3()
                            .children(thumbnail.map(|file| img(file).size(px(96.)).object_fit(ObjectFit::Contain)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w(px(0.))
                                    .child(div().text_base().child(project::file_name(&record.path).to_owned()))
                                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(project::kind_label(record.kind))))
                                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("Content/{}", record.path))),
                            ),
                    )
                    .child(info(tr("Size"), mib(record.size)))
                    .child(info(tr("GUID"), record.guid.to_string()))
                    .child(info(
                        tr("Imported as"),
                        if outputs.is_empty() {
                            tr("not imported (no glTF uses it)").to_string()
                        } else {
                            outputs.iter().map(|(logical, size)| format!("{logical} ({})", mib(*size))).collect::<Vec<_>>().join(", ")
                        },
                    ))
                    .when(!uses.is_empty(), |body| body.child(info(tr("Uses"), trf("{count} assets", &[("count", &uses.len())]))))
                    .when(!used_by.is_empty(), |body| body.child(info(tr("Used by"), used_by.join(", "))))
                    .when(!record.missing.is_empty(), |body| {
                        body.child(row(tr("Missing"), div().text_sm().text_color(rgb(ui::ERROR)).child(record.missing.join(", "))))
                    })
                    .child(match record.kind {
                        AssetKind::Texture => texture_settings(open, record),
                        AssetKind::Gltf => gltf_settings(open, record),
                        AssetKind::Splat => splat_settings(record),
                        _ => div()
                            .px_3()
                            .pt_3()
                            .text_sm()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(tr("No import settings: this asset is copied as it is."))
                            .into_any_element(),
                    })
                    .child(
                        div().flex().gap_2().px_3().pt_3().child(
                            ui::icon_button("reimport", "restart", Some(tr("Reimport")), false, move |_, _, cx| {
                                let path = path.clone();
                                ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
                            })
                            .when(busy.is_some(), |this| this.opacity(0.5)),
                        ),
                    )
                    .child(project_settings(open));
            }
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::ImportSettings))
            .children(busy.map(|(reason, started)| {
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .bg(rgb(0x3a3220))
                    .text_color(rgb(ui::WARN))
                    .child(trf("Importing ({reason})… {seconds} s", &[("reason", &reason), ("seconds", &started.elapsed().as_secs())]))
            }))
            .child(body)
    }
}
