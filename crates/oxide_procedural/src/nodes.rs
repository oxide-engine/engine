//! The library of nodes: what each one is called, what goes in and out of it, and what it does.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use glam::{EulerRot, IVec2, Quat, Vec2, Vec3Swizzles};

use crate::graph::Value;
use crate::points::{Chance, Near, Point, REACH, mix, patches, scattered, spaced, squares, within};
use crate::run::{Job, Values};
use crate::shape::Shape;

pub const PARAMETER: &str = "parameter";
/// The only node that is laid out from the middle of the area.
pub(crate) const GRID: &str = "grid";
/// The node whose shape is the area itself.
pub(crate) const AREA: &str = "area";

/// What goes through a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinType {
    Points,
    Shape,
    Number,
}

/// What an input that is not connected is worth, and a property that nobody set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Initial {
    /// It must be connected.
    Required,
    /// The node does without it.
    Nothing,
    Number(f32),
    Flag(bool),
    Text(&'static str),
    NoModels,
}

impl Initial {
    pub fn value(self) -> Option<Value> {
        Some(match self {
            Self::Required | Self::Nothing => return None,
            Self::Number(number) => Value::Number(number),
            Self::Flag(flag) => Value::Flag(flag),
            Self::Text(text) => Value::Text(text.to_owned()),
            Self::NoModels => Value::Models(Vec::new()),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PinDef {
    pub name: &'static str,
    pub label: &'static str,
    pub ty: PinType,
    pub initial: Initial,
}

#[derive(Clone, Copy, Debug)]
pub struct PropDef {
    pub name: &'static str,
    pub label: &'static str,
    pub initial: Initial,
    /// What it can be, when that is a list.
    pub choices: &'static [&'static str],
}

/// What a node does.
pub(crate) enum Run {
    /// Found once for the whole graph.
    Number(fn(&Values) -> f32),
    /// The same, when it can be found.
    Shape(fn(&Values) -> Result<Shape, String>),
    /// Found in every cell.
    Points(fn(&Job) -> Result<Vec<Point>, String>),
    /// What the graph makes.
    Models,
}

pub struct NodeDef {
    pub kind: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    /// Other words with which the search of the editor finds it.
    pub keywords: &'static str,
    pub inputs: Vec<PinDef>,
    pub outputs: Vec<PinDef>,
    pub props: Vec<PropDef>,
    /// Metres around a place on which the points that come out there depend.
    pub(crate) reach: fn(&Values) -> f32,
    pub(crate) run: Run,
}

impl NodeDef {
    pub fn initial(&self, name: &str) -> Option<Initial> {
        let pin = self.inputs.iter().find(|pin| pin.name == name).map(|pin| pin.initial);
        pin.or_else(|| self.props.iter().find(|prop| prop.name == name).map(|prop| prop.initial))
    }

    fn new(kind: &'static str, title: &'static str, category: &'static str, description: &'static str, run: Run) -> Self {
        let output = |name, label, ty| vec![PinDef { name, label, ty, initial: Initial::Nothing }];
        let outputs = match run {
            Run::Number(_) => output("value", "Value", PinType::Number),
            Run::Shape(_) => output("shape", "Shape", PinType::Shape),
            Run::Points(_) => output("points", "Points", PinType::Points),
            Run::Models => Vec::new(),
        };
        Self { kind, title, category, description, keywords: "", inputs: Vec::new(), outputs, props: Vec::new(), reach: |_| 0.0, run }
    }

    fn input(mut self, name: &'static str, label: &'static str, ty: PinType, initial: Initial) -> Self {
        self.inputs.push(PinDef { name, label, ty, initial });
        self
    }

    /// The points it works on.
    fn points(self) -> Self {
        self.input("points", "Points", PinType::Points, Initial::Required)
    }

    /// Where it works; everywhere when nothing is connected.
    fn inside(self) -> Self {
        self.input("inside", "Inside", PinType::Shape, Initial::Nothing)
    }

    fn number(self, name: &'static str, label: &'static str, number: f32) -> Self {
        self.input(name, label, PinType::Number, Initial::Number(number))
    }

    fn prop(mut self, name: &'static str, label: &'static str, initial: Initial) -> Self {
        self.props.push(PropDef { name, label, initial, choices: &[] });
        self
    }

    /// The first is what it is when nobody chose.
    fn choice(mut self, name: &'static str, label: &'static str, choices: &'static [&'static str]) -> Self {
        self.props.push(PropDef { name, label, initial: Initial::Text(choices[0]), choices });
        self
    }

    fn reach(mut self, reach: fn(&Values) -> f32) -> Self {
        self.reach = reach;
        self
    }

    fn words(mut self, keywords: &'static str) -> Self {
        self.keywords = keywords;
        self
    }
}

/// The categories, in the order of the menu.
pub const CATEGORIES: [&str; 6] = ["Points", "Choose", "Change", "Shapes", "Numbers", "Results"];

pub fn all() -> &'static [NodeDef] {
    &LIBRARY
}

pub fn find(kind: &str) -> Option<&'static NodeDef> {
    LIBRARY.iter().find(|def| def.kind == kind)
}

/// Candidates that a node may try in a cell. Beyond that a spacing was typed wrong, and the
/// answer would come after minutes.
const MOST: f32 = 4_000_000.0;

const FACING: [&str; 3] = ["Along the spline", "To the spline", "Away from it"];
const OPERATIONS: [&str; 6] = ["Add", "Subtract", "Multiply", "Divide", "Smaller", "Larger"];

static LIBRARY: LazyLock<Vec<NodeDef>> = LazyLock::new(|| {
    vec![
        // Points
        NodeDef::new("scatter", "Scatter", "Points", "Points at random on the ground, never nearer to each other than a distance", Run::Points(scatter))
            .inside()
            .number("spacing", "Distance (m)", 8.0)
            .words("random surface sampler wood forest grass"),
        NodeDef::new(GRID, "Grid", "Points", "Points in rows on the ground, as an orchard or a field", Run::Points(grid))
            .inside()
            .number("along", "In the row (m)", 6.0)
            .number("across", "Between rows (m)", 6.0)
            .number("turn", "Turn (°)", 0.0)
            .words("rows orchard vineyard lattice"),
        NodeDef::new("along_spline", "Along a Spline", "Points", "Points at equal steps along a spline, of the object itself or another one of the level, and beside it", Run::Points(along_spline))
            .number("spacing", "Step (m)", 20.0)
            .number("aside", "Aside (m)", 0.0)
            .prop("spline", "Spline", Initial::Text(""))
            .prop("both_sides", "Both sides", Initial::Flag(false))
            .choice("facing", "Facing", &FACING)
            .words("road path lamps fence river street"),
        NodeDef::new("around", "Around Points", "Points", "A group of points around each of the others: bushes under the trees, chairs around a table", Run::Points(around))
            .points()
            .number("count_from", "How many, from", 2.0)
            .number("count_to", "to", 5.0)
            .number("from", "Distance from (m)", 1.0)
            .number("to", "to", 4.0)
            .reach(|values| values.number("to").max(0.0))
            .words("cluster group copy children"),
        // Choose
        NodeDef::new("slope", "Slope", "Choose", "Keeps the points where the ground is as steep as asked", Run::Points(slope))
            .points()
            .number("from", "From (°)", 0.0)
            .number("to", "to", 30.0)
            .number("softness", "Softness (°)", 5.0)
            .words("filter steep cliff"),
        NodeDef::new("height", "Height", "Choose", "Keeps the points between two heights of the world", Run::Points(height))
            .points()
            .number("from", "From (m)", -10_000.0)
            .number("to", "to", 10_000.0)
            .number("softness", "Softness (m)", 10.0)
            .words("filter altitude elevation"),
        NodeDef::new("layer", "Landscape Layer", "Choose", "Keeps the points where a layer of the landscape is painted as much as asked; from 0 to little, those where it is not", Run::Points(layer))
            .points()
            .prop("layer", "Layer", Initial::Text(""))
            .number("from", "From (0–1)", 0.5)
            .number("to", "to (0–1)", 1.0)
            .number("softness", "Softness (0–1)", 0.2)
            .words("filter paint grass rock material"),
        NodeDef::new("patches", "Patches", "Choose", "Keeps the points in patches of about a size, that cover a part of the ground", Run::Points(in_patches))
            .points()
            .number("size", "Size (m)", 80.0)
            .number("coverage", "Coverage (0–1)", 0.5)
            .number("softness", "Softness (0–1)", 0.1)
            .number("detail", "Detail (1–8)", 3.0)
            .words("noise filter clearings groves"),
        NodeDef::new("chance", "Chance", "Choose", "Keeps a part of the points, at random", Run::Points(chance))
            .points()
            .number("share", "Share (0–1)", 0.5)
            .words("random density filter thin"),
        NodeDef::new("inside", "Inside a Shape", "Choose", "Keeps the points inside a shape", Run::Points(inside))
            .points()
            .input("shape", "Shape", PinType::Shape, Initial::Required)
            .number("border", "Away from the edge (m)", 0.0)
            .number("softness", "Softness (m)", 0.0)
            .words("filter clip intersection"),
        NodeDef::new("outside", "Outside a Shape", "Choose", "Takes away the points inside a shape, and near it", Run::Points(outside))
            .points()
            .input("shape", "Shape", PinType::Shape, Initial::Required)
            .number("border", "Away from the edge (m)", 0.0)
            .number("softness", "Softness (m)", 0.0)
            .words("filter clear exclude road difference"),
        NodeDef::new("apart", "Keep Apart", "Choose", "Takes away points until no two are nearer than a distance: the larger stay", Run::Points(apart))
            .points()
            .number("distance", "Distance (m)", 4.0)
            .reach(|values| REACH * values.number("distance").max(0.0))
            .words("self pruning overlap minimum"),
        NodeDef::new("away_from", "Away from Points", "Choose", "Takes away the points that are near those of another list", Run::Points(away_from))
            .points()
            .input("others", "Others", PinType::Points, Initial::Required)
            .number("distance", "Distance (m)", 3.0)
            .reach(|values| values.number("distance").max(0.0))
            .words("difference exclude subtract"),
        NodeDef::new("join", "Join", "Choose", "All the points of up to four lists, each of them once", Run::Points(join))
            .input("a", "A", PinType::Points, Initial::Nothing)
            .input("b", "B", PinType::Points, Initial::Nothing)
            .input("c", "C", PinType::Points, Initial::Nothing)
            .input("d", "D", PinType::Points, Initial::Nothing)
            .words("union merge add"),
        // Change
        NodeDef::new("vary", "Vary", "Change", "Turns, tilts, moves and scales each point at random", Run::Points(vary))
            .points()
            .number("turn", "Turn, up to (°)", 180.0)
            .number("tilt", "Tilt, up to (°)", 0.0)
            .number("scale_from", "Scale from", 0.8)
            .number("scale_to", "to", 1.2)
            .number("shift", "Move, up to (m)", 0.0)
            .number("raise_from", "Raise from (m)", 0.0)
            .number("raise_to", "to", 0.0)
            .reach(|values| values.number("shift").max(0.0))
            .words("transform random rotation offset size"),
        NodeDef::new("lean", "Follow the Ground", "Change", "Leans the points the way the ground does", Run::Points(lean))
            .points()
            .number("amount", "How much (0–1)", 1.0)
            .words("align normal slope rotation"),
        NodeDef::new("on_ground", "Put on the Ground", "Change", "Brings the points to the height of the ground", Run::Points(on_ground))
            .points()
            .words("project landscape drop"),
        // Shapes
        NodeDef::new(AREA, "This Area", "Shapes", "The whole area of the content", Run::Shape(|values| Ok(values.setup.area.clone())))
            .words("bounds volume box"),
        NodeDef::new("circle", "Circle", "Shapes", "A circle around a place of the world", Run::Shape(circle))
            .number("x", "X (m)", 0.0)
            .number("y", "Y (m)", 0.0)
            .number("radius", "Radius (m)", 50.0),
        NodeDef::new("spline_strip", "Strip along a Spline", "Shapes", "The ground near a spline, of the object itself or another one of the level: a road, the banks of a river", Run::Shape(spline_strip))
            .prop("spline", "Spline", Initial::Text(""))
            .number("width", "Width (m)", 8.0)
            .words("road path river"),
        NodeDef::new("spline_inside", "Inside a Spline", "Shapes", "The ground that a closed spline has inside, of the object itself or another one of the level", Run::Shape(spline_inside))
            .prop("spline", "Spline", Initial::Text(""))
            .words("polygon region field zone"),
        NodeDef::new("shape_join", "Join Shapes", "Shapes", "What is in one shape or in the other", Run::Shape(|values| Ok(Shape::Either(values.shape("a")?, values.shape("b")?))))
            .input("a", "A", PinType::Shape, Initial::Required)
            .input("b", "B", PinType::Shape, Initial::Required)
            .words("union merge add"),
        NodeDef::new("shape_cut", "Cut Shapes", "Shapes", "What is in the first shape and not in the second", Run::Shape(|values| Ok(Shape::Without(values.shape("a")?, values.shape("b")?))))
            .input("a", "A", PinType::Shape, Initial::Required)
            .input("b", "Without", PinType::Shape, Initial::Required)
            .words("difference subtract hole"),
        // Numbers
        NodeDef::new(PARAMETER, "Parameter", "Numbers", "A number that is chosen where the graph is used", Run::Number(parameter))
            .prop("name", "Name", Initial::Text(""))
            .prop("default", "Default", Initial::Number(1.0))
            .prop("min", "Smallest", Initial::Number(0.0))
            .prop("max", "Largest", Initial::Number(10.0))
            .words("input variable expose"),
        NodeDef::new("math", "Math", "Numbers", "Two numbers together", Run::Number(math))
            .number("a", "A", 0.0)
            .number("b", "B", 0.0)
            .choice("operation", "Operation", &OPERATIONS)
            .words("add subtract multiply divide min max sum"),
        // Results
        NodeDef::new("models", "Place Models", "Results", "Puts a model on each point, one of a list", Run::Models)
            .points()
            .prop("models", "Models", Initial::NoModels)
            .number("draw_distance", "Seen up to (m, 0: always)", 0.0)
            .prop("collision", "Collision", Initial::Flag(true))
            .prop("shadows", "Shadows", Initial::Flag(true))
            .words("mesh spawn output static instances"),
    ]
});

fn too_many(job: &Job, spacing: f32) -> Result<(), String> {
    if squares(job.area, spacing) > MOST { Err("There would be too many points: the distance between them is too small".to_owned()) } else { Ok(()) }
}

fn scatter(job: &Job) -> Result<Vec<Point>, String> {
    let spacing = job.number("spacing").max(0.01);
    too_many(job, spacing)?;
    Ok(scattered(job.area, spacing, job.seed).into_iter().filter_map(|(at, seed)| job.born(at, seed)).collect())
}

fn grid(job: &Job) -> Result<Vec<Point>, String> {
    let step = Vec2::new(job.number("along"), job.number("across")).max(Vec2::splat(0.01));
    too_many(job, step.min_element())?;
    let angle = job.setup.turn + job.number("turn").to_radians();
    let turn = Vec2::from_angle(angle);
    let to_grid = |at: Vec2| Vec2::from_angle(-angle).rotate(at - job.setup.center) / step;
    let corners = [job.area.min, job.area.max, Vec2::new(job.area.min.x, job.area.max.y), Vec2::new(job.area.max.x, job.area.min.y)].map(to_grid);
    let low = corners.iter().fold(Vec2::INFINITY, |low, corner| low.min(*corner)).floor().as_ivec2();
    let high = corners.iter().fold(Vec2::NEG_INFINITY, |high, corner| high.max(*corner)).ceil().as_ivec2();
    let places = (low.y..=high.y).flat_map(|y| (low.x..=high.x).map(move |x| IVec2::new(x, y)));
    let born = places.filter_map(|place| {
        let at = job.setup.center + turn.rotate(place.as_vec2() * step);
        let mut point = job.born(at, mix(mix(job.seed, place.x as u32 as u64), place.y as u32 as u64))?;
        point.rotation = Quat::from_rotation_z(angle);
        Some(point)
    });
    Ok(born.collect())
}

fn along_spline(job: &Job) -> Result<Vec<Point>, String> {
    let path = job.spline()?;
    let step = job.number("spacing").max(0.05);
    let (length, aside) = (path.length(), job.number("aside"));
    let whole = (length / step).floor();
    // Of a line that closes the last point is the first.
    let count = whole as u32 + u32::from(!path.is_closed());
    let first = if path.is_closed() { 0.0 } else { (length - whole * step) / 2.0 };
    let sides: &[f32] = if job.flag("both_sides") { &[1.0, -1.0] } else { &[1.0] };
    let facing = FACING.iter().position(|name| *name == job.text("facing")).unwrap_or_default();
    let mut points = Vec::new();
    for index in 0..count {
        let Some((place, way)) = path.at(first + index as f32 * step) else { break };
        for (side, sign) in sides.iter().enumerate() {
            // To the right of who goes along it: Y is on the right.
            let out = way.perp() * *sign * if aside < 0.0 { -1.0 } else { 1.0 };
            let at = place.xy() + out * aside.abs();
            let Some(mut point) = job.born(at, mix(mix(job.seed, u64::from(index)), side as u64)) else { continue };
            point.rotation = Quat::from_rotation_z([way, -out, out][facing].to_angle());
            points.push(point);
        }
    }
    Ok(points)
}

fn around(job: &Job) -> Result<Vec<Point>, String> {
    let (least, most) = (job.number("count_from").max(0.0).round(), job.number("count_to").clamp(0.0, 1000.0).round());
    let (from, to) = (job.number("from").max(0.0), job.number("to").max(0.0));
    let mut points = Vec::new();
    for parent in job.points("points") {
        let mut chance = job.chance(parent);
        let count = chance.between(least, most.max(least) + 1.0) as u32;
        for index in 0..count {
            let way = Vec2::from_angle(chance.next() * std::f32::consts::TAU);
            // As many on every square metre, not on every metre from the middle.
            let far = chance.between(from * from, to * to).sqrt();
            points.extend(job.stands(parent.position.xy() + way * far, mix(mix(parent.seed, job.node.id.0), u64::from(index) + 2)));
        }
    }
    Ok(points)
}

/// The points that are kept, each with this chance from 0 to 1.
fn keep(job: &Job, share: impl Fn(&Point) -> f32) -> Result<Vec<Point>, String> {
    Ok(job.points("points").iter().filter(|point| job.chance(point).next() < share(point)).copied().collect())
}

fn slope(job: &Job) -> Result<Vec<Point>, String> {
    let (from, to, softness) = (job.number("from"), job.number("to"), job.number("softness"));
    // Flat ground is not at the soft end of a range that begins with it.
    let from = if from <= 0.0 { -90.0 } else { from };
    keep(job, |point| within(point.slope(), from, to, softness))
}

fn height(job: &Job) -> Result<Vec<Point>, String> {
    let (from, to, softness) = (job.number("from"), job.number("to"), job.number("softness"));
    keep(job, |point| within(point.position.z, from, to, softness))
}

fn layer(job: &Job) -> Result<Vec<Point>, String> {
    let name = job.text("layer");
    let Some(index) = job.world.layer(&name) else { return Err(format!("The landscape has no layer called \"{name}\"")) };
    let (from, to, softness) = (job.number("from"), job.number("to"), job.number("softness"));
    // Nothing at all and all of it are not at the soft ends of a range that has them.
    let (from, to) = (if from <= 0.0 { f32::NEG_INFINITY } else { from }, if to >= 1.0 { f32::INFINITY } else { to });
    keep(job, |point| {
        let ground = job.world.ground(point.position.xy());
        ground.map_or(0.0, |ground| within(ground.layers.get(index).copied().unwrap_or(0.0), from, to, softness))
    })
}

fn in_patches(job: &Job) -> Result<Vec<Point>, String> {
    let (size, detail) = (job.number("size"), job.number("detail").round() as u32);
    let (coverage, softness) = (job.number("coverage"), job.number("softness"));
    if coverage >= 1.0 {
        return Ok(job.points("points").to_vec());
    }
    keep(job, |point| within(patches(point.position.xy(), size, detail, job.seed), f32::NEG_INFINITY, coverage, softness))
}

fn chance(job: &Job) -> Result<Vec<Point>, String> {
    let share = job.number("share");
    keep(job, |_| share)
}

fn inside(job: &Job) -> Result<Vec<Point>, String> {
    let (shape, border, softness) = (job.shape("shape")?, job.number("border"), job.number("softness"));
    keep(job, |point| within(-shape.distance(point.position.xy()), border, f32::INFINITY, softness))
}

fn outside(job: &Job) -> Result<Vec<Point>, String> {
    let (shape, border, softness) = (job.shape("shape")?, job.number("border"), job.number("softness"));
    keep(job, |point| within(shape.distance(point.position.xy()), border, f32::INFINITY, softness))
}

fn apart(job: &Job) -> Result<Vec<Point>, String> {
    let points = job.points("points");
    let stay = spaced(points, job.number("distance").max(0.0));
    Ok(points.iter().zip(stay).filter(|(_, stay)| *stay).map(|(point, _)| *point).collect())
}

fn away_from(job: &Job) -> Result<Vec<Point>, String> {
    let others = job.points("others");
    let near = Near::new(others, job.number("distance").max(0.0));
    let free = |point: &&Point| near.of(others, point.position.xy()).next().is_none();
    Ok(job.points("points").iter().filter(free).copied().collect())
}

fn join(job: &Job) -> Result<Vec<Point>, String> {
    let mut seen = HashSet::new();
    let all = ["a", "b", "c", "d"].into_iter().flat_map(|input| job.points(input));
    Ok(all.filter(|point| seen.insert(point.seed)).copied().collect())
}

fn vary(job: &Job) -> Result<Vec<Point>, String> {
    let [turn, tilt] = ["turn", "tilt"].map(|name| job.number(name).to_radians());
    let [small, large, shift, low, high] = ["scale_from", "scale_to", "shift", "raise_from", "raise_to"].map(|name| job.number(name));
    let varied = job.points("points").iter().filter_map(|point| {
        let mut chance = job.chance(point);
        let mut point = *point;
        let turned = chance.between(-turn, turn);
        let (way, tilted) = (chance.next() * std::f32::consts::TAU, chance.next() * tilt);
        let scale = chance.between(small, large);
        let moved = Vec2::from_angle(chance.next() * std::f32::consts::TAU) * chance.next().sqrt() * shift.max(0.0);
        if moved != Vec2::ZERO {
            // As high over the ground as it was.
            let over = point.position.z - job.stands(point.position.xy(), 0).map_or(point.position.z, |ground| ground.position.z);
            let there = job.stands(point.position.xy() + moved, 0)?;
            (point.position, point.normal) = (there.position, there.normal);
            point.position.z += over;
        }
        let lean = Quat::from_axis_angle(Vec2::from_angle(way).extend(0.0), tilted);
        point.rotation = lean * point.rotation * Quat::from_euler(EulerRot::ZYX, turned, 0.0, 0.0);
        point.scale *= scale;
        point.position.z += chance.between(low, high);
        Some(point)
    });
    Ok(varied.collect())
}

fn lean(job: &Job) -> Result<Vec<Point>, String> {
    let amount = job.number("amount").clamp(0.0, 1.0);
    let leans = |point: &Point| {
        let slant = Quat::from_rotation_arc(glam::Vec3::Z, point.normal);
        Point { rotation: Quat::IDENTITY.slerp(slant, amount) * point.rotation, ..*point }
    };
    Ok(job.points("points").iter().map(leans).collect())
}

fn on_ground(job: &Job) -> Result<Vec<Point>, String> {
    let put = |point: &Point| {
        let ground = job.stands(point.position.xy(), 0)?;
        Some(Point { position: ground.position, normal: ground.normal, ..*point })
    };
    Ok(job.points("points").iter().filter_map(put).collect())
}

fn circle(values: &Values) -> Result<Shape, String> {
    Ok(Shape::Circle { center: Vec2::new(values.number("x"), values.number("y")), radius: values.number("radius") })
}

fn spline_strip(values: &Values) -> Result<Shape, String> {
    Ok(Shape::Along { path: values.spline()?, width: values.number("width").max(0.0) })
}

fn spline_inside(values: &Values) -> Result<Shape, String> {
    let path = values.spline()?;
    if path.is_closed() { Ok(Shape::Within(path)) } else { Err(format!("The spline \"{}\" is not closed", values.text("spline"))) }
}

fn parameter(values: &Values) -> f32 {
    let name = values.text("name");
    values.setup.parameters.get(name.trim()).copied().unwrap_or_else(|| values.node.number("default"))
}

fn math(values: &Values) -> f32 {
    let (a, b) = (values.number("a"), values.number("b"));
    match OPERATIONS.iter().position(|name| *name == values.text("operation")) {
        Some(1) => a - b,
        Some(2) => a * b,
        // Nothing divides by zero: a graph has no place where to say that it did.
        Some(3) => if b == 0.0 { 0.0 } else { a / b },
        Some(4) => a.min(b),
        Some(5) => a.max(b),
        _ => a + b,
    }
}

impl Job<'_> {
    fn chance(&self, point: &Point) -> Chance {
        Chance::new(point, self.node.id.0)
    }

    /// The point that stands on the ground at a place.
    fn stands(&self, at: Vec2, seed: u64) -> Option<Point> {
        let ground = self.world.ground(at)?;
        Some(Point { normal: ground.normal, ..Point::new(at.extend(ground.height), seed) })
    }

    /// The same for a point that is made there: in the cell, in the content, and in the shape
    /// the node is asked to stay in.
    fn born(&self, at: Vec2, seed: u64) -> Option<Point> {
        let inside = |shape: &Arc<Shape>| shape.distance(at) <= 0.0;
        let here = self.area.has(at) && self.setup.area.distance(at) <= 0.0 && self.shapes.get("inside").is_none_or(inside);
        if here { self.stands(at, seed) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_is_in_order() {
        let mut kinds = HashSet::new();
        for def in all() {
            assert!(kinds.insert(def.kind), "two nodes called {}", def.kind);
            assert!(CATEGORIES.contains(&def.category), "{}", def.kind);
            let mut names = HashSet::new();
            let all = def.inputs.iter().map(|pin| pin.name).chain(def.props.iter().map(|prop| prop.name));
            all.for_each(|name| assert!(names.insert(name), "{} has two {name}", def.kind));
            for prop in def.props.iter().filter(|prop| !prop.choices.is_empty()) {
                assert!(matches!(prop.initial, Initial::Text(text) if prop.choices.contains(&text)));
            }
        }
    }
}
