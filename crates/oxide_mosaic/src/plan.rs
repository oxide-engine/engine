//! Which cells are loaded, and which of them first.
//!
//! The answer depends only on where the sources are (players, cameras, places a script asks
//! for) and on how the level is set. Nothing else makes a cell load: not a reference, not a
//! bound that crosses a line. Every cell that is loaded can say which source wants it.

use std::collections::HashMap;

use crate::grid::Cell;

/// Something the world is loaded around.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    pub at: [f32; 2],
    /// Metres per second.
    pub velocity: [f32; 2],
    /// How far around it the world is loaded, in metres.
    pub range: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    /// The side of the smallest cells.
    pub side: f32,
    /// How many seconds of its way a source loads in advance.
    pub ahead: f32,
    /// A cell that is loaded stays until it is this many times farther than the range: who
    /// walks to and fro on a border does not load it again every time.
    pub keep: f32,
}

impl Default for Rules {
    fn default() -> Self {
        Self { side: 64.0, ahead: 1.5, keep: 1.25 }
    }
}

/// Why a cell is loaded, and how soon it is needed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    /// The source that needs it most, by its place in the list.
    pub source: usize,
    /// Metres from it now; 0 when it stands in the cell.
    pub distance: f32,
    /// The smaller the sooner: seconds, more or less, before the source is there.
    pub urgency: f32,
}

/// What to do about the cells.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Not loaded and wanted, the most urgent first.
    pub load: Vec<(Cell, Want)>,
    /// Loaded and no longer near anything, the farthest first.
    pub unload: Vec<Cell>,
}

/// The nearest a source gets to a cell in the time it looks ahead.
fn on_the_way(cell: Cell, source: &Source, rules: &Rules) -> f32 {
    let speed = source.velocity[0].hypot(source.velocity[1]);
    if speed < 0.5 || !speed.is_finite() {
        return cell.distance(source.at, rules.side);
    }
    // In steps shorter than a cell: a fast source does not jump over one.
    let length = speed * rules.ahead;
    let steps = (length / (cell.side(rules.side) * 0.5)).ceil().clamp(1.0, 64.0) as usize;
    (0..=steps)
        .map(|step| {
            let seconds = rules.ahead * step as f32 / steps as f32;
            cell.distance([source.at[0] + source.velocity[0] * seconds, source.at[1] + source.velocity[1] * seconds], rules.side)
        })
        .fold(f32::INFINITY, f32::min)
}

fn want(cell: Cell, sources: &[Source], rules: &Rules, stretch: f32) -> Option<Want> {
    let mut best: Option<Want> = None;
    for (index, source) in sources.iter().enumerate() {
        let nearest = on_the_way(cell, source, rules);
        if nearest > source.range * stretch {
            continue;
        }
        let distance = cell.distance(source.at, rules.side);
        // What is under the feet comes before anything else; then what lies on the way before
        // what is beside it or left behind.
        let speed = source.velocity[0].hypot(source.velocity[1]).max(8.0);
        let urgency = (distance + 3.0 * nearest) / speed;
        if best.is_none_or(|best| urgency < best.urgency) {
            best = Some(Want { source: index, distance, urgency });
        }
    }
    best
}

/// Why a cell is loaded, or would be. `None`: nothing wants it.
pub fn why(cell: Cell, sources: &[Source], rules: &Rules) -> Option<Want> {
    want(cell, sources, rules, 1.0)
}

/// The cells with something in them, that is all there is to load.
pub trait Cells {
    fn has(&self, cell: Cell) -> bool;
    fn count(&self) -> usize;
    fn each(&self, look: &mut dyn FnMut(Cell));
}

/// `loaded`: the cells that are there or on their way.
pub fn plan(sources: &[Source], rules: &Rules, cells: &impl Cells, steps: u8, loaded: &HashMap<Cell, ()>) -> Plan {
    let mut wanted: HashMap<Cell, Want> = HashMap::new();
    for source in sources {
        let speed = source.velocity[0].hypot(source.velocity[1]);
        let way = if speed.is_finite() { speed * rules.ahead } else { 0.0 };
        // A circle around the middle of the way takes in all of it.
        let middle = [source.at[0] + source.velocity[0] * rules.ahead / 2.0, source.at[1] + source.velocity[1] * rules.ahead / 2.0];
        let middle = if middle.iter().all(|v| v.is_finite()) { middle } else { source.at };
        let reach = source.range + way / 2.0;
        let mut look = |cell: Cell| {
            if !wanted.contains_key(&cell)
                && !loaded.contains_key(&cell)
                && cells.has(cell)
                && let Some(want) = want(cell, sources, rules, 1.0)
            {
                wanted.insert(cell, want);
            }
        };
        // Who sees very far has fewer cells to look at than squares.
        let across = 2.0 * f64::from(reach / rules.side) + 2.0;
        if across * across < cells.count() as f64 {
            (0..steps).flat_map(|step| Cell::around(middle, reach, step, rules.side)).for_each(look);
        } else {
            cells.each(&mut look);
        }
    }
    let mut load: Vec<(Cell, Want)> = wanted.into_iter().collect();
    load.sort_by(|(a, x), (b, y)| x.urgency.total_cmp(&y.urgency).then(a.cmp(b)));

    let nearest = |cell: Cell| sources.iter().map(|source| cell.distance(source.at, rules.side)).fold(f32::INFINITY, f32::min);
    let mut unload: Vec<(Cell, f32)> =
        loaded.keys().filter(|cell| want(**cell, sources, rules, rules.keep.max(1.0)).is_none()).map(|cell| (*cell, nearest(*cell))).collect();
    unload.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.cmp(b)));
    Plan { load, unload: unload.into_iter().map(|(cell, _)| cell).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules { side: 64.0, ahead: 1.5, keep: 1.25 };

    fn still(x: f32, y: f32) -> Source {
        Source { at: [x, y], velocity: [0.0; 2], range: 200.0 }
    }

    struct Everywhere;

    impl Cells for Everywhere {
        fn has(&self, _: Cell) -> bool {
            true
        }

        fn count(&self) -> usize {
            usize::MAX
        }

        fn each(&self, _: &mut dyn FnMut(Cell)) {
            unreachable!("there is no end to them");
        }
    }

    impl Cells for Vec<Cell> {
        fn has(&self, cell: Cell) -> bool {
            self.contains(&cell)
        }

        fn count(&self) -> usize {
            self.len()
        }

        fn each(&self, look: &mut dyn FnMut(Cell)) {
            self.iter().copied().for_each(look);
        }
    }

    /// Does what the plan says.
    fn follow(plan: &Plan, loaded: &mut HashMap<Cell, ()>) {
        loaded.extend(plan.load.iter().map(|(cell, _)| (*cell, ())));
        for cell in &plan.unload {
            loaded.remove(cell);
        }
    }

    #[test]
    fn what_is_under_the_feet_comes_first() {
        let plan = plan(&[still(10.0, 10.0)], &RULES, &Everywhere, 2, &HashMap::new());
        assert_eq!(plan.load[0].1.distance, 0.0);
        assert!(plan.load.windows(2).all(|pair| pair[0].1.urgency <= pair[1].1.urgency));
        assert!(plan.load.iter().all(|(cell, _)| cell.distance([10.0, 10.0], 64.0) <= 200.0));
        assert!(plan.load.iter().any(|(cell, _)| cell.step == 1), "the wide cells too");
        assert!(plan.unload.is_empty());
    }

    #[test]
    fn only_what_exists_is_loaded_and_only_once() {
        let only = Cell { step: 0, x: 1, y: 0 };
        let mut loaded = HashMap::new();
        let first = plan(&[still(0.0, 0.0)], &RULES, &vec![only], 7, &loaded);
        assert_eq!(first.load.iter().map(|(cell, _)| *cell).collect::<Vec<_>>(), [only]);
        follow(&first, &mut loaded);
        assert_eq!(plan(&[still(0.0, 0.0)], &RULES, &vec![only], 7, &loaded), Plan::default());
    }

    /// The whole world is not walked over square by square.
    #[test]
    fn who_sees_very_far_has_only_what_exists_to_look_at() {
        let cells: Vec<Cell> = (0..500).map(|x| Cell { step: 0, x, y: 0 }).collect();
        let far = Source { range: 1.0e6, ..still(0.0, 0.0) };
        assert_eq!(plan(&[far], &RULES, &cells, 7, &HashMap::new()).load.len(), 500);
        // The same answer in both ways.
        let near = plan(&[still(610.0, 0.0)], &RULES, &cells, 1, &HashMap::new());
        assert_eq!(near, plan(&[still(610.0, 0.0)], &RULES, &cells[..20].to_vec(), 1, &HashMap::new()));
    }

    #[test]
    fn who_walks_to_and_fro_on_a_border_loads_nothing_twice() {
        let mut loaded = HashMap::new();
        follow(&plan(&[still(0.0, 0.0)], &RULES, &Everywhere, 1, &loaded), &mut loaded);
        follow(&plan(&[still(40.0, 0.0)], &RULES, &Everywhere, 1, &loaded), &mut loaded);
        for x in [0.0, 40.0, 0.0, 40.0] {
            assert_eq!(plan(&[still(x, 0.0)], &RULES, &Everywhere, 1, &loaded), Plan::default());
        }
        let left = plan(&[still(4000.0, 0.0)], &RULES, &Everywhere, 1, &loaded);
        assert_eq!(left.unload.len(), loaded.len(), "all of it is left behind");
        assert!(left.unload[0].x <= left.unload.last().unwrap().x, "the farthest goes first");
    }

    #[test]
    fn a_fast_source_loads_the_way_ahead_and_skips_nothing() {
        let plane = Source { at: [0.0, 0.0], velocity: [400.0, 0.0], range: 100.0 };
        let plan = plan(&[plane], &RULES, &Everywhere, 1, &HashMap::new());
        let has = |x: f32, y: f32| plan.load.iter().any(|(cell, _)| *cell == Cell::of([x, y], 0.0, 64.0));
        assert!((0..=60).all(|i| has(i as f32 * 10.0, 0.0)), "a second and a half of the way");
        assert!(!has(-300.0, 0.0) && !has(300.0, 300.0) && !has(900.0, 0.0));
        // The cell ahead before the one as far behind.
        let place = |x: f32| plan.load.iter().position(|(cell, _)| *cell == Cell::of([x, 0.0], 0.0, 64.0)).unwrap();
        assert!(place(150.0) < place(-100.0));
    }

    #[test]
    fn a_cell_says_who_wants_it() {
        let sources = [still(0.0, 0.0), still(1000.0, 0.0)];
        assert_eq!(why(Cell::of([1000.0, 0.0], 0.0, 64.0), &sources, &RULES).unwrap().source, 1);
        assert_eq!(why(Cell::of([500.0, 0.0], 0.0, 64.0), &sources, &RULES), None);
        assert_eq!(why(Cell::of([0.0, 0.0], 0.0, 64.0), &[], &RULES), None);
        assert_eq!(plan(&[], &RULES, &Everywhere, 1, &HashMap::from([(Cell::default(), ())])).unload, [Cell::default()]);
    }

    #[test]
    fn a_source_that_is_not_a_place_does_not_hang() {
        let lost = Source { at: [f32::NAN, 0.0], velocity: [f32::INFINITY, 0.0], range: 100.0 };
        plan(&[lost], &RULES, &Everywhere, 1, &HashMap::new());
    }
}
