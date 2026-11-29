"""Read-only placed mesh details and a positive-only sampled contour advisory."""

from __future__ import annotations

import struct
from bisect import bisect_right
from collections.abc import Callable
from functools import partial
from itertools import accumulate, chain
from math import inf, isfinite, nextafter
from pathlib import Path
from time import monotonic

import numpy as np

from .. import horizontal_sample
from ..mesh_review_limits import (
    CONTACT_SOFT_SECONDS, COPLANAR_SOFT_SECONDS, CROSSING_SOFT_SECONDS, LOCAL_SECTION_MAX_CHECKS, LOCAL_SECTION_MAX_CONTOURS,
    LOCAL_SECTION_MAX_VERTICES, LOCAL_SECTION_SOFT_SECONDS, MAX_COMPONENT_DETAILS, MAX_CONTACT_SLAB_STEPS, MAX_CONTACT_TESTS,
    MAX_COPLANAR_SLAB_STEPS, MAX_COPLANAR_TESTS, MAX_CROSSING_SLAB_STEPS, MAX_CROSSING_TESTS,
    MAX_NONCOPLANAR_SLAB_STEPS, MAX_NONCOPLANAR_TESTS, MAX_OBJECT_ISLANDS, MAX_OBJECTS,
    MAX_SECTION_CONTOURS, MAX_SECTION_VERTICES, MAX_TRIANGLES, MESH_DETAIL_METHOD, NONCOPLANAR_SOFT_SECONDS,
    PLACED_COPLANAR_SOFT_SECONDS, PLACED_CROSSING_SOFT_SECONDS, PLACED_NONCOPLANAR_SOFT_SECONDS,
    SECTION_PLANES, SECTION_SEPARATION_PAD_MM, SECTION_SEPARATION_SOFT_SECONDS, SECTION_SURFACE_FIELDS,
    SECTION_WIDTH_MARGIN_MM, SECTION_WITNESS_EPS_MM,
)
from ._contact import find_coplanar_contact
from ._coplanar import find_coplanar_overlap
from ._core import (
    MAX_MM, STL_HEADER, STL_RECORD, Mesh, components, digest, edge_data, matrix, mesh_asset, need, read_data,
    triangle_normals,
)
from ._noncoplanar import find_noncoplanar_contact
from ._placed_coplanar import find_placed_coplanar
from ._placed_crossing import find_placed_crossing
from ._placed_noncoplanar import find_placed_noncoplanar_contact
from ._transverse import find_crossing

_STL_PREFIX_BYTES = len(STL_HEADER) + 4
_FIRST_LAYER_TOLERANCE_MM = 1e-6
_ROUND_SEGMENTS = 16
_RegionTask = Callable[[float], dict]
_SectionWork = tuple[dict, dict | _RegionTask, _RegionTask | None]


def _preflight(objects: list[dict], paths: dict[str, Path]) -> None:
    remaining = MAX_TRIANGLES
    for obj in objects:
        key = obj.get("meshAssetId")
        need(isinstance(key, str) and key in paths, "Missing authoritative mesh asset")
        # Bound the real file size and read, not the scene's claimed count or the STL header's count.
        # Bind this check to the same bytes mesh_asset will verify before parsing, even if the file changes.
        data = read_data(paths[key], _STL_PREFIX_BYTES + STL_RECORD.itemsize * remaining)
        need(data.startswith(STL_HEADER) and digest(data) == obj.get("geometryRevision"),
             "Mesh asset does not match geometry revision")
        faces, tail = divmod(len(data) - _STL_PREFIX_BYTES, STL_RECORD.itemsize)
        need(faces > 0 and tail == 0 and struct.unpack_from("<I", data, len(STL_HEADER))[0] == faces,
             "Invalid binary STL size or triangle count")
        remaining -= faces


def _unavailable(reason: str) -> dict:
    return {"state": "unavailable", "reason": reason}


def _one_fan_per_vertex(mesh: Mesh, order: np.ndarray) -> bool:
    # Opposite halfedges, then the next edge of that face, spin around a vertex.
    # Even with exactly two faces per edge, a pinched vertex can have two separate fans.
    twin = np.empty_like(order)
    twin[order[::2]] = order[1::2]
    twin[order[1::2]] = order[::2]
    around = (twin + np.where(twin % 3 == 2, -2, 1)).tolist()
    visited = bytearray(len(around))
    seen_vertex = bytearray(len(mesh.vertices))
    for edge, vertex in enumerate(mesh.faces.ravel().tolist()):
        if not visited[edge]:
            if seen_vertex[vertex]:
                return False
            seen_vertex[vertex] = 1
            while not visited[edge]:
                visited[edge] = 1
                edge = around[edge]
    return True


def _sections_unavailable(reason: str) -> _SectionWork:
    return _unavailable(reason), _unavailable(reason), None


def _bounded_region(section) -> bool:
    return section.num_vert() <= LOCAL_SECTION_MAX_VERTICES and section.num_contour() <= LOCAL_SECTION_MAX_CONTOURS


def _localized_region(candidates, inset, round_join, origin, truncated, deadline) -> dict:
    # A nominal-radius opening leaves ordinary corner scraps. Enlarge the
    # inset core by twice that radius and look for a connected remainder
    # larger than the guarded width squared. This isn't a width measurement.
    reach = 2 * inset
    minimum_area = reach ** 2
    try:
        for index, z, island, core in candidates:
            if monotonic() >= deadline:
                return _unavailable("deadline")
            grown = core.offset(reach, round_join, circular_segments=_ROUND_SEGMENTS)
            if grown.is_empty():
                return _unavailable("region-unavailable")
            if not _bounded_region(grown):
                return _unavailable("region-budget")
            if monotonic() >= deadline:
                return _unavailable("deadline")
            remainder = island - grown
            if not _bounded_region(remainder):
                return _unavailable("region-budget")
            if monotonic() >= deadline:
                return _unavailable("deadline")
            if remainder.is_empty() or remainder.area() <= minimum_area:
                continue
            area, bounds = max(((piece.area(), piece.bounds()) for piece in remainder.decompose()), default=(0, ()))
            if monotonic() >= deadline:
                return _unavailable("deadline")
            if area > minimum_area:
                x0, y0, x1, y1 = bounds
                return {"state": "observed", "sample": index, "zMm": float(z + origin[2]), "areaMm2": area,
                        "boundsMm": {"min": [float(x0 + origin[0]), float(y0 + origin[1])],
                                     "max": [float(x1 + origin[0]), float(y1 + origin[1])]}}
        if candidates and monotonic() >= deadline:
            return _unavailable("deadline")
        return _unavailable("region-budget") if truncated else {"state": "unconfirmed"}
    except Exception:
        return _unavailable("region-unavailable")


def _padded_xy(box):
    pad = SECTION_SEPARATION_PAD_MM
    x0, y0, x1, y1 = box
    return (nextafter(x0 - pad, -inf), nextafter(y0 - pad, -inf), nextafter(x1 + pad, inf), nextafter(y1 + pad, inf))


def _separate_boxes(a, b):
    return a[2] < b[0] or b[2] < a[0] or a[3] < b[1] or b[3] < a[1]


def _separated_region(islands, origin, deadline) -> dict:
    # These are the same filled regions (holes retained) before any width offsets.
    # Requiring a gap between outward-padded boxes is sufficient, not necessary.
    ox, oy, oz = map(float, origin)
    planes = [[] for _ in range(SECTION_PLANES)]
    elevations = [0.0] * SECTION_PLANES
    try:
        for index, z, piece in islands:
            if monotonic() >= deadline:
                return _unavailable('deadline')
            x0, y0, x1, y1 = piece.bounds()
            box = (x0 + ox, y0 + oy, x1 + ox, y1 + oy)
            dx, dy = box[2] - box[0], box[3] - box[1]
            area = piece.area()
            eps = SECTION_WITNESS_EPS_MM
            if (not all(isfinite(v) and abs(v) <= MAX_MM + eps for v in box) or dx <= 0 or dy <= 0
                    or not 0 < area <= (dx + eps) * (dy + eps)):
                return _unavailable('section-unavailable')
            planes[index - 1].append((box, area, _padded_xy(box)))
            elevations[index - 1] = z + oz
    except Exception:
        # A failed optional native readback must not erase any earlier finding.
        return _unavailable('section-unavailable')
    if not all(a < b for a, b in zip(elevations, elevations[1:])):
        return _unavailable('section-unavailable')

    # At most MAX_OBJECT_ISLANDS records across all planes and no pair table.
    for i, (lower, upper) in enumerate(zip(planes, planes[1:]), 1):
        if len(upper) < 2:
            continue
        upper.sort(key=lambda row: row[0])
        for j, (box, area, padded) in enumerate(upper):
            if monotonic() >= deadline:
                return _unavailable('deadline')
            others = (row for k, row in enumerate(upper) if k != j)
            if all(_separate_boxes(padded, other[2]) for other in chain(lower, others)):
                if monotonic() >= deadline:
                    return _unavailable('deadline')
                return {'state': 'observed', 'lowerSample': i, 'upperSample': i + 1,
                        'lowerZMm': elevations[i - 1], 'upperZMm': elevations[i], 'areaMm2': area,
                        'lowerRegions': len(lower), 'upperRegions': len(upper),
                        'boundsMm': {'min': list(box[:2]), 'max': list(box[2:])}}
    return _unavailable('deadline') if monotonic() >= deadline else {'state': 'unconfirmed'}


def _sweep(vertices: np.ndarray, faces: np.ndarray, inset: float, origin, region_limit: int, *,
           single_object: bool) -> _SectionWork:
    try:
        import manifold3d as m3d

        # Mesh64 keeps placed coordinates at double precision without welding or repairing the input.
        shape = m3d.Manifold(m3d.Mesh64(np.ascontiguousarray(vertices), np.ascontiguousarray(faces, dtype=np.uint64)))
        if shape.status() != m3d.Error.NoError or shape.is_empty():
            return _sections_unavailable("sweep-unavailable")
        span = float(vertices[:, 2].max())
        islands = []
        for i in range(1, SECTION_PLANES + 1):
            z = span * i / (SECTION_PLANES + 1)
            section = shape.slice(z)
            vertices_count, contour_count = section.num_vert(), section.num_contour()
            if vertices_count > MAX_SECTION_VERTICES or contour_count > MAX_SECTION_CONTOURS:
                return _sections_unavailable("section-budget")
            # A triangle contributes at most one segment. Avoid offsetting sections with
            # extra intersections produced by clipping a pathological input.
            if not 0 < vertices_count <= len(faces) or contour_count == 0:
                return _sections_unavailable("sweep-unavailable")
            pieces = section.decompose()
            if not pieces:
                return _sections_unavailable("sweep-unavailable")
            if len(islands) + len(pieces) > MAX_OBJECT_ISLANDS:
                return _sections_unavailable("section-budget")
            islands.extend((i, z, piece) for piece in pieces)

        # Finish the original check first. An island includes its holes; do not
        # count one which only shrinks or splits. Retain only small surviving
        # cores for the optional second pass.
        candidates = []
        truncated = False
        narrow = 0
        for index, z, island in islands:
            core = island.offset(-inset, m3d.JoinType.Round, circular_segments=_ROUND_SEGMENTS)
            if core.is_empty():
                narrow += 1
            elif not truncated:
                if len(candidates) >= region_limit or not (_bounded_region(island) and _bounded_region(core)):
                    truncated = True
                else:
                    candidates.append((index, z, island, core))
    except Exception:
        # Missing/failed native operations are not evidence of either narrow or adequate features.
        return _sections_unavailable("sweep-unavailable")
    whole = {"state": "sampled", "planes": SECTION_PLANES, "examinedIslands": len(islands), "narrowIslands": narrow}
    region = (_unavailable("no-surviving-island") if narrow == len(islands)
              else partial(_localized_region, candidates, inset, m3d.JoinType.Round, origin, truncated))
    # Retain decomposition only for the single-object pilot. Comparison runs after all existing checks.
    separation = partial(_separated_region, islands, origin) if single_object else None
    return whole, region, separation


def _section_review(mesh: Mesh, world: np.ndarray, mirrored: bool, edges, component_count: int,
                    hints: dict | None, region_limit: int, *, single_object: bool) -> _SectionWork:
    if hints is None:
        return _sections_unavailable("no-profile")
    width = hints["outerWallWidthMm"]
    if width is None or not SECTION_WIDTH_MARGIN_MM < width <= MAX_MM:
        return _sections_unavailable("unsupported-width")

    directed, order, _, counts = edges
    if component_count != 1 or not (counts == 2).all():
        return _sections_unavailable("unsupported-topology")
    if not np.array_equal(directed[order[::2]], directed[order[1::2]][:, ::-1]):
        return _sections_unavailable("unsupported-topology")
    if not triangle_normals(mesh.vertices[mesh.faces])[1].all() or not _one_fan_per_vertex(mesh, order):
        return _sections_unavailable("unsupported-topology")

    # Translation doesn't affect horizontal contour erosion. Start the sampled Z span at zero.
    origin = world.min(axis=0)
    vertices = world - origin
    faces = mesh.faces[:, ::-1] if mirrored else mesh.faces
    tris = vertices[faces]
    normals = np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0])
    if not (np.linalg.norm(normals, axis=1) > 1e-12).all():
        return _sections_unavailable("unsupported-topology")
    volume = np.einsum("ij,ij->i", tris[:, 0] - vertices.mean(axis=0), normals).sum() / 6
    if volume <= 1e-12:
        return _sections_unavailable("unsupported-topology")

    # Use the smaller inset so a marginal width near the nominal threshold isn't flagged.
    return _sweep(vertices, faces, (width - SECTION_WIDTH_MARGIN_MM) / 2, origin, region_limit, single_object=single_object)


def _annotate_surface_pairs(reports, objects, meshes, parent_deadline, *, field, search, seconds, caps):
    deadline = monotonic() + seconds
    if parent_deadline is not None:
        deadline = min(deadline, parent_deadline)
    for report, obj, mesh in zip(reports, objects, meshes):
        # Invertible affine placement preserves these relations within a mesh. Keep
        # exact stored corners and face ordinals; don't compare separate objects.
        finding = search(mesh.vertices, mesh.faces, deadline=deadline,
                         max_broad_steps=caps[0] // len(meshes), max_exact_tests=caps[1] // len(meshes))
        review = {'state': finding.state, 'geometryRevision': obj['geometryRevision'], 'testedPairs': finding.exact_tests}
        if finding.triangles is not None:
            review['faceIndices'] = list(finding.triangles)
        if finding.reason is not None:
            review['reason'] = finding.reason
        report[field] = review


def _component_labels(groups, count):
    # Reuse full ordered component membership, including undisplayed rows.
    labels = np.empty(count, dtype=np.int32)
    labels[np.concatenate(groups)] = np.repeat(np.arange(len(groups), dtype=np.int32), [len(group) for group in groups])
    return labels


def _annotate_contact(reports, objects, meshes, inventories, parent_deadline):
    deadline = monotonic() + CONTACT_SOFT_SECONDS
    if parent_deadline is not None:
        deadline = min(deadline, parent_deadline)
    for report, obj, mesh, groups in zip(reports, objects, meshes, inventories):
        review = {'geometryRevision': obj['geometryRevision'], 'testedPairs': 0}
        if len(groups) == 1:
            review['state'] = 'unconfirmed'  # No pair of distinct components exists.
        elif monotonic() >= deadline:
            review.update(state='incomplete', reason='deadline')
        else:
            labels = _component_labels(groups, len(mesh.faces))
            found = find_coplanar_contact(mesh.vertices, mesh.faces, labels, deadline=deadline,
                                          max_broad_steps=MAX_CONTACT_SLAB_STEPS // len(meshes),
                                          max_exact_tests=MAX_CONTACT_TESTS // len(meshes))
            review.update(state=found.state, testedPairs=found.exact_tests)
            if found.triangles is not None:
                review.update(faceIndices=list(found.triangles), componentIndices=[int(labels[i]) for i in found.triangles],
                              contactKind=found.contact_kind)
            if found.reason is not None:
                review['reason'] = found.reason
        report['coplanarContact'] = review


def _annotate_noncoplanar_contact(reports, objects, meshes, inventories, parent_deadline):
    deadline = monotonic() + NONCOPLANAR_SOFT_SECONDS
    if parent_deadline is not None:
        deadline = min(deadline, parent_deadline)
    for report, obj, mesh, groups in zip(reports, objects, meshes, inventories):
        found = find_noncoplanar_contact(mesh.vertices, mesh.faces, deadline=deadline,
                                        max_broad_steps=MAX_NONCOPLANAR_SLAB_STEPS // len(meshes),
                                        max_exact_tests=MAX_NONCOPLANAR_TESTS // len(meshes))
        review = {'state': found.state, 'geometryRevision': obj['geometryRevision'],
                  'broadSteps': found.broad_steps, 'testedPairs': found.exact_tests}
        if found.triangles is not None:
            labels = _component_labels(groups, len(mesh.faces))
            review.update(faceIndices=list(found.triangles), componentIndices=[int(labels[i]) for i in found.triangles],
                          contactKind=found.contact_kind)
        if found.reason is not None:
            review['reason'] = found.reason
        report['noncoplanarContact'] = review


def _placed_report(objects, instances, parent_deadline, *, search, seconds):
    if len(instances) < 2:
        return {'state': 'not-applicable', 'broadSteps': 0, 'testedPairs': 0}
    deadline = monotonic() + seconds
    if parent_deadline is not None:
        deadline = min(deadline, parent_deadline)
    finding = search(instances, deadline=deadline)
    review = {'state': finding.state, 'broadSteps': finding.broad_steps, 'testedPairs': finding.exact_tests}
    if finding.triangles is not None:
        starts = list(accumulate((len(mesh.faces) for mesh, _ in instances), initial=0))
        witnesses = []
        for face in finding.triangles:
            i = bisect_right(starts, face) - 1
            obj = objects[i]
            witnesses.append({'objectId': obj['objectId'], 'geometryRevision': obj['geometryRevision'],
                              'faceIndex': face - starts[i]})
        review['witnesses'] = witnesses
    if finding.contact_kind is not None:
        review['contactKind'] = finding.contact_kind
    if finding.reason is not None:
        review['reason'] = finding.reason
    return review


def _annotate_section_separation(reports, objects, work, parent_deadline):
    for item, obj in zip(reports, objects):
        if len(objects) != 1:
            finding = _unavailable('multi-object-plate')
        elif work is None:
            finding = _unavailable(item['sectionReview']['reason'])
        elif any(item[key]['state'] != 'unconfirmed' for key in SECTION_SURFACE_FIELDS):
            # Known contact or an unfinished surface search is not a basis for this model-section cue.
            finding = _unavailable('surface-unverified')
        else:
            deadline = monotonic() + SECTION_SEPARATION_SOFT_SECONDS
            if parent_deadline is not None:
                deadline = min(deadline, parent_deadline)
            finding = work(deadline)
        item['sectionSeparation'] = {**finding, 'geometryRevision': obj['geometryRevision']}


def _horizontal_report(objects, meshes, bed, skip, parent_deadline):
    if len(objects) != 1:
        return _unavailable('multi-object-plate')
    if skip is not None:
        return _unavailable(skip)
    if bed is None:
        return _unavailable('bed-unavailable')
    obj, mesh = objects[0], meshes[0]
    deadline = monotonic() + horizontal_sample.SEARCH_SECONDS
    if parent_deadline is not None:
        deadline = min(deadline, parent_deadline)
    count = len(mesh.faces)
    if count > horizontal_sample.MAX_FACES or monotonic() >= deadline:
        return {'state': 'incomplete', 'reason': 'face-limit' if count > horizontal_sample.MAX_FACES else 'deadline',
                'examinedFaces': 0, 'startedRays': 0, 'boxVisits': 0, 'exactTests': 0}
    # Bounded index lookup only; no welding, transformation or reordering on
    # rounded world coordinates. The mesh was verified against its stored STL.
    triangles = mesh.vertices[mesh.faces].tolist()
    finding = horizontal_sample.search(triangles, obj['matrix'], bed, deadline=deadline)
    if finding['state'] == 'observed':
        finding['witness'] = {'objectId': obj['objectId'], 'geometryRevision': obj['geometryRevision'],
                              'faceIndex': finding.pop('faceIndex'), 'matrix': obj['matrix']}
    return finding


def inspect_plate(objects: list[dict], paths: dict[str, Path], hints: dict | None, *,
                  crossing_deadline=None, bed_reference=None, horizontal_skip=None) -> dict:
    """Inspect only the supplied plate: bounds, sampling and independent surface findings.

    The raised count is not a support or layer simulation. Asset and supervisor failures
    never produce a partial report; the optional searches can stop early.
    """
    need(len(objects) <= MAX_OBJECTS, f"Mesh review accepts at most {MAX_OBJECTS} placed objects")
    _preflight(objects, paths)
    meshes = []
    remaining = MAX_TRIANGLES
    for obj in objects:
        mesh = mesh_asset(obj, paths)
        remaining -= len(mesh.faces)
        need(remaining >= 0, f"Mesh review accepts at most {MAX_TRIANGLES:,} placed triangles")
        meshes.append(mesh)

    cutoff = None if hints is None else hints["firstLayerHeightMm"] + _FIRST_LAYER_TOLERANCE_MM
    result = []
    region_work = []
    separation_work = None
    inventories = []
    instances = []
    details_left = MAX_COMPONENT_DETAILS
    region_limit = LOCAL_SECTION_MAX_CHECKS // max(1, len(objects))
    for obj, mesh in zip(objects, meshes):
        transform = matrix(obj["matrix"])
        world = mesh.transformed_vertices(transform)
        instances.append((mesh, transform))
        edges = edge_data(mesh.faces)
        groups = components(mesh.faces, edges)
        inventories.append(groups)
        details = []
        for i, group in enumerate(groups[:details_left]):
            points = world[mesh.faces[group]].reshape(-1, 3)
            details.append({"id": f"c:{i}", "triangles": len(group),
                            "boundsMm": {"min": points.min(axis=0).tolist(), "max": points.max(axis=0).tolist()}})
        details_left -= len(details)
        above = None
        if cutoff is not None:
            face_z = world[mesh.faces, 2].min(axis=1)
            above = sum(bool(face_z[group].min() > cutoff) for group in groups)
        whole, region, separation_work = _section_review(mesh, world, np.linalg.det(transform[:3, :3]) < 0,
                                                          edges, len(groups), hints, region_limit,
                                                          single_object=len(objects) == 1)
        result.append({"objectId": obj["objectId"], "componentCount": len(groups), "components": details,
                       "aboveFirstLayerCount": above, "sectionReview": whole})
        region_work.append(region)
    _annotate_surface_pairs(result, objects, meshes, crossing_deadline, field='surfaceCrossing', search=find_crossing,
                            seconds=CROSSING_SOFT_SECONDS, caps=(MAX_CROSSING_SLAB_STEPS, MAX_CROSSING_TESTS))
    # Later searches don't spend the existing crossing search's time budget.
    # All optional searches respect the parent's absolute cutoff.
    deadline = monotonic() + LOCAL_SECTION_SOFT_SECONDS
    if crossing_deadline is not None:
        deadline = min(deadline, crossing_deadline)
    for report, obj, work in zip(result, objects, region_work):
        region = work(deadline) if callable(work) else work
        report["sectionResidual"] = {**region, "geometryRevision": obj["geometryRevision"]}
    _annotate_surface_pairs(result, objects, meshes, crossing_deadline, field='coplanarOverlap', search=find_coplanar_overlap,
                            seconds=COPLANAR_SOFT_SECONDS, caps=(MAX_COPLANAR_SLAB_STEPS, MAX_COPLANAR_TESTS))
    _annotate_contact(result, objects, meshes, inventories, crossing_deadline)
    report = {'method': MESH_DETAIL_METHOD, 'objects': result,
              'placedCrossing': _placed_report(objects, instances, crossing_deadline, search=find_placed_crossing,
                                              seconds=PLACED_CROSSING_SOFT_SECONDS),
              'placedCoplanar': _placed_report(objects, instances, crossing_deadline, search=find_placed_coplanar,
                                              seconds=PLACED_COPLANAR_SOFT_SECONDS),
              'placedNoncoplanarContact': _placed_report(objects, instances, crossing_deadline, search=find_placed_noncoplanar_contact,
                                                       seconds=PLACED_NONCOPLANAR_SOFT_SECONDS)}
    # Don't spend any of the established checks' time allowance on this extra search.
    _annotate_noncoplanar_contact(result, objects, meshes, inventories, crossing_deadline)
    _annotate_section_separation(result, objects, separation_work, crossing_deadline)
    report['horizontalCentroidPath'] = _horizontal_report(objects, meshes, bed_reference, horizontal_skip, crossing_deadline)
    return report
