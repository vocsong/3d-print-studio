"""Schemas shared by the editor, the AI catalogue, and the worker validator."""

from __future__ import annotations

import copy
import re
from decimal import Decimal

from ._core import MAX_MM, MAX_OBJECTS, need, number
from . import _solid_faces
from ._solid_bounds import MODE as SOLID_BOUNDS_MODE
from ._solids import FIT_COUPON_RANGES, MAX_DIM, MIN_DIM, PRIMITIVES, SKETCHES, TEMPLATES


def num(low=-MAX_MM, high=MAX_MM):
    return {"type": "number", "minimum": low, "maximum": high}


def integer(low, high):
    return {"type": "integer", "minimum": low, "maximum": high}


def string(limit=96, pattern=None):
    return {"type": "string", "minLength": 1, "maxLength": limit, **({"pattern": pattern} if pattern else {})}


def choice(*values):
    return {"type": "string", "enum": list(values)}


def arr(item, minimum, maximum, unique=False):
    return {"type": "array", "items": item, "minItems": minimum, "maxItems": maximum,
            **({"uniqueItems": True} if unique else {})}


def vec(n=3, item=None):
    return arr(item or num(), n, n)


def props(properties=None, required=()):
    return {"type": "object", "properties": properties or {}, "required": list(required), "additionalProperties": False}


def dimensions(keys):
    return props({k: dim for k in keys}, keys)


def by_type(name, kinds, dimensions_field, dimension_schemas, other, **extras):
    return {"oneOf": [props({name: choice(kind), dimensions_field: schema, **other}, (name, dimensions_field) if not extras else (name,))
                      for kind, schema in zip(kinds, dimension_schemas)]}


ID = string(pattern=r"^[A-Za-z0-9_.:-]+$")
HEX = string(9, r"^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$")
name = string(120)
dim = num(MIN_DIM, MAX_DIM)
flag = {"type": "boolean"}
place = {"origin": vec(), "name": name, "plateId": ID}
text = string(32, r"^[A-Za-z0-9 ._-]+$")
surface = {"name": name, "origin": vec(), "depth": dim, "pixelSize": num(0.02, 100), "mode": choice("raise", "recess")}
hole = {"start": vec(), "axis": vec(), "diameter": dim, "depth": dim}
REGISTRY: dict[str, dict] = {}


def op(key, title, schema, *, selections=("object", "part"), count=(1, MAX_OBJECTS), topology="unchanged", kinds=("mesh", "parametric", "imported_solid"), note=""):
    REGISTRY[key] = {
        "id": key, "operation": key, "name": title, "parameterSchema": schema,
        "selectionKinds": list(selections), "minimumSelections": count[0], "maximumSelections": count[1], "geometryKinds": list(kinds),
        "units": {"length": "mm", "angle": "deg", "space": "world unless noted"},
        "topologyEffect": topology, "computationLimits": {"maxObjects": MAX_OBJECTS, "maxTrianglesPerObject": 250000},
        "outputChecks": ["finite affine transform", "bounded dimensions"] + (["closed positive volume for solid operations"] if topology == "changes" else []),
        "invalidationRules": "Clear active face annotations and report unresolved layers for topology changes." if topology == "changes" else "No remapping required for unchanged faces.",
        "description": note,
    }


op("move", "Move", props({"offset": vec()}, ("offset",)))
op("rotate", "Rotate", props({"degrees": vec(item=num(-3600, 3600)), "pivot": vec()}, ("degrees",)))
op("scale", "Scale", props({"factors": vec(item=num(0.0001, 1000)), "pivot": vec()}, ("factors",)))
op("mirror", "Mirror", props({"axis": choice("x", "y", "z"), "pivot": vec()}, ("axis",)))
op("setTransform", "Set Transform", props({"matrix": vec(16)}, ("matrix",)))
op("duplicate", "Duplicate", props({"offset": vec(), "plateId": ID, "name": name}))
op("center", "Center on Bed", props({"point": vec(2)}), note="Center selected objects jointly per plate without changing their Z positions.")
op("dropToBed", "Drop to Bed", props())
op("arrange", "Arrange", props({"bedSize": vec(2, dim), "spacing": num(0, 100), "margin": num(0, 100)}, ("bedSize",)),
   note="Deterministic shelf packing on one fully selected plate; bed XY starts at zero.")
op("delete", "Delete", props(), topology="deletes")
op("measure", "Measure", props({"points": arr(vec(), 2, 2), "bedSize": vec(3, dim)}), count=(0, MAX_OBJECTS),
   selections=("object", "part", "face_set"), note="Approximate mesh bounds, distance and selected triangle area; optional bed fit.")
# Preserve the default form schema for old SPAs and assistant proposals. Only
# the explicit Workspace mode submits this separately validated parameter set.
REGISTRY["measure"]["measurementModes"] = {
    SOLID_BOUNDS_MODE: props({"mode": choice(SOLID_BOUNDS_MODE), "solidRevision": string(64, r"^[a-f0-9]{64}$")},
                            ("mode", "solidRevision")),
    _solid_faces.INVENTORY: props({"mode": choice(_solid_faces.INVENTORY), "solidRevision": string(64, _solid_faces.SOLID_REVISION_PATTERN)},
                                  ("mode", "solidRevision")),
    _solid_faces.AREA: props({"mode": choice(_solid_faces.AREA), "solidRevision": string(64, _solid_faces.SOLID_REVISION_PATTERN),
                             "inventoryPreviewId": string(32, _solid_faces.PREVIEW_ID_PATTERN),
                             "faceHandle": string(73, _solid_faces.HANDLE_PATTERN)},
                            ("mode", "solidRevision", "inventoryPreviewId", "faceHandle")),
}
op("createPrimitive", "Create Primitive", by_type("shape", PRIMITIVES, "dimensions", [dimensions(p) for p in PRIMITIVES.values()], place), count=(0, 0))
op("extrude", "Extrude Constrained Sketch", by_type("sketch", SKETCHES, "dimensions", [dimensions((*p, "height")) for p in SKETCHES.values()], place), count=(0, 0))
op("createTemplate", "Create Template", by_type("template", TEMPLATES, "parameters", [props({k: integer(0, 8) if k == "dividers" else dim for k in p}) for p in TEMPLATES.values()], place, optional_parameters=True), count=(0, 0))
coupon_fields = {key: {**num(*bounds), "multipleOf": 0.01} for key, bounds in FIT_COUPON_RANGES.items()}
op("createFitCoupon", "Create Fit Coupon", props({**coupon_fields, **place}, coupon_fields), count=(0, 0),
   note="Choose a peg diameter and diametral clearance in 0.01 mm increments. The hole diameter is their sum. Nominal dimensions are not a prediction of printed fit.")
named_dimensions = {k: integer(0, 8) if k == "dividers" else dim for k in sorted({k for t in TEMPLATES.values() for k in t})}
op("setParameters", "Change Named Dimensions", props({"parameters": props({**named_dimensions, **coupon_fields})}, ("parameters",)),
   count=(1, 1), topology="changes", kinds=("parametric",))
op("patternHoles", "Pattern Holes", props({**hole, "count": integer(1, 16), "offset": vec()}, (*hole, "count", "offset")), count=(1, 1), topology="changes", kinds=("parametric",),
   note="Stored feature in object-local coordinates, independent of placement.")
op("edgeTreatment", "Fillet or Chamfer Vertical Box Edges", props({"type": choice("fillet", "chamfer"), "size": dim}, ("type", "size")),
   count=(1, 1), topology="changes", kinds=("parametric",), note="CadQuery; first feature of a box/rectangle extrusion only.")
op("planeCut", "Plane Cut", props({"point": vec(), "normal": vec(), "keep": choice("positive", "negative", "both")}, ("point", "normal")), count=(1, 1), topology="changes")
op("splitComponents", "Split Components", props(), count=(1, 1), topology="changes")
op("removeComponents", "Remove Components", props({"componentIds": arr(string(12, r"^c:(0|[1-9][0-9]{0,5})$"), 1, 128, unique=True)}, ("componentIds",)),
   count=(1, 1), topology="changes", note="Component IDs c:<index>, sorted by first triangle in each edge-connected component.")
op("boolean", "Boolean", props({"type": choice("union", "difference", "intersection"), "keepTools": flag}, ("type",)), count=(2, 8), topology="changes",
   note="First ordered selection is the target, subsequent selections are tools on the same plate, consumed unless kept.")
op("addHole", "Drill Cylindrical Hole", props(hole, tuple(hole)), count=(1, 1), topology="changes")
op("cutout", "Cut Rectangular Opening", props({"origin": vec(), "dimensions": dimensions(PRIMITIVES["box"])}, ("origin", "dimensions")), count=(1, 1), topology="changes")
op("addBase", "Add Rectangular Base", props({"thickness": dim, "margin": num(0, 100), "overlap": num(0.001, 5)}, ("thickness",)), count=(1, 1), topology="changes")
op("addText", "Add, Raise or Recess Text", props({**surface, "text": text}, ("text", "depth", "pixelSize")), count=(0, 1), topology="changes",
   note="Built-in uppercase 5×7 bitmap font. For attached text the extrusion must overlap the model.")
op("addRelief", "Add, Raise or Recess Bitmap Relief", props({**surface, "rows": arr(string(64, r"^[01]+$"), 1, 64)}, ("rows", "depth", "pixelSize")),
   count=(0, 1), topology="changes", note="Pure array of 0/1 rows, not a path or image URL.")
op("repair", "Repair Mesh", props({"fixNormals": flag, "fillSmallHoles": flag, "minComponentFaces": integer(1, 1000)}), count=(1, 1), kinds=("mesh",), topology="changes",
   note="Preview-first; removes degenerate/duplicate faces and optionally fills triangle/quad holes. Not general reconstruction.")
op("remesh", "Simplify Manifold Mesh", props({"tolerance": num(0.0001, 2)}, ("tolerance",)), count=(1, 1), kinds=("mesh",), topology="changes")
op("upsertFilament", "Set Logical Filament", props({"filamentId": ID, "name": name, "material": name, "color": HEX}, ("filamentId", "material", "color")), count=(0, 0))
op("assignFilament", "Assign Logical Filament", props({"filamentId": {"oneOf": [ID, {"type": "null"}]}}, ("filamentId",)))
op("paintFaces", "Paint Faces", props({"layer": choice("filament", "support", "seam"), "filamentId": ID, "value": choice("enforce", "block"), "clear": flag}, ("layer",)),
   selections=("face_set",), note="Face IDs f:<triangle index> bound to the selected geometry revision. Support and seam are project-only pending verified slicer mapping.")
op("reducePalette", "Reduce to Logical Palette", props({"filamentIds": arr(ID, 1, 4, unique=True), "mapDisplayColors": flag, "allowMaterialChange": flag}, ("filamentIds",)),
   note="Maps existing assignments and optional display colours; does not use texture images or estimate purge.")
op("mapTexturePalette", "Map Texture to Filaments", props({"filamentIds": arr(ID, 1, 4, unique=True)}, ("filamentIds",)),
   selections=("object",), count=(1, 1), kinds=("mesh",), note="Sample the retained display texture on one mesh. Review a project-only colour draft; native slicing of face paint is not verified.")
op("discardUnresolvedAnnotations", "Acknowledge Lost Annotations", props())


def operations() -> list[dict]:
    return copy.deepcopy(list(REGISTRY.values()))


def validate(value, schema: dict, field: str = "parameters") -> None:
    if "oneOf" in schema:
        from ._core import GeometryError
        for case in schema["oneOf"]:
            try:
                validate(value, case, field)
                return
            except GeometryError:
                pass
        raise GeometryError(f"Invalid {field}; does not match a supported parameter variant")
    nt = schema["type"]
    if nt == "object":
        need(isinstance(value, dict), f"Invalid {field}; expected a parameter object")
        known = schema["properties"]
        need(set(schema["required"]) <= value.keys() <= known.keys(), f"Missing or unknown fields in {field}")
        for key, entry in value.items():
            validate(entry, known[key], field + "." + key)
    elif nt == "array":
        need(isinstance(value, list) and schema["minItems"] <= len(value) <= schema["maxItems"], f"Invalid length for {field}")
        for entry in value:
            validate(entry, schema["items"], field)
        if schema.get("uniqueItems"):
            need(len(value) == len(set(value)), f"Duplicate value in {field}")
    elif nt == "string":
        need(isinstance(value, str), f"Invalid {field}; expected text")
        if "enum" in schema:
            need(value in schema["enum"], f"Invalid option for {field}")
        else:
            need(schema["minLength"] <= len(value) <= schema["maxLength"] and value.isprintable()
                 and ("pattern" not in schema or re.fullmatch(schema["pattern"], value)), f"Invalid text for {field}")
    elif nt == "integer":
        need(type(value) is int and schema["minimum"] <= value <= schema["maximum"], f"Invalid integer for {field}")
    elif nt == "number":
        number(value, field, schema["minimum"], schema["maximum"])
        if (step := schema.get("multipleOf")) is not None:
            need(Decimal(str(value)) % Decimal(str(step)) == 0, f"Invalid {field}; use {step:g} mm increments")
    elif nt == "boolean":
        need(type(value) is bool, f"Invalid boolean for {field}")
    else:
        need(value is None, f"Expected null for {field}")
