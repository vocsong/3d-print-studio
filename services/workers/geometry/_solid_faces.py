"""Read-only planar STEP faces bound to a saved occurrence, not mesh ordinals."""

from importlib.metadata import version
from io import BytesIO
from math import isfinite
import re

import numpy as np

from . import _solid_bounds
from ._core import MAX_MM, GeometryError, digest, json_bytes

INVENTORY = 'brepPlanarFaces'
AREA = 'brepFaceArea'
MODES = (INVENTORY, AREA)
METHOD = 'occt-brep-planar-v1'
MAX_PLANAR_FACES = 128
MAX_FACE_ORDINAL = 4095  # The retained-solid verifier admits at most 4,096 native faces.
MAX_INNER_LOOPS = 4095
# Projection onto the principal plane with largest normal component bounds a valid planar trim.
MAX_AREA_MM2 = 8 * MAX_MM**2
PREVIEW_ID_PATTERN = r'^[0-9a-f]{32}$'
SOLID_REVISION_PATTERN = r'^[0-9a-f]{64}$'
HANDLE_PATTERN = r'^bf1:(0|[1-9][0-9]{0,3}):[0-9a-f]{64}$'


class PlanarFaceUnavailable(GeometryError):
    code = 'PLANAR_FACE_UNAVAILABLE'


def _require(ok, message):
    if not ok:
        raise PlanarFaceUnavailable(message)


def binding(scene, command):
    params = command['parameters']
    mode, claimed = params.get('mode'), params.get('solidRevision')
    keys = {'mode', 'solidRevision'} | ({'inventoryPreviewId', 'faceHandle'} if mode == AREA else set())
    _require(mode in MODES and set(params) == keys and isinstance(claimed, str) and re.fullmatch(SOLID_REVISION_PATTERN, claimed),
             'Choose a supported native planar measurement for one saved STEP solid.')
    if mode == AREA:
        preview, handle = params['inventoryPreviewId'], params['faceHandle']
        _require(isinstance(preview, str) and re.fullmatch(PREVIEW_ID_PATTERN, preview)
                 and isinstance(handle, str) and re.fullmatch(HANDLE_PATTERN, handle),
                 'Choose one face from the saved native planar list.')
    project, revision = command.get('projectId'), command.get('expectedRevision')
    _require(isinstance(project, str) and re.fullmatch(PREVIEW_ID_PATTERN, project)
             and type(revision) is int and 0 < revision < 2**53,
             'Open the saved project revision before measuring a native face.')
    try:
        occurrence = _solid_bounds.occurrence_binding(scene, command, claimed)
    except _solid_bounds.SolidBoundsUnavailable as error:
        raise PlanarFaceUnavailable(str(error)) from None
    return {'projectId': project, 'revision': revision, **occurrence}


def _fingerprint(face):
    from OCP.BRepTools import BRepTools
    from OCP.TopTools import TopTools_FormatVersion

    # The versioned stream keeps orientation, location, surface and both trim loops,
    # but does not contain triangle or normal caches. Never hash OCCT pointers.
    stream = BytesIO()
    BRepTools.Write_s(face.wrapped, stream, False, False, TopTools_FormatVersion.TopTools_FormatVersion_VERSION_3)
    return digest(stream.getbuffer())


def _face_row(face, ordinal, handle, transform):
    from OCP.BRepAdaptor import BRepAdaptor_Surface
    from OCP.BRepGProp import BRepGProp
    from OCP.GProp import GProp_GProps
    from OCP.TopAbs import TopAbs_FORWARD, TopAbs_REVERSED

    props = GProp_GProps()
    BRepGProp.SurfaceProperties_s(face.wrapped, props, False, False)
    centre = np.asarray(props.CentreOfMass().Coord())
    axis = np.asarray(BRepAdaptor_Surface(face.wrapped, True).Plane().Axis().Direction().Coord())
    orientation = face.wrapped.Orientation()
    _require(orientation in (TopAbs_FORWARD, TopAbs_REVERSED), 'The solid has an unsupported oriented face.')
    if orientation == TopAbs_REVERSED:
        axis = -axis
    matrix = transform[:3, :3]
    world_centre = matrix @ centre + transform[:3, 3]
    # The transported outward normal and plane-area ratio work for reflections as well.
    covector = np.linalg.solve(matrix.T, axis)
    length = float(np.linalg.norm(covector))
    _require(isfinite(length) and length > 0, 'The placed face has an invalid normal.')
    area = props.Mass() * abs(float(np.linalg.det(matrix))) * length
    inner = len(face.Wires()) - 1
    _require(all(-MAX_MM <= v <= MAX_MM for v in world_centre) and isfinite(area) and 0 < area <= MAX_AREA_MM2
             and 0 <= inner <= MAX_INNER_LOOPS, 'The placed planar face is outside the supported limits.')
    return {'handle': handle, 'ordinal': ordinal, 'centroidMm': world_centre.tolist(),
            'normal': (covector / length).tolist(), 'innerLoops': inner}, area


def measure(obj, assets, saved, params):
    try:
        native, placed, family, transform = _solid_bounds.verified_solid(obj, assets)
        _solid_bounds.placed_bounds(placed)
        faces = [(ordinal, face) for ordinal, face in enumerate(native.Faces()) if face.geomType() == 'PLANE']
        _require(0 < len(faces) <= MAX_PLANAR_FACES, 'This solid has no supported planar faces or exceeds the 128-face list limit.')
        fingerprints = [_fingerprint(face) for _, face in faces]
        _require(len(set(fingerprints)) == len(faces), 'The retained planar faces do not have distinct native identities.')
        fingerprint_context = [METHOD, version('cadquery-ocp'), saved]
        rows = []
        for (ordinal, face), fingerprint in zip(faces, fingerprints, strict=True):
            signature = digest(json_bytes([*fingerprint_context, ordinal, fingerprint]))
            handle = f'bf1:{ordinal}:{signature}'
            if params['mode'] == AREA and handle != params['faceHandle']:
                continue
            row, area = _face_row(face, ordinal, handle, transform)
            if params['mode'] == AREA:
                return {'surface': 'brep', 'family': family, 'inventoryPreviewId': params['inventoryPreviewId'],
                        'face': row, 'areaMm2': area}
            rows.append(row)
        _require(params['mode'] == INVENTORY, 'The selected face no longer matches this solid. List planar faces again.')
        return {'surface': 'brep', 'family': family, 'faces': rows}
    except PlanarFaceUnavailable:
        raise
    except _solid_bounds.SolidBoundsUnavailable as error:
        raise PlanarFaceUnavailable(str(error)) from None
    except Exception:
        raise PlanarFaceUnavailable('Could not verify the saved native faces. Use mesh measurement or restore the original STEP solid.') from None
