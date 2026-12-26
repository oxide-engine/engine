//! The brush that works in the viewport: one at a time, whoever it belongs to (the
//! terrain, the colours of the vertices).

use super::EditorState;
use bevy::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrushInUse {
    /// Whose brush was chosen last.
    owner: Option<&'static str>,
    working: bool,
}

impl BrushInUse {
    /// The left button belongs to a brush.
    pub fn is_active(&self) -> bool {
        self.owner.is_some() && self.working
    }

    /// Every owner of a brush says at every frame whether its brush is `chosen`, whether
    /// it was chosen just now (`fresh`) and whether it can work. `false`: the user took
    /// another brush, this one is to be put down.
    pub fn hold(state: &mut ResMut<EditorState>, who: &'static str, chosen: bool, fresh: bool, working: bool) -> bool {
        let mut brush = state.brush;
        let mine = brush.next(who, chosen, fresh, working);
        // Without a change nobody hears of one.
        if brush != state.brush {
            state.brush = brush;
        }
        mine
    }

    fn next(&mut self, who: &'static str, chosen: bool, fresh: bool, working: bool) -> bool {
        if chosen && fresh {
            self.owner = Some(who);
        }
        if self.owner != Some(who) {
            return false;
        }
        if !chosen {
            *self = Self::default();
            return false;
        }
        self.working = working;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_brush_chosen_works_and_the_other_is_put_down() {
        let mut brush = BrushInUse::default();
        assert!(!brush.next("terrain", false, false, false) && !brush.is_active());
        assert!(brush.next("terrain", true, true, true));
        assert!(!brush.next("paint", false, false, false));
        assert!(brush.is_active());
        // The other one is chosen.
        assert!(brush.next("paint", true, true, true));
        assert!(!brush.next("terrain", true, false, true));
        assert!(!brush.next("terrain", false, false, false));
        assert!(brush.is_active());
        // In Play it is still chosen, and does not work.
        assert!(brush.next("paint", true, false, false) && !brush.is_active());
        brush.next("paint", false, false, false);
        assert_eq!(brush, BrushInUse::default());
    }
}
