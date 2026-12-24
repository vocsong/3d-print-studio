//! Lines and words drawn over the view, to show where something is or would happen.

use super::camera::Camera;
use crate::theme;
use eframe::egui::{Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, vec2};
use glam::{DVec3, DVec4};
use std::f64::consts::TAU;
use studio_mesh::Bounds;

/// Points are in millimetres, on the plate.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    points: Vec<DVec3>,
    /// Goes back to the first point.
    closed: bool,
    filled: bool,
    /// Written above the first point.
    text: Option<String>,
}

impl Mark {
    fn open(points: Vec<DVec3>) -> Self {
        Self {
            points,
            closed: false,
            filled: false,
            text: None,
        }
    }

    pub fn line(from: [f64; 3], to: [f64; 3]) -> Self {
        Self::open(vec![from.into(), to.into()])
    }

    /// A small ring that's as large from everywhere.
    pub fn ring(at: [f64; 3]) -> Self {
        Self::open(vec![at.into()])
    }

    /// The same, but filled.
    pub fn dot(at: [f64; 3]) -> Self {
        Self {
            filled: true,
            ..Self::ring(at)
        }
    }

    /// Words above a place.
    pub fn words(at: [f64; 3], text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::ring(at)
        }
    }

    pub fn circle(middle: [f64; 3], facing: [f64; 3], diameter: f64) -> Self {
        let facing = DVec3::from(facing).normalize_or(DVec3::Z);
        let (across, up) = facing.any_orthonormal_pair();
        let around = (0..48).map(|step| {
            let (sin, cos) = (TAU * f64::from(step) / 48.0).sin_cos();
            DVec3::from(middle) + (across * cos + up * sin) * (diameter / 2.0)
        });
        Self {
            closed: true,
            filled: true,
            ..Self::open(around.collect())
        }
    }

    /// Only the edge of a circle, so what's under it can be seen.
    pub fn outline(middle: [f64; 3], facing: [f64; 3], diameter: f64) -> Self {
        Self {
            filled: false,
            ..Self::circle(middle, facing, diameter)
        }
    }

    /// A level rectangle.
    pub fn rectangle([x, y, z]: [f64; 3], [width, depth]: [f64; 2]) -> Self {
        let corners = [(0.0, 0.0), (width, 0.0), (width, depth), (0.0, depth)];
        Self {
            closed: true,
            filled: true,
            ..Self::open(corners.map(|(i, j)| DVec3::new(x + i, y + j, z)).into())
        }
    }

    /// The sides of a triangle.
    pub fn triangle(corners: [[f64; 3]; 3]) -> Self {
        Self {
            closed: true,
            ..Self::open(corners.map(DVec3::from).into())
        }
    }

    /// The edges of a box.
    pub fn block(bounds: &Bounds) -> Vec<Self> {
        let ([x, y, z], [_, _, top]) = (bounds.min, bounds.max);
        let [width, depth, _] = bounds.size();
        let mut marks = vec![
            Self::rectangle([x, y, z], [width, depth]),
            Self::rectangle([x, y, top], [width, depth]),
        ];
        for (x, y) in [
            (x, y),
            (x + width, y),
            (x + width, y + depth),
            (x, y + depth),
        ] {
            marks.push(Self::line([x, y, z], [x, y, top]));
        }
        marks
    }

    /// Where a flat cut goes through a box, with a little to spare all around.
    pub fn slice(bounds: &Bounds, point: [f64; 3], facing: [f64; 3]) -> Option<Self> {
        let (min, max) = (DVec3::from(bounds.min), DVec3::from(bounds.max));
        let spare = (max - min).max_element() * 0.06;
        let (min, max) = (min - spare, max + spare);
        let facing = DVec3::from(facing).try_normalize()?;
        let above = |corner: DVec3| (corner - DVec3::from(point)).dot(facing);
        let corner = |number: usize| {
            let side = |axis: usize| [min, max][number >> axis & 1][axis];
            DVec3::new(side(0), side(1), side(2))
        };
        let mut points: Vec<DVec3> = Vec::new();
        for (from, axis) in (0..8).flat_map(|from| (0..3).map(move |axis| (from, axis))) {
            if from >> axis & 1 == 1 {
                continue;
            }
            let (a, b) = (corner(from), corner(from | 1 << axis));
            let (from, to) = (above(a), above(b));
            // A corner that's right on the cut belongs to only one side, so it isn't found twice.
            if (from < 0.0) != (to < 0.0) {
                points.push(a + (b - a) * (from / (from - to)));
            }
        }
        let middle = points.iter().sum::<DVec3>() / points.len().max(1) as f64;
        let (across, up) = facing.any_orthonormal_pair();
        let angle = |point: &DVec3| {
            let away = *point - middle;
            away.dot(up).atan2(away.dot(across))
        };
        points.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
        (points.len() >= 3).then(|| Self {
            closed: true,
            filled: true,
            ..Self::open(points)
        })
    }
}

/// Turns places in the scene into places on the screen.
pub struct Screen {
    matrix: glam::DMat4,
    rect: Rect,
}

impl Screen {
    pub fn new(camera: &Camera, rect: Rect) -> Self {
        Self {
            matrix: camera.matrix(f64::from(rect.width() / rect.height())),
            rect,
        }
    }

    fn place(&self, point: DVec4) -> Pos2 {
        let (x, y) = (point.x / point.w, point.y / point.w);
        let across = self.rect.width() * (x as f32 + 1.0) / 2.0;
        let down = self.rect.height() * (1.0 - y as f32) / 2.0;
        self.rect.min + eframe::egui::vec2(across, down)
    }

    /// The part of a line that's in front of the camera.
    fn line(&self, from: DVec3, to: DVec3) -> Option<[Pos2; 2]> {
        let mut ends = [from, to].map(|point| self.matrix * point.extend(1.0));
        // Things are drawn once they're this far from the eye.
        let front = |point: &DVec4| point.w - point.z;
        let [from, to] = [front(&ends[0]), front(&ends[1])];
        if from <= 0.0 && to <= 0.0 {
            return None;
        }
        if from.min(to) < 0.0 {
            let crossing = ends[0].lerp(ends[1], from / (from - to));
            ends[usize::from(to < 0.0)] = crossing;
        }
        Some(ends.map(|end| self.place(end)))
    }
}

pub fn draw(painter: &Painter, screen: &Screen, marks: &[Mark]) {
    let fill = theme::ACCENT.gamma_multiply(0.16);
    // Dark below light, so they stand out on every colour.
    let below = Stroke::new(3.5, Color32::from_black_alpha(130));
    let above = Stroke::new(1.5, theme::ACCENT);
    let mut lines = Vec::new();
    let mut spots = Vec::new();
    for mark in marks {
        if let [point] = mark.points[..] {
            let place = screen.line(point, point);
            spots.extend(place.map(|[place, _]| (place, mark)));
            continue;
        }
        let next = mark.points.iter().skip(1);
        let back = mark.points.first().filter(|_| mark.closed);
        let steps = mark.points.iter().zip(next.chain(back));
        let whole: Vec<_> = steps
            .filter_map(|(from, to)| screen.line(*from, *to))
            .collect();
        if mark.filled && whole.len() == mark.points.len() {
            let corners = whole.iter().map(|[from, _]| *from).collect();
            painter.add(Shape::convex_polygon(corners, fill, Stroke::NONE));
        }
        lines.extend(whole);
    }
    for stroke in [below, above] {
        for line in &lines {
            painter.line_segment(*line, stroke);
        }
    }
    let (words, rings): (Vec<_>, Vec<_>) = spots.into_iter().partition(|(_, m)| m.text.is_some());
    for (place, mark) in rings {
        painter.circle_stroke(place, SPOT, below);
        if mark.filled {
            painter.circle_filled(place, SPOT, theme::ACCENT);
        } else {
            painter.circle_stroke(place, SPOT, above);
        }
    }
    for (place, mark) in words {
        let text = mark.text.clone().unwrap_or_default();
        let text = painter.layout_no_wrap(text, FontId::proportional(13.0), theme::TEXT);
        let middle = place - vec2(0.0, SPOT + 5.0 + text.size().y / 2.0);
        let room = Rect::from_center_size(middle, text.size()).expand2(vec2(5.0, 2.0));
        painter.rect_filled(room, 4.0, Color32::from_black_alpha(190));
        painter.galley(room.min + vec2(5.0, 2.0), text, theme::TEXT);
    }
}

/// How large dots and rings are.
const SPOT: f32 = 4.5;

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    const BOX: Bounds = Bounds {
        min: [0.0, 0.0, 0.0],
        max: [10.0, 20.0, 30.0],
    };

    fn near(points: &[DVec3], expected: &[[f64; 3]]) {
        assert_eq!(points.len(), expected.len(), "{points:?}");
        for place in expected {
            let found = points.iter().any(|p| p.distance((*place).into()) < 1e-9);
            assert!(found, "{place:?} isn't in {points:?}");
        }
    }

    #[test]
    fn a_cut_is_shown_where_it_goes_through() {
        // The spare room is 6% of the longest side.
        let level = Mark::slice(&BOX, [5.0, 5.0, 12.0], [0.0, 0.0, -2.0]).unwrap();
        let (low, x, y) = (-1.8, 11.8, 21.8);
        near(
            &level.points,
            &[
                [low, low, 12.0],
                [x, low, 12.0],
                [x, y, 12.0],
                [low, y, 12.0],
            ],
        );
        // Neighbours share a side, so the outline doesn't cross itself.
        for (a, b) in level.points.iter().zip(level.points.iter().cycle().skip(1)) {
            assert!(a.x == b.x || a.y == b.y, "{:?}", level.points);
        }
        // Three sides of the box meet at a corner.
        let corner = Mark::slice(&BOX, [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]).unwrap();
        assert_eq!(corner.points.len(), 3);
        let slanted = Mark::slice(&BOX, [5.0, 10.0, 15.0], [1.0, 1.0, 1.0]).unwrap();
        assert!((4..=6).contains(&slanted.points.len()));
        assert!(Mark::slice(&BOX, [0.0, 0.0, 40.0], [0.0, 0.0, 1.0]).is_none());
        assert!(Mark::slice(&BOX, [0.0; 3], [0.0; 3]).is_none());
    }

    #[test]
    fn lines_behind_the_camera_stop_where_the_picture_starts() {
        let camera = Camera::around(&BOX, 1.5);
        let rect = Rect::from_min_size(pos2(100.0, 50.0), vec2(600.0, 400.0));
        let screen = Screen::new(&camera, rect);
        let eye = camera.eye();
        let middle = DVec3::new(5.0, 10.0, 15.0);
        // What it looks at is in the middle of the picture.
        let [from, _] = screen.line(middle, middle + DVec3::X).unwrap();
        assert!(from.distance(rect.center()) < 0.01, "{from:?}");
        let behind = eye + (eye - middle) + DVec3::Z;
        assert!(screen.line(behind, behind + DVec3::X).is_none());
        for (a, b) in [(middle, behind), (behind, middle)] {
            let line = screen.line(a, b).unwrap();
            assert!(
                line.iter()
                    .all(|end| end.x.is_finite() && end.y.is_finite())
            );
        }
    }
}
