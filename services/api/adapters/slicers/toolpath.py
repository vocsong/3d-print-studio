"""Strict reader of the pinned Bambu P2S generated layer body, not a firmware emulator."""

from dataclasses import dataclass
from io import BytesIO
import math
import re

from .errors import SliceError
from .package import finite, natural, need

DIALECT = "bambu-p2s-gcode-v1"
MAX_SEGMENTS = 200_000
MAX_LAYERS = 3_000
_EPS = 0.005  # printed G-code coordinates are rounded
_NUMBER = r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)"
_PARAM = re.compile(rf"([XYZEFIJP])({_NUMBER})\Z")
_TOOL = re.compile(r"T([0-9]{1,5})\Z")
_OBJECT_MASK = re.compile(r"[A-Za-z0-9+/]{11}=\Z")
_SECTIONS = {"EXECUTABLE_BLOCK_START": ("header", "startup"), "MACHINE_START_GCODE_END": ("startup", "body"),
             "MACHINE_END_GCODE_START": ("body", "shutdown"), "EXECUTABLE_BLOCK_END": ("shutdown", "end")}
_M_BODY = frozenset("M73 M73.2 M104 M105 M106 M107 M140 M142 M190 M204 M205 M220 M221 M400 M622 M622.1 M623 M971 M981 M991 M1002 M1003 M1004".split())
_COLUMNS = ["x0", "y0", "z0", "x1", "y1", "z1", "feature", "filamentId", "objectId"]


@dataclass(frozen=True)
class Envelope:
    high: tuple[float, float, float]

    def contains(self, p):
        return all(-_EPS <= x <= ceiling + _EPS for x, ceiling in zip(p, self.high))


def _where(points, envelope):
    if any(not envelope.contains(p) for p in points):
        raise SliceError("out_of_envelope", "The generated layer toolpath falls outside the approved build envelope.")


def _number_params(words):
    params = {}
    for word in words:
        match = _PARAM.fullmatch(word)
        need(match and match[1] not in params, "Unsupported motion parameter")
        params[match[1]] = finite(match[2], -1e8, 1e8)
    return params


def _arc(start, end, p, clockwise, envelope):
    # I/J are offsets from the start; Marlin P1 with no XY is a full spiral lift.
    need(set(p) <= set("XYZEFIJP") and ("I" in p or "J" in p), "Unsupported arc definition")
    turns = p.get("P", 0)
    need(turns in (0, 1) and (turns == 0 or not ({"X", "Y"} & p.keys())), "Unsupported arc turn count")
    i, j = p.get("I", 0.0), p.get("J", 0.0)
    cx, cy = start[0] + i, start[1] + j
    radius = math.hypot(i, j)
    need(0 < radius <= 512 and abs(math.hypot(end[0] - cx, end[1] - cy) - radius) <= 0.01,
         "Arc end is not on its circle")
    a0, a1 = math.atan2(-j, -i), math.atan2(end[1] - cy, end[0] - cx)
    sense = -1 if clockwise else 1
    span = math.tau if start[:2] == end[:2] else ((a1 - a0) * sense) % math.tau or math.tau

    def point(angle, fraction):
        return (cx + radius * math.cos(angle), cy + radius * math.sin(angle),
                start[2] + (end[2] - start[2]) * fraction)

    # Validate cardinal extrema as well as endpoints, independent of preview tessellation.
    for angle in (0, math.pi / 2, math.pi, math.pi * 1.5):
        offset = ((angle - a0) * sense) % math.tau
        if offset <= span:
            _where([point(angle, offset / span)], envelope)
    steps = math.ceil(span / (math.pi / 12))  # ≤ 15 degrees per displayed chord
    return [point(a0 + sense * span * k / steps, k / steps) for k in range(1, steps)] + [end]


def _parse(data, envelope, plate, version, *, expected_objects):
    need(0 < len(data) <= 32 * 1024**2, "Invalid G-code length")
    layer_count = None
    layers, legend = [], ["Travel"]
    layer = None
    z = thickness = None
    pos = [None, None, None]
    relative_xyz = False
    relative_e = None
    current_e, active_tool, object_id = 0.0, None, None
    object_ids = set()
    total = deposit = layer_deposit = 0
    feature = None
    seen_header = saw_shutdown_tool = False
    section = "header"
    for index, raw_line in enumerate(BytesIO(data)):
        need(index < 800_000 and len(raw_line) <= 32768 and b"\x00" not in raw_line, "G-code exceeds parser limits")
        command, _, comment = raw_line.decode("utf-8").partition(";")
        command, comment = command.strip(), comment.strip()
        if comment.startswith("BambuStudio ") and section == "header":
            need(not seen_header and comment == f"BambuStudio {version}", "Unexpected G-code producer")
            seen_header = True
        if comment.startswith("total layer number:") and section == "header":
            need(layer_count is None, "Duplicate layer total")
            layer_count = natural(comment.partition(":")[2].strip(), 1, MAX_LAYERS)
        if comment in _SECTIONS:
            old, new = _SECTIONS[comment]
            need(section == old and not command, "Unexpected executable block boundary")
            section = new
            continue
        if command.startswith("T"):
            tool = _TOOL.fullmatch(command)
            need(tool and not saw_shutdown_tool and ((section in {"startup", "body", "shutdown"} and tool[1] == "0")
                          or (section == "shutdown" and tool[1] == "65535")), "Unexpected filament tool index")
            saw_shutdown_tool = tool[1] == "65535"
            active_tool = None if saw_shutdown_tool else 1
            continue
        if section != "body":
            need(not command or section in {"startup", "shutdown"}, "Command outside executable block")
            continue
        if comment == "CHANGE_LAYER":
            need(len(layers) < MAX_LAYERS and (layer is None or layer_deposit > 0), "Missing or too many printed layers")
            layer = {"index": len(layers), "segments": []}
            layers.append(layer)
            z = thickness = feature = object_id = None
            layer_deposit = 0
        elif comment.startswith("Z_HEIGHT:"):
            need(layer is not None and z is None, "Unexpected layer height")
            z = finite(comment.partition(":")[2].strip(), 0.001, envelope.high[2] + _EPS)
            need(len(layers) == 1 or z > layers[-2]["z"], "Layer Z did not increase")
            layer["z"] = z
        elif comment.startswith("LAYER_HEIGHT:"):
            need(layer is not None and z is not None, "Unexpected layer thickness")
            height = finite(comment.partition(":")[2].strip(), 0.001, 1.0)
            if thickness is None:
                thickness = height
                layer["height"] = thickness
            else:
                # The pinned dialect also emits effective bead height for individual features (e.g. bridge).
                need(feature is not None, "Duplicate layer thickness")
        elif comment.startswith("FEATURE:"):
            feature = comment.partition(":")[2].strip()
            need(0 < len(feature) <= 64 and feature.isprintable(), "Invalid feature label")
        elif comment.startswith("OBJECT_ID:"):
            object_id = natural(comment.partition(":")[2].strip(), hi=999_999_999)
        if not command:
            continue
        opcode, *words = command.split()
        if opcode in _M_BODY:
            continue  # only known non-motion body commands of the pinned variant
        if opcode in {"M624", "M625", "M639"}:
            # Pinned multi-object marker dialect. It carries object masks, not coordinates.
            need(not words if opcode == "M625" else len(words) == 1 and _OBJECT_MASK.fullmatch(words[0]),
                 "Unsupported object marker")
            continue
        if opcode in {"G17", "G21", "G90", "G91", "M82", "M83"}:
            need(not words, "Unexpected modal arguments")
            if opcode in {"G90", "G91"}:
                relative_xyz = opcode == "G91"
            elif opcode in {"M82", "M83"}:
                relative_e = opcode == "M83"
            continue
        if opcode == "G92":
            p = _number_params(words)
            need(set(p) == {"E"}, "Unsupported position reset")
            current_e = p["E"]
            continue
        need(opcode in {"G0", "G1", "G2", "G3"}, "Unrecognized command in the layer body")
        p = _number_params(words)
        need(p and p.get("F", 1) > 0, "Invalid motion")
        arc = opcode in {"G2", "G3"}
        need(arc or not (set(p) - set("XYZEF")), "Unexpected parameter on a linear move")
        change = 0.0
        if "E" in p:
            need(relative_e is not None, "Unestablished extrusion mode")
            change = p["E"] if relative_e else p["E"] - current_e
            current_e = current_e + change
        end = pos.copy()
        for axis, name in enumerate("XYZ"):
            if name in p:
                need(not relative_xyz or pos[axis] is not None, "Unknown origin for relative move")
                end[axis] = p[name] + (pos[axis] if relative_xyz else 0)
            if end[axis] is not None and not -_EPS <= end[axis] <= envelope.high[axis] + _EPS:
                raise SliceError("out_of_envelope", "The generated layer toolpath falls outside the approved build envelope.")
        spatial = arc or end != pos
        depositing = change > 1e-7 and spatial
        known = None not in pos and None not in end
        need(not arc or known, "Arc position is unknown")
        if depositing:
            need(known and layer is not None and z is not None and thickness is not None
                 and active_tool == 1 and feature not in {None, "Custom", "Travel"}
                 and abs(pos[2] - z) <= 0.02 and abs(end[2] - z) <= 0.02,
                 "Unrecognized or unlocated deposited toolpath")
            need(arc or pos[:2] != end[:2], "No XY movement in a deposited segment")
            deposit += 1
            layer_deposit += 1
            if object_id is not None:
                object_ids.add(object_id)
        if spatial and known and layer is not None and z is not None:
            points = _arc(pos, end, p, opcode == "G2", envelope) if arc else [end]
            label = feature if depositing else "Travel"
            if label not in legend:
                need(len(legend) < 128, "Too many feature labels")
                legend.append(label)
            total += len(points)
            if total > MAX_SEGMENTS:
                raise SliceError("preview_limit", "The layer preview exceeds its segment limit.")
            start = pos
            for point in points:
                layer["segments"].append([*(round(q, 5) for q in (*start, *point)), legend.index(label),
                                          1 if depositing else None, object_id])
                start = point
        elif arc:
            _arc(pos, end, p, opcode == "G2", envelope)
        pos = end
    need(seen_header and saw_shutdown_tool and section == "end" and layer_count == len(layers) and layer_deposit > 0,
         "Missing, empty or truncated layer toolpath")
    need(len(object_ids) == expected_objects, "Missing or ambiguous object IDs in deposited toolpaths")
    return {"schemaVersion": 1, "dialect": DIALECT, "units": "mm", "plate": plate, "coordinateSpace": "machine",
            "legend": legend, "segmentColumns": _COLUMNS, "layers": layers,
            "segmentCount": total, "depositionMoveCount": deposit}


def parse(data, envelope, plate, version, *, expected_objects):
    try:
        return _parse(data, envelope, plate, version, expected_objects=expected_objects)
    except (ValueError, KeyError, TypeError, OverflowError) as exc:
        raise SliceError("toolpath_invalid", "The generated layer toolpath is empty, truncated, or uses an unsupported format.") from exc
