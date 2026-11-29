"""Offline contract/negative cases plus opt-in tests against the real installed CLI."""

from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
from zipfile import ZIP_DEFLATED, ZipFile

import pytest

from services.api.adapters.slicers import SliceError, capabilities, preparation_profiles, profiles, run_slice
from services.api.adapters.slicers import bambu, catalog
from services.api.adapters.slicers.package import CT, MODEL, OWN_META, ROOT_RELS, Package, read_input
from services.api.adapters.slicers.presets import BblResolver
from services.api.adapters.slicers.toolpath import Envelope, parse

PLA = "bambu-p2s-04-pla-standard"
PETG = "bambu-p2s-04-petg-standard"
VERSION = "02.09.01.70"
ENVELOPE = Envelope((256, 256, 256))
VERTICES = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0),
            (0, 0, 10), (10, 0, 10), (10, 10, 10), (0, 10, 10)]
TRI = [(0, 2, 1), (0, 3, 2), (0, 1, 5), (0, 5, 4), (1, 2, 6), (1, 6, 5),
       (2, 3, 7), (2, 7, 6), (3, 0, 4), (3, 4, 7), (4, 5, 6), (4, 6, 7)]
OPTIONS = {"engine": "bambu", "profileId": PLA, "plate": 1, "usedFilaments": [1]}
NATIVE = pytest.mark.skipif(os.environ.get("VOCS_RUN_NATIVE_SLICER") != "1",
                            reason="opt in to the pinned local Bambu CLI fixture")


def cube(path, *, at=(118, 118), open_mesh=False, extra=None, meta=None, remote=False, second_at=None):
    v = "".join(f'<vertex x="{x}" y="{y}" z="{z}" />' for x, y, z in VERTICES)
    t = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}" />' for a, b, c in TRI[1 if open_mesh else 0:])
    target = "https://invalid.example/file.3mf" if remote else "/" + MODEL
    entries = '<Default Extension="json" ContentType="application/json" />' if meta is not None else ""
    with ZipFile(path, "w", ZIP_DEFLATED) as z:
        z.writestr(CT, '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
                   '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml" />'
                   '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml" />'
                   f'{entries}</Types>')
        z.writestr(ROOT_RELS, '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                   f'<Relationship Id="model" Target="{target}" '
                   'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" /></Relationships>')
        placements = [at] if second_at is None else [at, second_at]
        objects = ''.join(f'<object id="{i}" type="model"><mesh><vertices>{v}</vertices><triangles>{t}</triangles>'
                          '</mesh></object>' for i in range(1, len(placements) + 1))
        items = ''.join(f'<item objectid="{i}" transform="2 0 0 0 2 0 0 0 2 {x} {y} 0" />'
                        for i, (x, y) in enumerate(placements, 1))
        z.writestr(MODEL, '<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" unit="millimeter">'
                   f'<resources>{objects}</resources><build>{items}</build></model>')
        if extra:
            z.writestr(extra, b"not geometry")
        if meta is not None:
            z.writestr(OWN_META, json.dumps(meta))
    return path


def test_capability_records_are_separate():
    caps = capabilities({})
    engines = {e["id"]: e for e in caps["engines"]}
    assert not caps["transmit"] and not engines["orca"]["available"]
    assert not any(v["available"] for v in engines["bambu"]["variants"] if v["platform"] != "win32")
    assert all(p["engine"] == "bambu" for p in profiles({}))
    json.dumps(caps, allow_nan=False)


@pytest.mark.parametrize('process,review', [
    ({'initial_layer_print_height': '0.24', 'wall_loops': '3', 'sparse_infill_density': '18.5%',
      'enable_support': '1', 'brim_type': 'auto_brim', 'machine_start_gcode': 'synthetic-private-field'},
     {'firstLayerHeightMm': 0.24, 'wallLoops': 3, 'sparseInfillPercent': 18.5, 'supportsEnabled': True, 'brimPolicy': 'auto'}),
    ({'initial_layer_print_height': '90%', 'wall_loops': True, 'sparse_infill_density': '110%', 'enable_support': 0, 'brim_width': '5'},
     dict.fromkeys(('firstLayerHeightMm', 'wallLoops', 'sparseInfillPercent', 'supportsEnabled', 'brimPolicy'))),
])
def test_prepare_projects_pinned_facts_without_mutating_job_snapshot(monkeypatch, process, review):
    # Detect both hard-coded profile facts and leakage of raw settings.
    fixture = catalog.Profile({'id': 'verified-fixture', 'profileHash': 'a' * 64},
                              {'process': json.dumps(process).encode(), 'filament': b'{}'}, Envelope((211, 222, 233)))
    monkeypatch.setattr(catalog, 'records', lambda: [
        {'id': 'bambu', 'recipe': bambu.PROTOCOL, 'profiles': [{'id': 'verified-fixture'}]},
        {'id': 'orca', 'reason': 'Unverified candidate'},
    ])
    monkeypatch.setattr(catalog, 'verify', lambda *_: Path('fixture-only'))
    monkeypatch.setattr(catalog, 'profile', lambda *_: fixture)
    [display] = preparation_profiles({})
    advanced = display.pop('advancedReview')
    assert advanced and all(value is None for value in advanced.values())
    assert display == {**fixture.info, 'buildEnvelopeMm': {'min': [0, 0, 0], 'max': [211, 222, 233]}, 'processReview': review}
    assert profiles({}) == [{'id': 'verified-fixture', 'profileHash': 'a' * 64}]


@pytest.mark.parametrize("patch,code", [({"engine": "orca"}, "engine_unverified"), ({"engine": "other"}, "engine_unknown"),
    ({"plate": 2}, "unsupported_plate"), ({"usedFilaments": [1, 3]}, "unsupported_materials"),
    ({"usedFilaments": [True]}, "unsupported_materials"), ({"settings": {"support": True}}, "unsupported_settings")])
def test_unsupported_request_is_never_launched(tmp_path, patch, code):
    work = tmp_path / "work"
    with pytest.raises(SliceError) as err:
        run_slice(tmp_path / "no-input.3mf", work, OPTIONS | patch)
    assert err.value.code == code and not work.exists()


@pytest.mark.skipif(sys.platform != "win32", reason="path verification uses Windows local-file semantics")
def test_unapproved_native_binary_never_runs(tmp_path):
    exe = tmp_path / "bambu-studio.exe"
    exe.write_bytes(b"not a Bambu executable")
    (exe.parent / "BambuStudio.dll").write_bytes(b"not a Bambu library")
    with pytest.raises(SliceError) as err:
        run_slice(cube(tmp_path / "cube.3mf"), tmp_path / "out", OPTIONS | {"config": {"bambuExecutable": str(exe)}})
    assert err.value.code in {"engine_unverified", "engine_unsupported"}
    assert not (tmp_path / "out").exists()


def test_preset_precedence_missing_cycle_and_fingerprint(tmp_path):
    folder = tmp_path / "process"
    folder.mkdir()

    def write(name, **fields):
        (folder / f"{name}.json").write_text(json.dumps({"name": name, **fields}), encoding="utf-8")

    write("base", wall_loops="2", sparse_infill_density="15%", layer_height="0.2", setting_id="not-leaf")
    write("template", wall_loops="4", sparse_infill_density="20%")
    write("leaf", inherits="base", include=["template"], wall_loops="3", setting_id="leaf-id")
    resolved = BblResolver(tmp_path).resolve("process", "leaf")
    assert resolved.settings == {"name": "leaf", "type": "process", "wall_loops": "3",
                                 "sparse_infill_density": "20%", "layer_height": "0.2", "setting_id": "leaf-id"}
    assert len(resolved.sources) == 3
    write("base", inherits="missing")
    with pytest.raises(SliceError, match="snapshot"):
        BblResolver(tmp_path, resolved.sources).resolve("process", "leaf")
    with pytest.raises(SliceError) as err:
        BblResolver(tmp_path).resolve("process", "leaf")
    assert err.value.code == "profile_missing"
    write("base", include=["leaf"])
    with pytest.raises(SliceError) as err:
        BblResolver(tmp_path).resolve("process", "leaf")
    assert err.value.code == "profile_cycle"


@pytest.mark.parametrize("args,code", [({"open_mesh": True}, "invalid_geometry"), ({"remote": True}, "invalid_geometry"),
    ({"extra": "../bad.gcode"}, "invalid_geometry"), ({"extra": "Metadata/project_settings.config"}, "unsupported_annotations"),
    ({"at": (248, 120)}, "out_of_envelope")])
def test_refuse_unsafe_geometry(tmp_path, args, code):
    source = cube(tmp_path / "fixture.3mf", **args)
    with pytest.raises(SliceError) as err:
        read_input(source, ENVELOPE)
    assert err.value.code == code


def test_near_envelope_cube_keeps_placement_and_rejects_spill(tmp_path):
    # A 20 mm transformed cube 0.01 mm inside the 256 mm X/Y maximum:
    # fixture evidence for geometry gating, not a native printable-edge claim.
    src = cube(tmp_path / 'inside.3mf', at=(235.99, 235.99))
    original, staged, geometry = read_input(src, ENVELOPE)
    box, = geometry
    assert box.low == pytest.approx((235.99, 235.99, 0))
    assert box.high == pytest.approx((255.99, 255.99, 20))
    assert box.faces == 12 and src.read_bytes() == original
    with Package(original) as before, Package(staged) as package:
        assert package.read(MODEL) == before.read(MODEL)
    outside = cube(tmp_path / 'outside.3mf', at=(236.01, 235.99))
    with pytest.raises(SliceError) as refused:
        read_input(outside, ENVELOPE)
    assert refused.value.code == 'out_of_envelope'


def test_accepts_informational_scene_metadata_only(tmp_path):
    meta = {"schemaVersion": 1, "plates": [{"id": "1", "name": "Plate 1"}], "filaments": [],
            "items": [{"plate": "1", "leaves": [{"geometryRevision": "unimportant", "annotations": {}}]}],
            "importedSettings": {}}
    src = cube(tmp_path / "fixture.3mf", meta=meta)
    data, engine_bytes, objects = read_input(src, ENVELOPE)
    with Package(data) as original, Package(engine_bytes) as staged:
        assert OWN_META not in staged.names and original.read(MODEL) == staged.read(MODEL)
    assert objects[0].high == (138, 138, 20)
    meta["items"][0]["leaves"][0]["annotations"]["seam"] = {"f:0": "enforce"}
    with pytest.raises(SliceError) as err:
        read_input(cube(src, meta=meta), ENVELOPE)
    assert err.value.code == "unsupported_annotations"


def _gcode(arc="G3 Z.6 I1 J0 P1 F6000"):
    # Minimal parser corpus, not a slicer or a claim of print safety.
    return (f"; BambuStudio {VERSION}\n; total layer number: 1\n; EXECUTABLE_BLOCK_START\nT0\n"
            "; MACHINE_START_GCODE_END\nG90\nG21\nM83\n; CHANGE_LAYER\n; Z_HEIGHT: 0.2\n; LAYER_HEIGHT: 0.2\n"
            "; OBJECT_ID: 8\nG1 X10 Y10 Z.2 F6000\n; FEATURE: Outer wall\nG1 X20 Y10 E.5 F1000\n"
            f"G17\n{arc}\n; MACHINE_END_GCODE_START\nT65535\n; EXECUTABLE_BLOCK_END\n").encode()


def test_preview_deposition_and_spiral_travel():
    p = parse(_gcode(), ENVELOPE, 1, VERSION, expected_objects=1)
    assert p["depositionMoveCount"] == 1 and p["segmentCount"] == 25
    assert p["legend"] == ["Travel", "Outer wall"]
    assert p["layers"][0]["segments"][0] == [10, 10, 0.2, 20, 10, 0.2, 1, 1, 8]


@pytest.mark.parametrize("old,new,code", [(b"T0", b"T2", "toolpath_invalid"),
    (b"X20 Y10", b"X260 Y10", "out_of_envelope"), (b"I1 J0", b"I-20 J0", "out_of_envelope"),
    (b"G1 X20 Y10 E.5", b"G1 X20 Y10 E-.5", "toolpath_invalid"),
    (b"; EXECUTABLE_BLOCK_END", b"", "toolpath_invalid"), (b"G17", b"G53", "toolpath_invalid")])
def test_preview_fail_closed(old, new, code):
    with pytest.raises(SliceError) as err:
        parse(_gcode().replace(old, new), ENVELOPE, 1, VERSION, expected_objects=1)
    assert err.value.code == code


def test_zero_exit_is_not_enough():
    report = {"return_code": 0, "error_string": "Success.", "plate_index": 1,
              "sliced_plates": [{"id": 1, "warning_message": ""}]}
    process = {"exitCode": 0, "visibleWindow": False, "stdout": "", "stderr": ""}
    for logs, code in [("[fatal] invalid result", "slice_failed"), ("[warning] mesh removed during repair", "geometry_diagnostic")]:
        with pytest.raises(SliceError) as err:
            bambu.diagnostics(process | {"stdout": logs}, report)
        assert err.value.code == code
    with pytest.raises(SliceError, match="exit report"):
        bambu.diagnostics(process, None)


@NATIVE
@pytest.mark.parametrize("profile_id,material", [(PLA, "PLA"), (PETG, "PETG")])
def test_installed_bambu_slice_20mm(tmp_path, profile_id, material):
    assert profile_id in {p["id"] for p in profiles({})}, "Native proof opted in but the pinned profile was unavailable"
    input_3mf = cube(tmp_path / "transformed 20 mm.3mf")
    original = sha256(input_3mf.read_bytes()).hexdigest()
    work = tmp_path / "job work with spaces"
    result = run_slice(input_3mf, work, OPTIONS | {"profileId": profile_id})
    summary, diag, provenance = (result[k] for k in ("summary", "diagnostics", "provenance"))
    preview = json.loads((work / result["preview"]).read_bytes())
    assert sha256(input_3mf.read_bytes()).hexdigest() == provenance["inputSha256"] == original
    assert diag["exitCode"] == 0 and diag["visibleWindow"] is False
    assert summary["boundsMm"] == {"min": [118, 118, 0], "max": [138, 138, 20]}
    assert summary["usedFilaments"] == [1] and summary["filaments"][0]["material"] == material
    assert 100 < summary["estimatedSeconds"] < 6000 and 1 < summary["estimatedGrams"] < 10
    assert summary["layerCount"] == len(preview["layers"]) == 100
    assert preview["layers"][0]["z"] == 0.2 and preview["layers"][-1]["z"] == 20
    assert preview["depositionMoveCount"] > 1000 and preview["segmentCount"] > 1000
    assert {p.name for p in work.iterdir()} == {result["artifact"], result["preview"]}
    artifact = (work / result["artifact"]).read_bytes()
    assert provenance["engine"]["version"] == VERSION and provenance["profile"]["id"] == profile_id
    assert sha256(artifact).hexdigest() == provenance["artifactSha256"]
    with Package(artifact) as pkg:
        assert pkg.zip.testzip() is None and result["internalPath"] == "Metadata/plate_1.gcode"
        assert sha256(pkg.read(result["internalPath"])).hexdigest() == provenance["archive"]["gcodeSha256"]
    json.dumps(result, allow_nan=False)
    print(material, diag, summary["layerCount"], summary["segmentCount"],
          round(summary["estimatedSeconds"], 2), round(summary["estimatedGrams"], 3))


@NATIVE
def test_installed_bambu_multiple_distinct_objects(tmp_path):
    source = cube(tmp_path / "two cubes.3mf", second_at=(155, 118))
    result = run_slice(source, tmp_path, OPTIONS)
    preview = json.loads((tmp_path / result["preview"]).read_bytes())
    deposited_ids = {segment[-1] for layer in preview["layers"] for segment in layer["segments"] if segment[-2] == 1}
    assert len(deposited_ids) == 2 and None not in deposited_ids
    assert result["summary"]["objectCount"] == 2 and result["summary"]["boundsMm"]["max"] == [175, 138, 20]


@NATIVE
def test_installed_bambu_after_geometry_stl_import_and_write_3mf(tmp_path):
    from services.workers.geometry import edit_scene, import_model, write_3mf

    model = tmp_path / "original synthetic cube 10 mm.stl"
    data = bytearray(84)
    struct.pack_into("<I", data, 80, len(TRI))
    for face in TRI:
        data.extend(struct.pack("<12fH", 0, 0, 0, *(x for i in face for x in VERTICES[i]), 0))
    model.write_bytes(data)
    outputs = tmp_path / "geometry output"
    outputs.mkdir()
    scene = import_model(model, model.name, outputs, "mm")
    assets = {k: outputs / v for k, v in scene["_files"].items()}
    assert len(scene["objects"]) == 1 and scene["objects"][0]["dimensions"] == [10, 10, 10]
    obj = scene["objects"][0]
    edit = edit_scene(scene, {"operation": "setTransform", "selections": [
        {"objectId": obj["objectId"], "geometryRevision": obj["geometryRevision"]}],
        "parameters": {"matrix": [2, 0, 0, 118, 0, 2, 0, 118, 0, 0, 2, 0, 0, 0, 0, 1]}}, assets, outputs)
    assets.update({k: outputs / v for k, v in edit["_files"].items()})
    transformed = tmp_path / "written.3mf"
    write_3mf(edit, assets, transformed, "1")
    slice_result = run_slice(transformed, tmp_path / "work geometry", OPTIONS)
    assert slice_result["summary"]["boundsMm"] == {"min": [118, 118, 0], "max": [138, 138, 20]}
    assert slice_result["summary"]["layerCount"] == 100
    assert model.read_bytes() == bytes(data)


@NATIVE
def test_installed_bambu_in_credential_free_worker_environment(tmp_path):
    # Reproduce the application's stripped worker environment without coupling the adapter
    # fixture to HTTP/job persistence. A deliberately long path triggers short scratch allocation.
    job = tmp_path / "synthetic job workspace with a long name and spaces"
    job.mkdir()
    private_env = job / "environment"
    private_env.mkdir()
    model = cube(job / "input.3mf")
    env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR", "SystemDrive", "COMSPEC", "PATHEXT") if k in os.environ}
    env.update({k: str(private_env) for k in ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TMP", "TEMP", "TMPDIR")})
    env.update(PYTHONPATH=str(Path(__file__).resolve().parents[2]), PYTHONNOUSERSITE="1", PYTHONUTF8="1")
    code = ('from pathlib import Path; import json, sys; from services.api.adapters.slicers import run_slice; '
            'print(json.dumps(run_slice(Path(sys.argv[1]), Path(sys.argv[2]), json.loads(sys.argv[3]))))')
    child = subprocess.run([sys.executable, "-B", "-c", code, str(model), str(job / "out"), json.dumps(OPTIONS)],
                           env=env, cwd=job, capture_output=True, timeout=25)
    assert child.returncode == 0, child.stderr.decode("utf-8", "replace")
    result = json.loads(child.stdout)
    assert result["summary"]["layerCount"] == 100 and result["diagnostics"]["visibleWindow"] is False
