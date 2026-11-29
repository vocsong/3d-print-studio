"""Pinned Bambu CLI layer coupons; not a support or physical print assessment.

VOCS_RUN_LAYER_COUPONS=1 enables four production slices. With pytest -s the
native cases emit aggregate receipts; the 3MFs and previews stay in disposable
scratch. The lexical audit isn't a second toolpath parser or a preview API.
"""

from collections import Counter, defaultdict
from decimal import Decimal
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
from tempfile import TemporaryDirectory

import pytest

from services.api.adapters.slicers import SliceError, preparation_profiles, run_slice
from services.api.adapters.slicers.package import CORE, CT, MODEL, ROOT_RELS, Package, read_input
from services.api.adapters.slicers.presets import bounded_read
from services.api.adapters.slicers.toolpath import Envelope
from tests.fixtures.slicer_bridge_overhang import coupon_3mf

_VARIANT = "bambu-win-x64-02.09.01.70"
_PROFILE_HASH = {
    "PLA": "95ffaf8b2efd27795a750cf1ab9ec0af8baa00dabdb1b0d83bc3a915bd22ff9a",
    "PETG": "c457833260c5938deb874496bba1945d70dd010cc284d5bb86dbb9bf3b6458ad",
}
_COUPONS = {
    "bridge": {
        "sha256": "f36fcd6c6f5f0d479a35e1d56a427058d1ae3c89b747478171a6cc79d2ed307b",
        "bounds": ((113, 122, 0), (143, 134, 8)), "faces": 44,
        "undersides": {0: {(113, 118), (138, 143)}, 6: {(118, 138)}},
        "layers": {"Bridge": [31, 36], "Overhang wall": [31], "Floating vertical shell": [35]},
    },
    "overhang": {
        "sha256": "ff7bd9bce00d6755e8d78c39a045d86d1245ce6874d5d39f7dc7f25c7add54b6",
        "bounds": ((120, 122, 0), (134, 134, 8)), "faces": 48,
        "undersides": {0: {(120, 128)}, 4: {(128, 131)}, 6: {(131, 134)}},
        "layers": {"Bridge": [21, 31, 36], "Overhang wall": [21, 31], "Floating vertical shell": [22, 32, 35]},
    },
}
_EXEC_START = b"; EXECUTABLE_BLOCK_START"
_START, _END = b"; MACHINE_START_GCODE_END", b"; MACHINE_END_GCODE_START"
_GCODE_LIMIT = 512 * 1024
_ROLES = {label.encode("ascii"): label for label in ("Bridge", "Overhang wall", "Floating vertical shell")}
_NUMBER = re.compile(rb"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)\Z")
_MOTION_OPS = (b"G0", b"G1", b"G2", b"G3")
_OPCODES = {op.encode("ascii"): op for op in
            "G17 G20 G21 G90 G91 G92 G93 G94 G95 M82 M83 M204 M220 M221 M1002 M622 M622.1 M623".split()}


def _audit_lines(data):
    if not 0 < len(data) <= _GCODE_LIMIT:
        raise ValueError("Coupon G-code member exceeds audit budget")
    section = None
    for raw in BytesIO(data):
        line = raw.strip()
        if line == _EXEC_START and section is None:
            section = "startup"
        elif line == _START and section == "startup":
            section = "body"
        elif line == _END and section == "body":
            return
        elif line in (_EXEC_START, _START, _END):
            break
        elif section is not None:
            if len(raw) > 1024:
                raise ValueError("Coupon startup/body line exceeds audit budget")
            yield section, line
    raise ValueError("Missing or misordered coupon body markers")


def _number(value):
    if not _NUMBER.fullmatch(value):
        raise ValueError("Unexpected numeric form in coupon body")
    return float(value)


def _audit_body(data):
    """Tally emitted words in production-validated members; never evaluate firmware or infer units."""
    notes, motion = Counter(), Counter()
    opcodes = {section: dict.fromkeys(_OPCODES.values(), 0) for section in ("startup", "body")}
    conditionals = Counter(opensAfterM1002=0, motionOpcodes=0)
    coverage = Counter(inlineF=0, priorFOnly=0, priorMotionF=0, unassociated=0)
    associated_f = set()
    depth = unassociated_after_close = 0
    previous_op = last_barrier = local_f = None
    roles = {label: {"order": Counter(), "heightLayers": Counter(), "xyPositiveELayers": Counter()}
             for label in _ROLES.values()}
    layer = block = 0
    role = first_height = last_f = None
    relative_e = in_feature = False
    order = {}

    # A block starts at FEATURE and ends at the next FEATURE/layer or body end.
    def finish_block():
        if role is not None:
            roles[role]["order"][" > ".join(order) or "no tracked fields"] += 1

    for section, line in _audit_lines(data):
        command, _, comment = line.partition(b";")
        words = command.split()
        if words and words[0] in _OPCODES:
            opcodes[section][_OPCODES[words[0]]] += 1
        if section == "startup":
            continue  # Count only: no startup/host state seeds the body.
        tag, _, value = comment.strip().partition(b":")
        if tag in (b"CHANGE_LAYER", b"FEATURE"):
            finish_block()
            order = {}
            in_feature = tag == b"FEATURE"
            role = _ROLES.get(value.strip()) if in_feature else None
            if in_feature:
                block += 1
                notes["featureBlocks"] += 1
            else:
                layer += 1
                first_height = None
        elif tag == b"LAYER_HEIGHT":
            height = _number(value.strip())
            if first_height is None:
                first_height = height
                notes["layerHeightAfterFeature" if in_feature else "layerHeightBeforeFeature"] += 1
            else:
                notes["featureHeight"] += 1
                notes["featureHeightDiffersFromLayer"] += height != first_height
                if role is not None:
                    roles[role]["heightLayers"][layer] += 1
                    order.setdefault("feature LAYER_HEIGHT", None)
        elif tag == b"LINE_WIDTH":
            _number(value.strip())
            notes["widthInFeature" if in_feature else "widthOutsideFeature"] += 1
            if role is not None:
                order.setdefault("LINE_WIDTH", None)

        if not words:
            continue
        op, *args = words
        if op == b"M622":
            conditionals["opensAfterM1002"] += previous_op == b"M1002"
            depth += 1
        elif op == b"M623":
            depth -= 1
            if depth < 0:
                raise ValueError("Unbalanced coupon body conditionals")
        previous_op = op
        if op in (b"M82", b"M83"):
            relative_e = op == b"M83"

        # Unlike the preceding-word tally, this links only within runs of G1
        # outside branches. Any other opcode breaks the link; comments don't.
        if op != b"G1":
            local_f, last_barrier = None, op
        if op not in _MOTION_OPS:
            continue
        conditionals["motionOpcodes"] += depth > 0
        fields = {word[:1]: word[1:] for word in args}
        f, e = b"F" in fields, b"E" in fields
        f_only = fields.keys() == {b"F"}
        if f and op == b"G1" and not depth:
            if not _NUMBER.fullmatch(fields[b"F"]):
                raise ValueError("Unexpected F word in coupon body")
            local_f = Decimal(fields[b"F"].decode("ascii")), f_only
        xy = op in (b"G2", b"G3") or bool(fields.keys() & {b"X", b"Y"})
        motion["moves"] += 1
        motion["withF"] += f
        motion["withE"] += e
        motion["withFandE"] += f and e
        motion["fOnly"] += f_only
        motion["withFandNoEandSpatial"] += f and not e and (xy or b"Z" in fields)
        # A word-level candidate, not an extrusion calculation; compare its count
        # to production's validated deposition-move count on these exact coupons.
        if xy and e and relative_e and _number(fields[b"E"]) > 0:
            motion["xyPositiveRelativeE"] += 1
            if f:
                scope = "inlineF"
            elif last_f is None:
                scope = "noPriorBodyF"
            elif in_feature and last_f[:2] == (layer, block):
                scope = "priorSameFeatureFOnly" if last_f[2] else "priorSameFeatureMotionF"
            else:
                scope = "priorOtherFeatureOrLayerF"
            motion[scope] += 1
            if local_f is None:
                coverage["unassociated"] += 1
                unassociated_after_close += last_barrier == b"M623"
            else:
                raw_f, local_f_only = local_f
                coverage["inlineF" if f else "priorFOnly" if local_f_only else "priorMotionF"] += 1
                associated_f.add(raw_f)
            if role is not None:
                roles[role]["xyPositiveELayers"][layer] += 1
                order.setdefault("XY/arc + positive relative E", None)
        if f:
            last_f = (layer, block, f_only)
            if role is not None and not any(mark.startswith("F ") for mark in order):
                order["F only" if f_only else "F on motion with other words"] = None
    if depth:
        raise ValueError("Unbalanced coupon body conditionals")
    finish_block()
    raw_f = {"distinct": len(associated_f), "min": None, "max": None}
    if associated_f:
        raw_f.update(min=format(min(associated_f), "f"), max=format(max(associated_f), "f"))
    return {"notes": notes, "emittedOpcodes": opcodes, "bodyConditionals": conditionals, "motionWords": motion,
            "lexicalF": {"coverage": coverage, "associatedRawF": raw_f, "unassociatedAfterM623": unassociated_after_close},
            "roles": roles}


def test_coupon_body_audit_counts_scopes_without_machine_macros():
    # Count startup opcodes but don't seed F or the E-mode tally from outside the body.
    data = b"\n".join((b"G20", b"G1 F77", _EXEC_START, b"G93", b"M83", b"G1 F777", _START,
                      b"G21", b"G1 X0 E.2", b"M83 ; G95", b"; CHANGE_LAYER", b"; LAYER_HEIGHT: 0.2",
                      b"; FEATURE: Bridge", b"; LINE_WIDTH: .4", b"; LAYER_HEIGHT: .3",
                      b"G1 X1 E.2 ; F77", b"G1 F99", b"G1 X2 E.2", b"; FEATURE: Overhang wall",
                      b"G1 X3 E.2", b"G1 Y3 E.2 F88", b"G1 E-.1 F10", _END, b"G94", b"G1 X4 E.2 F77"))
    report = _audit_body(data)
    assert {section: {op: n for op, n in counts.items() if n}
            for section, counts in report["emittedOpcodes"].items()} == {
                "startup": {"G93": 1, "M83": 1}, "body": {"G21": 1, "M83": 1}}
    assert report["notes"] == {"featureBlocks": 2, "layerHeightBeforeFeature": 1, "widthInFeature": 1,
                               "featureHeight": 1, "featureHeightDiffersFromLayer": 1}
    motion = report["motionWords"]
    assert (motion["withE"], motion["withF"], motion["withFandE"]) == (6, 3, 2)
    assert motion["xyPositiveRelativeE"] == 4
    assert all(motion[scope] == 1 for scope in ("noPriorBodyF", "priorSameFeatureFOnly",
                                               "priorOtherFeatureOrLayerF", "inlineF"))
    assert report["lexicalF"]["coverage"] == {"inlineF": 1, "priorFOnly": 2, "priorMotionF": 0, "unassociated": 1}
    assert report["lexicalF"]["associatedRawF"] == {"distinct": 2, "min": "88", "max": "99"}
    assert report["roles"]["Bridge"]["order"] == {"LINE_WIDTH > feature LAYER_HEIGHT > XY/arc + positive relative E > F only": 1}
    assert report["roles"]["Overhang wall"]["xyPositiveELayers"] == {1: 2}


@pytest.mark.parametrize("barrier", [b"G0 X4", b"G0 F999", b"G92 E0", b"M220 S80", b"M622.1 S1"],
                         ids=["rapid", "rapid-f", "position-reset", "control", "not-a-branch-opener"])
def test_coupon_raw_f_link_recovers_only_after_a_local_write(barrier):
    report = _audit_body(b"\n".join((_EXEC_START, _START, b"M83", b"; FEATURE: Bridge",
                                    b"G1 F12.5", b"G1 X1 E.2", barrier, b"G1 X2 E.2",
                                    b"G1 X3 F20.25", b"G1 X4 E.2", _END)))
    assert report["motionWords"]["priorSameFeatureFOnly"] == 2
    assert report["lexicalF"]["coverage"] == {"inlineF": 0, "priorFOnly": 1, "priorMotionF": 1, "unassociated": 1}
    assert report["lexicalF"]["associatedRawF"] == {"distinct": 2, "min": "12.5", "max": "20.25"}


def test_coupon_raw_f_link_does_not_assume_a_conditional_path():
    report = _audit_body(b"\n".join((_EXEC_START, _START, b"M83", b"; FEATURE: Bridge",
                                    b"G1 F12.5", b"G1 X1 E.2", b"M1002 judge_flag sample", b"; annotation",
                                    b"M622 S1", b"G1 F999", b"G1 X2 E.2", b"M623", b"G1 X3 E.2",
                                    b"G1 F20.25", b"G1 X4 E.2", _END)))
    assert report["bodyConditionals"] == {"opensAfterM1002": 1, "motionOpcodes": 2}
    assert report["motionWords"]["priorSameFeatureFOnly"] == 4
    assert report["lexicalF"] == {"coverage": {"inlineF": 0, "priorFOnly": 2, "priorMotionF": 0, "unassociated": 2},
                                  "associatedRawF": {"distinct": 2, "min": "12.5", "max": "20.25"},
                                  "unassociatedAfterM623": 1}


@pytest.mark.parametrize("op", [b"M622 S1", b"M623"])
def test_coupon_body_audit_rejects_unbalanced_conditionals(op):
    with pytest.raises(ValueError, match="Unbalanced coupon body conditionals"):
        _audit_body(b"\n".join((_EXEC_START, _START, op, _END)))


@pytest.mark.parametrize("data", [b"", b"\n".join((_EXEC_START, _START)), _END + b"\n" + _START,
                                  b"\n".join((_START, _END)), b" " * (_GCODE_LIMIT + 1),
                                  b"\n".join((_EXEC_START, _START, b"x" * 1025, _END))],
                         ids=["empty", "truncated", "reversed", "no-exec-start", "oversized", "long-line"])
def test_coupon_body_audit_rejects_bad_bounds(data):
    with pytest.raises(ValueError, match="audit budget|body markers"):
        _audit_body(data)


@pytest.mark.parametrize("kind", _COUPONS)
def test_synthetic_geometry_only_coupon(tmp_path, kind):
    case = _COUPONS[kind]
    data = coupon_3mf(kind)
    assert sha256(data).hexdigest() == sha256(coupon_3mf(kind)).hexdigest() == case["sha256"]
    source = tmp_path / "coupon.3mf"
    source.write_bytes(data)
    _, _, (geometry,) = read_input(source, Envelope((256, 256, 256)))  # closed directed edges, exactly one mesh
    assert (geometry.low, geometry.high) == case["bounds"] and geometry.faces == case["faces"]
    with Package(data) as pkg:
        assert pkg.names == {MODEL, CT, ROOT_RELS}
        mesh = pkg.xml(MODEL).find(f"./{CORE}resources/{CORE}object/{CORE}mesh")
    vertices = [tuple(int(v.get(axis)) for axis in "xyz") for v in mesh.find(CORE + "vertices")]
    edges, undersides = defaultdict(list), defaultdict(set)
    for i, tri in enumerate(mesh.find(CORE + "triangles")):
        a, b, c = (int(tri.get(key)) for key in ("v1", "v2", "v3"))
        for u, v in ((a, b), (b, c), (c, a)):
            edges[tuple(sorted((u, v)))].append(i)
        (x, y, z), (bx, by, bz), (cx, cy, cz) = vertices[a], vertices[b], vertices[c]
        if z == bz == cz and (bx - x) * (cy - y) < (by - y) * (cx - x):  # outward normal points down
            undersides[z].add((min(x, bx, cx), max(x, bx, cx)))
    assert undersides == case["undersides"]
    neighbours = defaultdict(set)
    for a, b in edges.values():
        neighbours[a].add(b)
        neighbours[b].add(a)
    seen, pending = {0}, [0]
    while pending:
        fresh = neighbours[pending.pop()] - seen
        seen.update(fresh)
        pending.extend(fresh)
    assert len(seen) == geometry.faces


@pytest.fixture(scope="module")
def coupon_profiles():
    approved = {p["id"]: p for p in preparation_profiles({})}
    selected = {}
    for material, digest in _PROFILE_HASH.items():
        profile_id = f"bambu-p2s-04-{material.lower()}-standard"
        p = approved.get(profile_id)
        if not p or (p["variant"], p["profileHash"]) != (_VARIANT, digest):
            pytest.fail(f"VOCS_RUN_LAYER_COUPONS=1 requires the pinned Windows Bambu profile {profile_id}", pytrace=False)
        assert p["processReview"]["supportsEnabled"] is False
        selected[material] = p
    return selected


def _deposits(layer, role_index=None):
    return [row for row in layer["segments"] if row[7] == 1 and (role_index is None or row[6] == role_index)]


def _transition_witnesses(kind, layers, legend):
    def x_spans(layer, role):
        rows = _deposits(layers[layer - 1], legend.index(role))
        return [(min(s[0], s[3]), max(s[0], s[3])) for s in rows if 122 < s[1] < 134 and 122 < s[4] < 134]

    if kind == "bridge":
        # At Z=6.0 mm deposition is on both legs but not inside the gap.
        prior = [(min(s[0], s[3]), max(s[0], s[3])) for s in _deposits(layers[29])]
        assert all(hi <= 118 or lo >= 138 for lo, hi in prior)
        assert any(hi <= 118 for _, hi in prior) and any(lo >= 138 for lo, _ in prior)
        return {31: {"Bridge crossing span": sum(lo < 118 and hi > 138 for lo, hi in x_spans(31, "Bridge")),
                     "Overhang wall inside span": sum(118 < lo <= hi < 138 for lo, hi in x_spans(31, "Overhang wall"))}}

    witnesses = {}
    for n, lo, hi in ((21, 128, 131), (31, 131, 134)):
        # At the first layer after each step, both native roles have paths inside the new extension.
        assert all(max(s[0], s[3]) <= lo for s in _deposits(layers[n - 2]))
        witnesses[n] = {role: sum(lo < x0 <= x1 < hi for x0, x1 in x_spans(n, role))
                        for role in ("Bridge", "Overhang wall")}
    return witnesses


@pytest.mark.skipif(os.environ.get("VOCS_RUN_LAYER_COUPONS") != "1", reason="opt in to pinned Windows layer coupons")
@pytest.mark.parametrize("material", _PROFILE_HASH)
@pytest.mark.parametrize("kind", _COUPONS)
def test_pinned_bambu_layer_coupon(kind, material, coupon_profiles):
    profile = coupon_profiles[material]
    case = _COUPONS[kind]
    options = {"engine": "bambu", "variant": _VARIANT, "profileId": profile["id"],
               "profileHash": _PROFILE_HASH[material], "plate": 1, "usedFilaments": [1]}
    with TemporaryDirectory(prefix="v3-coupon-") as directory:
        root = Path(directory)
        source, work = root / "coupon.3mf", root / "work"
        source.write_bytes(coupon_3mf(kind))
        try:
            result = run_slice(source, work, options)
        except SliceError as exc:
            pytest.fail(f"Pinned layer coupon refused by production: {exc.code}", pytrace=False)
        provenance, diagnostic, summary = (result[key] for key in ("provenance", "diagnostics", "summary"))
        engine = provenance["engine"]
        assert (engine["variant"], engine["version"], engine["recipe"], engine["runner"]) == (
            _VARIANT, "02.09.01.70", "bambu-win-p2s-3mf-v1", "windows-appcontainer-v1")
        assert diagnostic["exitCode"] == 0 and diagnostic["visibleWindow"] is False
        assert provenance["profile"]["profileHash"] == _PROFILE_HASH[material]
        assert sha256(source.read_bytes()).hexdigest() == provenance["inputSha256"] == case["sha256"]
        assert {p.name for p in work.iterdir()} == {result["artifact"], result["preview"]}
        assert summary["objectCount"] == summary["plate"] == 1 and summary["usedFilaments"] == [1]
        assert summary["filaments"][0]["material"] == material and summary["filaments"][0]["engineToolIndex"] == 0
        assert summary["boundsMm"] == dict(zip(("min", "max"), map(list, case["bounds"])))
        artifact = bounded_read(work / result["artifact"], 4 * 1024**2)
        preview_bytes = bounded_read(work / result["preview"], 4 * 1024**2)
        assert sha256(artifact).hexdigest() == provenance["artifactSha256"]
        assert sha256(preview_bytes).hexdigest() == provenance["previewSha256"]
        preview = json.loads(preview_bytes)
        with Package(artifact) as pkg:
            assert result["internalPath"] == "Metadata/plate_1.gcode"
            code = pkg.read(result["internalPath"], _GCODE_LIMIT)
            assert sha256(code).hexdigest() == provenance["archive"]["gcodeSha256"]
            models = pkg.xml("Metadata/model_settings.config", 32 * 1024)
            part, = models.findall("./object/part")
            assert part.get("subtype") == "normal_part" and part.find("mesh_stat").get("face_count") == str(case["faces"])
            plate, = pkg.xml("Metadata/slice_info.config", 32 * 1024).findall("plate")
            support, = plate.findall('metadata[@key="support_used"]')
            assert support.get("value") == "false" and plate.find("filament").get("used_for_support") == "false"
            body = _audit_body(code)

        layers, legend = preview["layers"], preview["legend"]
        assert len(layers) == summary["layerCount"] == 40
        assert [(layer["index"] + 1, layer["z"], layer["height"]) for layer in layers] == [
            (n, round(n * 0.2, 1), 0.2) for n in range(1, 41)]
        for role, expected in case["layers"].items():
            assert role in legend  # match observed native label exactly, never classify by a substring
            labels = [layer["index"] + 1 for layer in layers if _deposits(layer, legend.index(role))]
            assert labels == expected == sorted(body["roles"][role]["xyPositiveELayers"])
        witnesses = _transition_witnesses(kind, layers, legend)
        assert all(count > 0 for roles in witnesses.values() for count in roles.values())

        notes, motion = body["notes"], body["motionWords"]
        assert notes["layerHeightBeforeFeature"] == 40 and not notes["layerHeightAfterFeature"]
        assert 0 < notes["widthInFeature"] < notes["featureBlocks"] and not notes["widthOutsideFeature"]
        assert notes["featureHeight"] == notes["featureHeightDiffersFromLayer"] == 1
        assert body["roles"]["Bridge"]["heightLayers"] == {36: 1}
        assert motion["xyPositiveRelativeE"] == motion["priorSameFeatureFOnly"] == preview["depositionMoveCount"] > 0
        assert motion["withFandE"] > 0 and motion["withFandNoEandSpatial"] > 0

        opcodes, branches = body["emittedOpcodes"]["body"], body["bodyConditionals"]
        assert opcodes["G21"] == 1
        assert not any(counts[op] for counts in body["emittedOpcodes"].values() for op in ("G20", "G93", "G94", "G95"))
        assert opcodes["M622"] == opcodes["M623"] == branches["opensAfterM1002"] > 0
        assert branches["motionOpcodes"] == 0  # No G0–G3 inside the bracketed body text.
        lexical = body["lexicalF"]
        coverage = lexical["coverage"]
        assert sum(coverage.values()) == motion["xyPositiveRelativeE"]
        assert coverage["priorFOnly"] > 0 and motion["inlineF"] == coverage["inlineF"] == 0
        if (kind, material) == ("bridge", "PLA"):
            assert 0 < lexical["unassociatedAfterM623"] <= coverage["unassociated"]

        print("LAYER_COUPON", json.dumps({
            "coupon": kind, "profileId": profile["id"], "profileSha256": _PROFILE_HASH[material],
            "engine": engine, "diagnostics": diagnostic, "supportsEnabled": False, "support_used": support.get("value"),
            "digests": {key: provenance[key] for key in ("inputSha256", "stagedInputSha256", "artifactSha256", "previewSha256")}
            | {key: provenance["archive"][key] for key in ("settingsSha256", "gcodeSha256")},
            "oneBasedLayersAndZMm": {role: [[n, layers[n - 1]["z"]] for n in indices] for role, indices in case["layers"].items()},
            "transitionWitnessSegments": witnesses, "gcodeMemberBytes": len(code), "body": body,
        }, sort_keys=True))
