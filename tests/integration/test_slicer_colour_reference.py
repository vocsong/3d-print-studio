"""Offline reference inspection checks using synthetic 3MFs, never slicer output."""

from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from runpy import run_path
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZipInfo

import pytest

from services.api.adapters.slicers import bambu
from services.api.adapters.slicers.package import CORE, CT, MODEL, Package, compare_meshes, meshes


ROOT = Path(__file__).resolve().parents[2]
NOTE = "synthetic-reference-note-not-for-stdout"


@pytest.fixture(scope="module")
def script():
    return run_path(str(ROOT / "scripts" / "probe-slicer-colour"))


@pytest.fixture
def offline_main(script, monkeypatch):
    def forbid_native(*args, **kwargs):
        pytest.fail("Reference inspection must not run the slicer")

    main = script["main"]
    monkeypatch.setitem(main.__globals__, "probe", forbid_native)
    monkeypatch.setattr(script["windows"], "run", forbid_native)
    monkeypatch.setattr(bambu, "run", forbid_native)
    return main


def _json_bytes(project):
    # Noncanonical whitespace ensures the reported hash binds the stored settings bytes.
    return (json.dumps(project, indent=2) + "\n").encode("utf-8")


def _archive(parts):
    buffer = BytesIO()
    with ZipFile(buffer, "w") as archive:
        for name, data in parts.items():
            archive.writestr(ZipInfo(name), data)
    return buffer.getvalue()


@pytest.fixture
def reference_parts(script):
    with ZipFile(BytesIO(script["colour_fixture"]())) as archive:
        parts = {name: archive.read(name) for name in archive.namelist()}
    # The pinned exporter declares this type even when no .gcode member is present.
    assert b"</Types>" in parts[CT]
    parts[CT] = parts[CT].replace(b"</Types>", b'<Default Extension="gcode" ContentType="text/x.gcode"/></Types>')
    parts[bambu.SETTINGS_PATH] = _json_bytes({
        "name": "project_settings", "from": "project", "version": "02.09.01.70",
        "printer_settings_id": "Bambu Lab P2S 0.4 nozzle", "printer_model": "Bambu Lab P2S",
        "print_settings_id": "0.20mm Standard @BBL P2S", "curr_bed_type": "Textured PEI Plate",
        "nozzle_diameter": ["0.4"], "default_nozzle_volume_type": ["Standard"],
        "filament_settings_id": [script["FILAMENT_PRESET"]] * 2, "filament_ids": ["GFA00", "GFA00"],
        "filament_colour": script["COLOURS"], "filament_type": ["PLA", "PLA"],
        "filament_map": ["1", "1"], "filament_diameter_map": ["0.4", "0.4"], "filament_volume_map": ["0", "0"],
        "filament_extruder_variant": ["Std", "Std"], "filament_self_index": ["1", "2"],
        "notes": NOTE,
    })
    return parts


@pytest.fixture
def inspect(offline_main, tmp_path, capsys):
    def run(data, *, refused=False, digest=None):
        path = tmp_path / "reference.3mf"
        path.write_bytes(data)
        mtime = path.stat().st_mtime_ns
        args = ["--inspect-reference", str(path), "--expected-sha256", digest or sha256(data).hexdigest()]
        assert offline_main(args) == (1 if refused else 0)
        stdout = capsys.readouterr().out
        report = json.loads(stdout)
        assert report["status"] == ("reference_refused" if refused else "reference_shape_observed")
        assert "settings" not in report and NOTE not in stdout
        assert path.read_bytes() == data and path.stat().st_mtime_ns == mtime
        assert set(tmp_path.iterdir()) == {path}
        return report

    return run


@pytest.mark.parametrize("rows_per_slot", [1, 2])
def test_inspect_reference_observes_unsliced_shape_read_only(inspect, reference_parts, rows_per_slot):
    settings = json.loads(reference_parts[bambu.SETTINGS_PATH])
    settings["filament_extruder_variant"] = ["Std"] * (2 * rows_per_slot)
    settings["filament_self_index"] = ["1"] * rows_per_slot + ["2"] * rows_per_slot
    raw_settings = reference_parts[bambu.SETTINGS_PATH] = _json_bytes(settings)
    data = _archive(reference_parts)
    report = inspect(data)
    assert report["sha256"] == sha256(data).hexdigest()
    assert report["settingsSha256"] == sha256(raw_settings).hexdigest()
    assert report["geometryCheck"] == {"placedCuboidSurfaces": 2, "cornerToleranceMm": .025}
    assert report["manualReviewRequired"] is True


def test_inspect_reference_requires_a_digest_and_excludes_other_modes(offline_main, tmp_path, reference_parts):
    path = tmp_path / "reference.3mf"
    data = _archive(reference_parts)
    path.write_bytes(data)
    mtime = path.stat().st_mtime_ns
    mode = ["--inspect-reference", str(path)]
    digest = ["--expected-sha256", sha256(data).hexdigest()]
    export = ["--write-reference-geometry", str(tmp_path / "geometry.3mf")]
    for args in (
        mode, [*mode, digest[0]], [*mode, digest[0], "a" * 63], [*mode, digest[0], "z" * 64],
        [mode[0], *digest], [*mode, *digest, "--native"], [*mode, *digest, "--control"],
        [*mode, *digest, *export], ["--native", *digest], [*export, *digest],
    ):
        with pytest.raises(SystemExit) as error:
            offline_main(args)
        assert error.value.code == 2, args
    assert path.read_bytes() == data and path.stat().st_mtime_ns == mtime
    assert set(tmp_path.iterdir()) == {path}


def test_inspect_reference_refuses_wrong_hash(inspect, reference_parts):
    inspect(_archive(reference_parts), refused=True, digest="0" * 64)


def test_inspect_reference_refuses_sparse_candidate(inspect, script):
    inspect(script["colour_fixture"](), refused=True)


@pytest.mark.parametrize("patch", [
    pytest.param({"name": "machine_settings"}, id="wrong-name"),
    pytest.param({"from": "system"}, id="wrong-source"),
    pytest.param({"version": "02.09.01.69"}, id="wrong-version"),
    pytest.param({"printer_settings_id": "Bambu Lab P2S 0.6 nozzle"}, id="wrong-machine-preset"),
    pytest.param({"filament_colour": ["#FF0000", "#0080C0"]}, id="reversed-palette"),
    pytest.param({"filament_map": [1, 1]}, id="numeric-map"),
    pytest.param({"notes": [NOTE, 1]}, id="non-string-array-value"),
    pytest.param({"filament_extruder_variant": [], "filament_self_index": []}, id="empty-variant-groups"),
    pytest.param({"filament_self_index": ["1"]}, id="different-array-lengths"),
    pytest.param({"filament_extruder_variant": ["Std"] * 4, "filament_self_index": ["1", "1", "1", "2"]},
                 id="unbalanced-variant-groups"),
    pytest.param({"filament_extruder_variant": ["Std"] * 4, "filament_self_index": ["1", "2", "1", "2"]},
                 id="interleaved-variant-groups"),
])
def test_inspect_reference_refuses_bad_project_fields(inspect, reference_parts, patch):
    settings = json.loads(reference_parts[bambu.SETTINGS_PATH])
    reference_parts[bambu.SETTINGS_PATH] = _json_bytes(settings | patch)
    inspect(_archive(reference_parts), refused=True)


def test_inspect_reference_refuses_a_gcode_member(inspect, reference_parts):
    reference_parts[bambu.INTERNAL_PATH] = b"; synthetic marker, not a toolpath\n"
    inspect(_archive(reference_parts), refused=True)


def test_inspect_reference_refuses_external_relationship(inspect, reference_parts, script):
    name = script["COMPONENT_RELS"]
    relationships = ET.fromstring(reference_parts[name])
    # Keep the target name intact: even a matching package path is not an internal link in this mode.
    relationships[0].set("TargetMode", "External")
    reference_parts[name] = ET.tostring(relationships, encoding="utf-8", xml_declaration=True)
    inspect(_archive(reference_parts), refused=True)


@pytest.mark.parametrize("xpath,values", [
    pytest.param("object/metadata[@key='extruder']", ("2", "1"), id="swapped-object-slots"),
    pytest.param("plate/metadata[@key='filament_maps']", ("1 2",), id="wrong-nozzle-map"),
    pytest.param("plate/model_instance/metadata[@key='object_id']", ("3", "3"), id="duplicate-plate-object"),
])
def test_inspect_reference_refuses_bad_model_settings(inspect, reference_parts, script, xpath, values):
    name = script["MODEL_SETTINGS"]
    settings = ET.fromstring(reference_parts[name])
    for row, value in zip(settings.findall(xpath), values, strict=True):
        row.set("value", value)
    reference_parts[name] = ET.tostring(settings, encoding="utf-8", xml_declaration=True)
    inspect(_archive(reference_parts), refused=True)


LEFT_PART = "3D/Objects/object_3.model"


def _mesh_part(parts):
    model = ET.fromstring(parts[LEFT_PART])
    return model, model.find(f"{CORE}resources/{CORE}object/{CORE}mesh")


def _set_triangle(triangle, indices):
    for i, index in enumerate(indices, 1):
        triangle.set(f"v{i}", str(index))


@pytest.mark.parametrize("change", ["skew-corner", "duplicate", "reverse-winding", "overlap", "internal-face", "unused-model"])
def test_inspect_refuses_same_bounds_and_count_but_different_geometry(inspect, reference_parts, change):
    original = _archive(reference_parts)
    model, mesh = _mesh_part(reference_parts)
    vertices, triangles = mesh
    if change == "skew-corner":
        vertices[0].set("x", "1.25")
    elif change == "duplicate":
        _set_triangle(triangles[1], (0, 2, 1))
    elif change == "reverse-winding":
        _set_triangle(triangles[1], (0, 2, 3))
    elif change == "overlap":
        _set_triangle(triangles[1], (0, 3, 1))  # outward, but shares a boundary edge, not a diagonal
    elif change == "internal-face":
        _set_triangle(triangles[1], (0, 2, 7))
    else:
        reference_parts["3D/Objects/object_99.model"] = reference_parts[LEFT_PART]
    reference_parts[LEFT_PART] = ET.tostring(model, encoding="utf-8", xml_declaration=True)
    changed = _archive(reference_parts)
    # Bounds and count alone accepted all these cases.
    with Package(original) as control, Package(changed) as candidate:
        compare_meshes(meshes(control, input_only=False), meshes(candidate, input_only=False))
    inspect(changed, refused=True)


def test_inspect_accepts_different_local_coordinates_order_and_diagonal(inspect, reference_parts):
    model, mesh = _mesh_part(reference_parts)
    vertices, triangles = mesh
    for vertex in vertices:
        for axis in "xyz":
            vertex.set(axis, str(float(vertex.get(axis)) / 2 - 1))
    component_model = ET.fromstring(reference_parts[MODEL])
    component = component_model.find(f"{CORE}resources/{CORE}object/{CORE}components/{CORE}component")
    component.set("transform", "2 0 0 0 2 0 0 0 2 2 2 2")
    _set_triangle(triangles[0], (0, 3, 1))
    _set_triangle(triangles[1], (1, 3, 2))  # opposite diagonal, same outward square
    vertices[:] = reversed(vertices)
    for triangle in triangles:
        _set_triangle(triangle, [7 - int(triangle.get(f"v{i}")) for i in (2, 3, 1)])
    triangles[:] = reversed(triangles)
    reference_parts[MODEL] = ET.tostring(component_model, encoding="utf-8", xml_declaration=True)
    reference_parts[LEFT_PART] = ET.tostring(model, encoding="utf-8", xml_declaration=True)
    report = inspect(_archive(reference_parts))
    assert report["geometryCheck"]["placedCuboidSurfaces"] == 2
    assert report["manualReviewRequired"]
