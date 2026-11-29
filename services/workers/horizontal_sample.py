"""Exact, bounded centroid-to-bed sampling of one saved ordered triangle mesh.

A witness means only that one closed segment meets no other saved triangle.
The surface preconditions do not establish embeddedness, air, or support needs.
"""

from collections.abc import Sequence
from dataclasses import dataclass
from math import isfinite, isnan
from struct import Struct, error as StructError
from time import monotonic

MAX_FACES = 1024
MAX_RAYS = 32
MAX_BOX_VISITS = 8192
MAX_EXACT_TESTS = 1024
SEARCH_SECONDS = 0.15
REPLAY_SECONDS = 0.10
FOUNDATION_REASONS = frozenset(("surface-unverified", "outside-bed"))

_LOCAL_SCALE = 1 << 149  # Includes the smallest positive binary32 subnormal.
_FLOAT32_POINT = Struct("<3f")
_Point = tuple[int, int, int]
_Triangle = tuple[_Point, _Point, _Point]
_Box = tuple[int, int, int, int, int, int]
_Ray = tuple[tuple[int, int], int]  # Tripled XY, unscaled further in Z.


class _Incomplete(Exception):
    pass


class _Unavailable(Exception):
    pass


@dataclass(slots=True)
class _Work:
    examined: int = 0
    rays: int = 0
    boxes: int = 0
    exact: int = 0

    def report(self, state, **fields) -> dict:
        return {
            "state": state, "examinedFaces": self.examined, "startedRays": self.rays,
            "boxVisits": self.boxes, "exactTests": self.exact, **fields,
        }


@dataclass(slots=True)
class _Surface:
    faces: list[tuple[_Triangle, _Box]]
    plane: int
    parity: int


def _expired(deadline: float | None) -> bool:
    return deadline is not None and monotonic() >= deadline


def _checkpoint(deadline: float | None) -> None:
    if _expired(deadline):
        raise _Incomplete("deadline")


def _face_count(triangles) -> int:
    try:
        count = len(triangles)
    except TypeError:
        raise _Unavailable("surface-unverified") from None
    if count > MAX_FACES:
        raise _Incomplete("face-limit")
    if not count:
        raise _Unavailable("surface-unverified")
    return count


def _det(ax, ay, bx, by):
    return ax * by - ay * bx


def _cross(a: _Point, b: _Point) -> _Point:
    x, y, z = a
    u, v, w = b
    return (y * w - z * v, z * u - x * w, x * v - y * u)


def _sub(a: _Point, b: _Point) -> _Point:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _dot(a: _Point, b: _Point) -> int:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _welded_surface(triangles, count: int, deadline: float | None) -> tuple[list[_Point], list[_Point]]:
    index = {}
    local = []
    faces = []
    uses = {}
    volume6 = 0

    def weld(point) -> int:
        x, y, z = point
        key = (x, y, z)
        if any(type(v) not in (int, float) for v in key):
            raise ValueError("Expected numeric STL corners")
        prior = index.get(key)
        if prior is not None:
            return prior
        if not all(isfinite(v) for v in key) or _FLOAT32_POINT.unpack(_FLOAT32_POINT.pack(*key)) != key:
            raise ValueError("Expected finite stored binary32 corners")
        vertex = len(local)
        index[key] = vertex  # Numeric equality welds +0.0 to -0.0, nothing else approximately.
        local.append(tuple(n * (_LOCAL_SCALE // d) for n, d in (v.as_integer_ratio() for v in key)))
        return vertex

    for i in range(count):
        _checkpoint(deadline)
        try:
            a, b, c = triangles[i]
            u, v, w = weld(a), weld(b), weld(c)
        except (TypeError, ValueError, OverflowError, StructError, IndexError, KeyError):
            raise _Unavailable("surface-unverified") from None
        p, q, r = local[u], local[v], local[w]
        normal = _cross(_sub(q, p), _sub(r, p))
        if normal == (0, 0, 0):
            raise _Unavailable("surface-unverified")
        volume6 += _dot(p, normal)
        faces.append((u, v, w))
        for slot, edge in enumerate(((u, v), (v, w), (w, u))):
            if edge in uses:
                raise _Unavailable("surface-unverified")
            uses[edge] = 3 * i + slot
    if volume6 <= 0:
        raise _Unavailable("surface-unverified")

    # Each directed edge occurs once and has exactly one reverse. Store the
    # opposing corner (face ordinal * 3 + corner slot) for adjacency and fans.
    opposite = [0] * len(uses)
    for (u, v), corner in uses.items():
        _checkpoint(deadline)
        twin = uses.get((v, u))
        if twin is None:
            raise _Unavailable("surface-unverified")
        opposite[corner] = twin

    seen_faces = bytearray(count)
    seen_faces[0] = connected = 1
    pending = [0]
    while pending:
        _checkpoint(deadline)
        start = 3 * pending.pop()
        for twin in opposite[start:start + 3]:
            other = twin // 3
            if not seen_faces[other]:
                seen_faces[other] = 1
                connected += 1
                pending.append(other)
    if connected != count:
        raise _Unavailable("surface-unverified")

    # The edge opposite of v->u, followed by the next corner in that face,
    # rotates to another outgoing edge at v. Exactly one cycle must cover v.
    visited = bytearray(len(opposite))
    seen_vertices = bytearray(len(local))
    for first in range(len(opposite)):
        _checkpoint(deadline)
        if visited[first]:
            continue
        face, slot = divmod(first, 3)
        vertex = faces[face][slot]
        if seen_vertices[vertex]:
            raise _Unavailable("surface-unverified")
        seen_vertices[vertex] = 1
        corner = first
        while not visited[corner]:
            _checkpoint(deadline)
            visited[corner] = 1
            face, slot = divmod(opposite[corner], 3)
            corner = 3 * face + (slot + 1) % 3
    return local, faces


def _binary64(values, size: int, name: str) -> tuple[float, ...]:
    if not isinstance(values, Sequence) or len(values) != size:
        raise ValueError(f"Expected {size} saved numbers for {name}")
    result = []
    for value in values:
        if type(value) not in (int, float):
            raise ValueError(f"Expected finite binary64 numbers for {name}")
        try:
            n = float(value)
        except OverflowError:
            raise ValueError(f"Expected finite binary64 numbers for {name}") from None
        if not isfinite(n) or n != value:
            raise ValueError(f"Expected finite binary64 numbers for {name}")
        result.append(n)
    return tuple(result)


def _affine_and_bed(transform, bed):
    matrix = _binary64(transform, 16, "transform")
    if matrix[12:] != (0, 0, 0, 1):
        raise ValueError("Expected an affine last row")
    if not isinstance(bed, dict) or not {"min", "max"} <= bed.keys():
        raise ValueError("Expected min and max bed bounds")
    lo = _binary64(bed["min"], 3, "bed minimum")
    hi = _binary64(bed["max"], 3, "bed maximum")
    if not all(-1_000_000 <= a <= b <= 1_000_000 for a, b in zip(lo, hi, strict=True)):
        raise ValueError("Expected ordered bed bounds within ±1,000,000")

    # Use one lattice for placed vertices and bed. Denominators of finite
    # binary64 values are powers of two; the largest is their common multiple.
    # Rows multiply local lattice coordinates; translations carry its scale too.
    ratios = [v.as_integer_ratio() for v in (*matrix[:12], *lo, *hi[:2])]
    scale = max(d for _, d in ratios)
    a, b, c, tx, d, e, f, ty, g, h, i, tz, *bounds = (n * (scale // den) for n, den in ratios)
    det = _dot((a, b, c), _cross((d, e, f), (g, h, i)))
    if not det:
        raise ValueError("Singular affine transform")
    rows = ((a, b, c, tx * _LOCAL_SCALE), (d, e, f, ty * _LOCAL_SCALE), (g, h, i, tz * _LOCAL_SCALE))
    return rows, (1 if det > 0 else -1), tuple(n * _LOCAL_SCALE for n in bounds)


def _prepare(triangles, count: int, transform, bed, deadline: float | None) -> _Surface:
    _checkpoint(deadline)
    rows, parity, (x0, y0, plane, x1, y1) = _affine_and_bed(transform, bed)
    local, faces = _welded_surface(triangles, count, deadline)

    placed = []
    for x, y, z in local:
        _checkpoint(deadline)
        px, py, pz = (a * x + b * y + c * z + t for a, b, c, t in rows)
        # By convexity this tests the full surface against these half-spaces.
        # The nominal high Z is validated, but is not a barrier to the sample.
        if not (x0 <= px <= x1 and y0 <= py <= y1 and pz >= plane):
            raise _Unavailable("outside-bed")
        placed.append((px, py, pz))

    prepared = []
    for a, b, c in faces:
        _checkpoint(deadline)
        face = (placed[a], placed[b], placed[c])
        xs, ys, zs = zip(*face, strict=True)
        box = (3 * min(xs), 3 * max(xs), 3 * min(ys), 3 * max(ys), min(zs), max(zs))
        prepared.append((face, box))
    return _Surface(prepared, plane, parity)


def _centroid_ray(face: _Triangle, plane: int, parity: int) -> _Ray | None:
    (ax, ay, az), (bx, by, bz), (cx, cy, cz) = face
    if not plane < az == bz == cz:
        return None
    # The exact placed normal has only a Z component on a horizontal face.
    # A reflection reverses the saved winding but not the intended outward side.
    if parity * _det(bx - ax, by - ay, cx - ax, cy - ay) >= 0:
        return None
    return ((ax + bx + cx, ay + by + cy), az)


def _blocks_vertical(triangle: _Triangle, xy3: tuple[int, int], lo_z: int, hi_z: int) -> bool:
    """Closed cut at xy3 / 3, with all corners and Z endpoints on one lattice.

    The triangle has nonzero 3-D area, and lo_z <= hi_z. Zero projected
    area is allowed. Keep the centroid thirds and cut weights as integers.
    """
    (ax, ay, az), (bx, by, bz), (cx, cy, cz) = triangle
    ux, uy = bx - ax, by - ay
    vx, vy = cx - ax, cy - ay
    qx, qy = xy3[0] - 3 * ax, xy3[1] - 3 * ay
    area = _det(ux, uy, vx, vy)
    if area:
        d = 3 * area
        b = _det(qx, qy, vx, vy)
        c = _det(ux, uy, qx, qy)
        if d < 0:
            d, b, c = -d, -b, -c
        a = d - b - c
        if min(a, b, c) < 0:
            return False
        z_num = a * az + b * bz + c * cz
        return lo_z * d <= z_num <= hi_z * d

    # Noncollinearity in 3-D rules out a projection that is a single point.
    if ux == uy == 0:
        ux, uy = vx, vy
    if _det(ux, uy, qx, qy):
        return False
    axis = 0 if ux else 1  # This coordinate varies along the projected line.
    s = [3 * p[axis] - xy3[axis] for p in triangle]
    z = (az, bz, cz)
    cut = [(zi, 1) for si, zi in zip(s, z, strict=True) if si == 0]
    for i, j in ((0, 1), (1, 2), (2, 0)):
        if s[i] * s[j] < 0:
            di, dj = abs(s[i]), abs(s[j])
            cut.append((dj * z[i] + di * z[j], di + dj))

    # The vertical slice is convex, with extrema at its edge intersections.
    return (any(num >= lo_z * den for num, den in cut)
            and any(num <= hi_z * den for num, den in cut))


def _clear(surface: _Surface, own: int, ray: _Ray, work: _Work, max_boxes: int, max_exact: int,
           deadline: float | None) -> bool:
    xy3, hi_z = ray
    x3, y3 = xy3
    lo_z = surface.plane
    for j, (face, (x0, x1, y0, y1, z0, z1)) in enumerate(surface.faces):
        if j == own:
            continue
        _checkpoint(deadline)
        if work.boxes >= max_boxes:
            raise _Incomplete("box-budget")
        work.boxes += 1
        if not (x0 <= x3 <= x1 and y0 <= y3 <= y1 and z0 <= hi_z and lo_z <= z1):
            continue
        _checkpoint(deadline)
        if work.exact >= max_exact:
            raise _Incomplete("exact-budget")
        work.exact += 1
        if _blocks_vertical(face, xy3, lo_z, hi_z):
            return False
    return True


def search(triangles, transform, bed, *, deadline: float | None = None, max_rays: int = MAX_RAYS,
           max_boxes: int = MAX_BOX_VISITS, max_exact: int = MAX_EXACT_TESTS) -> dict:
    """Return the first observed face ordinal, or a bounded nonpositive result.

    Input order is saved STL order; ``transform`` is a flat row-major affine.
    ``deadline`` is an absolute monotonic cutoff, or None for work caps only.
    Work counters are top-level and exclude preparation; unavailable has none.
    """
    for value, cap in ((max_rays, MAX_RAYS), (max_boxes, MAX_BOX_VISITS), (max_exact, MAX_EXACT_TESTS)):
        if type(value) is not int or not 0 <= value <= cap:
            raise ValueError("Search budgets must be integers within the helper's caps")
    if deadline is not None and isnan(deadline):
        raise ValueError("Invalid search deadline")

    work = _Work()
    try:
        _checkpoint(deadline)
        count = _face_count(triangles)
        surface = _prepare(triangles, count, transform, bed, deadline)
        for i, (face, _) in enumerate(surface.faces):
            _checkpoint(deadline)
            work.examined += 1
            ray = _centroid_ray(face, surface.plane, surface.parity)
            if ray is None:
                continue
            _checkpoint(deadline)
            if work.rays >= max_rays:
                raise _Incomplete("ray-budget")
            work.rays += 1
            if _clear(surface, i, ray, work, max_boxes, max_exact, deadline):
                _checkpoint(deadline)
                return work.report("observed", faceIndex=i)
        _checkpoint(deadline)
        return work.report("unconfirmed")
    except _Unavailable as exc:
        if _expired(deadline):
            return work.report("incomplete", reason="deadline")
        return {"state": "unavailable", "reason": str(exc)}
    except _Incomplete as exc:
        reason = str(exc)
        return work.report("incomplete", reason="deadline" if reason == "deadline" or _expired(deadline) else reason)


def replay(triangles, transform, bed, face_index, *, deadline: float | None) -> bool | None:
    """Recheck one saved face against the same surface guards and closed cut.

    True means the witness passed, False means invalid or blocked, and None
    means the absolute monotonic cutoff prevented completion. No other rays
    are replayed; MAX_FACES - 1 fits both other-face visit and exact-test caps.
    """
    if deadline is not None and isnan(deadline):
        raise ValueError("Invalid replay deadline")
    try:
        _checkpoint(deadline)
        count = _face_count(triangles)
        if type(face_index) is not int or not 0 <= face_index < count:
            _checkpoint(deadline)
            return False
        surface = _prepare(triangles, count, transform, bed, deadline)
        _checkpoint(deadline)
        ray = _centroid_ray(surface.faces[face_index][0], surface.plane, surface.parity)
        result = ray is not None and _clear(surface, face_index, ray, _Work(), MAX_BOX_VISITS, MAX_EXACT_TESTS, deadline)
        _checkpoint(deadline)
        return result
    except _Incomplete as exc:
        return None if str(exc) == "deadline" or _expired(deadline) else False
    except (_Unavailable, ValueError):
        return None if _expired(deadline) else False
