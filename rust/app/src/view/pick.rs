//! Finds what's under the pointer.

use super::{Item, camera::Ray};
use glam::{DMat4, DVec3, DVec4};
use studio_mesh::Transform;

/// The nearest surface under the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// An object's id.
    pub object: u32,
    pub triangle: u32,
    /// Along the ray, in millimetres.
    pub distance: f64,
    pub point: [f64; 3],
    /// Straight out from the surface, towards whoever is looking. Its length is 1.
    pub facing: [f64; 3],
}

pub fn as_matrix(transform: &Transform) -> DMat4 {
    let [x, y, z] = transform.rows().map(DVec4::from);
    DMat4::from_cols(x, y, z, DVec4::W).transpose()
}

pub fn pick(items: &[Item], ray: Ray) -> Option<Hit> {
    let mut nearest: Option<Hit> = None;
    let mut surface = None;
    for item in items {
        if !crosses_box(ray, item.bounds.min.into(), item.bounds.max.into()) {
            continue;
        }
        // Moving the ray to the mesh is much less work than moving the mesh to the ray. The
        // direction isn't made length 1 again, so distances stay in millimetres of the scene.
        let back = as_matrix(&item.transform).inverse();
        let from = back.transform_point3(ray.from);
        let direction = back.transform_vector3(ray.direction);
        for (triangle, corners) in item.mesh.corners().enumerate() {
            let corners = corners.map(|corner| DVec3::from(corner.map(f64::from)));
            if let Some(distance) = crosses_triangle(from, direction, corners)
                && nearest.is_none_or(|hit| distance < hit.distance)
            {
                nearest = Some(Hit {
                    object: item.id,
                    triangle: triangle as u32,
                    distance,
                    point: (ray.from + ray.direction * distance).to_array(),
                    facing: [0.0, 0.0, 1.0],
                });
                surface = Some((item, corners));
            }
        }
    }
    let (item, corners) = surface?;
    let place = as_matrix(&item.transform);
    let [a, b, c] = corners.map(|corner| place.transform_point3(corner));
    let facing = (b - a).cross(c - a).normalize_or(-ray.direction);
    let facing = if facing.dot(ray.direction) > 0.0 {
        -facing
    } else {
        facing
    };
    nearest.map(|hit| Hit {
        facing: facing.to_array(),
        ..hit
    })
}

fn crosses_box(ray: Ray, min: DVec3, max: DVec3) -> bool {
    // A flat model's box has no thickness, so leave room for rounding.
    let (near, far) = (min - 1e-3 - ray.from, max + 1e-3 - ray.from);
    let (mut enter, mut leave) = (0.0f64, f64::INFINITY);
    for axis in 0..3 {
        if ray.direction[axis] == 0.0 {
            if near[axis] > 0.0 || far[axis] < 0.0 {
                return false;
            }
            continue;
        }
        let (a, b) = (
            near[axis] / ray.direction[axis],
            far[axis] / ray.direction[axis],
        );
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    enter <= leave
}

/// How far along the ray it meets the triangle, from either side.
fn crosses_triangle(from: DVec3, direction: DVec3, [a, b, c]: [DVec3; 3]) -> Option<f64> {
    let (ab, ac) = (b - a, c - a);
    let across = direction.cross(ac);
    let facing = ab.dot(across);
    if facing == 0.0 {
        return None;
    }
    let start = from - a;
    let u = start.dot(across) / facing;
    let around = start.cross(ab);
    let v = direction.dot(around) / facing;
    let distance = ac.dot(around) / facing;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && distance > 0.0).then_some(distance)
}
