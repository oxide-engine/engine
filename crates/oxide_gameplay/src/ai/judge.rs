//! The part of a query that does not need the world: in which order the candidates are
//! measured, which ones are dropped, and when the answer is known.

use std::sync::Arc;

use oxide_protocol::ai::{AiQuery, Measure, Pick, Score};

/// What a test said of a candidate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Given {
    pub value: f32,
    pub score: Option<f32>,
}

#[derive(Clone, Debug)]
pub(super) struct Judged {
    /// By test, in the order of the file.
    pub given: Vec<Option<Given>>,
    pub dropped_by: Option<usize>,
    /// The scores it has, weighed; and the weight of the tests still to do.
    sum: f32,
    left: f32,
    /// How many of the tests, in the order they are done.
    done: usize,
}

impl Judged {
    /// The score it can still get to.
    fn hope(&self) -> f32 {
        self.sum + self.left
    }
}

/// What to measure now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Next {
    /// A test, on every candidate still there.
    All(usize),
    One { candidate: usize, test: usize },
    Done,
}

pub(super) struct Judge {
    pub query: Arc<AiQuery>,
    pub candidates: Vec<Judged>,
    /// The tests that are on, in the order they are done, and how many of them are cheap.
    order: Vec<usize>,
    cheap: usize,
    /// How many of the cheap ones are done.
    passed: usize,
    /// The ends of the scores of the costly ones.
    ranges: Vec<(f32, f32)>,
    total: f32,
    /// Every candidate to the end, even those that cannot win.
    full: bool,
}

/// The weight a score has: a negative one would turn the meaning of the test around.
fn weight(score: &Option<Score>) -> f32 {
    score.as_ref().map_or(0.0, |score| score.weight.max(0.0))
}

impl Judge {
    /// `farthest`: for a test on paths, the way as the crow flies to the farthest candidate.
    pub fn new(query: Arc<AiQuery>, count: usize, full: bool, farthest: impl Fn(&Measure) -> f32) -> Self {
        let mut order: Vec<usize> = (0..query.tests.len()).filter(|test| query.tests[*test].enabled).collect();
        order.sort_by_key(|test| query.tests[*test].measure.cost());
        let cheap = order.iter().filter(|test| query.tests[**test].measure.cost() < 2).count();
        let total: f32 = order.iter().map(|test| weight(&query.tests[*test].score)).sum();
        let ranges = query.tests.iter().map(|test| test.measure.natural_range().unwrap_or_else(|| (0.0, farthest(&test.measure) * 2.0))).collect();
        let judged = Judged { given: vec![None; query.tests.len()], dropped_by: None, sum: 0.0, left: total, done: 0 };
        let full = full || query.pick == Pick::All;
        Self { candidates: vec![judged; count], order, cheap, passed: 0, ranges, total, full, query }
    }

    pub fn next(&self) -> Next {
        if self.passed < self.cheap {
            return Next::All(self.order[self.passed]);
        }
        let costly = self.order.len();
        let going = |judged: &Judged| judged.dropped_by.is_none();
        let unfinished = |judged: &Judged| going(judged) && judged.done < costly;
        if self.full {
            let next = self.candidates.iter().position(unfinished);
            return next.map_or(Next::Done, |candidate| Next::One { candidate, test: self.order[self.candidates[candidate].done] });
        }
        // The one that promises most goes on, until one with everything measured is better
        // than what any other can still get to.
        let mut most: Option<(usize, f32)> = None;
        let mut best = f32::NEG_INFINITY;
        for (index, judged) in self.candidates.iter().enumerate().filter(|(_, judged)| going(judged)) {
            if judged.done == costly {
                best = best.max(judged.sum);
            } else if most.is_none_or(|(_, hope)| judged.hope() > hope) {
                most = Some((index, judged.hope()));
            }
        }
        match most {
            Some((candidate, hope)) if hope > self.good_enough(best) => Next::One { candidate, test: self.order[self.candidates[candidate].done] },
            _ => Next::Done,
        }
    }

    /// The candidates over this score are among those to pick from.
    fn good_enough(&self, best: f32) -> f32 {
        match self.query.pick {
            Pick::AmongBest(share) if best.is_finite() => best * (1.0 - share.clamp(0.0, 1.0)),
            _ => best,
        }
    }

    /// The candidates `Next::All` is about.
    pub fn going(&self) -> Vec<usize> {
        (0..self.candidates.len()).filter(|index| self.candidates[*index].dropped_by.is_none()).collect()
    }

    /// What a test on everybody measured, for [`Self::going`]. A `None` drops the candidate.
    pub fn all(&mut self, test: usize, values: &[Option<f32>]) {
        let query = self.query.clone();
        let (keep, score) = (query.tests[test].keep, &query.tests[test].score);
        let going = self.going();
        let mut found = (f32::INFINITY, f32::NEG_INFINITY);
        for (candidate, value) in going.iter().zip(values.iter().copied().chain(std::iter::repeat(None))) {
            let judged = &mut self.candidates[*candidate];
            judged.done += 1;
            match value.filter(|value| value.is_finite()) {
                Some(value) => {
                    judged.given[test] = Some(Given { value, score: None });
                    if keep.is_none_or(|keep| keep.has(value)) {
                        found = (found.0.min(value), found.1.max(value));
                    } else {
                        judged.dropped_by = Some(test);
                    }
                }
                None => judged.dropped_by = Some(test),
            }
        }
        if let Some(score) = score {
            let found = query.tests[test].measure.natural_range().unwrap_or(found);
            for candidate in going {
                self.weigh(candidate, test, score, found);
            }
        }
        self.passed += 1;
    }

    /// What a test on one candidate measured.
    pub fn one(&mut self, candidate: usize, test: usize, value: Option<f32>) {
        let query = self.query.clone();
        let judged = &mut self.candidates[candidate];
        judged.done += 1;
        let Some(value) = value.filter(|value| value.is_finite()) else {
            judged.dropped_by = Some(test);
            return;
        };
        judged.given[test] = Some(Given { value, score: None });
        if query.tests[test].keep.is_some_and(|keep| !keep.has(value)) {
            judged.dropped_by = Some(test);
        } else if let Some(score) = &query.tests[test].score {
            self.weigh(candidate, test, score, self.ranges[test]);
        }
    }

    fn weigh(&mut self, candidate: usize, test: usize, score: &Score, found: (f32, f32)) {
        let judged = &mut self.candidates[candidate];
        if judged.dropped_by.is_some() {
            return;
        }
        let Some(given) = &mut judged.given[test] else { return };
        let points = score.of(given.value, found);
        given.score = Some(points);
        let weight = score.weight.max(0.0);
        judged.sum += points * weight;
        judged.left -= weight;
    }

    /// From 0 to 1; `None`: dropped, or it could not win and was not measured to the end.
    pub fn score(&self, candidate: usize) -> Option<f32> {
        let judged = &self.candidates[candidate];
        let whole = judged.dropped_by.is_none() && judged.done == self.order.len();
        whole.then(|| if self.total > 0.0 { judged.sum / self.total } else { 1.0 })
    }

    /// The best first, then who was not measured to the end, then who was dropped.
    pub fn ranking(&self) -> Vec<usize> {
        let mut ranking: Vec<usize> = (0..self.candidates.len()).collect();
        let key = |index: usize| (self.candidates[index].dropped_by.is_some(), -self.score(index).unwrap_or(-1.0));
        ranking.sort_by(|a, b| key(*a).partial_cmp(&key(*b)).unwrap_or(std::cmp::Ordering::Equal));
        ranking
    }

    /// The candidate that is the answer; `roll` from 0 to 1 chooses among the best ones.
    pub fn pick(&self, roll: f32) -> Option<usize> {
        let ranking = self.ranking();
        let best = self.score(*ranking.first()?)?;
        let among = match self.query.pick {
            Pick::AmongBest(_) => ranking.iter().take_while(|index| self.score(**index).is_some_and(|score| score >= self.good_enough(best))).count(),
            _ => 1,
        };
        Some(ranking[((roll * among as f32) as usize).min(among - 1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::ai::{Around, Generator, QueryTest};

    const DISTANCE: Measure = Measure::Distance { to: Around::Asker, flat: false };
    const SIGHT: Measure = Measure::Sight { to: Around::Target, eyes: 1.6, aim: 1.3 };
    const PATH: Measure = Measure::Path { from: Around::Asker };

    fn query(tests: Vec<QueryTest>, pick: Pick) -> Arc<AiQuery> {
        Arc::new(AiQuery { generators: Generator::kinds().into(), tests, pick, note: String::new() })
    }

    /// Runs a query over candidates whose measures are known: how many times each test
    /// measured one.
    fn run(judge: &mut Judge, value: impl Fn(usize, usize) -> Option<f32>) -> Vec<usize> {
        let mut asked = vec![0; judge.query.tests.len()];
        loop {
            match judge.next() {
                Next::All(test) => {
                    let values: Vec<_> = judge.going().into_iter().map(|candidate| value(candidate, test)).collect();
                    asked[test] += values.len();
                    judge.all(test, &values);
                }
                Next::One { candidate, test } => {
                    asked[test] += 1;
                    judge.one(candidate, test, value(candidate, test));
                }
                Next::Done => return asked,
            }
        }
    }

    fn near() -> Score {
        Score { less_is_better: true, ..Score::default() }
    }

    #[test]
    fn rays_and_paths_are_only_for_who_can_still_win() {
        // The path is first in the file, and done last.
        let tests = vec![QueryTest::new(PATH), QueryTest::new(SIGHT).keep(None, 0.5), QueryTest::new(DISTANCE).score(near())];
        let query = query(tests, Pick::Best);
        // A hundred places, farther and farther; the first ten are in sight, the next two
        // cannot be reached.
        let world = |candidate: usize, test: usize| match test {
            0 => (candidate >= 12).then_some(5.0),
            1 => Some(if candidate < 10 { 1.0 } else { 0.0 }),
            _ => Some(candidate as f32),
        };
        let mut judge = Judge::new(query.clone(), 100, false, |_| 0.0);
        assert_eq!(run(&mut judge, world), [3, 13, 100]);
        assert_eq!(judge.pick(0.0), Some(12));
        assert_eq!((judge.candidates[3].dropped_by, judge.candidates[11].dropped_by, judge.score(50)), (Some(1), Some(0), None));
        // To show them all, all are measured, and the answer is the same.
        let mut judge = Judge::new(query, 100, true, |_| 0.0);
        assert_eq!(run(&mut judge, world), [90, 100, 100]);
        assert_eq!((judge.pick(0.0), judge.score(99)), (Some(12), Some(0.0)));
    }

    #[test]
    fn the_answer_does_not_depend_on_what_was_left_out() {
        // Scores on the costly tests too: whoever is left out could not have won.
        let tests = vec![
            QueryTest::new(DISTANCE).score(Score { weight: 2.0, ..near() }),
            QueryTest::new(SIGHT).score(Score { weight: 1.0, ..Score::default() }),
            QueryTest::new(PATH).score(Score { weight: 1.5, ..near() }),
        ];
        for pick in [Pick::Best, Pick::AmongBest(0.15)] {
            let query = query(tests.clone(), pick);
            for seed in 0..40_usize {
                let world = |candidate: usize, test: usize| {
                    let noise = ((candidate * 7919 + test * 104_729 + seed * 1_299_709) % 1000) as f32 / 1000.0;
                    Some(match test {
                        0 => noise * 20.0,
                        1 => noise.round(),
                        _ => noise * 40.0,
                    })
                };
                let mut lazy = Judge::new(query.clone(), 60, false, |_| 20.0);
                let mut full = Judge::new(query.clone(), 60, true, |_| 20.0);
                let asked = (run(&mut lazy, world), run(&mut full, world));
                assert!(asked.0[2] < asked.1[2], "{asked:?}");
                for roll in [0.0, 0.5, 0.99] {
                    let (one, other) = (lazy.pick(roll).unwrap(), full.pick(roll).unwrap());
                    assert_eq!(lazy.score(one), full.score(other), "seed {seed}, roll {roll}");
                }
            }
        }
    }

    #[test]
    fn no_candidates_no_answer_and_no_tests_any_answer() {
        let mut judge = Judge::new(query(vec![QueryTest::new(DISTANCE).keep(5.0, None)], Pick::Best), 3, false, |_| 0.0);
        run(&mut judge, |_, _| Some(1.0));
        assert_eq!(judge.pick(0.0), None);
        assert_eq!(Judge::new(query(vec![], Pick::Best), 0, false, |_| 0.0).pick(0.0), None);
        let mut off = QueryTest::new(DISTANCE).keep(5.0, None);
        off.enabled = false;
        let judge = Judge::new(query(vec![off], Pick::AmongBest(0.5)), 3, false, |_| 0.0);
        assert_eq!((judge.next(), judge.pick(0.99)), (Next::Done, Some(2)));
    }
}
