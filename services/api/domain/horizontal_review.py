"""Parent-side contract and bounded replay for an optional saved-face witness."""

import os
from hashlib import sha256
from pathlib import Path
import stat
import struct
from time import monotonic

from services.api.core import ApiError
from services.workers import horizontal_sample as sample
from services.workers.stored_mesh import STL_FACE_RECORD, STL_HEADER, STL_PREFIX_BYTES

FIELD = 'horizontalCentroidPath'
WORK = ('examinedFaces', 'startedRays', 'boxVisits', 'exactTests')


def scope_reason(objects, bed):
    if len(objects) != 1:
        return 'multi-object-plate'
    source = objects[0]
    if (source.get('kind') != 'mesh' or source.get('assembly') or source.get('printable', True) is not True
            or source.get('objectType', 'model') != 'model'
            or source.get('vendorPartRole', 'normal_part') not in ('normal_part', 'normal', 'model')):
        return 'not-ordinary-mesh'
    return 'bed-unavailable' if bed is None else None


def _is_matrix(value):
    return (isinstance(value, list) and len(value) == 16
            and all(type(n) in (int, float) and -1_000_000 <= n <= 1_000_000 for n in value)
            and value[12:] == [0, 0, 0, 1])


def valid(finding, source, face_count, component_count, scope):
    if not isinstance(finding, dict):
        return False
    if scope is not None:
        return finding == {'state': 'unavailable', 'reason': scope}
    state = finding.get('state')
    fields = set(finding)
    if state == 'unavailable':
        return (face_count <= sample.MAX_FACES and fields == {'state', 'reason'}
                and finding['reason'] in ('surface-unverified', 'outside-bed'))
    if state not in ('observed', 'unconfirmed', 'incomplete'):
        return False
    expected = {'state', *WORK}
    expected |= {'witness'} if state == 'observed' else {'reason'} if state == 'incomplete' else set()
    if fields != expected or any(type(finding[k]) is not int or finding[k] < 0 for k in WORK):
        return False
    examined, rays, boxes, exact = (finding[k] for k in WORK)
    if face_count > sample.MAX_FACES:
        return state == 'incomplete' and finding['reason'] == 'face-limit' and not any((examined, rays, boxes, exact))
    if (examined > face_count or rays > min(examined, sample.MAX_RAYS)
            or boxes > min(rays * (face_count - 1), sample.MAX_BOX_VISITS)
            or exact > min(boxes, sample.MAX_EXACT_TESTS) or exact < max(0, rays - 1)):
        return False
    # An interrupted preparation may not yet have checked eligibility. Once a
    # scan starts, however, a checked single component is necessary.
    if (examined or state != 'incomplete') and (component_count != 1 or face_count < 4):
        return False
    if state == 'incomplete':
        reason = finding['reason']
        return (reason == 'deadline'
                or (reason == 'ray-budget' and rays == sample.MAX_RAYS < examined and exact >= rays)
                or (reason == 'box-budget' and boxes == sample.MAX_BOX_VISITS < rays * (face_count - 1))
                or (reason == 'exact-budget' and exact == sample.MAX_EXACT_TESTS < boxes))
    if state == 'unconfirmed':
        return examined == face_count and exact >= rays
    witness = finding['witness']
    if not isinstance(witness, dict) or set(witness) != {'objectId', 'geometryRevision', 'faceIndex', 'matrix'}:
        return False
    ordinal = witness['faceIndex']
    return (rays > 0 and boxes >= face_count + rays - 2 and type(ordinal) is int and 0 <= ordinal < face_count
            and examined == ordinal + 1 and witness['objectId'] == source['objectId']
            and witness['geometryRevision'] == source['geometryRevision'] and _is_matrix(witness['matrix'])
            and witness['matrix'] == source['matrix'])


def _ordered_triangles(path, count, sha):
    # Re-read the bounded, workspace-resolved mesh after supervised computation.
    # Hash the exact same buffer used for readback, not a separate validation read.
    expected = STL_PREFIX_BYTES + count * STL_FACE_RECORD.size
    flags = os.O_RDONLY | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NONBLOCK', 0) | getattr(os, 'O_NOFOLLOW', 0)
    try:
        before = path.lstat()
        reparse = getattr(before, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
        if not stat.S_ISREG(before.st_mode) or reparse or before.st_size != expected:
            raise ValueError
        with os.fdopen(os.open(path, flags), 'rb') as stream:
            opened = os.fstat(stream.fileno())
            if not stat.S_ISREG(opened.st_mode) or not os.path.samestat(before, opened) or opened.st_size != expected:
                raise ValueError
            data = stream.read(expected + 1)
        if (len(data) != expected or not data.startswith(STL_HEADER) or sha256(data).hexdigest() != sha
                or struct.unpack_from('<I', data, len(STL_HEADER))[0] != count):
            raise ValueError
    except (OSError, ValueError):
        raise ApiError('ASSET_INTEGRITY', 'The stored mesh changed during this review. No report was saved.', 409) from None
    return [(row[3:6], row[6:9], row[9:12]) for row in STL_FACE_RECORD.iter_unpack(memoryview(data)[STL_PREFIX_BYTES:])]


def verify_witness(finding, source, count, path, bed, cutoff, checkpoint):
    if finding['state'] != 'observed':
        return finding
    checkpoint()
    deadline = min(cutoff, monotonic() + sample.REPLAY_SECONDS)
    if monotonic() >= deadline:
        return {'state': 'unavailable', 'reason': 'replay-deadline'}
    triangles = _ordered_triangles(Path(path), count, source['geometryRevision'])
    try:
        verified = sample.replay(triangles, source['matrix'], bed, finding['witness']['faceIndex'], deadline=deadline)
    except ValueError:
        verified = False
    checkpoint()
    if verified is None:
        return {'state': 'unavailable', 'reason': 'replay-deadline'}
    if verified is not True:
        raise ApiError('INVALID_OUTPUT', 'The sampled face did not match the saved mesh and nominal bed reference.', 422)
    return finding
