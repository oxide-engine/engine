//! What the AI of a game is made of, for the editor and the game: the queries that find the
//! best place to go (`.oxquery`), and what the AI Debugger shows of the agents (`docs/ai.md`).
//!
//! A query makes candidates ([`Generator`]), judges each one ([`QueryTest`]) and picks
//! ([`Pick`]). A test measures something ([`Measure`]), may drop the candidates out of a
//! range, and may give a score from 0 to 1, that counts as much as its weight.

use serde::{Deserialize, Serialize};

/// The extension of the files with a query.
pub const QUERY_EXTENSION: &str = "oxquery";
/// What the interface calls them.
pub const QUERY_LABEL: &str = "AI Query";

/// Names of the methods the game exposes to the editor.
pub mod methods {
    /// Parameters: [`super::QueryPreview`]. Shows in the viewport the answer of a query that
    /// is being edited; replies with [`super::QueryResult`] (or null while it is found).
    pub const QUERY_PREVIEW: &str = "oxide.ai.query_preview";
    /// Parameters: [`super::QueryRun`]. Runs a query to the end, for every candidate;
    /// replies with [`super::QueryResult`].
    pub const QUERY_RUN: &str = "oxide.ai.query_run";
    /// Optional parameters: [`super::DebugAsk`]. Replies with [`super::DebugAnswer`].
    pub const DEBUG: &str = "oxide.ai.debug";
}

/// A file `.oxquery`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AiQuery {
    /// What it is for, in the words of who made it.
    pub note: String,
    pub generators: Vec<Generator>,
    pub tests: Vec<QueryTest>,
    pub pick: Pick,
}

/// Which places or things something is measured from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum Around {
    /// Who asks.
    #[default]
    Asker,
    /// Who the question is about: the one given with it, or else the enemy the senses of
    /// who asks are on.
    Target,
    /// Where who asks saw or heard the target last.
    LastKnown,
    /// The enemies who asks knows of, where it knows them.
    Enemies,
    /// The others of its team, where they are and where they are going.
    Friends,
    /// Every object with a component, by its name (`PlayerStart`).
    With(String),
    /// The places the game gives with the question, by name.
    Named(String),
}

impl Around {
    /// Those without a name of their own, in the order of the menus.
    pub const PLAIN: [Self; 5] = [Self::Asker, Self::Target, Self::LastKnown, Self::Enemies, Self::Friends];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Asker => "Who Asks",
            Self::Target => "Target",
            Self::LastKnown => "Last Known Place",
            Self::Enemies => "Known Enemies",
            Self::Friends => "Teammates",
            Self::With(_) => "Objects with a Component",
            Self::Named(_) => "Places from the Game",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::Asker => "The object that asks",
            Self::Target => "The one the question is about: given by the game, or else the enemy the senses are on",
            Self::LastKnown => "Where the target was seen or heard last",
            Self::Enemies => "The enemies who asks knows of, where it knows them",
            Self::Friends => "The others of its team, where they are and where they are going",
            Self::With(_) => "Every object with this component",
            Self::Named(_) => "Places the game gives with the question, under this name",
        }
    }
}

/// How candidates are made.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Generator {
    /// A square of points on the ground.
    Grid { around: Around, half_size: f32, spacing: f32, #[serde(default = "yes")] on_navmesh: bool },
    /// Circles of points.
    Ring { around: Around, inner: f32, outer: f32, rings: u32, points: u32, #[serde(default = "yes")] on_navmesh: bool },
    /// Points here and there where one can walk.
    Navmesh { around: Around, radius: f32, count: u32 },
    /// The objects with a component; `radius` 0: all of them.
    Objects { component: String, around: Around, radius: f32 },
    /// The candidates of the game, by the name it registered them with.
    Custom(String),
}

fn yes() -> bool {
    true
}

impl Generator {
    /// One of each kind, as they are added.
    pub fn kinds() -> [Self; 5] {
        [
            Self::Grid { around: Around::Asker, half_size: 10.0, spacing: 2.0, on_navmesh: true },
            Self::Ring { around: Around::Asker, inner: 4.0, outer: 10.0, rings: 3, points: 12, on_navmesh: true },
            Self::Navmesh { around: Around::Asker, radius: 15.0, count: 40 },
            Self::Objects { component: "PlayerStart".into(), around: Around::Asker, radius: 0.0 },
            Self::Custom(String::new()),
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Grid { .. } => "Grid",
            Self::Ring { .. } => "Ring",
            Self::Navmesh { .. } => "Points on the Navmesh",
            Self::Objects { .. } => "Objects",
            Self::Custom(_) => "From the Game",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::Grid { .. } => "A square of points, evenly spaced",
            Self::Ring { .. } => "Points on circles, around somebody",
            Self::Navmesh { .. } => "Points here and there where one can walk",
            Self::Objects { .. } => "The objects of the level with a component",
            Self::Custom(_) => "Candidates made by a function of the game",
        }
    }

    pub fn around(&self) -> Option<&Around> {
        match self {
            Self::Grid { around, .. } | Self::Ring { around, .. } | Self::Navmesh { around, .. } | Self::Objects { around, .. } => Some(around),
            Self::Custom(_) => None,
        }
    }

    /// How far its candidates can be from what they are around (m), if it says.
    pub fn reach(&self) -> f32 {
        match self {
            Self::Grid { half_size, .. } => half_size * std::f32::consts::SQRT_2,
            Self::Ring { outer, .. } => *outer,
            Self::Navmesh { radius, .. } | Self::Objects { radius, .. } => *radius,
            Self::Custom(_) => 0.0,
        }
    }
}

/// What a test measures of a candidate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Measure {
    /// Metres to the nearest one.
    Distance { to: Around, #[serde(default)] flat: bool },
    /// Metres above (or below, negative) the nearest one.
    Height { over: Around },
    /// How many of them are within a radius.
    Crowding { of: Around, radius: f32 },
    /// The angle at `at` between the candidate and `towards`, in degrees: 0 on the same
    /// side, 180 behind.
    Direction { at: Around, towards: Around },
    /// How many of them, from 0 (none) to 1 (all), somebody standing there would see: `eyes`
    /// metres above the ground, looking at `aim` metres above theirs.
    Sight { to: Around, eyes: f32, aim: f32 },
    /// Metres of the way there on the navmesh. A candidate that cannot be reached is dropped.
    Path { from: Around },
    /// A measure of the game, by the name it registered it with.
    Custom(String),
}

impl Measure {
    /// One of each kind, as they are added.
    pub fn kinds() -> [Self; 7] {
        [
            Self::Distance { to: Around::Asker, flat: false },
            Self::Sight { to: Around::Target, eyes: 1.6, aim: 1.3 },
            Self::Path { from: Around::Asker },
            Self::Crowding { of: Around::Friends, radius: 5.0 },
            Self::Direction { at: Around::Target, towards: Around::Asker },
            Self::Height { over: Around::Asker },
            Self::Custom(String::new()),
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Distance { .. } => "Distance",
            Self::Height { .. } => "Height",
            Self::Crowding { .. } => "Crowding",
            Self::Direction { .. } => "Direction",
            Self::Sight { .. } => "Line of Sight",
            Self::Path { .. } => "Path",
            Self::Custom(_) => "From the Game",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::Distance { .. } => "Metres to the nearest one",
            Self::Height { .. } => "Metres above the nearest one; below, it is negative",
            Self::Crowding { .. } => "How many of them are close",
            Self::Direction { .. } => "The angle between the candidate and somebody else, seen from a third place: 0° on the same side, 180° behind",
            Self::Sight { .. } => "Whether who stands there sees them: 0 none of them, 1 all of them",
            Self::Path { .. } => "Metres of the way there on the navmesh. A place that cannot be reached is always dropped",
            Self::Custom(_) => "A number given by a function of the game",
        }
    }

    pub fn unit(&self) -> &'static str {
        match self {
            Self::Distance { .. } | Self::Height { .. } | Self::Path { .. } => "m",
            Self::Direction { .. } => "°",
            Self::Crowding { .. } | Self::Sight { .. } | Self::Custom(_) => "",
        }
    }

    /// The order the tests are done in: what costs little first, so that rays and paths are
    /// only for the candidates still in the running.
    pub fn cost(&self) -> u8 {
        match self {
            Self::Distance { .. } | Self::Height { .. } | Self::Crowding { .. } | Self::Direction { .. } => 0,
            Self::Custom(_) => 1,
            Self::Sight { .. } => 2,
            Self::Path { .. } => 3,
        }
    }

    /// The values that are worth 0 and 1 when a test does not say, for the measures that are
    /// not compared among the candidates.
    pub fn natural_range(&self) -> Option<(f32, f32)> {
        match self {
            Self::Sight { .. } => Some((0.0, 1.0)),
            Self::Direction { .. } => Some((0.0, 180.0)),
            _ => None,
        }
    }
}

/// How the score grows between the two ends.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Curve {
    #[default]
    Straight,
    /// Most of it at once: anything not at the bottom is good.
    Early,
    /// Most of it at the end: only the top is good.
    Late,
    /// Slow at both ends.
    Smooth,
    /// The best is halfway.
    Middle,
}

impl Curve {
    pub const ALL: [Self; 5] = [Self::Straight, Self::Early, Self::Late, Self::Smooth, Self::Middle];

    pub fn label(self) -> &'static str {
        match self {
            Self::Straight => "Straight",
            Self::Early => "Early",
            Self::Late => "Late",
            Self::Smooth => "Smooth",
            Self::Middle => "Middle",
        }
    }

    /// `x` and the result from 0 to 1.
    pub fn at(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Straight => x,
            Self::Early => 1.0 - (1.0 - x) * (1.0 - x),
            Self::Late => x * x,
            Self::Smooth => x * x * (3.0 - 2.0 * x),
            Self::Middle => 1.0 - (2.0 * x - 1.0).powi(2),
        }
    }
}

/// The values a candidate may have; `None`: no limit on that side.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Keep {
    pub min: Option<f32>,
    pub max: Option<f32>,
}

impl Keep {
    pub fn has(&self, value: f32) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }
}

/// How a value becomes a score.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Score {
    pub weight: f32,
    /// The value that is worth 0 and the one that is worth 1: the first can be the larger
    /// (near is better). `None`: the smallest and the largest among the candidates; a path
    /// is compared with twice the way as the crow flies to the farthest one.
    pub range: Option<(f32, f32)>,
    /// Without a range: the smallest is the best.
    pub less_is_better: bool,
    pub curve: Curve,
}

impl Default for Score {
    fn default() -> Self {
        Self { weight: 1.0, range: None, less_is_better: false, curve: Curve::Straight }
    }
}

impl Score {
    /// From 0 to 1, without the weight. `found`: the smallest and the largest value.
    pub fn of(&self, value: f32, found: (f32, f32)) -> f32 {
        let (zero, one) = self.range.unwrap_or(if self.less_is_better { (found.1, found.0) } else { found });
        let x = if (one - zero).abs() < 1e-6 { 1.0 } else { (value - zero) / (one - zero) };
        self.curve.at(x)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryTest {
    pub measure: Measure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Keep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<Score>,
    /// Off: as if it were not there.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub enabled: bool,
}

fn is_yes(on: &bool) -> bool {
    *on
}

impl QueryTest {
    pub fn new(measure: Measure) -> Self {
        Self { measure, keep: None, score: None, enabled: true }
    }

    pub fn keep(mut self, min: impl Into<Option<f32>>, max: impl Into<Option<f32>>) -> Self {
        self.keep = Some(Keep { min: min.into(), max: max.into() });
        self
    }

    pub fn score(mut self, score: Score) -> Self {
        self.score = Some(score);
        self
    }
}

/// Which candidate is the answer.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub enum Pick {
    #[default]
    Best,
    /// One of those whose score is within this share of the best one (0.1: at least 90%), so
    /// that agents do not all do the same.
    AmongBest(f32),
    /// All of them, from the best: the game chooses.
    All,
}

impl AiQuery {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        let query: Self = ron::from_str(text).map_err(|error| error.to_string())?;
        query.check()?;
        Ok(query)
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().struct_names(false)).unwrap_or_default()
    }

    /// The candidates a query can make: more would stop a game.
    pub const MOST_CANDIDATES: usize = 2_000;

    /// What would stop the game: too many candidates, sizes below zero.
    pub fn check(&self) -> Result<(), String> {
        for (index, generator) in self.generators.iter().enumerate() {
            let wrong = |what: &str| Err(format!("generator {}: {what}", index + 1));
            let numbers: Vec<f32> = match generator {
                Generator::Grid { half_size, spacing, .. } => {
                    if *spacing < 0.1 {
                        return wrong("`spacing` is at least 0.1 m");
                    }
                    let side = (half_size * 2.0 / spacing) as usize + 1;
                    if side.saturating_mul(side) > Self::MOST_CANDIDATES {
                        return wrong(&format!("more than {} points: use a larger `spacing`", Self::MOST_CANDIDATES));
                    }
                    vec![*half_size, *spacing]
                }
                Generator::Ring { inner, outer, rings, points, .. } => {
                    if (*rings as usize).saturating_mul(*points as usize) > Self::MOST_CANDIDATES {
                        return wrong(&format!("more than {} points", Self::MOST_CANDIDATES));
                    }
                    vec![*inner, *outer]
                }
                Generator::Navmesh { radius, count, .. } => {
                    if *count as usize > Self::MOST_CANDIDATES {
                        return wrong(&format!("more than {} points", Self::MOST_CANDIDATES));
                    }
                    vec![*radius]
                }
                Generator::Objects { radius, .. } => vec![*radius],
                Generator::Custom(_) => Vec::new(),
            };
            if numbers.iter().any(|number| !number.is_finite() || *number < 0.0) {
                return wrong("sizes are positive numbers");
            }
        }
        Ok(())
    }

    /// What a new file has: somewhere to walk to, near, that is not where one is.
    pub fn example() -> Self {
        Self {
            note: String::new(),
            generators: vec![Generator::Grid { around: Around::Asker, half_size: 10.0, spacing: 2.0, on_navmesh: true }],
            tests: vec![
                QueryTest::new(Measure::Distance { to: Around::Asker, flat: false }).keep(2.0, None).score(Score { less_is_better: true, ..Score::default() }),
                QueryTest::new(Measure::Path { from: Around::Asker }).keep(None, 25.0),
            ],
            pick: Pick::Best,
        }
    }
}

/// Parameters of `oxide.ai.query_preview`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryPreview {
    /// The text of the query as it is in the window; `None`: the window was closed.
    pub query: Option<String>,
    /// Its file: a Query Tester of this query is who asks.
    #[serde(default)]
    pub path: String,
    /// The candidate chosen in the window, to show in the viewport.
    #[serde(default)]
    pub chosen: Option<u32>,
}

/// Parameters of `oxide.ai.query_run`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryRun {
    /// The file under Content it comes from: how the answer calls it.
    #[serde(default)]
    pub path: String,
    /// The text of the query.
    pub query: String,
    /// Who asks…
    #[serde(default)]
    pub entity: Option<u64>,
    /// …or from where.
    #[serde(default)]
    pub at: Option<[f32; 3]>,
    #[serde(default)]
    pub target: Option<u64>,
}

/// The answer of a query with how it was found.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryResult {
    pub query: String,
    /// Under which name the asker keeps it.
    #[serde(default)]
    pub key: String,
    /// When it was found, in seconds of the game.
    pub at: f64,
    /// What it took, and in how many frames.
    pub micros: u32,
    pub frames: u32,
    pub rays: u32,
    pub paths: u32,
    /// The tests, in the order of the file, as the interface calls them.
    pub tests: Vec<String>,
    /// The best first, the dropped ones last.
    pub candidates: Vec<Candidate>,
    /// The candidate that was picked, if there is one.
    pub picked: Option<u32>,
    /// Why there are no candidates or what could not be measured.
    #[serde(default)]
    pub problem: String,
}

/// A place a query thought of.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub place: [f32; 3],
    #[serde(default)]
    pub entity: Option<u64>,
    /// 0–1; `None`: dropped, or not looked at to the end because it could not win.
    pub score: Option<f32>,
    /// For each test, what it measured and the score it gave. `None`: not measured.
    pub measured: Vec<Option<Measured>>,
    /// The test that dropped it.
    #[serde(default)]
    pub dropped_by: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Measured {
    pub value: f32,
    pub score: Option<f32>,
}

/// Parameters of `oxide.ai.debug`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DebugAsk {
    /// The agent to tell everything of.
    pub entity: Option<u64>,
    /// How many seconds ago (0: now).
    pub ago: f32,
}

/// What the agents know and do, now or some seconds ago.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DebugAnswer {
    pub playing: bool,
    /// The seconds that can be gone back.
    pub kept: f32,
    /// What queries and senses cost in the last second, in microseconds of each frame.
    pub query_micros: f32,
    pub senses_micros: f32,
    pub agents: Vec<DebugAgent>,
    pub chosen: Option<DebugDetail>,
}

/// A row of the list.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DebugAgent {
    pub entity: u64,
    pub name: String,
    pub team: String,
    /// The state, or the action of the tree.
    pub doing: String,
    /// How many enemies it sees, and how many it knows of.
    pub sees: u32,
    pub knows: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DebugDetail {
    pub entity: u64,
    pub known: Vec<DebugKnown>,
    /// Name and value.
    pub blackboard: Vec<(String, String)>,
    /// The state machine: name, state, seconds in it.
    pub machine: Option<(String, String, f32)>,
    pub tree: String,
    pub nodes: Vec<DebugNode>,
    /// The last ones, the latest first.
    pub queries: Vec<QueryResult>,
}

/// Somebody an agent knows of.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DebugKnown {
    pub entity: u64,
    pub name: String,
    /// `Enemy`, `Friend`, `Neutral`.
    pub attitude: String,
    /// `Seen`, `Heard`, `Told`.
    pub how: String,
    pub in_sight: bool,
    /// 0–1: at 1 it is noticed.
    pub noticed: f32,
    /// 0–1: it fades with time.
    pub sure: f32,
    pub age: f32,
    pub place: [f32; 3],
    /// What stops the sight, when it is not in sight: `Wall`, `Smoke`, `Out of the Angle`, `Too Far`.
    pub hidden_by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DebugNode {
    pub label: String,
    pub depth: u32,
    /// `Idle`, `Running`, `Success`, `Failure`.
    pub status: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_the_same_after_its_file() {
        let mut query = AiQuery::example();
        query.generators.extend(Generator::kinds());
        query.tests.extend(Measure::kinds().map(QueryTest::new));
        query.pick = Pick::AmongBest(0.1);
        assert_eq!(AiQuery::from_ron(&query.to_ron()).unwrap(), query);
        assert_eq!(AiQuery::from_ron("()").unwrap(), AiQuery::default());
    }

    #[test]
    fn what_would_stop_the_game_is_refused() {
        for wrong in [
            "(generators: [Grid(around: Asker, half_size: 100.0, spacing: 0.5)])",
            "(generators: [Grid(around: Asker, half_size: 10.0, spacing: 0.0)])",
            "(generators: [Ring(around: Asker, inner: 1.0, outer: 2.0, rings: 4000000, points: 4000000)])",
            "(generators: [Navmesh(around: Asker, radius: -3.0, count: 10)])",
            "(generator: [])",
        ] {
            assert!(AiQuery::from_ron(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_score_goes_from_one_end_to_the_other() {
        let near = Score { range: Some((20.0, 5.0)), ..Score::default() };
        assert_eq!([25.0, 20.0, 12.5, 5.0, 0.0].map(|value| near.of(value, (0.0, 0.0))), [0.0, 0.0, 0.5, 1.0, 1.0]);
        let least = Score { less_is_better: true, ..Score::default() };
        assert_eq!([2.0, 6.0].map(|value| least.of(value, (2.0, 6.0))), [1.0, 0.0]);
        assert_eq!(least.of(3.0, (3.0, 3.0)), 1.0, "all the same: none is worse");
        for curve in Curve::ALL {
            assert!([0.0, 0.3, 0.7, 1.0].iter().all(|x| (0.0..=1.0).contains(&curve.at(*x))));
        }
        assert_eq!((Curve::Middle.at(0.5), Curve::Middle.at(1.0)), (1.0, 0.0));
    }
}
