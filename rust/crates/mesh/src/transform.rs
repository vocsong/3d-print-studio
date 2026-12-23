//! Where an object sits on the plate.

use serde::{Deserialize, Serialize};

use crate::{
    Bounds, MAX_COORDINATE, Mesh, MeshError,
    report::{cross, dot},
};

/// Moves, turns, stretches or mirrors. The last row of the full 4×4 matrix is always 0 0 0 1,
/// so only the first three are kept.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "[[f64; 4]; 3]", into = "[[f64; 4]; 3]")]
pub struct Transform([[f64; 4]; 3]);

impl TryFrom<[[f64; 4]; 3]> for Transform {
    type Error = MeshError;

    fn try_from(rows: [[f64; 4]; 3]) -> Result<Self, MeshError> {
        Self::new(rows)
    }
}

impl From<Transform> for [[f64; 4]; 3] {
    fn from(transform: Transform) -> Self {
        transform.0
    }
}

const SMALLEST_SCALE: f64 = 1e-8;
const LARGEST_SCALE: f64 = 1e4;

impl Transform {
    pub const IDENTITY: Self = Self([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ]);

    /// Refuses a transform that would flatten an object or make it absurdly large.
    pub fn new(rows: [[f64; 4]; 3]) -> Result<Self, MeshError> {
        let usable = |value: &f64| (-MAX_COORDINATE..=MAX_COORDINATE).contains(value);
        if !rows.iter().flatten().all(usable) {
            return Err(MeshError::BadTransform);
        }
        let [smallest, largest] = scales(&rows);
        if smallest < SMALLEST_SCALE || largest > LARGEST_SCALE {
            return Err(MeshError::BadTransform);
        }
        // Adding zero turns -0 into 0.
        Ok(Self(rows.map(|row| row.map(|value| value + 0.0))))
    }

    pub fn rows(&self) -> &[[f64; 4]; 3] {
        &self.0
    }

    /// Applies `inner` first, then this one.
    pub fn after(&self, inner: &Self) -> Result<Self, MeshError> {
        Self::new(multiply(&self.0, &inner.0))
    }

    fn determinant(&self) -> f64 {
        let [a, b, c] = self.0.map(|[x, y, z, _]| [x, y, z]);
        dot(a, cross(b, c))
    }

    /// Whether it turns things into their mirror image.
    pub(crate) fn mirrors(&self) -> bool {
        self.determinant() < 0.0
    }

    /// How much larger it makes everything, if that's the same in every direction.
    pub fn uniform_scale(&self) -> Option<f64> {
        let [smallest, largest] = scales(&self.0);
        (largest - smallest <= largest * 1e-9).then_some(largest)
    }

    /// The point that ends up here.
    pub fn undo(&self, point: [f64; 3]) -> [f64; 3] {
        self.undo_linear(std::array::from_fn(|row| point[row] - self.0[row][3]))
    }

    /// The direction that ends up this way, with length 1.
    pub fn undo_direction(&self, direction: [f64; 3]) -> [f64; 3] {
        let back = self.undo_linear(direction);
        let length = dot(back, back).sqrt();
        back.map(|part| part / length)
    }

    fn undo_linear(&self, vector: [f64; 3]) -> [f64; 3] {
        let part = |row: usize, column: usize| self.0[row][column];
        if self.uniform_scale().is_none() {
            // Cramer's rule. A transform never flattens anything, so this doesn't divide by zero.
            let column = |column: usize| [0, 1, 2].map(|row| part(row, column));
            let [x, y, z] = [0, 1, 2].map(column);
            let volume = |a, b, c| dot(a, cross(b, c));
            let whole = volume(x, y, z);
            let shares = [
                volume(vector, y, z),
                volume(x, vector, z),
                volume(x, y, vector),
            ];
            return shares.map(|share| share / whole);
        }
        // For turns, mirrors and a uniform scale, swapping rows and columns undoes everything but
        // the scale, which is then there twice. That's more exact.
        let square: f64 = (0..3).map(|row| part(row, 0) * part(row, 0)).sum();
        std::array::from_fn(|column| {
            let sum: f64 = (0..3).map(|row| part(row, column) * vector[row]).sum();
            sum / square
        })
    }

    /// How many times larger it makes a volume.
    pub fn volume_factor(&self) -> f64 {
        self.determinant().abs()
    }

    pub fn apply(&self, point: [f64; 3]) -> [f64; 3] {
        self.0
            .map(|row| row[0] * point[0] + row[1] * point[1] + row[2] * point[2] + row[3])
    }
}

pub(crate) fn multiply(a: &[[f64; 4]; 3], b: &[[f64; 4]; 3]) -> [[f64; 4]; 3] {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let sum: f64 = (0..3).map(|i| a[row][i] * b[i][column]).sum();
            if column == 3 { sum + a[row][3] } else { sum }
        })
    })
}

/// The smallest and largest amount the transform stretches anything, found by turning the three
/// columns until they're at right angles (one-sided Jacobi).
fn scales(rows: &[[f64; 4]; 3]) -> [f64; 2] {
    let mut columns: [[f64; 3]; 3] =
        std::array::from_fn(|column| std::array::from_fn(|row| rows[row][column]));
    let dot = |a: &[f64; 3], b: &[f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    for _ in 0..60 {
        let mut settled = true;
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            let (a, b) = (columns[p], columns[q]);
            let (aa, bb, ab) = (dot(&a, &a), dot(&b, &b), dot(&a, &b));
            if ab.abs() <= 1e-15 * (aa * bb).sqrt() {
                continue;
            }
            settled = false;
            let zeta = (bb - aa) / (2.0 * ab);
            let tangent = zeta.signum() / (zeta.abs() + zeta.hypot(1.0));
            let cosine = 1.0 / tangent.hypot(1.0);
            let sine = cosine * tangent;
            for i in 0..3 {
                columns[p][i] = cosine * a[i] - sine * b[i];
                columns[q][i] = sine * a[i] + cosine * b[i];
            }
        }
        if settled {
            break;
        }
    }
    let lengths = columns.map(|column| dot(&column, &column).sqrt());
    [
        lengths.iter().copied().fold(f64::INFINITY, f64::min),
        lengths.iter().copied().fold(0.0, f64::max),
    ]
}

impl Mesh {
    /// The size of the mesh once placed. Fails if that puts any of it out of range.
    pub fn placed_bounds(&self, transform: &Transform) -> Result<Bounds, MeshError> {
        let mut bounds = Bounds {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        };
        for vertex in self.vertices() {
            for (axis, value) in transform
                .apply(vertex.map(f64::from))
                .into_iter()
                .enumerate()
            {
                if value.abs() > MAX_COORDINATE {
                    return Err(MeshError::BadCoordinate);
                }
                bounds.min[axis] = bounds.min[axis].min(value);
                bounds.max[axis] = bounds.max[axis].max(value);
            }
        }
        if bounds.size().into_iter().all(|size| size <= 1e-8) {
            return Err(MeshError::Flat);
        }
        Ok(bounds)
    }

    /// The size of only these triangles once placed. There must be at least one.
    pub fn placed_bounds_of(&self, triangles: &[u32], transform: &Transform) -> Bounds {
        let corners = triangles
            .iter()
            .flat_map(|triangle| self.triangles()[*triangle as usize])
            .map(|corner| transform.apply(self.at(corner)));
        let point = |place| Bounds {
            min: place,
            max: place,
        };
        let bounds = corners.map(point).reduce(|a, b| a.with(&b));
        bounds.expect("a piece has triangles")
    }
}
