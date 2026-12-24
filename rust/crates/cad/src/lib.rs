//! Exact CAD solids, in millimetres.
//!
//! Every [`Solid`] has passed the same checks: OCCT calls it valid, it has a positive
//! volume and it stays within the face limit. Nothing here returns an unchecked shape.
//!
//! Everything can be called from any thread. Calls that use OCCT wait for each other.

mod step;
mod turn;

pub use step::check_step;

use cadrum::{DMat3, DQuat, DVec3, Step, SurfaceKind, Tessellation};
use std::{
    collections::{HashMap, HashSet},
    f64::consts::{PI, TAU},
    fmt,
};

pub const MAX_FILE_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_FACES: usize = 4096;
const MIN_VOLUME: f64 = 1e-12;
/// Sizes and positions we pass to OCCT, in millimetres. Below about 1e-7 its constructors throw,
/// and an exception there would end the whole program.
const MIN_LENGTH: f64 = 1e-3;
const MAX_LENGTH: f64 = 1e6;

fn usable_length(value: f64) -> bool {
    (MIN_LENGTH..=MAX_LENGTH).contains(&value)
}

fn usable_point(point: DVec3) -> bool {
    point.is_finite() && point.abs().max_element() <= MAX_LENGTH
}

#[derive(Debug, Clone, PartialEq)]
pub enum CadError {
    TooLarge,
    /// The STEP file was refused before the CAD library saw it. Completes the sentence "This
    /// STEP file can't be used: …".
    Step(&'static str),
    /// OCCT couldn't read, write or build the shape.
    Kernel(String),
    NoSolid,
    Invalid,
    TooManyFaces(usize),
}

impl fmt::Display for CadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "The CAD file is larger than 24 MiB."),
            Self::Step(reason) => write!(f, "This STEP file can't be used: {reason}."),
            Self::Kernel(detail) => write!(f, "The CAD engine couldn't process this: {detail}"),
            Self::NoSolid => write!(f, "The file has no solid."),
            Self::Invalid => write!(f, "The shape isn't a valid closed solid."),
            Self::TooManyFaces(n) => {
                write!(f, "The solid has {n} faces; the limit is {MAX_FACES}.")
            }
        }
    }
}

impl std::error::Error for CadError {}

fn kernel(error: impl fmt::Display) -> CadError {
    CadError::Kernel(error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FaceKind {
    Plane,
    Cylinder,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub kind: FaceKind,
    pub area: f64,
}

/// One side of a solid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Side {
    pub form: SideForm,
    pub area: f64,
    /// Where it would balance if it were a sheet.
    pub middle: [f64; 3],
    /// How many holes go into it. What stands on it doesn't count.
    pub openings: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SideForm {
    Flat {
        /// Straight out from the solid. Its length is 1.
        facing: [f64; 3],
    },
    /// Part of a cylinder, or all of it.
    Round {
        /// Along the middle. Its length is 1.
        axis: [f64; 3],
        /// A point on that line.
        on: [f64; 3],
        radius: f64,
        /// How far it reaches along the axis.
        length: f64,
        /// It goes all the way around. A rounded edge doesn't.
        whole: bool,
        /// It faces the axis, as in a hole.
        hollow: bool,
    },
    Other,
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[usize; 3]>,
}

pub struct Solid(cadrum::Solid);

impl Clone for Solid {
    fn clone(&self) -> Self {
        let _turn = turn::take();
        Self(self.0.clone())
    }
}

impl Solid {
    fn checked(inner: cadrum::Solid) -> Result<Self, CadError> {
        let faces = inner.iter_face().count();
        if faces > MAX_FACES {
            return Err(CadError::TooManyFaces(faces));
        }
        // Check validity first: measuring a broken shape isn't safe.
        if !inner.is_valid().map_err(kernel)? {
            return Err(CadError::Invalid);
        }
        let volume = inner.volume();
        if !volume.is_finite() || volume <= MIN_VOLUME {
            return Err(CadError::Invalid);
        }
        Ok(Self(inner))
    }

    fn checked_all(solids: Vec<cadrum::Solid>) -> Result<Vec<Self>, CadError> {
        if solids.is_empty() {
            return Err(CadError::NoSolid);
        }
        solids.into_iter().map(Self::checked).collect()
    }

    /// Reads every solid in a STEP file, converting its units to millimetres. Fails if any is
    /// unusable. OCCT repairs some faults while reading. It only sees files that pass
    /// [`check_step`].
    pub fn from_step(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        check_step(bytes)?;
        let _turn = turn::take();
        Self::checked_all(cadrum::Solid::read_step(&mut &*bytes, Step::default()).map_err(kernel)?)
    }

    pub fn to_step(&self) -> Result<Vec<u8>, CadError> {
        Self::all_to_step(std::slice::from_ref(self))
    }

    /// One STEP file with all of these in it, in millimetres.
    pub fn all_to_step(solids: &[Self]) -> Result<Vec<u8>, CadError> {
        let _turn = turn::take();
        let mut out = Vec::new();
        let solids = solids.iter().map(|solid| &solid.0);
        cadrum::Solid::write_step(solids, &mut out, Step::default()).map_err(kernel)?;
        Ok(out)
    }

    /// Reads OCCT's binary B-rep format. No repair happens here, so a damaged solid is refused.
    pub fn from_brep(bytes: &[u8]) -> Result<Vec<Self>, CadError> {
        let _turn = turn::take();
        if bytes.len() > MAX_FILE_BYTES {
            return Err(CadError::TooLarge);
        }
        Self::checked_all(cadrum::Solid::read_brep(&mut &*bytes).map_err(kernel)?)
    }

    pub fn to_brep(&self) -> Result<Vec<u8>, CadError> {
        let _turn = turn::take();
        let mut out = Vec::new();
        cadrum::Solid::write_brep([&self.0], &mut out).map_err(kernel)?;
        Ok(out)
    }

    /// A box with one corner at the origin.
    pub fn cuboid(size: [f64; 3]) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !size.into_iter().all(usable_length) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cube(DVec3::ZERO, DVec3::from_array(size)))
    }

    /// A cylinder from `start` along `axis`, whose length is the height.
    pub fn cylinder(start: [f64; 3], axis: [f64; 3], radius: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        let (start, axis) = (DVec3::from_array(start), DVec3::from_array(axis));
        if !usable_point(start) || !usable_length(axis.length()) || !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::cylinder(radius, axis).translate(start))
    }

    /// A ball around the origin.
    pub fn sphere(radius: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(cadrum::Solid::sphere(radius))
    }

    /// Everything inside any of them. Solids that don't touch stay apart.
    pub fn join(solids: &[Self]) -> Result<Vec<Self>, CadError> {
        // Each clause takes in the solid with that number, counted from 1.
        let all: Vec<i64> = (1..=solids.len() as i64).flat_map(|n| [n, 0]).collect();
        Self::boolean(solids, &all)
    }

    /// The first without the others. That can leave several pieces, or none.
    pub fn subtract(solids: &[Self]) -> Result<Vec<Self>, CadError> {
        let first = (1..=solids.len() as i64).map(|n| if n == 1 { 1 } else { -n });
        Self::boolean(solids, &first.chain([0]).collect::<Vec<_>>())
    }

    fn boolean(solids: &[Self], clauses: &[i64]) -> Result<Vec<Self>, CadError> {
        let _turn = turn::take();
        let inner = solids.iter().map(|solid| &solid.0);
        let made = cadrum::Solid::boolean_build(inner, clauses).map_err(kernel)?;
        made.into_iter().map(Self::checked).collect()
    }

    /// Moves, turns, mirrors and scales it. The rows are the first three of a 4×4 matrix, which has
    /// to scale by the same amount in every direction.
    pub fn placed(&self, rows: &[[f64; 4]; 3]) -> Result<Self, CadError> {
        let _turn = turn::take();
        let column = |axis: usize| DVec3::new(rows[0][axis], rows[1][axis], rows[2][axis]);
        let columns = DMat3::from_cols(column(0), column(1), column(2));
        let scale = columns.determinant().abs().cbrt();
        let turned = columns * (1.0 / scale);
        let even = (turned.transpose() * turned).abs_diff_eq(DMat3::IDENTITY, 1e-9);
        if !(1e-6..=1e6).contains(&scale) || !even || !usable_point(column(3)) {
            return Err(CadError::Invalid);
        }
        let mirrored = turned.determinant() < 0.0;
        let mut solid = self.0.scale(DVec3::ZERO, scale);
        let mut turned = turned;
        if mirrored {
            solid = solid.mirror(DVec3::ZERO, DVec3::X);
            turned.x_axis = -turned.x_axis;
        }
        let (axis, angle) = DQuat::from_mat3(&turned).to_axis_angle();
        Self::checked(solid.rotate(DVec3::ZERO, axis, angle).translate(column(3)))
    }

    /// Removes `tool`. Fails if that leaves nothing or splits the solid.
    pub fn cut(&self, tool: &Self) -> Result<Self, CadError> {
        let _turn = turn::take();
        let left = (&self.0 - &tool.0).build_vec().map_err(kernel)?;
        match <[_; 1]>::try_from(left) {
            Ok([solid]) => Self::checked(solid),
            Err(_) => Err(CadError::Invalid),
        }
    }

    /// Turns the solid about an axis through the origin, by the right-hand rule.
    pub fn rotated(&self, axis: [f64; 3], radians: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        let axis = DVec3::from_array(axis);
        if !axis.is_finite() || axis.length() < 1e-8 || !radians.is_finite() {
            return Err(CadError::Invalid);
        }
        Self::checked(self.0.clone().rotate(DVec3::ZERO, axis, radians))
    }

    fn upright_edges(&self) -> impl Iterator<Item = &cadrum::Edge> {
        self.0.iter_edge().filter(|edge| {
            let along = edge.end_point() - edge.start_point();
            along.x.abs() < 1e-9 && along.y.abs() < 1e-9 && along.z.abs() > 1e-9
        })
    }

    /// Rounds the edges that run straight up.
    pub fn fillet_upright_edges(&self, radius: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !usable_length(radius) {
            return Err(CadError::Invalid);
        }
        Self::checked(
            self.0
                .fillet_edges(radius, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    /// Bevels the edges that run straight up.
    pub fn chamfer_upright_edges(&self, distance: f64) -> Result<Self, CadError> {
        let _turn = turn::take();
        if !usable_length(distance) {
            return Err(CadError::Invalid);
        }
        Self::checked(
            self.0
                .chamfer_edges(distance, self.upright_edges())
                .map_err(kernel)?,
        )
    }

    pub fn volume(&self) -> f64 {
        let _turn = turn::take();
        self.0.volume()
    }

    /// The exact extent of the surfaces, without the padding OCCT normally adds.
    pub fn bounds(&self) -> Result<Bounds, CadError> {
        let _turn = turn::take();
        let [x0, y0, z0, x1, y1, z1] = self.0.exact_bounds().map_err(kernel)?;
        Ok(Bounds {
            min: [x0, y0, z0],
            max: [x1, y1, z1],
        })
    }

    pub fn faces(&self) -> Vec<Face> {
        let _turn = turn::take();
        self.0
            .iter_face()
            .map(|face| Face {
                kind: match face.surface().map(|surface| surface.kind) {
                    Some(SurfaceKind::Plane) => FaceKind::Plane,
                    Some(SurfaceKind::Cylinder { .. }) => FaceKind::Cylinder,
                    _ => FaceKind::Other,
                },
                area: face.area(),
            })
            .collect()
    }

    /// The side that a triangle of this solid's mesh is on. `None` if it isn't clearly on one.
    pub fn side_of(&self, triangle: [[f64; 3]; 3]) -> Option<Side> {
        /// Meshes are stored with rounded numbers.
        const ROOM: f64 = 2e-3;
        /// A mesh has flat strips where the solid is round. Where one of those is cut off, corners
        /// are inside the real surface by up to this share of its radius.
        const FLAT_STRIPS: f64 = 0.003;
        /// And the strips face a little differently: up to this many degrees.
        const SAME_WAY: f64 = 15.0;
        let _turn = turn::take();
        let corners = triangle.map(DVec3::from_array);
        if !corners.into_iter().all(usable_point) {
            return None;
        }
        let [a, b, c] = corners;
        let out = (b - a).cross(c - a).try_normalize()?;
        let middle = (a + b + c) / 3.0;
        let widest = self.0.iter_face().map(radius_of).fold(0.0, f64::max);
        let room = ROOM + widest * FLAT_STRIPS;
        // All its corners can be on the rim between two sides. Then it's on the one that faces the
        // same way. Where two sides hardly bend from one to the other, both do, but its middle is
        // only near one of them.
        let mut best: Option<([f64; 2], &cadrum::Face, DVec3)> = None;
        for face in self.0.iter_face() {
            let far = |corner: &DVec3| face.project(*corner).0.distance(*corner);
            let mut away = 0.0;
            for corner in &corners {
                away = f64::max(away, far(corner));
                if away > room {
                    break;
                }
            }
            if away > room {
                continue;
            }
            let (near, facing) = face.project(middle);
            let away = [away, near.distance(middle)];
            let nearer = best.is_none_or(|(least, ..)| {
                let same = (away[0] - least[0]).abs() < ROOM;
                away[usize::from(same)] < least[usize::from(same)]
            });
            if nearer && facing.dot(out) >= SAME_WAY.to_radians().cos() {
                best = Some((away, face, facing));
            }
        }
        let (_, face, facing) = best?;
        let faces = self.same_side(face);
        let kind = face.surface();
        let mut openings = 0;
        let form = match kind.map(|s| (s.kind, s.origin, s.axis_z)) {
            Some((SurfaceKind::Plane, ..)) => {
                let facing = facing.try_normalize()?;
                openings = self.openings(&faces, facing);
                SideForm::Flat {
                    facing: facing.to_array(),
                }
            }
            Some((SurfaceKind::Cylinder { radius }, on, axis)) => {
                let axis = axis.try_normalize()?;
                let (whole, length) = extent(&faces, on, axis, radius)?;
                SideForm::Round {
                    axis: axis.to_array(),
                    on: on.to_array(),
                    radius,
                    length,
                    whole,
                    hollow: facing.dot((on - middle).reject_from_normalized(axis)) > 0.0,
                }
            }
            _ => SideForm::Other,
        };
        let area: f64 = faces.iter().map(|face| face.area()).sum();
        let middle = faces.iter().map(|face| face.center() * face.area());
        Some(Side {
            form,
            area,
            middle: (middle.sum::<DVec3>() / area).to_array(),
            openings,
        })
    }

    /// How many holes go into these faces, which are all in one plane. A line around something that
    /// stands on them isn't one.
    fn openings(&self, faces: &[&cadrum::Face], facing: DVec3) -> usize {
        let own: HashSet<u64> = faces.iter().map(|face| face.id()).collect();
        let mut beside: HashMap<u64, DVec3> = HashMap::new();
        for face in self.0.iter_face().filter(|face| !own.contains(&face.id())) {
            for edge in face.iter_edge() {
                beside.insert(edge.id(), face.center());
            }
        }
        let mut loops = loops(faces);
        // The longest one goes around the outside.
        loops.sort_by(|a, b| b.size().total_cmp(&a.size()));
        let goes_in = |line: &&Loop| {
            let sides = line.edges.iter().filter_map(|(edge, on)| {
                let beside = *beside.get(edge)?;
                Some((beside - *on).dot(facing).signum())
            });
            sides.sum::<f64>() < 0.0
        };
        loops.iter().skip(1).filter(goes_in).count()
    }

    /// CAD programs often cut one side in pieces, such as a hole in two halves. This finds them all.
    fn same_side<'a>(&'a self, face: &'a cadrum::Face) -> Vec<&'a cadrum::Face> {
        let mut found = vec![face];
        let Some(surface) = face.surface() else {
            return found;
        };
        let mut edges: HashSet<u64> = face.iter_edge().map(cadrum::Edge::id).collect();
        let mut others: Vec<_> = self
            .0
            .iter_face()
            .filter(|other| other.id() != face.id())
            .filter(|other| other.surface().is_some_and(|s| same_surface(&surface, &s)))
            .collect();
        loop {
            let touches = |other: &mut &cadrum::Face| {
                other.iter_edge().any(|edge| edges.contains(&edge.id()))
            };
            let more: Vec<_> = others.extract_if(.., touches).collect();
            if more.is_empty() {
                return found;
            }
            edges.extend(
                more.iter()
                    .flat_map(|face| face.iter_edge().map(|e| e.id())),
            );
            found.extend(more);
        }
    }

    /// Triangles with the detail the Python version uses: 5% of each edge's size and 0.15 rad.
    /// Neighbouring faces don't share vertices.
    pub fn mesh(&self) -> Result<Mesh, CadError> {
        let _turn = turn::take();
        let detail = Tessellation {
            deflection_linear: 0.05,
            deflection_angular: 0.15,
            relative_linear: true,
        };
        let mesh = cadrum::Solid::mesh([&self.0], detail).map_err(kernel)?;
        Ok(Mesh {
            vertices: mesh.vertices.iter().map(|v| v.to_array()).collect(),
            triangles: mesh.indices.as_chunks().0.to_vec(),
        })
    }
}

/// Whether two flat or two round surfaces are one and the same.
fn same_surface(one: &cadrum::Surface, other: &cadrum::Surface) -> bool {
    const SAME: f64 = 1e-6;
    let (axis, away) = (one.axis_z, other.origin - one.origin);
    let turned = axis.cross(other.axis_z).length() > SAME;
    match (one.kind, other.kind) {
        (SurfaceKind::Plane, SurfaceKind::Plane) => !turned && away.dot(axis).abs() <= SAME,
        (SurfaceKind::Cylinder { radius }, SurfaceKind::Cylinder { radius: wide }) => {
            !turned
                && (radius - wide).abs() <= SAME
                && away.reject_from_normalized(axis).length() <= SAME
        }
        _ => false,
    }
}

fn radius_of(face: &cadrum::Face) -> f64 {
    match face.surface().map(|surface| surface.kind) {
        Some(SurfaceKind::Cylinder { radius } | SurfaceKind::Sphere { radius }) => radius,
        Some(SurfaceKind::Cone { radius, .. }) => radius.abs(),
        Some(SurfaceKind::Torus {
            major_radius,
            minor_radius,
        }) => major_radius + minor_radius,
        Some(SurfaceKind::Plane) | None => 0.0,
    }
}

/// Points along an edge, so close together that nothing is missed in between.
fn along(edge: &cadrum::Edge) -> Vec<DVec3> {
    edge.approximation_segments(Tessellation {
        deflection_linear: 1e3,
        deflection_angular: 0.02,
        relative_linear: false,
    })
}

/// Whether these faces of one cylinder go all the way around, and how far they reach along it.
fn extent(faces: &[&cadrum::Face], on: DVec3, axis: DVec3, radius: f64) -> Option<(bool, f64)> {
    /// A gap that's narrower than this, in millimetres, is only rounding.
    const GAP: f64 = 1e-3;
    let (right, up) = axis.any_orthonormal_pair();
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    // A surface ends where its edges are. So the edges cover the same angles as the surface.
    let mut covered: Vec<(f64, f64)> = Vec::new();
    for edge in faces.iter().flat_map(|face| face.iter_edge()) {
        let points = along(edge);
        for point in &points {
            let height = (*point - on).dot(axis);
            (low, high) = (low.min(height), high.max(height));
        }
        let angle = |point: &DVec3| (*point - on).dot(up).atan2((*point - on).dot(right));
        for two in points.windows(2) {
            let (from, to) = (angle(&two[0]), angle(&two[1]));
            let turn = (to - from + PI).rem_euclid(TAU) - PI;
            let start = if turn < 0.0 { to } else { from }.rem_euclid(TAU);
            covered.push((start, start + turn.abs()));
        }
    }
    (high > low).then(|| (goes_around(covered, GAP / radius), high - low))
}

/// Whether arcs leave no gap that's wider than `gap` in a circle. Each goes from its first angle up
/// to its second, in radians. The first is from 0 to a full turn.
pub fn goes_around(mut arcs: Vec<(f64, f64)>, gap: f64) -> bool {
    // What goes on after a full turn is at the beginning again.
    let again = arcs.iter().filter(|(_, end)| *end > TAU);
    let again: Vec<_> = again.map(|(start, end)| (start - TAU, end - TAU)).collect();
    arcs.extend(again);
    arcs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut reached = 0.0;
    for (start, end) in arcs {
        if start - reached > gap {
            return false;
        }
        reached = f64::max(reached, end);
    }
    TAU - reached <= gap
}

/// A closed line around some faces.
struct Loop {
    /// Each edge with a point on it.
    edges: Vec<(u64, DVec3)>,
    ends: Vec<DVec3>,
    low: DVec3,
    high: DVec3,
}

impl Loop {
    fn new(edge: &cadrum::Edge) -> Self {
        let points = along(edge);
        let ends = vec![edge.start_point(), edge.end_point()];
        let all = || points.iter().chain(&ends).copied();
        Self {
            edges: vec![(edge.id(), all().next().unwrap_or(ends[0]))],
            low: all().reduce(DVec3::min).unwrap_or(ends[0]),
            high: all().reduce(DVec3::max).unwrap_or(ends[0]),
            ends,
        }
    }

    fn size(&self) -> f64 {
        self.low.distance(self.high)
    }

    fn join(&mut self, other: Self) {
        self.edges.extend(other.edges);
        self.ends.extend(other.ends);
        self.low = self.low.min(other.low);
        self.high = self.high.max(other.high);
    }
}

/// The closed lines around these faces: one around the outside, the others around holes and around
/// what stands on them.
fn loops(faces: &[&cadrum::Face]) -> Vec<Loop> {
    /// Edges that meet agree on where, up to this.
    const SAME: f64 = 1e-4;
    // An edge between two of them isn't on the outside of either.
    let mut times: HashMap<u64, usize> = HashMap::new();
    let edges = || faces.iter().flat_map(|face| face.iter_edge());
    for edge in edges() {
        *times.entry(edge.id()).or_default() += 1;
    }
    let mut loops: Vec<Loop> = Vec::new();
    for edge in edges().filter(|edge| times[&edge.id()] == 1) {
        let mut line = Loop::new(edge);
        let meets = |other: &mut Loop| {
            let near = |end: &DVec3| other.ends.iter().any(|point| point.distance(*end) <= SAME);
            line.ends.iter().any(near)
        };
        let joined: Vec<_> = loops.extract_if(.., meets).collect();
        for other in joined {
            line.join(other);
        }
        loops.push(line);
    }
    loops
}
