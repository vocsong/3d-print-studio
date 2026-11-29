"""Bounded modeling building blocks. No input-defined code, paths, or fonts."""

from __future__ import annotations

import numpy as np

from ._core import MAX_FACES, GeometryError, Mesh, geometry_report, need, number
from ._step import brep_mesh, cadquery

MIN_DIM, MAX_DIM = 0.02, 10_000
FIT_COUPON = "fitCoupon"
FIT_COUPON_RANGES = {"pegDiameter": (4, 10), "diametralClearance": (0, 2)}
TEMPLATES = {
    "box": {"width": 40, "depth": 30, "height": 16, "wall": 2},
    "enclosure": {"width": 40, "depth": 30, "height": 16, "wall": 2},
    "tray": {"width": 60, "depth": 40, "height": 16, "wall": 2, "dividers": 1},
    "bracket": {"width": 30, "depth": 25, "height": 25, "wall": 3, "holeDiameter": 4},
    "spacer": {"diameter": 12, "holeDiameter": 5, "height": 6},
    "mountingPlate": {"width": 40, "depth": 30, "height": 3, "holeDiameter": 4, "inset": 6},
    "label": {"width": 40, "depth": 20, "height": 2, "holeDiameter": 3, "inset": 4},
}
PRIMITIVES = {"box": ("width", "depth", "height"), "cylinder": ("diameter", "height"), "sphere": ("diameter",)}
SKETCHES = {"rectangle": ("width", "depth"), "circle": ("diameter",)}


def manifold():
    try:
        import manifold3d as m3d
    except ImportError as exc:
        raise GeometryError("Manifold3D is unavailable") from exc
    return m3d


def solid(mesh: Mesh):
    m = manifold()
    a = m.Manifold(m.Mesh(np.ascontiguousarray(mesh.vertices, dtype=np.float32),
                          np.ascontiguousarray(mesh.faces, dtype=np.uint32)))
    need(a.status() == m.Error.NoError and not a.is_empty() and a.volume() > 1e-12,
         "Operation needs a closed, positively oriented manifold; inspect or repair the mesh first")
    return a


def solid_mesh(shape) -> Mesh:
    m = manifold()
    need(shape.status() == m.Error.NoError and not shape.is_empty() and shape.volume() > 1e-12,
         "Operation yielded empty or invalid geometry")
    need(0 < shape.num_tri() <= MAX_FACES, "Operation output exceeds the triangle limit")
    data = shape.to_mesh()
    mesh = Mesh.make(data.vert_properties[:, :3], data.tri_verts)
    report = geometry_report(mesh)
    need(report["volumeMm3"] is not None and report["nonManifoldEdges"] == 0,
         "Operation did not yield a closed, positive-volume mesh at stored precision")
    return mesh


def dims(values, expected):
    need(isinstance(values, dict) and set(values) == set(expected), f"Expected dimensions: {', '.join(expected)}")
    return {key: number(values[key], key, MIN_DIM, MAX_DIM) for key in expected}


def cylinder(start, axis, diameter, depth, *, segments=64):
    shape = manifold().Manifold.cylinder(depth, diameter / 2, circular_segments=segments)
    z = np.array(axis, dtype=float)
    norm = np.linalg.norm(z)
    need(norm >= 1e-8, "Cylinder axis must be nonzero")
    z /= norm
    seed = np.eye(3)[np.argmin(abs(z))]
    x = np.cross(seed, z)
    x /= np.linalg.norm(x)
    y = np.cross(z, x)
    return shape.transform(np.column_stack((x, y, z, start)).tolist())


def cube(size, cq=None):
    return cq.Solid.makeBox(*size) if cq is not None else manifold().Manifold.cube(size)


def drill(start, axis, diameter, depth, cq=None, *, segments=64):
    if cq is None:
        return cylinder(start, axis, diameter, depth, segments=segments)
    z = np.asarray(axis, dtype=float)
    norm = np.linalg.norm(z)
    need(norm >= 1e-8, "Cylinder axis must be nonzero")
    return cq.Solid.makeCylinder(diameter / 2, depth, tuple(start), tuple(z / norm))


def primitive(kind, d, cq=None):
    if kind == "box":
        return cube((d["width"], d["depth"], d["height"]), cq)
    if kind == "cylinder":
        return drill((0, 0, 0), (0, 0, 1), d["diameter"], d["height"], cq)
    if kind == "sphere":
        r = d["diameter"] / 2
        if cq is not None:
            return cq.Solid.makeSphere(r, (0, 0, r), angleDegrees1=-90, angleDegrees2=90)
        return manifold().Manifold.sphere(r, circular_segments=48).translate((0, 0, r))
    raise GeometryError("Unknown primitive")


def is_fit_coupon(graph):
    return isinstance(graph, dict) and graph.get("base") == "template" and graph.get("type") == FIT_COUPON


def fit_coupon_dimensions(values):
    need(isinstance(values, dict) and values.keys() == FIT_COUPON_RANGES.keys(),
         "Specify both the peg diameter and the diametral clearance")
    p = {key: number(values[key], key, *bounds) for key, bounds in FIT_COUPON_RANGES.items()}
    need(all(v == round(v, 2) for v in p.values()), "Fit coupon dimensions use 0.01 mm increments")
    return p


def fit_coupon_facts(d):
    return {"pegDiameterMm": d["pegDiameter"],
            "holeDiameterMm": round(d["pegDiameter"] + d["diametralClearance"], 2),
            "diametralClearanceMm": d["diametralClearance"], "centerSpacingMm": 20}


def fit_coupon(d, cq=None):
    facts = fit_coupon_facts(d)
    # Two independent pieces, flat on Z=0. Ø16 bodies leave a 4 mm
    # gap and at least 2 mm of ring wall throughout the accepted range.
    axis, base, shank, eps = (0, 0, 1), 3, 5, 0.01
    other_x = 8 + facts["centerSpacingMm"]
    # At Ø16, 128 sides keep the across-flats deficit below 0.005 mm.
    peg = (drill((8, 8, 0), axis, 16, base, cq, segments=128)
           + drill((8, 8, base - eps), axis, facts["pegDiameterMm"], shank + eps, cq, segments=128))
    ring = (drill((other_x, 8, 0), axis, 16, base, cq, segments=128)
            - drill((other_x, 8, -eps), axis, facts["holeDiameterMm"], base + 2 * eps, cq, segments=128))
    return cq.Compound.makeCompound([peg, ring]) if cq is not None else peg + ring


def template_dimensions(kind, values):
    need(kind in TEMPLATES and isinstance(values, dict) and set(values) <= set(TEMPLATES[kind]), "Unknown template or template parameter")
    d = {}
    for k, v in {**TEMPLATES[kind], **values}.items():
        if k == "dividers":
            need(type(v) is int and 0 <= v <= 8, "Tray needs 0 through 8 dividers")
            d[k] = v
        else:
            d[k] = number(v, k, MIN_DIM, MAX_DIM)
    return d


def template(kind, d, cq=None):
    h = d["height"]
    eps = 0.01
    if kind == "spacer":
        dia, hole = d["diameter"], d["holeDiameter"]
        need(hole + 2 * MIN_DIM < dia, "Spacer hole must leave a positive wall")
        return (drill((0, 0, 0), (0, 0, 1), dia, h, cq)
                - drill((0, 0, -eps), (0, 0, 1), hole, h + 2 * eps, cq))
    w, dep = d["width"], d["depth"]
    if kind in ("box", "enclosure", "tray", "bracket"):
        wall = d["wall"]
        need(2 * wall + MIN_DIM < min(w, dep) and wall + MIN_DIM < h, "Wall thickness is incompatible with template dimensions")
        if kind == "bracket":
            hole = d["holeDiameter"]
            need(hole + 2 * MIN_DIM < min(w, dep - wall, h - wall), "Bracket holes must fit the solid legs")
            body = cube((w, dep, wall), cq) + cube((w, wall, h), cq)
            return (body - drill((w / 2, (dep + wall) / 2, -eps), (0, 0, 1), hole, wall + 2 * eps, cq)
                    - drill((w / 2, -eps, (h + wall) / 2), (0, 1, 0), hole, wall + 2 * eps, cq))
        box = cube((w, dep, h), cq) - cube((w - 2 * wall, dep - 2 * wall, h - wall + eps), cq).translate((wall, wall, wall))
        count = d.get("dividers", 0)
        if count:
            spacing = (w - 2 * wall) / (count + 1)
            need(spacing > wall + MIN_DIM, "Tray dividers do not fit")
            for i in range(count):
                divider = cube((wall, dep - wall, h), cq).translate((wall + (i + 1) * spacing - wall / 2, wall / 2, 0))
                box = box + divider
        return box
    edge, hole = d["inset"], d["holeDiameter"]
    need(edge > hole / 2 + MIN_DIM and min(w, dep) > 2 * edge + hole + MIN_DIM, "Template holes do not fit the plate")
    box = cube((w, dep, h), cq)
    points = [(edge, dep / 2)] if kind == "label" else [(x, y) for x in (edge, w - edge) for y in (edge, dep - edge)]
    tools = [drill((x, y, -eps), (0, 0, 1), hole, h + 2 * eps, cq) for x, y in points]
    if cq is not None:
        return box.cut(*tools)
    m = manifold()
    return box - m.Manifold.batch_boolean(tools, m.OpType.Add)


def hole_pattern(target, p, cq=None):
    starts = [np.asarray(p["start"]) + np.asarray(p["offset"]) * i for i in range(p["count"])]
    tools = [drill(point, p["axis"], p["diameter"], p["depth"], cq) for point in starts]
    if cq is not None:
        out = target.cut(*tools)
        before, after = target.Volume(), out.Volume()
    else:
        m = manifold()
        out = m.Manifold.batch_boolean([target, *tools], m.OpType.Subtract)
        before, after = target.volume(), out.volume()
    need(after < before - max(1e-10, before * 1e-10), "Hole feature did not intersect the solid")
    return out


def graph_shape(graph: dict, cq=None):
    need(isinstance(graph, dict) and graph.get("schemaVersion") == 1 and isinstance(graph.get("features"), list)
         and len(graph["features"]) <= 16, "Invalid or unsupported feature graph")
    base, kind, d = graph.get("base"), graph.get("type"), graph.get("parameters")
    features = graph["features"]
    if is_fit_coupon(graph):
        need(not features, "Fit coupon accepts named dimensions only; split or bake it to edit individual parts")
        return fit_coupon(fit_coupon_dimensions(d), cq)
    if base == "template":
        shape = template(kind, template_dimensions(kind, d), cq)
    elif base == "extrude":
        need(kind in SKETCHES, "Unsupported sketch")
        p = dims(d, [*SKETCHES[kind], "height"])
        shape = primitive("box" if kind == "rectangle" else "cylinder", p, cq)
    else:
        need(base == "primitive" and kind in PRIMITIVES, "Unsupported graph base")
        p = dims(d, PRIMITIVES[kind])
        shape = primitive(kind, p, cq)
    for i, feature in enumerate(features):
        need(isinstance(feature, dict) and isinstance(feature.get("parameters"), dict), "Invalid feature node")
        typ, p = feature.get("operation"), feature["parameters"]
        # Also validate stored feature parameters; no unregistered feature may run.
        from ._catalog import REGISTRY, validate
        need(typ in ("patternHoles", "edgeTreatment"), "Unsupported graph feature")
        validate(p, REGISTRY[typ]["parameterSchema"])
        if typ == "patternHoles":
            shape = hole_pattern(shape, p, cq)
        else:
            need(i == 0 and ((base == "primitive" and kind == "box") or (base == "extrude" and kind == "rectangle")),
                 "Edge treatment applies to the base box's four vertical edges before other features")
            kernel = cq if cq is not None else cadquery()
            need(kernel is not None, "CadQuery/OCCT is required for exact edge treatment")
            need(p["size"] < min(d["width"], d["depth"]) / 2, "Edge treatment exceeds box dimensions")
            try:
                work = kernel.Workplane("XY").box(d["width"], d["depth"], d["height"], centered=(False, False, False)).edges("|Z")
                native = (work.fillet(p["size"]) if p["type"] == "fillet" else work.chamfer(p["size"])).val()
                shape = native if cq is not None else solid(brep_mesh(native))
            except Exception as exc:
                raise GeometryError("Exact edge treatment did not produce a usable solid") from exc
    return shape


def evaluate_graph(graph: dict) -> Mesh:
    return solid_mesh(graph_shape(graph))


# Application-owned 5x7 glyph bitmap. No host fonts or user-supplied font paths.
GLYPHS = {
    "A": (14,17,17,31,17,17,17), "B": (30,17,17,30,17,17,30), "C": (14,17,16,16,16,17,14),
    "D": (30,17,17,17,17,17,30), "E": (31,16,16,30,16,16,31), "F": (31,16,16,30,16,16,16),
    "G": (14,17,16,23,17,17,14), "H": (17,17,17,31,17,17,17), "I": (31,4,4,4,4,4,31),
    "J": (7,2,2,2,18,18,12), "K": (17,18,20,24,20,18,17), "L": (16,16,16,16,16,16,31),
    "M": (17,27,21,21,17,17,17), "N": (17,25,21,19,17,17,17), "O": (14,17,17,17,17,17,14),
    "P": (30,17,17,30,16,16,16), "Q": (14,17,17,17,21,18,13), "R": (30,17,17,30,20,18,17),
    "S": (15,16,16,14,1,1,30), "T": (31,4,4,4,4,4,4), "U": (17,17,17,17,17,17,14),
    "V": (17,17,17,17,17,10,4), "W": (17,17,17,21,21,27,17), "X": (17,17,10,4,10,17,17),
    "Y": (17,17,10,4,4,4,4), "Z": (31,1,2,4,8,16,31), "0": (14,17,19,21,25,17,14),
    "1": (4,12,4,4,4,4,14), "2": (14,17,1,2,4,8,31), "3": (30,1,1,6,1,1,30),
    "4": (2,6,10,18,31,2,2), "5": (31,16,16,30,1,1,30), "6": (14,16,16,30,17,17,14),
    "7": (31,1,2,4,8,8,8), "8": (14,17,17,14,17,17,14), "9": (14,17,17,15,1,1,14),
    " ": (0,)*7, "-": (0,0,0,31,0,0,0), ".": (0,0,0,0,0,6,6), "_": (0,0,0,0,0,0,31),
}


def text_rows(text: str) -> list[str]:
    return ["0".join(f"{GLYPHS[c][row]:05b}" for c in text.upper()) for row in range(7)]


def relief(rows, pixel, depth, origin):
    need(rows and len({len(row) for row in rows}) == 1, "Relief rows must have equal width")
    m = manifold()
    contours = []
    pad = pixel * 0.04
    for y, row in enumerate(reversed(rows)):
        for x, v in enumerate(row):
            if v == "1":
                ax, ay = x * pixel, y * pixel
                bx, by = ax + pixel + pad, ay + pixel + pad
                contours.append([(ax, ay), (bx, ay), (bx, by), (ax, by)])
    need(0 < len(contours) <= 1500, "Relief must have 1–1500 marked pixels")
    return m.Manifold.extrude(m.CrossSection(contours), depth).translate(origin)


def affine_rotation(degrees):
    x, y, z = np.deg2rad(degrees)
    a, b, c = np.cos([x, y, z])
    d, e, f = np.sin([x, y, z])
    return (np.array([[c, -f, 0], [f, c, 0], [0, 0, 1]]) @ np.array([[b, 0, e], [0, 1, 0], [-e, 0, b]])
            @ np.array([[1, 0, 0], [0, a, -d], [0, d, a]]))


def solid_hole(cq, shape, transform, p):
    linear = transform[:3, :3]
    lengths = np.linalg.svd(linear, compute_uv=False)
    need(np.allclose(lengths, lengths[0], rtol=1e-9, atol=0), "Exact STEP hole requires an isometric or uniformly scaled instance")
    axis = np.asarray(p["axis"])
    need(np.linalg.norm(axis) >= 1e-8, "Hole axis must be nonzero")
    local_center = np.linalg.solve(linear, np.asarray(p["start"]) - transform[:3, 3])
    local_axis = np.linalg.solve(linear, axis / np.linalg.norm(axis))
    try:
        tool = cq.Solid.makeCylinder(p["diameter"] / (2 * lengths[0]), p["depth"] / lengths[0], tuple(local_center), tuple(local_axis))
        result = shape.cut(tool)
        need(result.isValid() and len(result.Solids()) == 1 and 0 < result.Volume() < shape.Volume() - 1e-10,
             "STEP hole must remove material and leave one valid solid")
        return result.Solids()[0]
    except GeometryError:
        raise
    except Exception as exc:
        raise GeometryError("Exact STEP hole failed") from exc
