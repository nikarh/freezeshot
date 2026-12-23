//! Rectangles on the screen, and where their pixels are in a captured frame

use wayland_client::protocol::wl_output::Transform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub type Point = (i32, i32);
pub type Size = (i32, i32);

/// A press and a release this close to each other are a click, whatever the hand did in between
const CLICK: i32 = 4;

impl Rect {
    pub const fn whole(size: Size) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        }
    }

    /// Between two corners, both included
    pub fn between(anchor: Point, corner: Point) -> Self {
        Self {
            x: anchor.0.min(corner.0),
            y: anchor.1.min(corner.1),
            width: (corner.0 - anchor.0).abs() + 1,
            height: (corner.1 - anchor.1).abs() + 1,
        }
    }

    pub const fn is_click(self) -> bool {
        self.width <= CLICK && self.height <= CLICK
    }

    /// The parts of the screen around this one: above, below, left and right
    pub const fn around(self, size: Size) -> [Self; 4] {
        let (right, bottom) = (self.x + self.width, self.y + self.height);
        [
            Self {
                x: 0,
                y: 0,
                width: size.0,
                height: self.y,
            },
            Self {
                x: 0,
                y: bottom,
                width: size.0,
                height: size.1 - bottom,
            },
            Self {
                x: 0,
                y: self.y,
                width: self.x,
                height: self.height,
            },
            Self {
                x: right,
                y: self.y,
                width: size.0 - right,
                height: self.height,
            },
        ]
    }

    /// Its outline, outside of it, so it hides nothing of what the screenshot will have
    pub fn outline(self, width: i32, size: Size) -> [Self; 4] {
        let outer = Self::from_edges(
            (self.x - width).max(0),
            (self.y - width).max(0),
            (self.x + self.width + width).min(size.0),
            (self.y + self.height + width).min(size.1),
        );
        let (right, bottom) = (self.x + self.width, self.y + self.height);
        let (outer_right, outer_bottom) = (outer.x + outer.width, outer.y + outer.height);
        [
            Self::from_edges(outer.x, outer.y, outer_right, self.y),
            Self::from_edges(outer.x, bottom, outer_right, outer_bottom),
            Self::from_edges(outer.x, self.y, self.x, bottom),
            Self::from_edges(right, self.y, outer_right, bottom),
        ]
    }

    const fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// A region while it is drawn: it is between where the button went down and the corner that follows the pointer
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    anchor: Point,
    corner: Position,
    pointer: Position,
    /// What it was when it began to be moved as a whole
    grabbed: Option<Grabbed>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Grabbed {
    anchor: Point,
    corner: Point,
    pointer: Position,
}

pub type Position = (f64, f64);

#[allow(clippy::cast_possible_truncation)]
pub const fn point(position: Position) -> Point {
    (position.0.floor() as i32, position.1.floor() as i32)
}

impl Drag {
    pub const fn new(pointer: Position) -> Self {
        Self {
            anchor: point(pointer),
            corner: pointer,
            pointer,
            grabbed: None,
        }
    }

    /// The corner across from the anchor. That of a square is on the screen too
    fn corner(&self, square: bool, size: Size) -> Point {
        let corner = point(self.corner);
        if !square {
            return corner;
        }
        let (dx, dy) = (corner.0 - self.anchor.0, corner.1 - self.anchor.1);
        // The longer side, or as much of it as there is room for
        let room = |from: i32, delta: i32, size: i32| {
            if delta < 0 { from } else { size - 1 - from }
        };
        let side = dx
            .abs()
            .max(dy.abs())
            .min(room(self.anchor.0, dx, size.0))
            .min(room(self.anchor.1, dy, size.1));
        let along = |from: i32, delta: i32| if delta < 0 { from - side } else { from + side };
        (along(self.anchor.0, dx), along(self.anchor.1, dy))
    }

    pub fn rect(&self, square: bool, size: Size) -> Rect {
        Rect::between(self.anchor, self.corner(square, size))
    }

    /// The pointer went somewhere on the screen, and the corner with it, or the whole region
    pub fn follow(&mut self, pointer: Position, moving: bool, square: bool, size: Size) {
        if moving {
            let corner = self.corner(square, size);
            let grabbed = *self.grabbed.get_or_insert(Grabbed {
                anchor: self.anchor,
                corner,
                pointer: self.pointer,
            });
            let rect = Rect::between(grabbed.anchor, grabbed.corner);
            // It stops at the edges as it is, and comes along again once the pointer is back where it stopped
            let from = point(grabbed.pointer);
            let to = point(pointer);
            let x = (to.0 - from.0).clamp(-rect.x, size.0 - rect.x - rect.width);
            let y = (to.1 - from.1).clamp(-rect.y, size.1 - rect.y - rect.height);
            self.anchor = (grabbed.anchor.0 + x, grabbed.anchor.1 + y);
            self.corner = (f64::from(grabbed.corner.0 + x), f64::from(grabbed.corner.1 + y));
        } else {
            self.grabbed = None;
            self.corner = (
                approach(self.corner.0, self.pointer.0, pointer.0, size.0),
                approach(self.corner.1, self.pointer.1, pointer.1, size.1),
            );
        }
        self.pointer = pointer;
    }

    /// What is moved is another region from now on
    pub const fn let_go(&mut self) {
        self.grabbed = None;
    }
}

/// Where a corner goes with the pointer. After a move that ended at an edge they are apart: the corner doesn't jump then,
/// and is at each edge of the screen when the pointer is
fn approach(corner: f64, from: f64, to: f64, size: i32) -> f64 {
    let edge = if to < from { 0.0 } else { f64::from(size - 1) };
    if (corner - from).abs() < 1.0 || (edge - from).abs() < 1.0 {
        // Together, but for the part of a pixel that a move leaves
        return if (corner - from).abs() < 1.0 { to } else { corner };
    }
    corner + (to - from) * (edge - corner) / (edge - from)
}

/// How a screen's logical coordinates become pixels
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    /// In 120ths, as the fractional scale protocol has it
    scale: i32,
    logical: Size,
    /// The screen as it is seen, so turned if the output is
    pixels: Size,
}

impl Scale {
    /// The logical size is rounded, a scale is a whole number of 120ths: only one fits
    pub fn new(logical: Size, pixels: Size) -> Self {
        let logical = (logical.0.max(1), logical.1.max(1));
        Self {
            scale: ((240 * pixels.0 + logical.0) / (2 * logical.0)).max(1),
            logical,
            pixels,
        }
    }

    pub fn factor(self) -> f64 {
        f64::from(self.scale) / 120.0
    }

    /// Rounded as the compositor rounds, so the pixels are the ones inside the outline
    pub const fn apply(self, value: i32) -> i32 {
        (2 * value * self.scale + 120) / 240
    }

    /// The part of the frame that fills the logical size without resampling
    pub fn shown(self) -> Size {
        (
            self.apply(self.logical.0).min(self.pixels.0),
            self.apply(self.logical.1).min(self.pixels.1),
        )
    }

    /// A region that reaches the screen's edge has its last pixel too, which rounding may leave out
    pub fn pixels(self, rect: Rect) -> Rect {
        let edge = |value: i32, logical: i32, pixels: i32| {
            if value >= logical {
                pixels
            } else {
                self.apply(value).min(pixels)
            }
        };
        Rect::from_edges(
            edge(rect.x, self.logical.0, self.pixels.0),
            edge(rect.y, self.logical.1, self.pixels.1),
            edge(rect.x + rect.width, self.logical.0, self.pixels.0),
            edge(rect.y + rect.height, self.logical.1, self.pixels.1),
        )
    }
}

/// The size of a frame as it is seen
pub const fn upright(frame: Size, transform: Transform) -> Size {
    match transform {
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => (frame.1, frame.0),
        _ => frame,
    }
}

/// Where a pixel of the screen as it is seen is in the frame
pub const fn in_frame(point: Point, frame: Size, transform: Transform) -> Point {
    let (x, y) = point;
    let (right, bottom) = (frame.0 - 1, frame.1 - 1);
    match transform {
        Transform::_90 => (y, bottom - x),
        Transform::_180 => (right - x, bottom - y),
        Transform::_270 => (right - y, x),
        Transform::Flipped => (right - x, y),
        Transform::Flipped90 => (y, x),
        Transform::Flipped180 => (x, bottom - y),
        Transform::Flipped270 => (right - y, bottom - x),
        _ => (x, y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    fn drag(from: Point, to: Point, square: bool) -> Drag {
        let position = |point: Point| (f64::from(point.0), f64::from(point.1));
        let mut drag = Drag::new(position(from));
        drag.follow(position(to), false, square, (100, 100));
        drag
    }

    fn drawn(from: Point, to: Point, square: bool) -> Rect {
        drag(from, to, square).rect(square, (100, 100))
    }

    #[test]
    fn corners_in_any_order_are_included() {
        assert_eq!(drawn((10, 20), (30, 50), false), rect(10, 20, 21, 31));
        assert_eq!(drawn((30, 50), (10, 20), false), rect(10, 20, 21, 31));
        assert_eq!(drawn((0, 0), (99, 99), false), Rect::whole((100, 100)));
    }

    #[test]
    fn a_square_stays_on_the_screen() {
        assert_eq!(drawn((90, 10), (95, 60), true), rect(90, 10, 10, 10));
        assert_eq!(drawn((50, 50), (40, 48), true), rect(40, 40, 11, 11));
    }

    #[test]
    fn a_shaky_click_is_a_click() {
        assert!(drawn((10, 10), (13, 8), false).is_click());
        assert!(!drawn((10, 10), (10, 40), false).is_click());
    }

    #[test]
    fn a_region_that_is_moved_keeps_its_size_at_the_edges() {
        let size = (100, 100);
        for square in [false, true] {
            // From each corner to each other one, so the anchor and the pointer's corner both get to every edge
            for (from, to) in [
                ((40, 40), (60, 50)),
                ((60, 50), (40, 40)),
                ((40, 50), (60, 40)),
                ((60, 40), (40, 50)),
            ] {
                let mut drag = drag(from, to, square);
                let start = drag.rect(square, size);
                for pointer in [(0.0, 0.0), (99.0, 0.0), (99.0, 99.0), (0.0, 99.0)] {
                    drag.follow(pointer, true, square, size);
                    let now = drag.rect(square, size);
                    assert_eq!((now.width, now.height), (start.width, start.height));
                    assert!(now.x >= 0 && now.y >= 0 && now.x + now.width <= 100 && now.y + now.height <= 100);
                }
                // Back where it began
                drag.follow((f64::from(to.0), f64::from(to.1)), true, square, size);
                assert_eq!(drag.rect(square, size), start);
            }
        }
    }

    #[test]
    fn it_is_in_the_corner_and_goes_on_from_there() {
        let size = (100, 100);
        // Down to the right: the pointer's corner is at the upper left, so it is the anchor that gets to the edge
        let mut drag = drag((60, 60), (30, 40), false);
        drag.follow((95.0, 95.0), true, false, size);
        assert_eq!(drag.rect(false, size), rect(69, 79, 31, 21));
        // Nothing jumps when it is let go, and the corner still gets to each edge
        drag.follow((95.0, 95.0), false, false, size);
        assert_eq!(drag.rect(false, size), rect(69, 79, 31, 21));
        drag.follow((94.0, 95.0), false, false, size);
        assert_eq!(drag.rect(false, size).x, 68);
        drag.follow((0.0, 0.0), false, false, size);
        assert_eq!(drag.rect(false, size), Rect::whole(size));
        drag.follow((50.0, 50.0), false, false, size);
        assert_eq!(drag.rect(false, size), rect(50, 50, 50, 50));
    }

    #[test]
    fn the_film_covers_all_but_the_selection() {
        let area = |rects: [Rect; 4]| rects.iter().map(|r| r.width * r.height).sum::<i32>();
        let (size, selection) = ((100, 80), rect(10, 20, 30, 40));
        assert_eq!(area(selection.around(size)), 100 * 80 - 30 * 40);
        assert_eq!(area(selection.outline(2, size)), 34 * 44 - 30 * 40);
        // Against the edge there is no outline
        assert_eq!(area(Rect::whole(size).outline(2, size)), 0);
    }

    #[test]
    fn the_whole_screen_has_every_pixel() {
        // sway's logical sizes at 1, 1.2, 1.4 and 2
        for (logical, pixels) in [
            ((2560, 1440), (2560, 1440)),
            ((3199, 1799), (3840, 2160)),
            ((3200, 1800), (3840, 2160)),
            ((1828, 1142), (2560, 1600)),
            ((1920, 1080), (3840, 2160)),
        ] {
            let scale = Scale::new(logical, pixels);
            assert_eq!(scale.pixels(Rect::whole(logical)), Rect::whole(pixels));
        }
        assert_eq!(Scale::new((3199, 1799), (3840, 2160)).scale, 144);
        assert_eq!(Scale::new((1828, 1142), (2560, 1600)).scale, 168);
    }

    #[test]
    fn a_region_is_scaled() {
        let scale = Scale::new((3199, 1799), (3840, 2160));
        assert_eq!(scale.pixels(rect(100, 100, 501, 401)), rect(120, 120, 601, 481));
    }

    #[test]
    fn a_turned_screen_begins_in_the_right_corner() {
        // As grim has it, compared in sway
        assert_eq!(in_frame((0, 0), (5, 3), Transform::_90), (0, 2));
        assert_eq!(in_frame((0, 0), (5, 3), Transform::_270), (4, 0));
        assert_eq!(in_frame((0, 0), (5, 3), Transform::Flipped270), (4, 2));
    }

    #[test]
    fn turned_frames_keep_every_pixel() {
        let frame = (5, 3);
        for transform in [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ] {
            let size = upright(frame, transform);
            let mut seen: Vec<_> = (0..size.1)
                .flat_map(|y| (0..size.0).map(move |x| in_frame((x, y), frame, transform)))
                .collect();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), 15, "{transform:?}");
            assert!(seen.iter().all(|p| (0..5).contains(&p.0) && (0..3).contains(&p.1)));
        }
    }
}
