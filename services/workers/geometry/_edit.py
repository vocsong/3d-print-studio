"""Execute one validated command against an immutable data-only scene."""

from __future__ import annotations

import copy
from collections import Counter, defaultdict
from pathlib import Path

import numpy as np

from ._catalog import REGISTRY, validate
from ._core import (
    FACE_LAYERS, IDENTITY, MAX_ANNOTATIONS, MAX_OBJECTS, MAX_SCENE_FACES, Artifacts, GeometryError,
    Mesh, annotation_count, bounds_fields, components, digest, face_index, finding, flat, geometry_report,
    identifier, json_bytes, label, material_type, matrix, mesh_asset, need, new_object, require_scene, rgba, stl_bytes,
    valid_annotations,
)
from . import _solid_bounds, _solid_faces
from ._solids import (
    FIT_COUPON, FIT_COUPON_RANGES, affine_rotation, cylinder, evaluate_graph, fit_coupon_dimensions,
    fit_coupon_facts, is_fit_coupon, manifold, primitive, relief, solid, solid_hole, solid_mesh,
    template_dimensions, text_rows,
)
from ._step import brep_mesh, load_solid, store_solid
from ._three_mf import unresolved


class StaleSelection(GeometryError):
    code = "STALE_GEOMETRY_SELECTION"


class SliceIncompatible(GeometryError):
    code = "GEOMETRY_SLICE_REVIEW_REQUIRED"


def validate_slice_scene(scene: dict, plate: str | None = None) -> None:
    """Fail closed for print-relevant annotations a geometry-only slicer would drop."""
    objs, plates, _ = require_scene(scene)
    need(plate is None or (isinstance(plate, str) and plate in plates), "Unknown plate")
    chosen = list(plates.values()) if plate is None else [plates[plate]]
    for p in chosen:
        logical = set()
        for oid in p["objectIds"]:
            obj = objs[oid]
            if obj.get("vendorPartRole"):
                raise SliceIncompatible("Imported modifier is not supported by the slicing adapter; review or remove it.")
            if not obj.get("printable", True):
                continue
            if obj.get("objectType", "model") != "model":
                raise SliceIncompatible("This 3MF object role cannot be passed to a geometry-only slicer.")
            for rec in unresolved(obj.get("unresolvedAnnotations", [])):
                if any(key in rec["counts"] for key in ("faceFilaments", "support", "seam", "vendor")):
                    raise SliceIncompatible("Print annotations were invalidated by a topology change; review before slicing.")
            ann = obj.get("annotations", {})
            if any(ann.get(key) for key in ("faceFilaments", "support", "seam", "vendor")):
                raise SliceIncompatible("The geometry-only slicer cannot apply the selected plate's face assignments or paint.")
            logical.add(obj.get("filamentId"))
        if len(logical) > 1:
            raise SliceIncompatible("The geometry-only slicer cannot route multiple object filament assignments on one plate.")


def placed_volume(local_volume: float | None, transform: np.ndarray) -> float | None:
    # A reflection changes handedness, not physical volume. It cannot make an
    # invalid local mesh valid. Work from the report, with no new triangle pass.
    return None if local_volume is None else local_volume * abs(float(np.linalg.det(transform[:3, :3])))


class Edit:
    def __init__(self, scene, command, assets, out):
        need(isinstance(command, dict) and isinstance(command.get("operation"), str) and command["operation"] in REGISTRY,
             "Unregistered geometry operation")
        self.scene = copy.deepcopy(scene)
        self.scene.pop("_files", None)
        for field in ("changes", "invalidated", "diagnostics", "measurements", "paletteReview"):
            self.scene.pop(field, None)
        self.scene.setdefault("preservation", {"schemaVersion": 1, "format": "scene", "features": []})
        if not isinstance(self.scene["preservation"], dict):
            self.scene["preservation"] = {"schemaVersion": 1, "format": "scene", "features": []}
        self.objects, self.plates, self.filaments = require_scene(self.scene)
        self.object_plates = {oid: pid for pid, p in self.plates.items() for oid in p["objectIds"]}
        self.assets, self.output = assets, Artifacts(out)
        self.meshes = {}
        self.invalidated: set[str] = set()
        self.diagnostics: list[dict] = []
        self.op = command["operation"]
        need(self.op != "mapTexturePalette" or command.get("source") == "user", "Texture mapping requires a direct user edit")
        self.params = command.get("parameters", {})
        spec = REGISTRY[self.op]
        mode = self.params.get("mode") if self.op == "measure" and isinstance(self.params, dict) else None
        self.solid_mode = mode if mode in (_solid_bounds.MODE, *_solid_faces.MODES) else None
        validate(self.params, spec["measurementModes"][self.solid_mode] if self.solid_mode else spec["parameterSchema"])
        self.solid_binding = (_solid_faces.binding(self.scene, command) if self.solid_mode in _solid_faces.MODES
                              else _solid_bounds.binding(self.scene, command) if self.solid_mode else None)
        self.salt = identifier(command.get("commandId", self.op), "command ID")
        self.created = 0
        self.selections = []
        ids = set()
        records = command.get("selections", [])
        need(isinstance(records, list) and spec["minimumSelections"] <= len(records) <= spec["maximumSelections"],
             "Selection count does not match the operation")
        for selection in records:
            need(isinstance(selection, dict), "Invalid selection")
            oid = identifier(selection.get("objectId"), "object ID")
            obj = self.objects.get(oid)
            if obj is None or selection.get("geometryRevision") != obj["geometryRevision"]:
                raise StaleSelection("Selection is stale: reload and reselect from current geometry revision")
            need(oid not in ids and obj["kind"] in spec["geometryKinds"], "Duplicate object selection or unsupported geometry kind")
            ids.add(oid)
            k = selection.get("kind", "object")
            need(k in spec["selectionKinds"], "Operation does not accept this selection kind")
            elements = selection.get("elementIds", [])
            need(isinstance(elements, list) and len(elements) <= MAX_ANNOTATIONS, "Invalid selection element IDs")
            if k == "object":
                need(not elements, "Object selection must not contain element IDs")
            elif k == "part":
                need(obj.get("partId") is not None and elements == [obj["partId"]], "Part does not match selected geometry")
            else:
                need(bool(elements), "Face selection is empty")
                n = len(self.mesh(obj).faces)
                for fid in elements:
                    face_index(fid, n)
                need(len(elements) == len(set(elements)), "Duplicate selected face ID")
            self.selections.append((obj, elements if k == "face_set" else []))

    def mesh(self, obj):
        oid = obj["objectId"]
        if oid not in self.meshes:
            self.meshes[oid] = mesh_asset(obj, self.assets)
        mesh = self.meshes[oid]
        valid_annotations(obj, len(mesh.faces), self.filaments)
        return mesh

    def new_id(self):
        while True:
            self.created += 1
            oid = "obj-" + digest(json_bytes([self.salt, self.op, self.created]))[:24]
            if oid not in self.objects:
                return oid

    def append(self, obj, plate=None):
        pid = plate if plate is not None else next(iter(self.plates))
        need(pid in self.plates, "Unknown destination plate")
        need(len(self.objects) < MAX_OBJECTS, "Scene object limit exceeded")
        oid = obj["objectId"]
        self.plates[pid]["objectIds"].append(oid)
        self.object_plates[oid] = pid
        self.objects[oid] = obj
        self.scene["objects"].append(obj)

    def delete(self, obj):
        oid = obj["objectId"]
        self.scene["objects"].remove(obj)
        self.plates[self.object_plates.pop(oid)]["objectIds"].remove(oid)
        del self.objects[oid]
        self.invalidated.add(f"{oid}:selection")
        for k in FACE_LAYERS:
            if obj.get("annotations", {}).get(k):
                self.invalidated.add(f"{oid}:{k}")

    def placement(self, obj, transform):
        m = matrix(flat(transform))
        obj.update(bounds_fields(self.mesh(obj), m))
        obj["matrix"] = flat(m)

    def placement_command(self):
        p, op = self.params, self.op
        if op == "center":
            groups = defaultdict(list)
            for o, _ in self.selections:
                groups[self.object_plates[o["objectId"]]].append(o)
            point = np.asarray(p.get("point", [0, 0]))
            for group in groups.values():
                b = [bounds_fields(self.mesh(obj), matrix(obj["matrix"]))["bounds"] for obj in group]
                dx = point - (np.min([a[0][:2] for a in b], axis=0) + np.max([a[1][:2] for a in b], axis=0)) / 2
                for obj in group:
                    m = matrix(obj["matrix"])
                    m[:2, 3] += dx
                    self.placement(obj, m)
            return
        if op == "arrange":
            first = self.selections[0][0]["objectId"]
            plate = self.plates[self.object_plates[first]]
            all_by_id = {o["objectId"]: o for o, _ in self.selections}
            need(set(plate["objectIds"]) == set(all_by_id), "Arrange needs all objects from one plate")
            margin, spacing = p.get("margin", 2.0), p.get("spacing", 2.0)
            bed_x, bed_y = p["bedSize"]
            x = y = margin
            row = 0.0
            for oid in plate["objectIds"]:
                obj = all_by_id[oid]
                m = matrix(obj["matrix"])
                lo, hi = np.asarray(bounds_fields(self.mesh(obj), m)["bounds"])
                width, depth, _ = hi - lo
                if x + width + margin > bed_x:
                    x, y, row = margin, y + row + spacing, 0.0
                need(x + width + margin <= bed_x and y + depth + margin <= bed_y, "Objects do not fit the bed with requested spacing")
                m[:3, 3] += np.array([x, y, 0]) - lo
                self.placement(obj, m)
                x += width + spacing
                row = max(row, depth)
            return
        for obj, _ in self.selections:
            m = matrix(obj["matrix"])
            current = bounds_fields(self.mesh(obj), m)
            if op == "duplicate":
                clone = copy.deepcopy(obj)
                clone.pop("assembly", None)
                clone["objectId"] = self.new_id()
                clone["parentObjectId"] = obj["objectId"]
                clone["name"] = p.get("name", label(obj["name"] + " copy"))
                if "partId" in clone:
                    clone["partId"] = "part-" + clone["objectId"]
                m[:3, 3] += p.get("offset", [10, 10, 0])
                self.placement(clone, m)
                self.append(clone, p.get("plateId", self.object_plates[obj["objectId"]]))
            elif op in ("move", "dropToBed", "setTransform"):
                if op == "move":
                    m[:3, 3] += p["offset"]
                elif op == "dropToBed":
                    m[2, 3] -= current["bounds"][0][2]
                else:
                    m = matrix(p["matrix"])
                self.placement(obj, m)
            else:
                if op == "rotate":
                    r = affine_rotation(p["degrees"])
                elif op == "scale":
                    r = np.diag(p["factors"])
                else:
                    r = np.eye(3)
                    i = "xyz".index(p["axis"])
                    r[i, i] = -1
                pivot = np.asarray(p.get("pivot", np.mean(current["bounds"], axis=0)))
                m[:3, :3] = r @ m[:3, :3]
                m[:3, 3] = pivot + r @ (m[:3, 3] - pivot)
                self.placement(obj, m)

    def measure(self):
        if self.solid_binding is not None:
            obj = self.objects[self.solid_binding["objectId"]]
            if self.solid_mode in _solid_faces.MODES:
                method, measured = _solid_faces.METHOD, _solid_faces.measure(obj, self.assets, self.solid_binding, self.params)
            else:
                method, measured = _solid_bounds.METHOD, _solid_bounds.measure(obj, self.assets)
            self.scene["measurements"] = {"mode": self.solid_mode, "method": method, "objects": [{**self.solid_binding, **measured}]}
            return
        vals = []
        for obj, elements in self.selections:
            m = matrix(obj["matrix"])
            mesh = self.mesh(obj)
            result = {"objectId": obj["objectId"], **bounds_fields(mesh, m), "surface": "orderedMesh"}
            if elements:
                vertices = mesh.transformed_vertices(m)
                points = vertices[mesh.faces[[face_index(i, len(mesh.faces)) for i in elements]]]
                result["selectedAreaMm2"] = float(np.linalg.norm(np.cross(points[:, 1] - points[:, 0], points[:, 2] - points[:, 0]), axis=1).sum() / 2)
            if "bedSize" in self.params:
                lo, hi = np.asarray(result["bounds"])
                result["fitsBed"] = bool((lo >= -1e-7).all() and (hi <= np.asarray(self.params["bedSize"]) + 1e-7).all())
            vals.append(result)
        self.scene["measurements"] = {"objects": vals}
        if "points" in self.params:
            a, b = np.asarray(self.params["points"])
            self.scene["measurements"]["distanceMm"] = float(np.linalg.norm(a - b))
        else:
            need(bool(vals), "Measure needs a selection or two points")

    def unresolved_from(self, obj, *, clear=True):
        prior = unresolved(obj.get("unresolvedAnnotations", []))
        old = obj.get("annotations", {})
        counts = {k: len(old[k]) for k in FACE_LAYERS if old.get(k)}
        if clear:
            obj.pop("annotations", None)
            obj.pop("unresolvedAnnotations", None)
        if counts:
            prior.append({"geometryRevision": obj["geometryRevision"], "counts": counts, "reason": self.op})
        return prior

    def lost(self, obj, records):
        if not records:
            return
        grouped = {}
        for item in records:
            g = grouped.setdefault(item["geometryRevision"], {"geometryRevision": item["geometryRevision"], "counts": {}, "reason": item["reason"]})
            for k, n in item["counts"].items():
                g["counts"][k] = min(MAX_ANNOTATIONS, g["counts"].get(k, 0) + n)
        need(len(grouped) <= 32, "Review existing invalidated annotations before further topology changes")
        obj["unresolvedAnnotations"] = list(grouped.values())
        layers = sorted({k for rec in records for k in rec["counts"]})
        self.invalidated.update(f"{obj['objectId']}:{k}" for k in layers)
        self.diagnostics.append({"code": "ANNOTATIONS_UNRESOLVED", "severity": "warning", "objectId": obj["objectId"], "layers": layers,
                                 "message": "Faces were not remapped. Review or discard the unresolved annotations before slicing."})
        features = self.scene["preservation"].setdefault("features", [])
        if not any(item.get("feature") == "faceAnnotations" and item.get("status") == "invalidated" for item in features):
            finding(self.scene, "faceAnnotations", "invalidated", "Topology edits may invalidate paint and surface annotations; review unresolved layers.")

    def replace_geometry(self, obj, mesh, transform=None, *, graph=None, native=None, extra_lost=(), face_counts=None):
        original_revision = obj["geometryRevision"]
        old_mesh = self.mesh(obj)
        m = matrix(obj["matrix"])
        before = {**bounds_fields(old_mesh, m), **geometry_report(old_mesh)}
        new_revision = digest(stl_bytes(mesh))
        if new_revision != original_revision or extra_lost:
            self.invalidated.add(f"{obj['objectId']}:selection")
            records = [*self.unresolved_from(obj), *extra_lost]
            self.lost(obj, records)
            if obj.pop("textureAssetId", None) is not None:
                self.invalidated.add(f"{obj['objectId']}:texture")
                finding(self.scene, "textureMapping", "invalidated", "Texture-to-face correspondence was not carried across the edit.")
        if graph is not None:
            obj["kind"] = "parametric"
            obj["featureGraph"] = graph
        else:
            obj.pop("featureGraph", None)
            obj["kind"] = "imported_solid" if native is not None else "mesh"
        if native is None:
            obj.pop("solidAssetId", None)
            obj.pop("solidRevision", None)
        else:
            store_solid(obj, native, self.output)
        if transform is not None:
            obj["matrix"] = flat(transform)
        self.meshes[obj["objectId"]] = mesh
        self.store_graph_or_mesh(obj, mesh)
        after = {"dimensions": obj["dimensions"], "bounds": obj["bounds"], **obj["geometryReport"]}
        change = {"code": "GEOMETRY_CHANGE", "severity": "info", "objectId": obj["objectId"],
                  "before": before, "after": after, "faceDelta": len(mesh.faces) - len(old_mesh.faces)}
        if self.op in ("repair", "removeComponents", "remesh"):
            change["operation"] = self.op
            before["placedVolumeMm3"] = placed_volume(before["volumeMm3"], m)
            after["placedVolumeMm3"] = placed_volume(after["volumeMm3"], m if transform is None else matrix(obj["matrix"]))
            # Limited repair and subset removal know their exact edits. Simplification
            # has no face correspondence; its net count is all we report.
            if face_counts is not None:
                change.update(face_counts)
        self.diagnostics.append(change)

    def store_graph_or_mesh(self, obj, mesh):
        self.output.mesh(obj, mesh, self.filaments)
        graph = obj.get("featureGraph")
        if is_fit_coupon(graph):
            report = obj["geometryReport"]
            need(report["watertight"] and report["components"] == 2, "Fit coupon needs two separate closed pieces")
            report["fitCoupon"] = fit_coupon_facts(graph["parameters"])

    def create_graph(self):
        p = self.params
        if self.op == "createPrimitive":
            base, kind, d = "primitive", p["shape"], p["dimensions"]
        elif self.op == "extrude":
            base, kind, d = "extrude", p["sketch"], p["dimensions"]
        elif self.op == "createFitCoupon":
            base, kind = "template", FIT_COUPON
            d = fit_coupon_dimensions({key: p[key] for key in FIT_COUPON_RANGES})
        else:
            base, kind = "template", p["template"]
            d = template_dimensions(kind, p.get("parameters", {}))
        graph = {"schemaVersion": 1, "base": base, "type": kind, "parameters": d, "features": []}
        mesh = evaluate_graph(graph)
        m = IDENTITY.copy()
        m[:3, 3] = p.get("origin", [0, 0, 0])
        default_name = "Fit coupon" if kind == FIT_COUPON and base == "template" else kind.capitalize()
        obj = new_object(self.new_id(), p.get("name", default_name), kind="parametric", transform=m)
        obj["featureGraph"] = graph
        self.store_graph_or_mesh(obj, mesh)
        self.append(obj, p.get("plateId"))
        self.meshes[obj["objectId"]] = mesh

    def change_graph(self):
        obj, _ = self.selections[0]
        graph = copy.deepcopy(obj.get("featureGraph"))
        need(isinstance(graph, dict), "Object has no editable application feature graph")
        if self.op == "setParameters":
            patch = self.params["parameters"]
            need(bool(patch) and patch.keys() <= graph["parameters"].keys(), "Unknown named parameter for this graph")
            graph["parameters"].update(patch)
        else:
            graph["features"].append({"operation": self.op, "parameters": self.params})
        self.replace_geometry(obj, evaluate_graph(graph), graph=graph)

    def component_edit(self, obj, meshes, transform):
        need(bool(meshes) and len(meshes) + len(self.objects) - 1 <= MAX_OBJECTS, "Operation produced no parts or too many parts")
        records = self.unresolved_from(obj, clear=False)
        baseline = {k: copy.deepcopy(obj[k]) for k in ("filamentId", "displayColor", "objectType", "printable", "vendorPartRole") if k in obj}
        self.replace_geometry(obj, meshes[0], transform)
        for i, mesh in enumerate(meshes[1:], 2):
            part = new_object(self.new_id(), label(f"{obj['name']} ({i})"), transform=transform)
            part.update(baseline)
            part["parentObjectId"] = obj["objectId"]
            part["partId"] = "part-" + part["objectId"]
            self.lost(part, records)
            self.output.mesh(part, mesh, self.filaments)
            self.append(part, self.object_plates[obj["objectId"]])
            self.meshes[part["objectId"]] = mesh

    def mesh_edit(self):
        p, op = self.params, self.op
        if op in ("addText", "addRelief"):
            rows = text_rows(p["text"]) if op == "addText" else p["rows"]
            name = "Text" if op == "addText" else "Relief"
            self.diagnostics.append({"code": "RELIEF_FEATURE_SIZE", "severity": "info", "nominalStrokeMm": p["pixelSize"],
                                     "depthMm": p["depth"], "message": "Check the nominal feature sizes against the active print profile."})
            tool = relief(rows, p["pixelSize"], p["depth"], p.get("origin", [0, 0, 0]))
            if not self.selections:
                need(p.get("mode", "raise") == "raise", "Recessing requires an object")
                mesh = solid_mesh(tool)
                obj = new_object(self.new_id(), p.get("name", name))
                self.output.mesh(obj, mesh, self.filaments)
                self.append(obj)
                self.meshes[obj["objectId"]] = mesh
                return
            obj, _ = self.selections[0]
            target = solid(self.mesh(obj).world(matrix(obj["matrix"])))
            overlap = (target ^ tool).volume()
            need(overlap > 1e-10, "Relief must overlap the object's surface")
            shape = target - tool if p.get("mode", "raise") == "recess" else target + tool
            need(abs(shape.volume() - target.volume()) > 1e-10, "Relief did not change the solid")
            self.replace_geometry(obj, solid_mesh(shape), IDENTITY)
            return
        obj, _ = self.selections[0]
        mesh = self.mesh(obj)
        m = matrix(obj["matrix"])
        if op in ("splitComponents", "removeComponents"):
            if op == "splitComponents":
                groups = components(mesh.faces)
                need(2 <= len(groups) <= MAX_OBJECTS, "Split needs two or more bounded connected components")
                self.component_edit(obj, [mesh.subset(g) for g in groups], m)
            else:
                groups = components(mesh.faces)
                removed = {int(cid[2:]) for cid in p["componentIds"]}
                need(max(removed) < len(groups) and len(removed) < len(groups), "Missing component or removing all geometry")
                keep = np.sort(np.concatenate([g for i, g in enumerate(groups) if i not in removed]))
                self.replace_geometry(obj, mesh.subset(keep), face_counts={"addedFaces": 0, "removedFaces": len(mesh.faces) - len(keep)})
            return
        if op == "repair":
            repaired, counts = repair(mesh, p)
            self.replace_geometry(obj, repaired, face_counts=counts)
            self.diagnostics.append({"code": "REPAIR_SUMMARY", "severity": "info", "objectId": obj["objectId"], **counts,
                                     "message": "Limited mesh cleanup; watertightness is not proof of printability."})
            return
        if op == "remesh":
            self.replace_geometry(obj, solid_mesh(solid(mesh).simplify(p["tolerance"])))
            return
        if op == "addHole" and obj["kind"] == "imported_solid":
            cq, shape = load_solid(obj, self.assets)
            native = solid_hole(cq, shape, m, p)
            self.replace_geometry(obj, brep_mesh(native), native=native)
            return
        target = solid(mesh.world(m))
        if op == "planeCut":
            n = np.asarray(p["normal"])
            norm = np.linalg.norm(n)
            need(norm >= 1e-8, "Cut plane normal must be nonzero")
            n = n / norm
            positive, negative = target.split_by_plane(n.tolist(), float(n @ np.asarray(p["point"])))
            need(not positive.is_empty() and not negative.is_empty(), "Cut plane must intersect the interior")
            keep = p.get("keep", "both")
            shapes = [positive, negative] if keep == "both" else [positive if keep == "positive" else negative]
            self.component_edit(obj, [solid_mesh(a) for a in shapes], IDENTITY)
            return
        if op == "boolean":
            m3d = manifold()
            operators = {"union": m3d.OpType.Add, "difference": m3d.OpType.Subtract, "intersection": m3d.OpType.Intersect}
            others = [other for other, _ in self.selections[1:]]
            need(all(self.object_plates[other["objectId"]] == self.object_plates[obj["objectId"]] for other in others),
                 "Boolean operands must be on the same plate")
            need(all(o.get("printable", True) and o.get("objectType", "model") == "model" for o, _ in self.selections),
                 "Boolean operands must be printable model geometry")
            shapes = [solid(self.mesh(o).world(matrix(o["matrix"]))) for o in others]
            result = solid_mesh(m3d.Manifold.batch_boolean([target, *shapes], operators[p["type"]]))
            inherited = []
            for other in others:
                inherited.extend(self.unresolved_from(other, clear=False))
            self.replace_geometry(obj, result, IDENTITY, extra_lost=inherited)
            if not p.get("keepTools", False):
                for other in others:
                    self.delete(other)
            if any(other.get("filamentId") != obj.get("filamentId") for other in others):
                self.diagnostics.append({"code": "BOOLEAN_FILAMENT_INHERITANCE", "severity": "warning", "objectId": obj["objectId"],
                                         "message": "The result inherits only the target object's logical filament; tool assignments do not follow new faces."})
            return
        if op == "addHole":
            tool = cylinder(p["start"], p["axis"], p["diameter"], p["depth"])
        elif op == "cutout":
            tool = primitive("box", p["dimensions"]).translate(p["origin"])
        else:
            lo, hi = np.asarray(bounds_fields(mesh, m)["bounds"])
            margin, thickness = p.get("margin", 2.0), p["thickness"]
            overlap = min(thickness * 0.5, p.get("overlap", 0.05))
            dims = (hi[0] - lo[0] + 2 * margin, hi[1] - lo[1] + 2 * margin, thickness)
            base = manifold().Manifold.cube(dims).translate((lo[0] - margin, lo[1] - margin, lo[2] - thickness + overlap))
            need((target ^ base).volume() > 1e-12, "Base must overlap the model; adjust placement or overlap")
            self.replace_geometry(obj, solid_mesh(target + base), IDENTITY)
            return
        result = target - tool
        need(result.volume() < target.volume() - max(1e-10, target.volume() * 1e-10), "Cutting tool did not intersect the solid")
        self.replace_geometry(obj, solid_mesh(result), IDENTITY)

    def filament(self):
        p, op = self.params, self.op
        if op == "upsertFilament":
            fid = p["filamentId"]
            fi = {"id": fid, "color": rgba(p["color"])[:7], "material": p["material"]}
            if "name" in p:
                fi["name"] = p["name"]
            if fid not in self.filaments:
                need(len(self.filaments) < 256, "Logical filament limit exceeded")
                self.scene["filaments"].append(fi)
                self.filaments[fid] = fi
            else:
                self.filaments[fid].update(fi)
            for obj in self.objects.values():
                if obj.get("filamentId") == fid or fid in obj.get("annotations", {}).get("faceFilaments", {}).values():
                    self.output.preview(obj, self.mesh(obj), self.filaments)
            return
        if op == "reducePalette":
            self.palette()
            return
        for obj, elements in self.selections:
            mesh = self.mesh(obj)
            if op == "assignFilament":
                fid = p["filamentId"]
                if fid is not None:
                    need(fid in self.filaments, "Unknown logical filament")
                    obj["filamentId"] = fid
                else:
                    obj.pop("filamentId", None)
            else:
                layer = "faceFilaments" if p["layer"] == "filament" else p["layer"]
                clear = p.get("clear", False)
                value = p.get("filamentId") if layer == "faceFilaments" else p.get("value")
                if clear:
                    need("value" not in p and "filamentId" not in p, "Clear does not take an annotation value")
                elif layer == "faceFilaments":
                    need(value in self.filaments and "value" not in p, "Paint needs a known logical filament")
                else:
                    need(value in ("enforce", "block") and "filamentId" not in p, "Paint needs an enforce or block value")
                    self.diagnostics.append({"code": "PAINT_NOT_SLICE_MAPPED", "severity": "warning", "objectId": obj["objectId"],
                                             "message": "Support/seam paint is retained in the project but has no verified slicer mapping."})
                ann = obj.setdefault("annotations", {"geometryRevision": obj["geometryRevision"]})
                items = ann.setdefault(layer, {})
                for fid in elements:
                    if clear:
                        items.pop(fid, None)
                    else:
                        items[fid] = value
                if not items:
                    ann.pop(layer)
                if not any(k in ann for k in FACE_LAYERS):
                    obj.pop("annotations", None)
            valid_annotations(obj, len(mesh.faces), self.filaments)
            self.output.preview(obj, mesh, self.filaments)

    def texture_palette(self):
        from ._texture_palette import suggestions

        (obj, _), = self.selections
        tex = obj.get('textureAssetId')
        need(tex in self.assets, 'Select a mesh with a retained embedded display texture')
        need(not obj.get('unresolvedAnnotations'), 'Review unresolved annotations before mapping the display texture')
        ids = self.params['filamentIds']
        need(all(f in self.filaments for f in ids), 'Palette references an unknown logical filament')
        palette = [self.filaments[f] for f in ids]
        materials = {material_type(f['material']) for f in palette}
        need(len(materials) == 1 and 'unknown' not in materials, 'Choose logical filaments of one known material family')
        mesh = self.mesh(obj)
        ann = obj.get('annotations', {})
        protected = ann.get('faceFilaments', {})
        existing = set(protected.values())
        if obj.get('filamentId') is not None:
            existing.add(obj['filamentId'])
        need(existing <= set(ids), 'Include all existing assignments on this object in the palette; this edit will not replace them')
        mapped, coverage = suggestions(self.assets[tex], mesh, palette, protected)
        ann.update(geometryRevision=obj['geometryRevision'], faceFilaments={**protected, **mapped})
        obj['annotations'] = ann
        valid_annotations(obj, len(mesh.faces), self.filaments)
        self.output.preview(obj, mesh, self.filaments)
        hits = Counter(mapped.values())
        self.scene['paletteReview'] = {'slots': [{'filamentId': f, 'assignments': hits[f]} for f in ids],
                                       'materialChanges': [], 'texture': coverage,
                                       'purgeEstimateG': None, 'toolChanges': None, 'timeEstimateSeconds': None}

    def palette(self):
        p = self.params
        palette = p["filamentIds"]
        need(all(fid in self.filaments for fid in palette), "Palette references an unknown logical filament")

        def rgb(hex_value):
            s = rgba(hex_value)
            return np.array([int(s[i:i + 2], 16) for i in (1, 3, 5)])

        slots = np.array([rgb(self.filaments[f]["color"]) for f in palette])
        cache = {}
        hits = dict.fromkeys(palette, 0)
        switches = set()
        def nearest(colors, source=None):
            key = (tuple(colors), source)
            if key not in cache:
                src = self.filaments[source]["material"].casefold() if source is not None else "unknown"
                eligible = [i for i, f in enumerate(palette) if src == "unknown" or self.filaments[f]["material"].casefold() == src
                            or p.get("allowMaterialChange", False)]
                need(eligible, "Palette has no matching filament material; explicit review is required")
                q = np.mean([rgb(c) for c in colors], axis=0)
                index = min(eligible, key=lambda i: (float(np.dot(slots[i] - q, slots[i] - q)), i))
                if src != "unknown" and self.filaments[palette[index]]["material"].casefold() != src:
                    switches.add((source, palette[index]))
                cache[key] = palette[index]
            result = cache[key]
            hits[result] += 1
            return result

        for obj, _ in self.selections:
            mesh = self.mesh(obj)
            fid = obj.get("filamentId")
            if fid is not None:
                obj["filamentId"] = nearest([self.filaments[fid]["color"]], fid)
            elif p.get("mapDisplayColors") and obj.get("displayColor"):
                obj["filamentId"] = nearest([obj["displayColor"]])
            ann = obj.get("annotations", {})
            face = ann.get("faceFilaments", {})
            face_new = {i: nearest([self.filaments[f]["color"]], f) for i, f in face.items()}
            if p.get("mapDisplayColors"):
                face_new.update({i: nearest(colors) for i, colors in ann.get("displayColors", {}).items() if i not in face})
            if face_new:
                ann["faceFilaments"] = face_new
            valid_annotations(obj, len(mesh.faces), self.filaments)
            self.output.preview(obj, mesh, self.filaments)
        self.scene["paletteReview"] = {"slots": [{"filamentId": f, "assignments": hits[f]} for f in palette],
                                       "materialChanges": [{"from": a, "to": b} for a, b in sorted(switches)],
                                       "purgeEstimateG": None, "toolChanges": None, "timeEstimateSeconds": None}

    def execute(self, old):
        op = self.op
        if op in ("move", "rotate", "scale", "mirror", "setTransform", "duplicate", "center", "dropToBed", "arrange"):
            self.placement_command()
        elif op == "delete":
            for obj, _ in self.selections:
                self.delete(obj)
        elif op == "measure":
            self.measure()
        elif op in ("createPrimitive", "createTemplate", "createFitCoupon", "extrude"):
            self.create_graph()
        elif op in ("setParameters", "patternHoles", "edgeTreatment"):
            self.change_graph()
        elif op in ("upsertFilament", "assignFilament", "paintFaces", "reducePalette"):
            self.filament()
        elif op == "mapTexturePalette":
            self.texture_palette()
        elif op == "discardUnresolvedAnnotations":
            for obj, _ in self.selections:
                if obj.pop("unresolvedAnnotations", None):
                    self.diagnostics.append({"code": "ANNOTATIONS_DISCARDED", "severity": "warning", "objectId": obj["objectId"],
                                             "message": "Unresolved face annotations were explicitly discarded."})
        else:
            self.mesh_edit()
        require_scene(self.scene)
        t = sum(o.get("geometryReport", {}).get("triangles") or len(self.mesh(o).faces) for o in self.objects.values())
        need(t <= MAX_SCENE_FACES and sum(annotation_count(o) for o in self.objects.values()) <= MAX_ANNOTATIONS,
             "Edit would exceed scene geometry or annotation limits")
        changes = []
        for key in sorted(old.keys() | self.objects.keys()):
            previous, current = old.get(key), self.objects.get(key)
            if previous == current:
                continue
            if current is None:
                changes.append({"objectId": key, "change": "deleted"})
            else:
                changes.append({"objectId": key, "change": "updated" if previous is not None else "created", "geometryRevision": current["geometryRevision"],
                                "parentObjectId": current.get("parentObjectId"), "transform": current["matrix"], "dimensions": current["dimensions"],
                                "previousDimensions": previous["dimensions"] if previous is not None else None})
        self.scene.update(changes=changes, invalidated=sorted(self.invalidated), diagnostics=self.diagnostics, _files=self.output.files)
        return self.scene


def repair(mesh: Mesh, p: dict):
    import trimesh

    from ._core import triangle_normals

    _, useful = triangle_normals(mesh.vertices[mesh.faces])
    good = mesh.faces[useful]
    need(len(good) > 0, "No usable triangles to repair")
    _, first = np.unique(np.sort(good, axis=1), return_index=True, axis=0)
    f = good[np.sort(first)]
    removed = len(mesh.faces) - len(f)
    if p.get("minComponentFaces", 1) > 1:
        groups = [g for g in components(f) if len(g) >= p["minComponentFaces"]]
        need(groups, "Cleanup would remove every component")
        subset = np.sort(np.concatenate(groups))
        removed += len(f) - len(subset)
        f = f[subset]
    work = trimesh.Trimesh(vertices=mesh.vertices.copy(), faces=f.copy(), process=False)
    try:
        if p.get("fixNormals", True):
            trimesh.repair.fix_normals(work, multibody=False)
        if p.get("fillSmallHoles", False):
            trimesh.repair.fill_holes(work)
            if p.get("fixNormals", True):
                trimesh.repair.fix_normals(work, multibody=False)
    except (IndexError, TypeError, ValueError, RuntimeError) as exc:
        raise GeometryError("Limited repair could not resolve this mesh's topology") from exc
    added = len(work.faces) - len(f)
    return Mesh.make(work.vertices, work.faces), {"removedFaces": removed, "addedFaces": added}


def edit_scene(scene: dict, command: dict, assets: dict[str, Path], out: Path) -> dict:
    old, _, _ = require_scene(scene)
    return Edit(scene, command, assets, out).execute(old)
