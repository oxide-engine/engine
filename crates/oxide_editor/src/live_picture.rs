//! A picture that the game draws and a panel shows at the rate of the monitor.
//!
//! The image comes in shared memory (`oxide_protocol::shared_image`) and is looked for at
//! every frame of the window, without asking the game. What the hand does to the view goes back
//! the same way: the game finds it at its next frame, and a fast mouse does not
//! queue requests. Everything else of a preview (what plays, its state) stays on BRP.
//!
//! Only the panel that draws the picture is drawn again for it: keep the rest of the document
//! in other views.

use gpui::{App, RenderImage, Window};
use oxide_protocol::animation::PreviewCamera;
use oxide_protocol::shared_image::{SharedHand, SharedImageReader, now};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the picture is looked for at every frame after the last thing that moved it.
const LIVELY_FOR: Duration = Duration::from_millis(600);
/// The images the numbers of [`LivePicture::pace`] are taken from.
const MEASURED: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct LivePicture {
    /// The block of the game and what reads it.
    block: String,
    reader: Option<SharedImageReader>,
    hand: Option<SharedHand>,
    /// Where the hand has brought the view: a block just made does not know it.
    turned: Option<[f32; 4]>,
    frame: u64,
    image: Option<Arc<RenderImage>>,
    stale: Vec<Arc<RenderImage>>,
    camera: Option<PreviewCamera>,
    lively: Option<Instant>,
    /// When each of the last images was shown, and how old it was.
    shown: VecDeque<(Instant, Duration)>,
}

/// How a picture flows.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pace {
    pub images_per_second: f32,
    /// From when the game begins to draw an image to when the panel has it.
    pub age_ms: f32,
    /// The longest time between two images, in the last second.
    pub worst_gap_ms: f32,
}

impl LivePicture {
    /// The block where the images are: the game makes another one when it starts again and when the
    /// size changes. The last image stays until the next comes.
    pub fn follow(&mut self, block: &str) {
        if block.is_empty() || (block == self.block && self.reader.is_some()) {
            return;
        }
        self.block = block.to_owned();
        self.frame = 0;
        self.reader = SharedImageReader::open(block).ok();
        self.hand = SharedHand::open(block).ok();
        if let (Some(hand), Some(turned)) = (&mut self.hand, self.turned) {
            hand.put(turned);
        }
        self.touch();
    }

    /// The hand turned the view: degrees around, degrees above, metres away.
    pub fn turn(&mut self, [yaw, pitch, distance]: [f32; 3]) {
        let turned = [yaw, pitch, distance, 0.];
        self.turned = Some(turned);
        if let Some(hand) = &mut self.hand {
            hand.put(turned);
        }
        self.touch();
    }

    /// Something moves, or is about to.
    pub fn touch(&mut self) {
        self.lively = Some(Instant::now());
    }

    /// Where the image on the screen was taken from.
    pub fn camera(&self) -> Option<PreviewCamera> {
        self.camera
    }

    /// Inside `render` of the view that shows it: the newest image. While it moves the view
    /// is drawn again at the next frame; `plays`: it moves by itself.
    pub fn draw(&mut self, plays: bool, window: &mut Window, _: &mut App) -> Option<Arc<RenderImage>> {
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        if let Some(shared) = self.reader.as_ref().and_then(|reader| reader.read(self.frame))
            && let Some(pixels) = image::RgbaImage::from_raw(shared.width, shared.height, shared.data)
        {
            self.frame = shared.frame;
            let [x, y, z, a, b, c, d, fov] = shared.shot.camera;
            self.camera = Some(PreviewCamera { position: [x, y, z], rotation: [a, b, c, d], fov });
            let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
            self.stale.extend(self.image.replace(image));
            self.arrived(Duration::from_micros(now().saturating_sub(shared.shot.drawn_at)));
        }
        if self.reader.is_some() && (plays || self.lively.is_some_and(|since| since.elapsed() < LIVELY_FOR)) {
            window.request_animation_frame();
        }
        self.image.clone()
    }

    fn arrived(&mut self, age: Duration) {
        let now = Instant::now();
        self.shown.push_back((now, age));
        while self.shown.front().is_some_and(|(at, _)| now - *at > MEASURED) {
            self.shown.pop_front();
        }
    }

    /// Of the last second.
    pub fn pace(&self) -> Pace {
        let recent: Vec<_> = self.shown.iter().filter(|(at, _)| at.elapsed() < MEASURED).collect();
        if recent.len() < 2 {
            return Pace::default();
        }
        let gaps = recent.windows(2).map(|pair| (pair[1].0 - pair[0].0).as_secs_f32());
        let age: f32 = recent.iter().map(|(_, age)| age.as_secs_f32()).sum();
        let time = (recent[recent.len() - 1].0 - recent[0].0).as_secs_f32();
        Pace {
            images_per_second: (recent.len() - 1) as f32 / time.max(1e-3),
            age_ms: age / recent.len() as f32 * 1000.,
            worst_gap_ms: gaps.fold(0., f32::max) * 1000.,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::shared_image::SharedImageWriter;

    /// A panel that was made larger: the game makes another block, and the view stays where the
    /// hand had brought it.
    #[test]
    fn a_new_block_learns_where_the_view_is() {
        let name = |index| format!("Local\\OxideTestPicture-{}-{index}", std::process::id());
        let (first, second) = (name(1), name(2));
        let _images = [SharedImageWriter::new(&first, 2, 2).unwrap(), SharedImageWriter::new(&second, 2, 2).unwrap()];
        let mut games = [SharedHand::new(&first).unwrap(), SharedHand::new(&second).unwrap()];
        let mut picture = LivePicture::default();
        picture.follow(&first);
        picture.turn([40., 10., 3.]);
        assert_eq!(games[0].take(), Some([40., 10., 3., 0.]));
        picture.follow("");
        picture.follow(&second);
        assert_eq!(games[1].take(), Some([40., 10., 3., 0.]));
    }

    #[test]
    fn the_pace_is_of_what_was_shown() {
        let mut picture = LivePicture::default();
        assert_eq!(picture.pace(), Pace::default());
        let start = Instant::now() - Duration::from_millis(100);
        for index in 0..11u32 {
            picture.shown.push_back((start + Duration::from_millis(10) * index, Duration::from_millis(20)));
        }
        let pace = picture.pace();
        assert!((pace.images_per_second - 100.).abs() < 1., "{pace:?}");
        assert!((pace.age_ms - 20.).abs() < 0.1 && (pace.worst_gap_ms - 10.).abs() < 0.5, "{pace:?}");
    }
}
