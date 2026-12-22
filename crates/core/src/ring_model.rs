use std::f64::consts::PI;

use anyhow::{Result, ensure};

pub const ORBIT_RADIUS: f64 = 70.0;
pub const BUTTON_RADIUS: f64 = 22.0;
pub const CENTER_RADIUS: f64 = 16.0;
pub const CHILD_RADIUS: f64 = 20.0;
const CHILD_ORBIT: f64 = 160.0;
const CHILD_SPACING_DEGREES: f64 = 21.0;
const LABEL_GAP: f64 = 8.0;
pub const WIDTH: f64 = 780.0;
pub const HEIGHT: f64 = 440.0;
pub const CENTER_X: f64 = WIDTH / 2.0;
pub const CENTER_Y: f64 = HEIGHT / 2.0;

pub type Point = (f64, f64);

pub fn button_center(index: usize) -> Point {
    let angle = index as f64 * PI / 4.0;
    (ORBIT_RADIUS * angle.sin(), -ORBIT_RADIUS * angle.cos())
}

pub fn button_at(x: f64, y: f64) -> Option<usize> {
    (0..8).find(|&index| {
        let (cx, cy) = button_center(index);
        (x - cx).hypot(y - cy) <= BUTTON_RADIUS
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingGeometry {
    pub scale: f64,
}

impl Default for RingGeometry {
    fn default() -> Self {
        Self { scale: 1.0 }
    }
}

impl RingGeometry {
    pub fn new(percent: u16) -> Result<Self> {
        ensure!(
            (75..=150).contains(&percent),
            "Ring scale must be an integer from 75 through 150."
        );
        Ok(Self {
            scale: f64::from(percent) / 100.0,
        })
    }

    pub fn point(&self, (x, y): Point) -> Point {
        (x * self.scale, y * self.scale)
    }

    pub fn logical(&self, (x, y): Point) -> Point {
        (x / self.scale, y / self.scale)
    }

    pub fn size(&self, value: f64) -> i32 {
        (value * self.scale).round_ties_even() as i32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalDrag {
    x: f64,
    y: f64,
    recognized: bool,
    steps: i32,
}

impl HorizontalDrag {
    pub fn new((x, y): Point) -> Self {
        Self {
            x,
            y,
            recognized: false,
            steps: 0,
        }
    }

    pub fn recognized(&self) -> bool {
        self.recognized
    }

    pub fn move_to(&mut self, (x, y): Point) -> i32 {
        if !x.is_finite() || !y.is_finite() {
            return 0;
        }
        let (dx, dy) = (x - self.x, y - self.y);
        if !self.recognized {
            if dx.abs() < 10.0 || dx.abs() < dy.abs() {
                return 0;
            }
            self.recognized = true;
        }
        let distance = dx.abs().min(1e6);
        let steps = if distance >= 10.0 {
            let detents = 1 + ((distance - 10.0) / 12.0) as i32;
            if dx < 0.0 { -detents } else { detents }
        } else {
            0
        };
        let delta = (steps - self.steps).clamp(-4, 4);
        self.steps = steps;
        delta
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

pub fn child_layout(slot: usize, count: usize, screen: Option<Bounds>) -> Vec<Point> {
    let positions = |angle: f64| -> Vec<Point> {
        (0..count)
            .map(|index| {
                let offset = index as f64 - (count as f64 - 1.0) / 2.0;
                let angle = angle + offset * CHILD_SPACING_DEGREES.to_radians();
                (
                    CENTER_X + CHILD_ORBIT * angle.sin(),
                    CENTER_Y - CHILD_ORBIT * angle.cos(),
                )
            })
            .collect()
    };
    let angle = slot as f64 * PI / 4.0;
    let layout = positions(angle);
    let Some(screen) = screen else { return layout };
    let margin = CHILD_RADIUS + 4.0;
    let overflow = |points: &[Point]| -> f64 {
        points
            .iter()
            .map(|(x, y)| {
                (screen.left + margin - x).max(0.0)
                    + (x + margin - screen.right).max(0.0)
                    + (screen.top + margin - y).max(0.0)
                    + (y + margin - screen.bottom).max(0.0)
            })
            .sum()
    };
    if overflow(&layout) == 0.0 {
        return layout;
    }
    let turned = (1..=180).flat_map(|step| {
        let turn = f64::from(step).to_radians();
        [positions(angle + turn), positions(angle - turn)]
    });
    let mut best = (overflow(&layout), layout);
    for points in turned {
        let distance = overflow(&points);
        if distance < best.0 {
            best = (distance, points);
        }
    }
    best.1
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalloutPlace {
    pub left: f64,
    pub top: f64,
    pub side: Point,
}

pub fn place_callout(
    face: Circle,
    (width, height): (f64, f64),
    screen: Option<Bounds>,
    children: &[Point],
) -> CalloutPlace {
    let Circle { x, y, radius } = face;
    let right = (x + radius + LABEL_GAP, y - height / 2.0);
    let left = (x - radius - LABEL_GAP - width, y - height / 2.0);
    let above = (x - width / 2.0, y - radius - LABEL_GAP - height);
    let below = (x - width / 2.0, y + radius + LABEL_GAP);
    let (preferred, side) = if (x - CENTER_X).abs() < 1.0 {
        if y < CENTER_Y {
            (above, (0.0, -1.0))
        } else {
            (below, (0.0, 1.0))
        }
    } else if x > CENTER_X {
        (right, (1.0, 0.0))
    } else {
        (left, (-1.0, 0.0))
    };
    let clamp = |bounds: Bounds, (px, py): Point| {
        (
            px.min(bounds.right - width).max(bounds.left),
            py.min(bounds.bottom - height).max(bounds.top),
        )
    };
    let Some(screen) = screen else {
        let popup = Bounds {
            left: 0.0,
            top: 0.0,
            right: WIDTH,
            bottom: HEIGHT,
        };
        let (left, top) = clamp(popup, preferred);
        return CalloutPlace { left, top, side };
    };
    // Room for the shadow and for GTK rounding fractional allocations.
    let screen = Bounds {
        left: screen.left + 4.0,
        top: screen.top + 4.0,
        right: screen.right - 4.0,
        bottom: screen.bottom - 4.0,
    };
    let circle = |(x, y): Point, radius| Circle { x, y, radius };
    let faces: Vec<Circle> = (0..8)
        .map(|index| {
            let (dx, dy) = button_center(index);
            circle((CENTER_X + dx, CENTER_Y + dy), BUTTON_RADIUS)
        })
        .chain(children.iter().map(|&center| circle(center, CHILD_RADIUS)))
        .chain([circle((CENTER_X, CENTER_Y), CENTER_RADIUS)])
        .collect();
    let covered = |(px, py): Point| {
        let near = |face: &&Circle| {
            let dx = face.x - face.x.min(px + width).max(px);
            let dy = face.y - face.y.min(py + height).max(py);
            dx.hypot(dy) < face.radius + 2.0
        };
        faces.iter().filter(near).count()
    };
    let lowest = |edge: fn(&Circle) -> f64| faces.iter().map(edge).fold(f64::INFINITY, f64::min);
    let highest =
        |edge: fn(&Circle) -> f64| faces.iter().map(edge).fold(f64::NEG_INFINITY, f64::max);
    let candidates = [
        preferred,
        right,
        left,
        above,
        below,
        (lowest(|c| c.x - c.radius) - LABEL_GAP - width, left.1),
        (highest(|c| c.x + c.radius) + LABEL_GAP, left.1),
        (above.0, lowest(|c| c.y - c.radius) - LABEL_GAP - height),
        (above.0, highest(|c| c.y + c.radius) + LABEL_GAP),
    ];
    let cost = |place: Point| {
        let distance = (place.0 - preferred.0).hypot(place.1 - preferred.1);
        (covered(place), distance)
    };
    let mut best = clamp(screen, preferred);
    let mut best_cost = cost(best);
    for candidate in candidates {
        let place = clamp(screen, candidate);
        let place_cost = cost(place);
        if place_cost < best_cost {
            (best, best_cost) = (place, place_cost);
        }
    }
    let (left, top) = best;
    let (dx, dy) = (left + width / 2.0 - x, top + height / 2.0 - y);
    let sign = |value: f64| if value > 0.0 { 1.0 } else { -1.0 };
    let side = if dx.abs() > dy.abs() {
        (sign(dx), 0.0)
    } else {
        (0.0, sign(dy))
    };
    CalloutPlace { left, top, side }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    type Rect = [f64; 4];

    #[derive(Deserialize)]
    struct Golden {
        centers: Vec<Point>,
        points: Vec<(f64, f64, Option<usize>)>,
        sizes: Vec<(u16, f64, i32)>,
        drags: Vec<Drag>,
        layouts: Vec<Layout>,
        callouts: Vec<Callout>,
    }

    #[derive(Deserialize)]
    struct Drag {
        start: Point,
        moves: Vec<(f64, f64, i32, bool)>,
    }

    #[derive(Deserialize)]
    struct Layout {
        slot: usize,
        count: usize,
        screen: Option<Rect>,
        points: Vec<Point>,
    }

    #[derive(Deserialize)]
    struct Callout {
        face: [f64; 3],
        size: (f64, f64),
        screen: Option<Rect>,
        children: Vec<Point>,
        place: [f64; 4],
    }

    fn bounds([left, top, right, bottom]: Rect) -> Bounds {
        Bounds {
            left,
            top,
            right,
            bottom,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn near(a: Point, b: Point) -> bool {
        close(a.0, b.0) && close(a.1, b.1)
    }

    fn polar(radius: f64, turn: f64) -> Point {
        let angle = turn * PI / 4.0;
        (radius * angle.sin(), -radius * angle.cos())
    }

    #[test]
    fn matches_the_golden_values() {
        let golden: Golden =
            serde_json::from_str(include_str!("../tests/golden/ring_model.json")).unwrap();
        for (index, center) in golden.centers.into_iter().enumerate() {
            assert!(near(button_center(index), center));
        }
        for (x, y, button) in golden.points {
            assert_eq!(button_at(x, y), button, "{x} {y}");
        }
        for (percent, value, size) in golden.sizes {
            assert_eq!(RingGeometry::new(percent).unwrap().size(value), size);
        }
        for case in golden.drags {
            let mut drag = HorizontalDrag::new(case.start);
            for (x, y, delta, recognized) in case.moves {
                assert_eq!(drag.move_to((x, y)), delta);
                assert_eq!(drag.recognized(), recognized);
            }
        }
        for case in golden.layouts {
            let points = child_layout(case.slot, case.count, case.screen.map(bounds));
            assert_eq!(points.len(), case.points.len());
            let same = points.iter().zip(&case.points).all(|(a, b)| near(*a, *b));
            assert!(same, "{points:?} {:?}", case.points);
        }
        for case in golden.callouts {
            let [x, y, radius] = case.face;
            let face = Circle { x, y, radius };
            let place = place_callout(face, case.size, case.screen.map(bounds), &case.children);
            let [left, top, side_x, side_y] = case.place;
            assert!(near((place.left, place.top), (left, top)), "{face:?}");
            assert_eq!(place.side, (side_x, side_y), "{face:?}");
        }
    }

    #[test]
    fn only_the_painted_circles_are_buttons() {
        for index in 0..8 {
            let (x, y) = button_center(index);
            assert_eq!(button_at(x, y), Some(index));
            let (x, y) = polar(ORBIT_RADIUS, index as f64 + 0.5);
            assert_eq!(button_at(x, y), None);
        }
        for (offset, button) in [
            (-1.0005, None),
            (-1.0, Some(2)),
            (1.0, Some(2)),
            (1.0005, None),
        ] {
            let x = ORBIT_RADIUS + offset * BUTTON_RADIUS;
            assert_eq!(button_at(x, 0.0), button);
        }
        for (x, y) in [
            (ORBIT_RADIUS + BUTTON_RADIUS, BUTTON_RADIUS),
            (0.0, 0.0),
            (205.0, 0.0),
            (f64::NAN, 100.0),
            (100.0, f64::INFINITY),
        ] {
            assert_eq!(button_at(x, y), None);
        }
    }

    #[test]
    fn group_children_never_touch_another_face() {
        for (slot, count) in (0..8).flat_map(|slot| (1..=6).map(move |count| (slot, count))) {
            let children = child_layout(slot, count, None);
            for (index, (x, y)) in children.iter().enumerate() {
                assert!(close((x - CENTER_X).hypot(y - CENTER_Y), CHILD_ORBIT));
                let apart = |(cx, cy): Point| (x - cx).hypot(y - cy);
                assert!((0..8).all(|root| {
                    let (dx, dy) = button_center(root);
                    apart((CENTER_X + dx, CENTER_Y + dy)) > CHILD_RADIUS + BUTTON_RADIUS
                }));
                let mut siblings = children[..index].iter();
                assert!(siblings.all(|&sibling| apart(sibling) > CHILD_RADIUS * 2.0));
            }
        }
    }

    #[test]
    fn geometry_round_trips_and_a_scale_outside_its_range_is_refused() {
        let geometry = RingGeometry::new(75).unwrap();
        assert!(near(
            geometry.logical(geometry.point((37.0, -21.0))),
            (37.0, -21.0)
        ));
        assert!(RingGeometry::new(74).is_err() && RingGeometry::new(151).is_err());
    }

    #[test]
    fn drag_has_a_threshold_reverses_and_bounds_huge_deltas() {
        let mut drag = HorizontalDrag::new((100.0, 100.0));
        assert_eq!(drag.move_to((109.0, 101.0)), 0);
        assert!(!drag.recognized());
        for (x, delta) in [
            (110.0, 1),
            (121.0, 0),
            (122.0, 1),
            (110.0, -1),
            (100.0, -1),
            (-1e308, -4),
            (1e308, 4),
            (f64::NAN, 0),
        ] {
            assert_eq!(drag.move_to((x, 101.0)), delta, "{x}");
            assert!(drag.recognized());
        }
        let mut vertical = HorizontalDrag::new((0.0, 0.0));
        assert_eq!(vertical.move_to((11.0, 100.0)), 0);
        assert!(!vertical.recognized());
    }
}
