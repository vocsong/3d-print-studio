"""Offline fixture and fail-closed checks; the native probe is a separate explicit command."""

from hashlib import md5, sha256
from io import BytesIO
import json
from pathlib import Path
from runpy import run_path
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZipInfo

import pytest

from services.api.adapters.slicers import SliceError, bambu, run_slice
from services.api.adapters.slicers.package import CT, Package, compare_meshes, meshes, read_input
from services.api.adapters.slicers.toolpath import Envelope
from services.api.core import ApiError
from services.api.domain.slice_integration import validate_selection


ROOT = Path(__file__).resolve().parents[2]


@pytest.fixture(scope="module")
def probe():
    return run_path(str(ROOT / "scripts" / "probe-slicer-colour"))


def test_colour_fixture_matches_control_geometry_and_reviewed_bytes(probe):
    control, colour = probe["control_fixture"](), probe["colour_fixture"]()
    assert (ROOT / "tests/fixtures/colour-reference-geometry.3mf").read_bytes() == control
    assert sha256(control).hexdigest() == "243260eac6435539027ce717dd2f89fb477160dfc924c39ef08dbe87e1c1d418"
    assert sha256(colour).hexdigest() == "e757bf7070db7adca61845011d5a57b0565e068a26bfc5ea57f3c5a97f819120"
    with Package(control) as baseline, Package(colour) as candidate:
        baseline.check_root(input_only=True)
        geometry = meshes(baseline, input_only=True)
        assert [(g.low, g.high, g.faces) for g in geometry] == [(lo, hi, 12) for lo, hi in probe["BOXES"].values()]
        compare_meshes(geometry, meshes(candidate, input_only=False))
        settings = json.loads(candidate.read(bambu.SETTINGS_PATH))
        assert settings == {"version": probe["VERSION"], "filament_colour": ["#0080C0", "#FF0000"],
                            "filament_type": ["PLA", "PLA"], "filament_settings_id": [probe["FILAMENT_PRESET"]] * 2}


def test_colour_fixtures_are_os_independent_zip_bytes(probe, monkeypatch):
    class PosixZipInfo(ZipInfo):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            self.create_system = 3

    monkeypatch.setitem(probe["control_fixture"].__globals__, "ZipInfo", PosixZipInfo)
    control, colour = probe["control_fixture"](), probe["colour_fixture"]()
    assert sha256(control).hexdigest() == "243260eac6435539027ce717dd2f89fb477160dfc924c39ef08dbe87e1c1d418"
    assert sha256(colour).hexdigest() == "e757bf7070db7adca61845011d5a57b0565e068a26bfc5ea57f3c5a97f819120"
    for payload in (control, colour):
        assert all(info.create_system == 0 for info in ZipFile(BytesIO(payload)).infolist())


def test_geometry_only_adapter_rejects_candidate(tmp_path, probe):
    source = tmp_path / "colour.3mf"
    source.write_bytes(probe["colour_fixture"]())
    with pytest.raises(SliceError) as refused:
        read_input(source, Envelope((256, 256, 256)))
    assert refused.value.code == "unsupported_annotations"
    work = tmp_path / "work"
    with pytest.raises(SliceError) as refused:
        run_slice(source, work, {"engine": "bambu", "profileId": probe["PLA"], "plate": 1, "usedFilaments": [1, 2]})
    assert refused.value.code == "unsupported_materials" and not work.exists()


@pytest.mark.parametrize("patch,code", [
    ({"filamentId": "slot-2"}, "MULTI_MATERIAL_UNVERIFIED"),
    ({"annotations": {"faceFilaments": {"f:0": "slot-2"}}}, "UNSUPPORTED_PRINT_ANNOTATIONS"),
    ({"annotations": {"support": {"f:0": "enforce"}}}, "UNSUPPORTED_PRINT_ANNOTATIONS"),
    ({"annotations": {"seam": {"f:0": "block"}}}, "UNSUPPORTED_PRINT_ANNOTATIONS"),
    ({"unresolvedAnnotations": [{"geometryRevision": "a" * 64, "counts": {"support": 1}}]},
     "UNSUPPORTED_PRINT_ANNOTATIONS"),
])
def test_studio_acknowledgement_does_not_bypass_print_gates(patch, code):
    scene = {"plates": [{"id": "1", "objectIds": ["left", "right"]}],
             "objects": [{"objectId": "left", "filamentId": "slot-1"},
                         {"objectId": "right", "filamentId": "slot-1"} | patch],
             "filaments": [{"id": "slot-1", "material": "PLA", "color": "#0080C0"},
                           {"id": "slot-2", "material": "PLA", "color": "#FF0000"}]}
    with pytest.raises(ApiError) as refused:
        validate_selection(scene, "1", {"material": "PLA"}, {"acknowledgeGeometryOnly": True})
    assert refused.value.code == code


def test_preview_observations_join_objects_by_resource_id(probe):
    # Input-derived stub for the observer only; these tokens are not a toolpath or native evidence.
    gcode = b"; EXECUTABLE_BLOCK_START\nT0\n; MACHINE_START_GCODE_END\n; T3\nT1\n; MACHINE_END_GCODE_START\nT65535\n"
    raw = BytesIO()
    with Package(probe["colour_fixture"]()) as source, ZipFile(raw, "w") as out:
        for name in source.zip.namelist():
            data = source.read(name)
            if name == CT:
                data = data.replace(b"</Types>", b'<Default Extension="gcode" ContentType="text/x.gcode" /></Types>')
            if name == probe["MODEL_SETTINGS"]:
                cfg = source.xml(name)
                cfg[:] = reversed(cfg)
                data = ET.tostring(cfg)
            out.writestr(name, data)
        out.writestr(bambu.INTERNAL_PATH, gcode)
        out.writestr(bambu.INTERNAL_PATH + ".md5", md5(gcode, usedforsecurity=False).hexdigest())
        out.writestr("Metadata/plate_1.json", '{"filament_ids":[0,1]}')
    with Package(raw.getvalue()) as pkg:
        observations = probe["_observe"](pkg)
    assert observations["objects"] == [
        {"name": name, "declaredSlot": str(probe["ASSIGNMENTS"][name]), "boundsMm": [lo, hi], "faces": 12}
        for name, (lo, hi) in probe["BOXES"].items()
    ]
    assert observations["toolCommands"] == {"startup:T0": 1, "layers:T1": 1, "shutdown:T65535": 1}
    assert observations["plateToolIndexes"] == [0, 1]


def test_colour_probe_requires_opt_in_and_never_qualifies_on_exit_zero(tmp_path, probe, monkeypatch):
    process = {"exitCode": 0, "visibleWindow": False, "stdout": "", "stderr": ""}
    (tmp_path / "result.json").write_text(json.dumps({"return_code": 0, "error_string": "Success.", "plate_index": 1,
        "sliced_plates": [{"id": 1, "warning_message": ""}]}), encoding="utf-8")
    evidence = probe["_colour_evidence"](tmp_path, process)
    assert evidence["diagnostics"]["exitCode"] == 0
    assert evidence["status"] == "colour_unproven" and not evidence["archivePresent"]
    main = probe["main"]
    calls = []
    monkeypatch.setitem(main.__globals__, "probe", lambda *, control: calls.append(control) or evidence)
    with pytest.raises(SystemExit) as missing_opt_in:
        main([])
    assert missing_opt_in.value.code == 2 and not calls
    assert main(["--native"]) == 1 and calls == [False]


def test_write_reference_geometry_is_data_only_and_cannot_overwrite(tmp_path, probe, monkeypatch, capsys):
    main = probe["main"]
    monkeypatch.setitem(main.__globals__, "probe", lambda **_: pytest.fail("fixture export must never run the slicer"))
    output = tmp_path / "colour-reference.3mf"
    args = ["--write-reference-geometry", str(output)]
    for extra in ("--native", "--control"):
        with pytest.raises(SystemExit) as invalid:
            main([*args, extra])
        assert invalid.value.code == 2 and not output.exists()
    assert main(args) == 0
    report = json.loads(capsys.readouterr().out)
    data = output.read_bytes()
    assert data == probe["control_fixture"]()
    assert report == {"status": "reference_geometry_written", "inputSha256": sha256(data).hexdigest()}
    with Package(data) as pkg:
        pkg.check_root(input_only=True)
        assert [(g.low, g.high, g.faces) for g in meshes(pkg, input_only=True)] == [
            (lo, hi, 12) for lo, hi in probe["BOXES"].values()
        ]
    assert main(args) == 1 and output.read_bytes() == data
    assert json.loads(capsys.readouterr().out)["code"] == "destination_exists"
