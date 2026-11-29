"""Geometry checks for synthetic slicer references, not for admitting production jobs."""

from collections import defaultdict

from services.api.adapters.slicers.package import CORE, MODEL, PROD, _apply, _model, _transform, finite, natural, need

CORNER_TOLERANCE_MM = .025


def _check_cuboid(node, bounds, place):
    """Check both halves of each outward box face, regardless of diagonal or order."""
    lo, hi = bounds
    vertices, triangles = node.find(CORE + 'mesh')
    need(len(triangles) == 12, 'Expected one twelve-face cuboid')
    snapped = []
    for vertex in vertices:
        point = place(tuple(finite(vertex.get(axis), -1e6, 1e6) for axis in 'xyz'))
        corners = [tuple(i for i, edge in enumerate((a, b)) if abs(p - edge) <= CORNER_TOLERANCE_MM)
                   for p, a, b in zip(point, lo, hi, strict=True)]
        need(all(len(k) == 1 for k in corners), 'Reference vertex does not match a placed cuboid corner')
        snapped.append(tuple(k[0] for k in corners))
    sides = defaultdict(list)
    for triangle in triangles:
        a, b, c = [snapped[natural(triangle.get(f'v{i}'), hi=len(snapped) - 1)] for i in (1, 2, 3)]
        need(len({a, b, c}) == 3, 'Reference face collapses at the placed cuboid corners')
        matches = [i for i in range(3) if a[i] == b[i] == c[i]]
        need(len(matches) == 1, 'Reference triangle is not on a cuboid side')
        axis = matches[0]
        u, v = (axis + 1) % 3, (axis + 2) % 3
        cross = (b[u] - a[u]) * (c[v] - a[v]) - (b[v] - a[v]) * (c[u] - a[u])
        need(cross == 2 * a[axis] - 1, 'Reference triangle is not outward wound')
        sides[axis, a[axis]].append({(p[u], p[v]) for p in (a, b, c)})
    need(len(sides) == 6, 'Reference cuboid is missing a side')
    for pairs in sides.values():
        need(len(pairs) == 2 and len(pairs[0] | pairs[1]) == 4, 'Reference cuboid side is incomplete or duplicated')
        p, q = sorted(pairs[0] & pairs[1])
        need(p[0] != q[0] and p[1] != q[1], 'Reference triangles do not tile their cuboid side')


def check_placed_cuboids(pkg, bounds_in_build_order):
    """After meshes() has checked structure and relationships, check placed faces."""
    objects, build = _model(pkg, MODEL, input_only=False)
    checked_models = {MODEL}
    for item, bounds in zip(build, bounds_in_build_order, strict=True):
        node = objects[natural(item.get('objectid'), 1, 999_999_999)]
        outer = _transform(item.get('transform'))
        inner = _transform(None)
        if (components := node.find(CORE + 'components')) is not None:
            component = components[0]
            name = component.get(PROD + 'path')[1:]
            part_id = natural(component.get('objectid'), 1, 999_999_999)
            parts, _ = _model(pkg, name, input_only=False)
            need(set(parts) == {part_id}, 'Unexpected unused component resources')
            node = parts[part_id]
            inner = _transform(component.get('transform'))
            checked_models.add(name)
        _check_cuboid(node, bounds, lambda p: _apply(outer, _apply(inner, p)))
    need(checked_models == {name for name in pkg.names if name.casefold().endswith('.model')},
         'Unexpected extra model parts in the reference')
