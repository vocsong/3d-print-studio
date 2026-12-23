//! Where the 3D view looks from. Everything is in millimetres, with Z up.

use glam::{DMat4, DVec2, DVec3, DVec4};
use studio_mesh::Bounds;

/// Up and down, in radians.
const FIELD_OF_VIEW: f64 = 37.0 * std::f64::consts::PI / 180.0;
const NEAREST: f64 = 0.5;
const FURTHEST: f64 = 2_000_000.0;
/// Looking straight down leaves no way to tell which way is up on the screen.
const STEEPEST: f64 = 1.55;
/// The bed of the printers Studio supports. It's drawn as a reference, not as a limit.
pub const BED: f64 = 256.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// What it turns around.
    target: DVec3,
    distance: f64,
    /// Around Z, then up from the bed, in radians.
    turn: f64,
    tilt: f64,
}

/// A line into the scene, starting where the picture starts.
#[derive(Debug, Clone, Copy)]
pub struct Ray {
    pub from: DVec3,
    pub direction: DVec3,
}

impl Camera {
    /// The whole bed.
    pub fn bed() -> Self {
        Self {
            target: DVec3::new(BED / 2.0, BED / 2.0, 8.0),
            distance: 490.0,
            turn: (-0.68f64).atan2(0.52),
            tilt: 0.6,
        }
    }

    /// Everything within these bounds, from the usual direction. `aspect` is the view's width
    /// divided by its height.
    pub fn around(bounds: &Bounds, aspect: f64) -> Self {
        let size = DVec3::from(bounds.size()).length();
        let up = FIELD_OF_VIEW / 2.0;
        let across = (up.tan() * aspect).atan();
        // From here a ball around the box just fits, with a little room to spare.
        let away = 0.52 / up.min(across).sin();
        Self {
            target: (DVec3::from(bounds.min) + DVec3::from(bounds.max)) / 2.0,
            distance: (size.max(12.0) * away).min(FURTHEST),
            ..Self::bed()
        }
    }

    /// From the same direction, but close to this place.
    pub fn close_to(self, place: &Bounds) -> Self {
        let there = Self::around(place, 1.0);
        Self {
            target: there.target,
            distance: there.distance,
            ..self
        }
    }

    pub fn looking_down(self) -> Self {
        Self {
            turn: -std::f64::consts::FRAC_PI_2,
            tilt: STEEPEST,
            ..self
        }
    }

    pub fn eye(&self) -> DVec3 {
        let (up, out) = self.tilt.sin_cos();
        let (y, x) = self.turn.sin_cos();
        self.target + self.distance * DVec3::new(out * x, out * y, up)
    }

    /// `moved` is in parts of the view's height.
    pub fn orbit(&mut self, moved: DVec2) {
        self.turn -= moved.x * std::f64::consts::PI;
        self.tilt = (self.tilt + moved.y * std::f64::consts::PI).clamp(-STEEPEST, STEEPEST);
    }

    /// Which way right, up and forward are on the screen.
    fn axes(&self) -> [DVec3; 3] {
        let forward = (self.target - self.eye()).normalize();
        let right = forward.cross(DVec3::Z).normalize();
        [right, right.cross(forward), forward]
    }

    /// Slides the scene along with the pointer.
    pub fn pan(&mut self, moved: DVec2) {
        let height = 2.0 * self.distance * (FIELD_OF_VIEW / 2.0).tan();
        let [right, up, _] = self.axes();
        let target = self.target + height * (up * moved.y - right * moved.x);
        self.target = target.clamp(DVec3::splat(-FURTHEST), DVec3::splat(FURTHEST));
    }

    /// How wide a pixel is at this distance, in a view this many pixels high.
    pub fn pixel(&self, distance: f64, height: f64) -> f64 {
        2.0 * distance * (FIELD_OF_VIEW / 2.0).tan() / height
    }

    /// Above 1 comes closer.
    pub fn zoom(&mut self, factor: f64) {
        self.distance = (self.distance / factor).clamp(NEAREST, FURTHEST);
    }

    /// Turns a place in the scene into a place on the screen. Depth runs from 1 at the front to 0
    /// far away, which keeps it precise both up close and at a distance.
    pub fn matrix(&self, aspect: f64) -> DMat4 {
        let near = self.distance * 0.01;
        let zoom = 1.0 / (FIELD_OF_VIEW / 2.0).tan();
        let (eye, [right, up, forward]) = (self.eye(), self.axes());
        let row = |axis: DVec3| axis.extend(-axis.dot(eye));
        DMat4::from_cols(
            row(right) * zoom / aspect,
            row(up) * zoom,
            // Divided by the last row, this gives the depth.
            DVec4::W * near,
            row(forward),
        )
        .transpose()
    }

    /// The line under a point on the screen. `at` runs from 0 to 1, from the top left.
    pub fn ray(&self, at: DVec2, aspect: f64) -> Ray {
        let back = self.matrix(aspect).inverse();
        let place = |depth: f64| {
            let point = back * DVec4::new(2.0 * at.x - 1.0, 1.0 - 2.0 * at.y, depth, 1.0);
            point.truncate() / point.w
        };
        // Starts at the front of what's drawn. Anything closer to the eye can't be seen.
        let from = place(1.0);
        Ray {
            from,
            direction: (place(0.5) - from).normalize(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_screen(camera: &Camera, point: DVec3) -> DVec3 {
        camera.matrix(1.5).project_point3(point)
    }

    #[test]
    fn the_target_is_in_the_middle_and_rays_go_through_what_they_show() {
        let bounds = Bounds {
            min: [10.0, 20.0, 0.0],
            max: [30.0, 60.0, 50.0],
        };
        for camera in [
            Camera::bed(),
            Camera::around(&bounds, 1.5),
            Camera::around(&bounds, 1.5).looking_down(),
        ] {
            let middle = on_screen(&camera, camera.target);
            assert!(middle.truncate().length() < 1e-9 && (0.0..1.0).contains(&middle.z));
            for point in [DVec3::new(12.0, 25.0, 3.0), DVec3::new(29.0, 58.0, 49.0)] {
                let seen = on_screen(&camera, point);
                let at = DVec2::new(seen.x + 1.0, 1.0 - seen.y) / 2.0;
                let ray = camera.ray(at, 1.5);
                let along = (point - ray.from).dot(ray.direction);
                assert!((ray.from + ray.direction * along - point).length() < 1e-6);
            }
        }
    }

    #[test]
    fn everything_fits_however_wide_the_view_is() {
        let bounds = Bounds {
            min: [0.0; 3],
            max: [200.0, 20.0, 20.0],
        };
        for (aspect, looking_down, corner) in [0.2, 0.65, 1.0, 1.5, 4.0]
            .into_iter()
            .flat_map(|aspect| (0..16).map(move |n| (aspect, n >= 8, n % 8)))
        {
            let mut camera = Camera::around(&bounds, aspect);
            if looking_down {
                camera = camera.looking_down();
            }
            let point = DVec3::from_array(std::array::from_fn(|axis| {
                if corner >> axis & 1 == 0 {
                    bounds.min[axis]
                } else {
                    bounds.max[axis]
                }
            }));
            let seen = camera.matrix(aspect).project_point3(point);
            assert!(
                seen.truncate().abs().max_element() < 1.0,
                "{aspect}: {seen}"
            );
        }
    }

    #[test]
    fn moving_follows_the_pointer_and_stays_within_limits() {
        let mut camera = Camera::bed();
        let marked = camera.target;
        camera.pan(DVec2::new(0.25, -0.1));
        // The screen is 2 high and counts upward. The pointer counts downward.
        let moved = on_screen(&camera, marked);
        assert!((moved.x * 1.5 - 0.5).abs() < 1e-9 && (moved.y - 0.2).abs() < 1e-9);

        camera.orbit(DVec2::new(3.0, 100.0));
        assert_eq!(camera.tilt, STEEPEST);
        camera.orbit(DVec2::new(0.0, -100.0));
        assert_eq!(camera.tilt, -STEEPEST);
        for _ in 0..200 {
            camera.zoom(2.0);
        }
        assert_eq!(camera.distance, NEAREST);
        for _ in 0..200 {
            camera.zoom(0.5);
            camera.pan(DVec2::ONE);
        }
        assert_eq!(camera.distance, FURTHEST);
        assert!(camera.matrix(1.0).is_finite());
    }
}
