//! A graph that was checked, ready to be run: a cell at a time, in any order, by any thread.

use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::sync::Arc;

use glam::{Vec2, Vec3, Vec3Swizzles};
use oxide_platform::time::Instant;

use crate::graph::{Graph, Node, NodeId, Value, WeightedModel};
use crate::nodes::{self, Initial, NodeDef, PinType, Run};
use crate::points::{Point, mix, unit};
use crate::shape::{Area, Path, Shape};

/// What a graph asks of the level it is used in.
pub trait World: Sync {
    /// The ground at a place, if there is any.
    fn ground(&self, at: Vec2) -> Option<Ground>;
    /// Which of [`Ground::layers`] has this name.
    fn layer(&self, name: &str) -> Option<usize>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    pub height: f32,
    pub normal: Vec3,
    /// How much there is of each layer of the landscape, from 0 to 1.
    pub layers: [f32; 8],
}

/// Where a graph is used, and how.
#[derive(Clone, Debug)]
pub struct Setup {
    pub area: Shape,
    /// The middle of the area, and how it is turned: the rows of a grid begin there.
    pub center: Vec2,
    pub turn: f32,
    pub seed: u32,
    /// The parameters of the graph that are not what they are by default.
    pub parameters: BTreeMap<String, f32>,
    /// The splines of the level, by the name of their object.
    pub splines: BTreeMap<String, Arc<Path>>,
    /// The spline of the object itself: the one of the nodes where no other was chosen.
    pub own: Option<Arc<Path>>,
}

impl Setup {
    /// The spline that a node chose by its name, or the one of the object.
    fn spline(&self, name: &str) -> Option<&Arc<Path>> {
        if name.is_empty() { self.own.as_ref() } else { self.splines.get(name) }
    }
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            area: Shape::Everywhere,
            center: Vec2::ZERO,
            turn: 0.0,
            seed: 0,
            parameters: BTreeMap::new(),
            splines: BTreeMap::new(),
            own: None,
        }
    }
}

/// Why a graph, or a part of it, makes nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub node: Option<NodeId>,
    pub text: String,
}

/// What a Place Models node asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Models {
    pub node: NodeId,
    pub models: Vec<WeightedModel>,
    /// Metres beyond which they are not drawn; 0: always.
    pub draw_distance: f32,
    pub collision: bool,
    pub shadows: bool,
}

/// A model that a graph puts in the level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// Its place in [`Models::models`].
    pub model: usize,
    pub point: Point,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeReport {
    pub node: NodeId,
    /// Points in the cell that came out of it.
    pub points: usize,
    pub seconds: f32,
}

/// What there is in a cell.
#[derive(Clone, Debug, Default)]
pub struct Made {
    pub placed: Vec<Placed>,
    pub report: Vec<NodeReport>,
}

/// What a node is set to, whichever cell it is run for.
pub(crate) struct Values<'a> {
    pub setup: &'a Setup,
    pub node: &'a Node,
    /// The numbers and the shapes that come from other nodes.
    pub numbers: &'a HashMap<&'static str, f32>,
    pub shapes: &'a HashMap<&'static str, Arc<Shape>>,
}

impl Values<'_> {
    pub fn number(&self, name: &str) -> f32 {
        let number = self.numbers.get(name).copied().unwrap_or_else(|| self.node.number(name));
        if number.is_finite() { number } else { 0.0 }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.node.flag(name)
    }

    pub fn text(&self, name: &str) -> String {
        self.node.text(name)
    }

    pub fn shape(&self, name: &str) -> Result<Arc<Shape>, String> {
        self.shapes.get(name).cloned().ok_or_else(|| "A shape is not connected".to_owned())
    }

    /// The spline of the level that the node is about.
    pub fn spline(&self) -> Result<Arc<Path>, String> {
        let name = self.text("spline");
        self.setup.spline(&name).cloned().ok_or_else(|| match name.as_str() {
            "" => "No spline was chosen, and the object has none of its own".to_owned(),
            name => format!("The level has no spline called \"{name}\""),
        })
    }
}

/// A node that is run for a cell.
pub(crate) struct Job<'a> {
    values: Values<'a>,
    points: HashMap<&'static str, Arc<Vec<Point>>>,
    pub world: &'a dyn World,
    /// The cell, and as much around it as the nodes after this one look at.
    pub area: Area,
    pub seed: u64,
}

impl<'a> Deref for Job<'a> {
    type Target = Values<'a>;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl Job<'_> {
    pub fn points(&self, input: &str) -> &[Point] {
        self.points.get(input).map_or(&[], |points| points.as_slice())
    }
}

/// A node that makes or changes points.
struct Step {
    node: Node,
    def: &'static NodeDef,
    numbers: HashMap<&'static str, f32>,
    shapes: HashMap<&'static str, Arc<Shape>>,
    /// Which step each input takes its points from.
    from: Vec<(&'static str, usize)>,
    /// Metres around it on which its points depend.
    reach: f32,
    /// Metres beyond the cell that the steps after it look at.
    beyond: f32,
}

/// How one of the things that a graph makes is made: the nodes that take part in it, in the order
/// in which they are run.
pub struct Plan {
    setup: Arc<Setup>,
    steps: Vec<Step>,
    /// The step whose points are the result.
    last: usize,
    models: Option<Models>,
    /// A shape comes from the area: its edges count everywhere.
    follows_area: bool,
}

/// What comes out of a node.
#[derive(Clone)]
enum Out {
    Number(f32),
    Shape(Arc<Shape>),
    Step(usize),
}

/// Follows the links back from what the graph makes.
struct Reader<'a> {
    graph: &'a Graph,
    setup: &'a Setup,
    known: HashMap<NodeId, Known>,
    steps: Vec<Step>,
    problems: Vec<Problem>,
}

enum Known {
    /// It is being looked at.
    Looking,
    /// Something is wrong with it, or with what is before it, and it was said.
    Wrong,
    Out(Out),
}

/// What is connected to the inputs of a node, by their names.
type Inputs = (HashMap<&'static str, f32>, HashMap<&'static str, Arc<Shape>>, Vec<(&'static str, usize)>);

impl<'a> Reader<'a> {
    fn new(graph: &'a Graph, setup: &'a Setup) -> Self {
        Self { graph, setup, known: HashMap::new(), steps: Vec::new(), problems: Vec::new() }
    }

    fn problem<T>(&mut self, node: NodeId, text: impl Into<String>) -> Option<T> {
        let problem = Problem { node: Some(node), text: text.into() };
        if !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
        None
    }

    fn definition(&mut self, id: NodeId) -> Option<(Node, &'static NodeDef)> {
        let Some(node) = self.graph.node(id) else { return self.problem(id, "A link comes from a node that is not there") };
        let Some(def) = nodes::find(&node.kind) else { return self.problem(id, format!("There is no node called \"{}\"", node.kind)) };
        Some((node.clone(), def))
    }

    fn inputs(&mut self, id: NodeId, def: &'static NodeDef) -> Option<Inputs> {
        let (mut numbers, mut shapes, mut from) = (HashMap::new(), HashMap::new(), Vec::new());
        let mut whole = true;
        for pin in &def.inputs {
            let Some(source) = self.graph.source_of(id, pin.name).cloned() else {
                if pin.initial == Initial::Required {
                    self.problem::<()>(id, format!("{}: \"{}\" is not connected", def.title, pin.label));
                    whole = false;
                }
                continue;
            };
            match (self.out_of(source.node), pin.ty) {
                (Some(Out::Number(number)), PinType::Number) => _ = numbers.insert(pin.name, number),
                (Some(Out::Shape(shape)), PinType::Shape) => _ = shapes.insert(pin.name, shape),
                (Some(Out::Step(step)), PinType::Points) => from.push((pin.name, step)),
                (Some(_), _) => {
                    self.problem::<()>(id, format!("{}: what is connected to \"{}\" is of another kind", def.title, pin.label));
                    whole = false;
                }
                (None, _) => whole = false,
            }
        }
        whole.then_some((numbers, shapes, from))
    }

    /// `None`: something is wrong, and it was said.
    fn out_of(&mut self, id: NodeId) -> Option<Out> {
        match self.known.get(&id) {
            Some(Known::Out(out)) => return Some(out.clone()),
            Some(Known::Wrong) => return None,
            Some(Known::Looking) => return self.problem(id, "The links go around in a circle"),
            None => {}
        }
        self.known.insert(id, Known::Looking);
        let out = self.look_at(id);
        self.known.insert(id, out.clone().map_or(Known::Wrong, Known::Out));
        out
    }

    fn look_at(&mut self, id: NodeId) -> Option<Out> {
        let (node, def) = self.definition(id)?;
        let (numbers, shapes, from) = self.inputs(id, def)?;
        let values = Values { setup: self.setup, node: &node, numbers: &numbers, shapes: &shapes };
        match def.run {
            Run::Number(number) => Some(Out::Number(number(&values))),
            Run::Shape(shape) => match shape(&values) {
                Ok(shape) => Some(Out::Shape(Arc::new(shape))),
                Err(text) => self.problem(id, text),
            },
            Run::Points(_) => {
                let reach = (def.reach)(&values);
                self.steps.push(Step { node, def, numbers, shapes, from, reach, beyond: 0.0 });
                Some(Out::Step(self.steps.len() - 1))
            }
            Run::Models => self.problem(id, "Nothing comes out of this node"),
        }
    }

    /// The models of a Place Models node, and the step their points come from.
    fn models(&mut self, node: &Node, def: &'static NodeDef) -> Option<(Models, usize)> {
        let (numbers, shapes, from) = self.inputs(node.id, def)?;
        let values = Values { setup: self.setup, node, numbers: &numbers, shapes: &shapes };
        let models = if let Some(Value::Models(models)) = node.value("models") { models } else { Vec::new() };
        let models: Vec<WeightedModel> = models.into_iter().filter(|model| !model.model.is_empty() && model.weight > 0.0).collect();
        if models.is_empty() {
            return self.problem(node.id, "No model was chosen");
        }
        let (collision, shadows) = (values.flag("collision"), values.flag("shadows"));
        let models = Models { node: node.id, models, draw_distance: values.number("draw_distance").max(0.0), collision, shadows };
        Some((models, from.first()?.1))
    }

    fn plan(mut self, setup: &Arc<Setup>, last: usize, models: Option<Models>) -> Plan {
        // From the last back to the first: each one has to go as far as those after it look.
        for index in (0..self.steps.len()).rev() {
            let beyond = self.steps[index].beyond + self.steps[index].reach;
            for (_, from) in self.steps[index].from.clone() {
                self.steps[from].beyond = self.steps[from].beyond.max(beyond);
            }
        }
        let area = |id: &NodeId| self.graph.node(*id).is_some_and(|node| node.kind == nodes::AREA);
        Plan { setup: setup.clone(), last, models, follows_area: self.known.keys().any(area), steps: self.steps }
    }
}

impl Plan {
    /// A plan for each Place Models node of a graph, and what is wrong with it: what is good is made
    /// all the same. Nodes that take no part in a result are not looked at, a graph being made has
    /// some that are not connected yet.
    pub fn all(graph: &Graph, setup: &Arc<Setup>) -> (Vec<Self>, Vec<Problem>) {
        let (mut plans, mut problems) = (Vec::new(), Vec::new());
        let mut any = false;
        for node in &graph.nodes {
            let Some(def) = nodes::find(&node.kind).filter(|def| matches!(def.run, Run::Models)) else { continue };
            any = true;
            let mut reader = Reader::new(graph, setup);
            match reader.models(node, def) {
                Some((models, last)) => plans.push(reader.plan(setup, last, Some(models))),
                None => problems.extend(reader.problems.into_iter().filter(|problem| !problems.contains(problem)).collect::<Vec<_>>()),
            }
        }
        if !any {
            problems.push(Problem { node: None, text: "The graph places nothing: it has no Place Models node".to_owned() });
        }
        (plans, problems)
    }

    /// A plan for the points that come out of a node, to look at them. Out of one that places
    /// models comes nothing: it is about those that go in.
    pub fn of_node(graph: &Graph, setup: &Arc<Setup>, node: NodeId) -> Result<Self, Vec<Problem>> {
        let mut reader = Reader::new(graph, setup);
        let places_models = graph.node(node).and_then(|node| nodes::find(&node.kind)).is_some_and(|def| matches!(def.run, Run::Models));
        let node = graph.source_of(node, "points").filter(|_| places_models).map_or(node, |source| source.node);
        match reader.out_of(node) {
            Some(Out::Step(last)) => Ok(reader.plan(setup, last, None)),
            Some(_) => Err(vec![Problem { node: Some(node), text: "No points come out of this node".to_owned() }]),
            None => Err(reader.problems),
        }
    }

    /// What is put on the points; `None` when only they are wanted.
    pub fn models(&self) -> Option<&Models> {
        self.models.as_ref()
    }

    /// As far as a point can go from where it was made, and as what it depends on.
    pub fn spread(&self) -> f32 {
        self.steps.iter().map(|step| step.beyond).fold(0.0, f32::max)
    }

    /// Whether there can be something of it in a cell.
    pub fn touches(&self, cell: Area) -> bool {
        self.setup.area.distance((cell.min + cell.max) / 2.0) <= cell.size().length() / 2.0 + self.spread()
    }

    /// The edges of the area are too far from a cell to count there.
    fn covers(&self, cell: Area) -> bool {
        !self.follows_area && self.setup.area.distance((cell.min + cell.max) / 2.0) <= -(cell.size().length() / 2.0 + self.spread())
    }

    /// Whether two plans make the same in a cell, on the same ground: what one made there is good
    /// for the other too.
    pub fn is_same_in(&self, other: &Self, cell: Area) -> bool {
        let same_step = |(a, b): (&Step, &Step)| {
            let from_grid = a.node.kind == nodes::GRID;
            let has_one = a.def.props.iter().any(|prop| prop.name == "spline");
            let spline = |plan: &Self, step: &Step| plan.setup.spline(&step.node.text("spline")).filter(|_| has_one).cloned();
            a.node.id == b.node.id
                && a.node.kind == b.node.kind
                && a.node.set == b.node.set
                && a.numbers == b.numbers
                && a.shapes == b.shapes
                && a.from == b.from
                && (!from_grid || (self.setup.center, self.setup.turn) == (other.setup.center, other.setup.turn))
                && spline(self, a) == spline(other, b)
        };
        self.models == other.models
            && self.last == other.last
            && self.setup.seed == other.setup.seed
            && self.steps.len() == other.steps.len()
            && self.steps.iter().zip(&other.steps).all(same_step)
            && (self.setup.area == other.setup.area || (self.covers(cell) && other.covers(cell)))
    }

    /// What there is in a cell: the same as in a larger one that has it inside.
    pub fn run(&self, world: &dyn World, cell: Area) -> Result<Made, Problem> {
        let mut found: Vec<Arc<Vec<Point>>> = Vec::with_capacity(self.steps.len());
        let mut report = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            let begin = Instant::now();
            let job = Job {
                values: Values { setup: &self.setup, node: &step.node, numbers: &step.numbers, shapes: &step.shapes },
                points: step.from.iter().map(|(input, from)| (*input, found[*from].clone())).collect(),
                world,
                area: cell.grown(step.beyond),
                seed: mix(u64::from(self.setup.seed), step.node.id.0),
            };
            let Run::Points(run) = step.def.run else { unreachable!("only these are steps") };
            let points = run(&job).map_err(|text| Problem { node: Some(step.node.id), text })?;
            let inside = points.iter().filter(|point| cell.has(point.position.xy())).count();
            report.push(NodeReport { node: step.node.id, points: inside, seconds: begin.elapsed().as_secs_f32() });
            found.push(Arc::new(points));
        }
        let choose = |point: &Point| self.models.as_ref().map_or(0, |models| models.choose(point));
        let inside = found[self.last].iter().filter(|point| cell.has(point.position.xy()));
        Ok(Made { placed: inside.map(|point| Placed { model: choose(point), point: *point }).collect(), report })
    }
}

impl Models {
    /// Which of the models a point has.
    fn choose(&self, point: &Point) -> usize {
        let all: f32 = self.models.iter().map(|model| model.weight).sum();
        let mut left = unit(mix(point.seed, self.node.0)) * all;
        let found = self.models.iter().position(|model| {
            left -= model.weight;
            left < 0.0
        });
        found.unwrap_or(self.models.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hills, with grass where they are flat and rock where they are not.
    struct Hills;

    impl World for Hills {
        fn ground(&self, at: Vec2) -> Option<Ground> {
            let height = 30.0 * (at.x / 60.0).sin() * (at.y / 45.0).cos();
            let slant = Vec2::new((at.x / 60.0).cos() * (at.y / 45.0).cos() / 2.0, -(at.x / 60.0).sin() * (at.y / 45.0).sin() / 1.5);
            let normal = (-slant).extend(1.0).normalize();
            let rock = ((slant.length() - 0.2) * 4.0).clamp(0.0, 1.0);
            Some(Ground { height, normal, layers: [1.0 - rock, rock, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0] })
        }

        fn layer(&self, name: &str) -> Option<usize> {
            ["Grass", "Rock"].iter().position(|layer| *layer == name)
        }
    }

    const WOOD: &str = include_str!("../tests/wood.oxproc");
    const AREA: Area = Area { min: Vec2::new(-150.0, -150.0), max: Vec2::new(150.0, 150.0) };

    fn wood() -> Graph {
        Graph::from_ron(WOOD).unwrap()
    }

    fn setup() -> Setup {
        let road = Path::new(vec![Vec3::new(-150.0, -40.0, 0.0), Vec3::new(0.0, 0.0, 0.0), Vec3::new(150.0, 30.0, 0.0)]);
        Setup {
            area: Shape::Rect { center: Vec2::ZERO, half: Vec2::splat(120.0), turn: 0.3 },
            seed: 4,
            splines: BTreeMap::from([("Road".to_owned(), Arc::new(road))]),
            ..Setup::default()
        }
    }

    fn sorted(mut placed: Vec<Placed>) -> Vec<Placed> {
        placed.sort_by_key(|placed| placed.point.seed);
        placed
    }

    fn plans(graph: &Graph, setup: Setup) -> Vec<Plan> {
        let (plans, problems) = Plan::all(graph, &Arc::new(setup));
        assert_eq!(problems, []);
        plans
    }

    fn made(graph: &Graph, setup: Setup, area: Area) -> Vec<Vec<Placed>> {
        plans(graph, setup).iter().map(|plan| sorted(plan.run(&Hills, area).unwrap().placed)).collect()
    }

    #[test]
    fn a_wood_grows_from_its_file() {
        let graph = wood();
        assert_eq!(Graph::from_ron(&graph.to_ron()).unwrap(), graph);
        assert_eq!(graph.to_ron(), WOOD.replace("\r\n", "\n"), "the file is as the engine writes it");
        let plans = plans(&graph, setup());
        let made: Vec<Made> = plans.iter().map(|plan| plan.run(&Hills, AREA).unwrap()).collect();
        let [trees, bushes, lamps] = &made[..] else { panic!("{}", made.len()) };
        let report = |node: u64| trees.report.iter().find(|report| report.node == NodeId(node)).copied();
        assert!(report(1).unwrap().points > trees.placed.len(), "what the first node made, before the others chose");
        assert_eq!(report(13), None, "the trees do not need the lamps");
        let [trees, bushes, lamps] = [trees, bushes, lamps].map(|made| &made.placed);
        assert!(trees.len() > 100 && bushes.len() > trees.len(), "{} trees, {} bushes", trees.len(), bushes.len());
        let road = setup().splines["Road"].clone();
        let road = Shape::Along { path: road, width: 8.0 };
        for (index, tree) in trees.iter().enumerate() {
            let (at, up) = (tree.point.position, tree.point.normal);
            assert!((at.z - Hills.ground(at.xy()).unwrap().height).abs() < 1e-3);
            assert!(up.z.acos().to_degrees() < 27.6, "it is too steep there");
            assert!(road.distance(at.xy()) >= 2.0, "it is on the road");
            assert!(setup().area.distance(at.xy()) <= 0.0);
            assert!(trees[..index].iter().all(|other| other.point.position.xy().distance(at.xy()) >= 6.0));
            assert!((0.8..=1.3).contains(&tree.point.scale.x));
        }
        // Two pines for each oak.
        let pines = trees.iter().filter(|tree| tree.model == 0).count() as f32 / trees.len() as f32;
        assert!((0.55..0.78).contains(&pines), "{pines}");
        // 307 metres of road, a lamp every 25 on each side.
        assert!((18..=26).contains(&lamps.len()), "{} lamps", lamps.len());
        assert!(lamps.iter().all(|lamp| (road.distance(lamp.point.position.xy()) - 1.0).abs() < 0.2));
    }

    #[test]
    fn cells_fit_together_in_any_order() {
        let graph = wood();
        let whole = made(&graph, setup(), AREA);
        let plans = plans(&graph, setup());
        for side in [37.0, 100.0] {
            let count = (300.0 / side as f32).ceil() as i32;
            let mut pieces: Vec<Vec<Placed>> = vec![Vec::new(); whole.len()];
            let mut empty = 0;
            for index in (0..count * count).rev() {
                let min = AREA.min + Vec2::new((index % count) as f32, (index / count) as f32) * side;
                let cell = Area::new(min, min + side);
                for (plan, all) in plans.iter().zip(&mut pieces) {
                    let made = plan.run(&Hills, cell).unwrap().placed;
                    if !plan.touches(cell) {
                        empty += 1;
                        assert_eq!(made, []);
                    }
                    all.extend(made);
                }
            }
            let pieces: Vec<Vec<Placed>> = pieces.into_iter().map(sorted).collect();
            assert!(pieces == whole, "in cells of {side} m");
            assert!(side > 50.0 || empty > 0, "the corners have nothing");
        }
    }

    #[test]
    fn what_is_not_touched_stays_where_it_is() {
        let graph = wood();
        let before = made(&graph, setup(), AREA);
        let half = Shape::Rect { center: Vec2::new(60.0, 0.0), half: Vec2::new(60.0, 120.0), turn: 0.0 };
        let after = made(&graph, Setup { area: half.clone(), ..setup() }, AREA);
        let seeds: HashMap<u64, Point> = before[0].iter().map(|tree| (tree.point.seed, tree.point)).collect();
        let both = after[0].iter().filter(|tree| seeds.get(&tree.point.seed) == Some(&tree.point)).count();
        assert!(both > 40 && both as f32 > after[0].len() as f32 * 0.7, "{both} trees of {} were there before", after[0].len());
        // Who keeps the cells of before knows which are still good.
        let (old, new) = (&plans(&graph, setup())[1], &plans(&graph, Setup { area: half, ..setup() })[1]);
        let (inside, edge) = (Area::new(Vec2::new(20.0, 0.0), Vec2::new(50.0, 30.0)), Area::new(Vec2::new(-15.0, 0.0), Vec2::new(15.0, 30.0)));
        let run = |plan: &Plan, cell: Area| sorted(plan.run(&Hills, cell).unwrap().placed);
        assert!(new.is_same_in(old, inside) && run(new, inside) == run(old, inside) && !run(new, inside).is_empty());
        assert!(!new.is_same_in(old, edge) && run(new, edge) != run(old, edge));
        let mut graph = graph;
        // The lamps along the spline of the object follow that one, the trees do not know it.
        graph.set(NodeId(13), "spline", Value::Text(String::new()));
        let own = |y: f32| Setup { own: Some(Arc::new(Path::new(vec![Vec3::new(-90.0, y, 0.0), Vec3::new(90.0, y, 0.0)]))), ..setup() };
        let (here, there) = (plans(&graph, own(0.0)), plans(&graph, own(30.0)));
        assert_eq!([0, 1, 2].map(|index| there[index].is_same_in(&here[index], inside)), [true, true, false]);
        graph.set(NodeId(6), "scale_to", Value::Number(2.0));
        let [trees, bushes, _] = &plans(&graph, setup())[..] else { panic!() };
        assert!(bushes.is_same_in(old, edge), "what changed is not on the way to the bushes");
        assert!(!trees.is_same_in(&plans(&wood(), setup())[0], inside));
        let graph = wood();
        let other = made(&graph, Setup { seed: 5, ..setup() }, AREA);
        assert!(other[0].iter().all(|tree| !seeds.contains_key(&tree.point.seed)), "another seed is another wood");
    }

    #[test]
    fn who_uses_it_sets_the_parameters() {
        let graph = wood();
        let names: Vec<String> = graph.parameters().into_iter().map(|parameter| parameter.name).collect();
        assert_eq!(names, ["Distance between trees"]);
        let count = |metres: f32| made(&graph, Setup { parameters: BTreeMap::from([(names[0].clone(), metres)]), ..setup() }, AREA)[0].len();
        let (many, few) = (count(4.0), count(12.0));
        assert!(many > few * 6, "{many} and {few}");
    }

    #[test]
    fn the_points_of_a_node_can_be_watched() {
        let graph = wood();
        let points = |node: u64| Plan::of_node(&graph, &Arc::new(setup()), NodeId(node)).map(|plan| plan.run(&Hills, AREA).unwrap().placed.len());
        let trees = made(&graph, setup(), AREA)[0].len();
        assert_eq!(points(6), Ok(trees));
        assert!(points(1).unwrap() > trees);
        let models = graph.nodes.iter().find(|node| node.kind == "models").unwrap().id.0;
        assert_eq!(points(models), Ok(trees), "what it puts the models on");
        assert!(points(2).unwrap_err()[0].text.contains("No points"));
    }

    #[test]
    fn a_layer_is_kept_or_kept_clear() {
        let points = |from: f32, to: f32| {
            let mut graph = Graph::default();
            let (scatter, layer) = (graph.add("scatter", [0.0, 0.0]), graph.add("layer", [0.0, 0.0]));
            graph.link((scatter, "points"), (layer, "points"));
            graph.set(layer, "layer", Value::Text("Rock".into()));
            for (name, value) in [("from", from), ("to", to), ("softness", 0.0)] {
                graph.set(layer, name, Value::Number(value));
            }
            let plan = Plan::of_node(&graph, &Arc::new(setup()), layer).unwrap();
            plan.run(&Hills, AREA).unwrap().placed.into_iter().map(|placed| placed.point).collect::<Vec<_>>()
        };
        let rock = |point: &Point| Hills.ground(point.position.xy()).unwrap().layers[1];
        let (with, without, all) = (points(0.5, 1.0), points(0.0, 0.5), points(0.0, 1.0));
        assert!(with.iter().all(|point| rock(point) >= 0.5) && without.iter().all(|point| rock(point) <= 0.5));
        assert!(with.len() > 50 && without.len() > 50 && with.len() + without.len() == all.len());
    }

    #[test]
    fn what_is_wrong_is_said_where_it_is() {
        let problems = |graph: &Graph| Plan::all(graph, &Arc::new(setup())).1;
        let says = |graph: &Graph, node: u64, text: &str| {
            let problems = problems(graph);
            let said = problems.iter().any(|problem| problem.node == Some(NodeId(node)) && problem.text.contains(text));
            assert!(said, "\"{text}\" on {node} in {problems:?}");
        };
        assert_eq!(problems(&Graph::default())[0].node, None);
        let mut graph = Graph::default();
        let scatter = graph.add("scatter", [0.0, 0.0]);
        let models = graph.add("models", [200.0, 0.0]);
        says(&graph, 2, "\"Points\" is not connected");
        graph.link((scatter, "points"), (models, "points"));
        says(&graph, 2, "No model was chosen");
        graph.set(models, "models", Value::Models(vec![WeightedModel { model: "tree.glb".into(), weight: 1.0 }]));
        assert_eq!(problems(&graph), []);

        // A node that is not connected to a result disturbs nobody.
        let slope = graph.add("slope", [0.0, 0.0]);
        assert_eq!(problems(&graph), []);
        graph.link((slope, "points"), (models, "points"));
        says(&graph, 3, "\"Points\" is not connected");
        graph.link((slope, "points"), (slope, "points"));
        says(&graph, 3, "in a circle");
        let circle = graph.add("circle", [0.0, 0.0]);
        graph.link((circle, "shape"), (slope, "points"));
        says(&graph, 3, "of another kind");
        graph.link((scatter, "points"), (slope, "points"));
        assert_eq!(problems(&graph), []);
        graph.node_mut(slope).unwrap().kind = "slppe".into();
        says(&graph, 3, "\"slppe\"");

        let mut graph = wood();
        graph.set(NodeId(8), "spline", Value::Text(String::new()));
        says(&graph, 8, "none of its own");
        graph.set(NodeId(8), "spline", Value::Text("Rood".into()));
        says(&graph, 8, "\"Rood\"");
        assert_eq!(problems(&graph).len(), 1, "it is said once");
        assert_eq!(Plan::all(&graph, &Arc::new(setup())).0.len(), 1, "the lamps are there all the same");
        // What only the level knows is found when the graph is run.
        let mut graph = Graph::default();
        let (scatter, layer) = (graph.add("scatter", [0.0, 0.0]), graph.add("layer", [0.0, 0.0]));
        graph.link((scatter, "points"), (layer, "points"));
        graph.set(layer, "layer", Value::Text("Snow".into()));
        let run = |graph: &Graph, node: NodeId| Plan::of_node(graph, &Arc::new(setup()), node).unwrap().run(&Hills, AREA);
        let problem = run(&graph, layer).unwrap_err();
        assert!(problem.node == Some(layer) && problem.text.contains("\"Snow\""), "{problem:?}");
        graph.set(layer, "layer", Value::Text("Rock".into()));
        let rocks = run(&graph, layer).unwrap().placed;
        assert!(!rocks.is_empty() && rocks.iter().all(|placed| placed.point.slope() > 15.0));
        graph.set(scatter, "spacing", Value::Number(0.0));
        assert!(run(&graph, layer).unwrap_err().text.contains("too many"));
    }
}
