//! Turns results into the form `record.py` saves.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use studio_mesh::{Bounds, Mesh};

/// The parts of a recorded object that come from its mesh.
pub fn describe(mesh: &Mesh, bounds: &Bounds) -> Value {
    let report = mesh.report();
    let bytes: Vec<u8> = mesh
        .corners()
        .flatten()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .fold(String::new(), |mut text, byte| {
            write!(text, "{byte:02x}").unwrap();
            text
        });
    json!({
        "trianglesSha256": sha256,
        "dimensions": bounds.size(),
        "bounds": [bounds.min, bounds.max],
        "geometryReport": {
            "triangles": report.triangles,
            "vertices": report.vertices,
            "components": report.components,
            "degenerateFaces": report.degenerate,
            "boundaryEdges": report.boundary_edges,
            "nonManifoldEdges": report.non_manifold_edges,
            "watertight": report.watertight,
            "windingConsistent": report.winding_consistent,
            "volumeMm3": report.volume,
        },
    })
}
