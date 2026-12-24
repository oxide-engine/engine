//! One capture view for many cards.
//!
//! A capture draws the object from the direction a card looks in, and costs the
//! processor a whole view whatever the card holds. The cards of a split mesh (a piece
//! of terrain has 260 of them) look in six directions only: those near each other are
//! taken from the same picture, as long as it has enough pixels for all of them and
//! none is hidden by another.

/// The box of a card along its axes: x and y in the plane, z towards the viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardBox {
    pub center: [f32; 3],
    pub half: [f32; 3],
}

impl CardBox {
    fn low(&self, axis: usize) -> f32 {
        self.center[axis] - self.half[axis]
    }

    fn high(&self, axis: usize) -> f32 {
        self.center[axis] + self.half[axis]
    }

    /// Whether the two share more than a rim of the plane.
    fn overlaps(&self, other: &Self) -> bool {
        (0..2).all(|i| (self.center[i] - other.center[i]).abs() < 0.9 * (self.half[i] + other.half[i]))
    }
}

/// Where a card is in the picture of a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPlace {
    /// Its corner at the top left, and its size, as parts of the picture. A negative
    /// width goes from right to left: see [`Self::mirrored`].
    pub corner: [f32; 2],
    pub size: [f32; 2],
    /// From the depth of the view (0 near, 1 far) to that of the card: factor and addend.
    pub depth: [f32; 2],
}

impl CardPlace {
    /// The place in the picture of an object with a negative scale: a camera cannot be
    /// mirrored with it, so it sees the x axis of the cards the other way round.
    pub fn mirrored(self) -> Self {
        Self { corner: [1.0 - self.corner[0], self.corner[1]], size: [-self.size[0], self.size[1]], ..self }
    }
}

/// The space a view covers, and the cards in it.
#[derive(Clone, Debug)]
pub struct SharedView {
    low: [f32; 3],
    high: [f32; 3],
    /// Texels per metre that the most demanding card asks for.
    density: [f32; 2],
    boxes: Vec<CardBox>,
}

impl SharedView {
    /// The view of one card, `texels` wide and high.
    pub fn new(card: CardBox, texels: (u32, u32)) -> Self {
        Self {
            low: [0, 1, 2].map(|i| card.low(i)),
            high: [0, 1, 2].map(|i| card.high(i)),
            density: Self::density(&card, texels),
            boxes: vec![card],
        }
    }

    fn density(card: &CardBox, texels: (u32, u32)) -> [f32; 2] {
        [texels.0 as f32 / (2.0 * card.half[0]).max(1e-4), texels.1 as f32 / (2.0 * card.half[1]).max(1e-4)]
    }

    /// Adds a card, if a picture of `side` pixels is enough for all of them and none of
    /// `others` (all the cards of the object that look the same way) would come between
    /// the viewer and one of them.
    pub fn add(&mut self, card: CardBox, texels: (u32, u32), side: u32, others: &[CardBox]) -> bool {
        let own = Self::density(&card, texels);
        let low = [0, 1, 2].map(|i| self.low[i].min(card.low(i)));
        let high = [0, 1, 2].map(|i| self.high[i].max(card.high(i)));
        let density = [0, 1].map(|i| self.density[i].max(own[i]));
        if (0..2).any(|i| (high[i] - low[i]) * density[i] > side as f32 * 1.001) {
            return false;
        }
        // What stands above a card, and below the front of the view, hides it.
        let hides = |other: &CardBox, card: &CardBox| other.low(2) >= card.high(2) - 1e-3 && other.overlaps(card);
        let hidden = others.iter().filter(|other| other.low(2) < high[2]).any(|other| {
            // For the cards already in, only what the front has just passed is new.
            hides(other, &card) || (other.low(2) >= self.high[2] - 1e-3 && self.boxes.iter().any(|card| hides(other, card)))
        });
        if hidden {
            return false;
        }
        (self.low, self.high, self.density) = (low, high, density);
        self.boxes.push(card);
        true
    }

    /// Centre of the front face, and the size of the space (width, height, depth).
    pub fn space(&self) -> ([f32; 3], [f32; 3]) {
        let middle = |i: usize| 0.5 * (self.low[i] + self.high[i]);
        ([middle(0), middle(1), self.high[2]], [0, 1, 2].map(|i| (self.high[i] - self.low[i]).max(1e-4)))
    }

    pub fn place(&self, card: &CardBox) -> CardPlace {
        let (_, size) = self.space();
        let thickness = (2.0 * card.half[2]).max(1e-4);
        CardPlace {
            // The rows of a picture go down, the y axis of a card goes up.
            corner: [(card.low(0) - self.low[0]) / size[0], (self.high[1] - card.high(1)) / size[1]],
            size: [2.0 * card.half[0] / size[0], 2.0 * card.half[1] / size[1]],
            depth: [size[2] / thickness, (card.high(2) - self.high[2]) / thickness],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(x: f32, y: f32, z: f32) -> CardBox {
        CardBox { center: [x, y, z], half: [2.0, 2.0, 0.5] }
    }

    #[test]
    fn a_card_alone_fills_the_picture() {
        let card = tile(10.0, -4.0, 3.0);
        let place = SharedView::new(card, (32, 32)).place(&card);
        assert_eq!(place, CardPlace { corner: [0.0; 2], size: [1.0; 2], depth: [1.0, 0.0] });
    }

    #[test]
    fn a_piece_of_terrain_takes_as_many_cards_as_the_picture_has_pixels_for() {
        let ground: Vec<CardBox> = (0..256).map(|i| tile((i % 16) as f32 * 4.0, (i / 16) as f32 * 4.0, (i % 16) as f32 * 0.3)).collect();
        let count = |texels| {
            let mut view = SharedView::new(ground[0], (texels, texels));
            1 + ground[1..].iter().filter(|card| view.add(**card, (texels, texels), 128, &ground)).count()
        };
        assert_eq!(count(8), 256);
        assert_eq!(count(32), 16);
        assert_eq!(count(128), 1);
    }

    #[test]
    fn places_go_back_to_the_card() {
        let (low, high) = (tile(0.0, 0.0, 0.0), tile(4.0, 4.0, 2.0));
        let mut view = SharedView::new(low, (8, 8));
        assert!(view.add(high, (8, 8), 128, &[low, high]));
        let (front, size) = view.space();
        assert_eq!((front, size), ([2.0, 2.0, 2.5], [8.0, 8.0, 3.0]));
        // The higher y is at the top of the picture.
        assert_eq!((view.place(&high).corner, view.place(&low).corner), ([0.5, 0.0], [0.0, 0.5]));
        assert_eq!(view.place(&low).size, [0.5; 2]);
        for card in [low, high] {
            let [factor, addend] = view.place(&card).depth;
            // The middle of the card, as the view sees it and as the card does.
            let seen = (front[2] - card.center[2]) / size[2];
            assert!((seen * factor + addend - 0.5).abs() < 1e-5);
        }
    }

    #[test]
    fn a_mirrored_object_is_read_from_the_other_side() {
        let (left, right) = (tile(0.0, 0.0, 0.0), tile(4.0, 0.0, 0.0));
        let mut view = SharedView::new(left, (8, 8));
        assert!(view.add(right, (8, 8), 128, &[left, right]));
        let place = view.place(&left).mirrored();
        // The left card is on the right of the picture, its first column at the very edge.
        assert_eq!((place.corner, place.size), ([1.0, 0.0], [-0.5, 1.0]));
        assert_eq!(view.place(&right).mirrored().corner, [0.5, 0.0]);
    }

    #[test]
    fn a_floor_under_another_is_taken_on_its_own() {
        let (floor, beside, above) = (tile(0.0, 0.0, 0.0), tile(4.0, 0.0, 6.0), tile(0.0, 0.0, 4.0));
        let all = [floor, beside, above];
        // The front would go up to 6.5, over the floor at 4 that hides the lowest.
        assert!(!SharedView::new(floor, (8, 8)).add(beside, (8, 8), 128, &all));
        assert!(!SharedView::new(beside, (8, 8)).add(floor, (8, 8), 128, &all));
        assert!(SharedView::new(beside, (8, 8)).add(above, (8, 8), 128, &all));
        // Nothing between the two: together.
        assert!(SharedView::new(floor, (8, 8)).add(beside, (8, 8), 128, &[floor, beside]));
    }
}
