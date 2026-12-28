//! `stat unit` and `stat unitgraph`: Frame, Game, Render and GPU times, each
//! name in the colour of its series and each number coloured by the budget,
//! and for `unitgraph` a graph of the last seconds that scrolls in real time,
//! over the viewport.
//!
//! The four times come from the profiler's frame history ([`FrameSample`]);
//! the graph is an image drawn on the CPU every frame (one column per
//! frame, newest on the right) and shown by a UI node, with the 60 and 30 FPS
//! budget lines. Each value is written in the colour of its line, and its
//! number turns yellow or red when it goes over the 60 or 30 FPS budget.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use oxide_protocol::profiler::{Corner, FrameSample};
use oxide_remote::EditorOnly;

/// Size of the graph, in pixels: one column per frame.
pub const WIDTH: u32 = 300;
pub const HEIGHT: u32 = 110;

/// The budgets drawn as lines and used to colour the numbers.
const BUDGET_60: f32 = 1000.0 / 60.0;
const BUDGET_30: f32 = 1000.0 / 30.0;

/// The four series, in the order of the rows: name and colour (sRGB).
pub const SERIES: [(&str, [u8; 3]); 4] = [
    ("Frame", [235, 235, 235]),
    ("Game", [90, 210, 110]),
    ("Render", [80, 160, 255]),
    ("GPU", [255, 120, 70]),
];

fn value(sample: &FrameSample, series: usize) -> f32 {
    match series {
        0 => sample.frame_ms,
        1 => sample.game_ms,
        2 => sample.render_ms,
        _ => sample.gpu_ms,
    }
}

/// The top of the graph in milliseconds: at least the 30 FPS budget, then
/// the next step that holds the slowest frame shown (so a spike does not
/// flatten everything but still fits).
pub fn scale(samples: &[FrameSample]) -> f32 {
    let worst = samples.iter().flat_map(|sample| (0..SERIES.len()).map(move |series| value(sample, series))).fold(0.0f32, f32::max);
    [BUDGET_30 * 1.2, 50.0, 66.7, 100.0, 200.0, 500.0, 1000.0].into_iter().find(|top| worst <= *top).unwrap_or(1000.0)
}

/// The colour of a number: under the 60 FPS budget, under 30, above.
pub fn budget_color(ms: f32) -> Color {
    if ms <= BUDGET_60 {
        Color::srgb(0.55, 0.9, 0.55)
    } else if ms <= BUDGET_30 {
        Color::srgb(0.98, 0.82, 0.3)
    } else {
        Color::srgb(1.0, 0.4, 0.35)
    }
}

/// The pixels of the graph (RGBA8, sRGB, rows from the top): the budget
/// lines, then each series as a line through the frames, newest on the right.
pub fn rasterize(samples: &[FrameSample], top_ms: f32) -> Vec<u8> {
    let (width, height) = (WIDTH as usize, HEIGHT as usize);
    let mut pixels = vec![0u8; width * height * 4];
    let y_of = |ms: f32| -> i32 {
        let t = (ms / top_ms).clamp(0.0, 1.0);
        ((1.0 - t) * (height - 1) as f32).round() as i32
    };
    let put = |x: usize, y: i32, color: [u8; 3], alpha: u8, pixels: &mut Vec<u8>| {
        if y < 0 || y as usize >= height || x >= width {
            return;
        }
        let at = (y as usize * width + x) * 4;
        pixels[at..at + 3].copy_from_slice(&color);
        pixels[at + 3] = pixels[at + 3].max(alpha);
    };
    // Budget lines, dashed.
    for (budget, color) in [(BUDGET_60, [120, 200, 120]), (BUDGET_30, [220, 180, 70])] {
        if budget < top_ms {
            let y = y_of(budget);
            for x in (0..width).filter(|x| x % 6 < 3) {
                put(x, y, color, 150, &mut pixels);
            }
        }
    }
    let first = width.saturating_sub(samples.len());
    // GPU first and Frame last, so the frame line stays on top.
    for series in (0..SERIES.len()).rev() {
        let color = SERIES[series].1;
        let mut previous: Option<i32> = None;
        for (index, sample) in samples.iter().enumerate() {
            let x = first + index;
            let y = y_of(value(sample, series));
            // A vertical run joins this frame to the previous one.
            let (from, to) = match previous {
                Some(before) => (before.min(y), before.max(y)),
                None => (y, y),
            };
            for row in from..=to {
                put(x, row, color, 255, &mut pixels);
            }
            previous = Some(y);
        }
    }
    pixels
}

/// The overlay of `stat unitgraph`, built when the mode is chosen.
#[derive(Resource, Default)]
pub struct UnitGraph {
    pub root: Option<Entity>,
    /// The graph's own box, when it sits in another corner than the values.
    graph_root: Option<Entity>,
    image: Handle<Image>,
    /// The numbers of the four rows.
    values: [Option<Entity>; 4],
    /// The labels of the scale: top, 30 FPS and 60 FPS lines.
    labels: [Option<Entity>; 3],
    last_text: Option<oxide_platform::time::Instant>,
    /// The `UiScale` it was built for: the game may scale its interface,
    /// the graph keeps its size on screen.
    scale: f32,
    /// What it was built for.
    layout: Layout,
}

/// What the overlay shows and where.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Layout {
    /// With the graph (`unitgraph`) or only the rows (`unit`).
    pub with_graph: bool,
    /// Where the values go.
    pub corner: Corner,
    /// Where the graph goes; `None` (or the same corner) under the values.
    pub graph_corner: Option<Corner>,
}

impl Layout {
    /// The corner of the graph's own box, if it has one.
    fn separate_graph(self) -> Option<Corner> {
        self.graph_corner.filter(|corner| self.with_graph && *corner != self.corner)
    }
}

/// Puts an overlay box in a corner of the viewport, 8 pixels from the edges.
pub fn place(node: &mut Node, corner: Corner, px: &impl Fn(f32) -> f32) {
    let edge = Val::Px(px(8.0));
    (node.top, node.bottom) = if corner.is_top() { (edge, Val::Auto) } else { (Val::Auto, edge) };
    (node.left, node.right) = if corner.is_left() { (edge, Val::Auto) } else { (Val::Auto, edge) };
}

/// Logical pixels for the overlays over the viewport, whatever `UiScale`
/// the game sets for its own interface.
pub fn ui_px(world: &World) -> impl Fn(f32) -> f32 + use<> {
    let scale = world.get_resource::<UiScale>().map_or(1.0, |scale| scale.0.max(0.01));
    move |size| size / scale
}

#[derive(Component)]
struct GraphRoot;

fn despawn(world: &mut World) {
    let mut graph = world.resource_mut::<UnitGraph>();
    let roots = [graph.root.take(), graph.graph_root.take()];
    for root in roots.into_iter().flatten() {
        if let Ok(entity) = world.get_entity_mut(root) {
            entity.despawn();
        }
    }
}

/// Builds, refreshes or removes the overlay: `None` hides it.
pub fn update(world: &mut World, shown: Option<Layout>) {
    let Some(layout) = shown else {
        despawn(world);
        return;
    };
    let root = world.resource::<UnitGraph>().root.filter(|entity| world.get_entity(*entity).is_ok());
    let ui_scale = world.get_resource::<UiScale>().map_or(1.0, |scale| scale.0);
    let graph = world.resource::<UnitGraph>();
    if root.is_none() || (graph.scale - ui_scale).abs() > 1e-3 || graph.layout != layout {
        despawn(world);
        build(world, layout);
        let mut graph = world.resource_mut::<UnitGraph>();
        graph.scale = ui_scale;
        graph.layout = layout;
    }
    let samples = world.get_resource::<crate::profiler::Profiler>().map(|profiler| profiler.recent(WIDTH as usize)).unwrap_or_default();
    let top = scale(&samples);
    let pixels = rasterize(&samples, top);
    let handle = world.resource::<UnitGraph>().image.clone();
    if let Some(mut images) = world.get_resource_mut::<Assets<Image>>()
        && let Some(mut image) = images.get_mut(&handle)
    {
        image.data = Some(pixels);
    }
    // The numbers change four times a second, the graph every frame.
    let due = world.resource::<UnitGraph>().last_text.is_none_or(|time| time.elapsed().as_secs_f32() >= 0.25);
    if !due {
        return;
    }
    let recent = &samples[samples.len().saturating_sub(30)..];
    let graph = world.resource::<UnitGraph>();
    let (values, labels) = (graph.values, graph.labels);
    for (series, entity) in values.iter().enumerate() {
        let measured: Vec<f32> = recent.iter().map(|sample| value(sample, series)).filter(|ms| *ms > 0.0).collect();
        let (text, color) = if measured.is_empty() {
            ("  n/a".to_owned(), Color::srgb(0.6, 0.6, 0.6))
        } else {
            let ms = measured.iter().sum::<f32>() / measured.len() as f32;
            // The frame row also says the frames per second.
            let text = if series == 0 { format!("{ms:6.2} ms  {:4.0} FPS", 1000.0 / ms) } else { format!("{ms:6.2} ms") };
            (text, budget_color(ms))
        };
        if let Some(entity) = entity
            && let Ok(mut node) = world.get_entity_mut(*entity)
        {
            if let Some(mut value) = node.get_mut::<Text>() {
                value.0 = text;
            }
            if let Some(mut value) = node.get_mut::<TextColor>() {
                value.0 = color;
            }
        }
    }
    let px = ui_px(world);
    let marks = [(top, format!("{top:.0} ms")), (BUDGET_30, "30 FPS".to_owned()), (BUDGET_60, "60 FPS".to_owned())];
    for (entity, (ms, text)) in labels.iter().zip(marks) {
        let Some(entity) = entity else { continue };
        let Ok(mut node) = world.get_entity_mut(*entity) else { continue };
        let inside = ms <= top;
        let y = px((1.0 - ms / top).clamp(0.0, 1.0) * (HEIGHT as f32 - 1.0));
        if let Some(mut value) = node.get_mut::<Text>() {
            value.0 = text;
        }
        if let Some(mut layout) = node.get_mut::<Node>() {
            layout.top = Val::Px((y - px(7.0)).max(0.0));
            layout.display = if inside { Display::Flex } else { Display::None };
        }
    }
    world.resource_mut::<UnitGraph>().last_text = Some(oxide_platform::time::Instant::now());
}

fn build(world: &mut World, layout: Layout) {
    let image = Image::new_fill(
        Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[0, 0, 0, 0],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    let image = world.resource_mut::<Assets<Image>>().add(image);
    let px = ui_px(world);
    let font = |size: f32| TextFont { font_size: FontSize::Px(px(size)), ..default() };
    let spawn_box = |world: &mut World, name: &'static str, corner: Corner| {
        let mut node = Node {
            position_type: PositionType::Absolute,
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(px(4.0)),
            padding: UiRect::axes(Val::Px(px(8.0)), Val::Px(px(6.0))),
            ..default()
        };
        place(&mut node, corner, &px);
        world
            .spawn((
                Name::new(name),
                EditorOnly,
                GraphRoot,
                oxide_remote::editor::ViewportOverlay,
                node,
                BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                GlobalZIndex(i32::MAX - 1),
                Pickable::IGNORE,
            ))
            .id()
    };
    let root = spawn_box(world, "Unit Stats", layout.corner);
    let graph_root = layout.separate_graph().map(|corner| spawn_box(world, "Unit Graph", corner));
    let mut values = [None; 4];
    for (index, (name, [r, g, b])) in SERIES.iter().enumerate() {
        let row = world
            .spawn((Node { flex_direction: FlexDirection::Row, column_gap: Val::Px(px(8.0)), ..default() }, Pickable::IGNORE, ChildOf(root)))
            .id();
        world.spawn((
            Node { width: Val::Px(px(14.0)), height: Val::Px(px(3.0)), align_self: AlignSelf::Center, ..default() },
            BackgroundColor(Color::srgb_u8(*r, *g, *b)),
            Pickable::IGNORE,
            ChildOf(row),
        ));
        world.spawn((
            Node { width: Val::Px(px(60.0)), ..default() },
            Text::new(*name),
            font(15.0),
            TextColor(Color::srgb_u8(*r, *g, *b)),
            Pickable::IGNORE,
            ChildOf(row),
        ));
        values[index] = Some(world.spawn((Text::new(""), font(15.0), TextColor(Color::WHITE), Pickable::IGNORE, ChildOf(row))).id());
    }
    let frame = world
        .spawn((
            Node {
                width: Val::Px(px(WIDTH as f32)),
                height: Val::Px(px(HEIGHT as f32)),
                margin: UiRect::top(Val::Px(px(2.0))),
                display: if layout.with_graph { Display::Flex } else { Display::None },
                ..default()
            },
            BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.04)),
            Pickable::IGNORE,
            ChildOf(graph_root.unwrap_or(root)),
        ))
        .id();
    world.spawn((
        Node { position_type: PositionType::Absolute, width: Val::Px(px(WIDTH as f32)), height: Val::Px(px(HEIGHT as f32)), ..default() },
        ImageNode::new(image.clone()),
        Pickable::IGNORE,
        ChildOf(frame),
    ));
    let mut labels = [None; 3];
    for (index, label) in labels.iter_mut().enumerate() {
        // The top of the scale on the right, the budget lines on the left.
        let (left, right) = if index == 0 { (Val::Auto, Val::Px(px(3.0))) } else { (Val::Px(px(3.0)), Val::Auto) };
        *label = Some(
            world
                .spawn((
                    Node { position_type: PositionType::Absolute, left, right, ..default() },
                    Text::new(""),
                    font(11.0),
                    TextColor(Color::srgba(1.0, 1.0, 1.0, 0.55)),
                    Pickable::IGNORE,
                    ChildOf(frame),
                ))
                .id(),
        );
    }
    let mut graph = world.resource_mut::<UnitGraph>();
    graph.root = Some(root);
    graph.graph_root = graph_root;
    graph.image = image;
    graph.values = values;
    graph.labels = labels;
    graph.last_text = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(frame: f32, game: f32, render: f32, gpu: f32) -> FrameSample {
        FrameSample { frame: 0, frame_ms: frame, game_ms: game, render_ms: render, gpu_ms: gpu, ..Default::default() }
    }

    #[test]
    fn the_scale_holds_the_slowest_frame_and_never_goes_under_30_fps() {
        assert!((scale(&[sample(8.0, 3.0, 2.0, 5.0)]) - BUDGET_30 * 1.2).abs() < 1e-3);
        assert_eq!(scale(&[sample(45.0, 3.0, 2.0, 5.0)]), 50.0);
        assert_eq!(scale(&[sample(150.0, 3.0, 2.0, 5.0)]), 200.0);
        assert_eq!(scale(&[]), BUDGET_30 * 1.2);
    }

    #[test]
    fn the_graph_draws_each_frame_in_its_column_newest_on_the_right() {
        let samples = vec![sample(10.0, 2.0, 3.0, 8.0); 5];
        let pixels = rasterize(&samples, 40.0);
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
        let column = |x: usize| (0..HEIGHT as usize).any(|y| pixels[(y * WIDTH as usize + x) * 4 + 3] == 255);
        assert!(column(WIDTH as usize - 1), "the newest frame is in the last column");
        assert!(column(WIDTH as usize - 5));
        assert!(!column(WIDTH as usize - 6), "no frame before the history");
        // The frame line (10 ms of 40) is a quarter up, in its colour.
        let y = ((1.0 - 10.0 / 40.0) * (HEIGHT - 1) as f32).round() as usize;
        let at = (y * WIDTH as usize + WIDTH as usize - 1) * 4;
        assert_eq!(&pixels[at..at + 3], &SERIES[0].1);
    }

    #[test]
    fn numbers_turn_yellow_then_red_over_budget() {
        assert_ne!(budget_color(10.0), budget_color(20.0));
        assert_ne!(budget_color(20.0), budget_color(50.0));
    }

    #[test]
    fn the_overlay_comes_and_goes() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<UnitGraph>();
        let graph = Layout { with_graph: true, ..default() };
        update(&mut world, Some(graph));
        let root = world.resource::<UnitGraph>().root.expect("built");
        assert!(world.get::<oxide_remote::editor::ViewportOverlay>(root).is_some());
        assert!(world.resource::<UnitGraph>().graph_root.is_none(), "the graph under the values");
        update(&mut world, Some(graph));
        assert_eq!(world.resource::<UnitGraph>().root, Some(root), "built once");
        // The graph in another corner: a box of its own, at the bottom left.
        update(&mut world, Some(Layout { graph_corner: Some(Corner::BottomLeft), ..graph }));
        let graph_root = world.resource::<UnitGraph>().graph_root.expect("a box for the graph");
        let node = world.get::<Node>(graph_root).unwrap();
        assert!(node.bottom != Val::Auto && node.left != Val::Auto && node.top == Val::Auto && node.right == Val::Auto);
        update(&mut world, Some(Layout::default()));
        assert!(world.get_entity(graph_root).is_err(), "rows only: the graph box goes");
        let rows_only = world.resource::<UnitGraph>().root.expect("rebuilt without the graph");
        assert!(world.get_entity(root).is_err());
        update(&mut world, None);
        assert!(world.resource::<UnitGraph>().root.is_none());
        assert!(world.get_entity(rows_only).is_err());
    }
}
