"""Offline parity comparison of synthetic sliced archives, not a slicer or GUI proof."""

from hashlib import md5, sha256
from io import BytesIO
import json
from pathlib import Path
from runpy import run_path
import subprocess
import sys
from xml.etree import ElementTree as ET
from zipfile import ZIP_DEFLATED, ZipFile

import pytest

from services.api.adapters.slicers import SliceError, bambu, catalog, windows
from services.api.adapters.slicers.package import CORE, CT, MODEL, REL, Package, meshes
from services.api.adapters.slicers.presets import json_bytes
from test_slicer import ENVELOPE, VERSION, cube

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "compare-slicer-parity"
PRIVATE = "private-parity-"
COLOUR = "#2453A0"
GCODE = bambu.INTERNAL_PATH
SETTINGS = bambu.SETTINGS_PATH
MODEL_SETTINGS = "Metadata/model_settings.config"
GCODE_RELS = "Metadata/_rels/model_settings.config.rels"
SLICE_INFO = "Metadata/slice_info.config"
INVALID = "unfamiliar_or_invalid_input"
INSTANCE = b'''<model_instance>
      <metadata key="object_id" value="1" />
      <metadata key="instance_id" value="0" />
    </model_instance>'''
PART_EXTRUDER = b'<metadata key="extruder" value="1" />'
# These settings are for synthetic archive checks only, never passed to an engine.
STOCK_PROCESS_FIELDS = {
    "default_acceleration": "3000", "inner_wall_speed": ["150", "150", "150"],
    "internal_solid_infill_speed": ["200", "200", "200"], "outer_wall_acceleration": "2000",
    "outer_wall_speed": ["60", "60", "60"], "overhang_1_4_speed": ["40", "40", "40"],
    "overhang_2_4_speed": ["30", "30", "30"], "overhang_3_4_speed": ["20", "20", "20"],
    "prime_tower_brim_width": "3", "prime_tower_width": "35", "sparse_infill_pattern": "gyroid",
    "sparse_infill_speed": ["200", "200", "200"], "top_surface_speed": ["100", "100", "100"],
}


@pytest.fixture
def profile():
    echo = {
        "machine": {
            "machine_start_gcode": f"; {PRIVATE}start-macro", "machine_end_gcode": "", "layer_change_gcode": "",
            "change_filament_gcode": "", "retraction_length": ["0.8"],
        },
        "process": {
            "initial_layer_print_height": "0.2", "wall_loops": "2", "sparse_infill_density": "15%",
            "spiral_mode": "0", "enable_support": "0", "brim_width": "0", **STOCK_PROCESS_FIELDS,
        },
        "filament": {
            "filament_flow_ratio": ["1"], "nozzle_temperature": ["220"], "nozzle_temperature_initial_layer": ["220"],
            "textured_plate_temp": ["55"], "textured_plate_temp_initial_layer": ["55"],
            "filament_max_volumetric_speed": ["12"], "filament_density": ["1.24"],
        },
    }
    return catalog.Profile(
        info={"id": "synthetic-pla", "profileHash": sha256(json_bytes(echo)).hexdigest(), "machine": "Bambu Lab P2S",
              "material": "PLA", "bedType": "Textured PEI Plate", "upstreamFilamentId": "TEST-PLA",
              "presets": {role: PRIVATE + role for role in echo}},
        effective={role: json_bytes(fields) for role, fields in echo.items()},
        envelope=ENVELOPE,
    )


def _gcode(*, inline_feature=False):
    lines = [f"; BambuStudio {VERSION}", "; total layer number: 100", f"; {PRIVATE}gcode-comment",
             "; EXECUTABLE_BLOCK_START", "T0", "; MACHINE_START_GCODE_END", "G90", "G21", "M83"]
    # One perimeter per layer; this is parser input, not a printable program.
    for layer in range(1, 101):
        z = f"{layer / 5:.1f}"
        lines += ["; CHANGE_LAYER", f"; Z_HEIGHT: {z}", "; LAYER_HEIGHT: 0.2", "; OBJECT_ID: 1",
                  f"G1 X118 Y118 Z{z} F6000"]
        move, feature = "G1 X138 Y118 E.5 F1200", "; FEATURE: Outer wall"
        lines += [f"{move} {feature}"] if inline_feature else [feature, move]
        lines += ["G1 X138 Y138 E.5", "G1 X118 Y138 E.5", "G1 X118 Y118 E.5"]
    lines += ["; MACHINE_END_GCODE_START", "T65535", "; EXECUTABLE_BLOCK_END"]
    return ("\n".join(lines) + "\n").encode("ascii")


def _with_gcode(parts, gcode):
    return parts | {GCODE: gcode, GCODE + ".md5": md5(gcode, usedforsecurity=False).hexdigest().encode("ascii")}


def _slice_info(profile, seconds=150, grams=4.0):
    return f'''<config>
  <header>
    <header_item key="X-BBL-Client-Type" value="slicer" />
    <header_item key="X-BBL-Client-Version" value="{VERSION}" />
    <header_item key="note" value="{PRIVATE}producer-note" />
  </header>
  <plate>
    <metadata key="index" value="1" />
    <metadata key="nozzle_diameters" value="0.4" />
    <metadata key="filament_maps" value="1" />
    <metadata key="pause_count" value="0" />
    <metadata key="support_used" value="false" />
    <metadata key="outside" value="false" />
    <metadata key="prediction" value="{seconds}" />
    <metadata key="weight" value="{grams}" />
    <filament id="1" type="{profile.info['material']}" tray_info_idx="{profile.info['upstreamFilamentId']}"
              color="{COLOUR}" used_g="{grams}" used_m="1.34" directly_used="true" used_for_object="true" used_for_support="false"
              nozzle_diameter="0.40" volume_type="Standard" />
    <nozzle id="0" extruder_id="1" nozzle_diameter="0.4" volume_type="Standard" />
  </plate>
</config>'''.encode("utf-8")


@pytest.fixture
def parts(profile):
    with ZipFile(cube(BytesIO())) as geometry:
        members = {name: geometry.read(name) for name in geometry.namelist()}
    members[CT] = members[CT].replace(b"</Types>", b'<Default Extension="gcode" ContentType="text/x.gcode" /></Types>')
    members[GCODE_RELS] = (f'<Relationships xmlns="{REL[1:-1]}">'
                           f'<Relationship Id="gcode" Target="/{GCODE}" Type="{bambu._GCODE_REL}" />'
                           '</Relationships>').encode("utf-8")
    members[MODEL_SETTINGS] = f'''<config>
  <object id="1">
    <metadata key="name" value="{PRIVATE}cube-name" />
    <metadata key="extruder" value="1" />
    <part id="1" subtype="normal_part">
      {PART_EXTRUDER.decode("ascii")}
      <mesh_stat face_count="12" edges_fixed="0" degenerate_facets="0" facets_removed="0"
                 facets_reversed="0" backwards_edges="0" />
    </part>
  </object>
  <plate>
    <metadata key="plater_id" value="1" />
    <metadata key="gcode_file" value="{GCODE}" />
    <metadata key="filament_maps" value="1" />
    {INSTANCE.decode("ascii")}
  </plate>
</config>'''.encode("utf-8")
    info = profile.info
    settings = {
        "printer_model": info["machine"], "printer_variant": "0.4", "nozzle_diameter": ["0.4"],
        "default_nozzle_volume_type": ["Standard"], "printer_settings_id": info["presets"]["machine"],
        "print_settings_id": info["presets"]["process"], "filament_settings_id": [info["presets"]["filament"]],
        "filament_type": [info["material"]], "filament_ids": [info["upstreamFilamentId"]], "filament_colour": [COLOUR],
        "curr_bed_type": info["bedType"], "printable_height": "256", "printable_area": ["0x0", "256x0", "256x256", "0x256"],
        "bed_exclude_area": [], "gcode_flavor": "marlin", "layer_height": "0.2", "notes": PRIVATE + "project-note",
    }
    for preset in profile.effective.values():
        settings.update(json.loads(preset))
    members[SETTINGS] = json_bytes(settings)
    members[SLICE_INFO] = _slice_info(profile)
    return _with_gcode(members, _gcode())


def _archive(parts):
    buffer = BytesIO()
    with ZipFile(buffer, "w", ZIP_DEFLATED) as archive:
        for name, body in parts.items():
            archive.writestr(name, body)
    return buffer.getvalue()


@pytest.fixture
def slice_receipt(parts, profile):
    args = ({"triangle_count": 12, "total_predication": 150, "filaments": [
        {"id": 1, "filament_id": profile.info["upstreamFilamentId"], "total_used_g": 4, "main_used_g": 4},
    ]}, profile)
    artifact = parts | {
        "Metadata/plate_1.json": json_bytes({"version": 2, "bed_type": "textured_plate", "nozzle_diameter": .4,
                                            "first_extruder": 0, "filament_ids": [0], "filament_colors": [COLOUR],
                                            "is_seq_print": False, "bbox_objects": [{}]}),
        "Metadata/filament_sequence.json": json_bytes({"plate_1": {"nozzle_sequence": [0], "optimal_assignment": [0], "sequence": [1]}}),
    }
    with Package(cube(BytesIO()).getvalue()) as package:
        geometry = meshes(package, input_only=True)
    return artifact, (*args, geometry, VERSION)


def test_native_validator_accepts_exact_process_echoes(slice_receipt):
    artifact, args = slice_receipt
    _, summary, _ = bambu.validate_artifact(_archive(artifact), *args)
    assert (summary["layerCount"], summary["objectCount"], summary["usedFilaments"]) == (100, 1, [1])


@pytest.mark.parametrize("key", STOCK_PROCESS_FIELDS)
def test_native_validator_rejects_drift_with_unchanged_process_id(slice_receipt, key):
    artifact, args = slice_receipt
    settings = json.loads(artifact[SETTINGS])
    prior = settings[key]
    # Same type and list length, but one different value. Preset ID and all
    # other archive/receipt evidence still match the selected profile.
    settings[key] = ["222", *prior[1:]] if isinstance(prior, list) else ("grid" if key == "sparse_infill_pattern" else "10")
    modified = artifact | {SETTINGS: json_bytes(settings)}
    with pytest.raises(SliceError) as refused:
        bambu.validate_artifact(_archive(modified), *args)
    assert refused.value.code == "effective_settings_mismatch"


def test_native_validator_requires_process_echo_presence(slice_receipt):
    artifact, args = slice_receipt
    settings = json.loads(artifact[SETTINGS])
    del settings["sparse_infill_pattern"]
    with pytest.raises(SliceError) as refused:
        bambu.validate_artifact(_archive(artifact | {SETTINGS: json_bytes(settings)}), *args)
    assert refused.value.code == "effective_settings_mismatch"


@pytest.fixture
def compare(tmp_path, monkeypatch, capsys, profile):
    def forbidden(*args, **kwargs):
        pytest.fail("Parity inspection must not launch a process or extract ZIP members")

    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", sys.path.copy())  # run_path target prepends the repo root
    for owner, names in ((bambu, ("invoke", "run")), (windows, ("run",)),
                         (subprocess, ("Popen",)), (ZipFile, ("extract", "extractall"))):
        for name in names:
            monkeypatch.setattr(owner, name, forbidden)
    main = run_path(str(SCRIPT))["main"]

    def pinned_profile(material):
        assert material == "pla"
        return profile

    monkeypatch.setitem(main.__globals__, "pinned_profile", pinned_profile)
    monkeypatch.setitem(main.__globals__, "archive_path", lambda path: path)

    def run(cli, reference, *, exit_code=0, reference_sha256=None):
        args = ["--material", "pla"]
        inputs = {}
        for side, data in (("cli", cli), ("reference", reference)):
            path = tmp_path / f"{PRIVATE}{side} export.gcode.3mf"
            path.write_bytes(data)
            inputs[path] = data, path.stat().st_mtime_ns
            digest = reference_sha256 if side == "reference" and reference_sha256 is not None else sha256(data).hexdigest()
            args += [f"--{side}", str(path), f"--{side}-sha256", digest]
        actual_exit = main(args)
        out, err = capsys.readouterr()
        assert actual_exit == exit_code, out
        assert not err
        assert PRIVATE not in out and SETTINGS not in out and GCODE not in out
        assert set(tmp_path.iterdir()) == inputs.keys()
        for path, (data, mtime) in inputs.items():
            assert path.read_bytes() == data and path.stat().st_mtime_ns == mtime
        report = json.loads(out)
        assert report["schemaVersion"] == 1
        assert report["manualReviewRequired"] is True and report["guiParityVerified"] is False
        return report

    return run


def _assert_refusal(report, code=INVALID):
    assert report == {"schemaVersion": 1, "status": "comparison_refused", "side": "reference", "code": code,
                      "manualReviewRequired": True, "guiParityVerified": False}


def _assert_estimate(report, key, delta, limit, *, outside=False):
    observation = report[key]
    assert observation["absoluteDelta"] == pytest.approx(delta)
    assert observation["limit"] == pytest.approx(limit)
    assert observation["outsideLimit"] is outside


def test_matches_repacked_reference(compare, parts, profile):
    settings = json.loads(parts[SETTINGS])
    reference_parts = _with_gcode(parts, _gcode(inline_feature=True))
    reference_parts[SETTINGS] = json.dumps(dict(reversed(settings.items())), indent=2).encode("utf-8")
    # The plate instance and the part override are optional when the object mapping is unambiguous.
    model = ET.fromstring(parts[MODEL_SETTINGS])
    plate = model.find("plate")
    plate.remove(plate.find("model_instance"))
    part = model.find("object/part")
    part.remove(part.find("metadata[@key='extruder']"))
    reference_parts[MODEL_SETTINGS] = ET.tostring(model)
    reference_parts[SLICE_INFO] = _slice_info(profile, 152, 4.04)  # exactly at the CLI-anchored limits
    cli, reference = _archive(parts), _archive(dict(reversed(reference_parts.items())))
    assert cli != reference and all(parts[key] != reference_parts[key] for key in (SETTINGS, GCODE))

    report = compare(cli, reference)
    assert report["status"] == "comparison_matches"
    assert report["differences"] == [] and report["differentSettingsKeys"] == 0
    assert report["build"] == VERSION and report["material"] == "PLA"
    assert report["profileId"] == profile.info["id"] and report["profileSha256"] == profile.info["profileHash"]
    assert report["estimatesSource"] == "embedded slice_info.config (rounded)"
    _assert_estimate(report, "timeSeconds", 2, 2)
    _assert_estimate(report, "massGrams", .04, .04)
    for side, raw_zip, members in (("cli", cli, parts), ("reference", reference, reference_parts)):
        row = report[side]
        assert row["sha256"] == sha256(raw_zip).hexdigest()
        assert row["settingsSha256"] == sha256(members[SETTINGS]).hexdigest()
        assert row["gcodeSha256"] == sha256(members[GCODE]).hexdigest()
        assert (row["plate"], row["objectCount"], row["faces"], row["engineToolIndex"]) == (1, 1, 12, 0)
        assert row["placedBoundsMm"] == {"min": [118, 118, 0], "max": [138, 138, 20]}
        assert row["depositionBoundsMm"] == {"min": [118, 118, .2], "max": [138, 138, 20]}
        assert row["layerCount"] == 100 and row["layerGridMm"] == [.2, 20, .2]
        assert (row["depositionMoveCount"], row["segmentCount"], row["modelFeatures"]) == (400, 499, ["Outer wall"])


def test_refuses_unrecorded_digest(compare, parts):
    data = _archive(parts)
    _assert_refusal(compare(data, data, exit_code=1, reference_sha256="0" * 64), "archive_hash_mismatch")


def test_refuses_stale_gcode_md5_even_with_matching_archive_sha256(compare, parts):
    changed = parts | {GCODE: parts[GCODE] + b"; valid tail comment, but no longer the checksummed bytes\n"}
    _assert_refusal(compare(_archive(parts), _archive(changed), exit_code=1))


def test_refuses_external_relationship_outside_required_mappings(compare, parts):
    relationships = ET.fromstring(parts[GCODE_RELS])
    # Keep the target present and the required G-code mapping intact.
    relationships[0].set("TargetMode", "External")
    changed = parts | {"Metadata/_rels/slice_info.config.rels": ET.tostring(relationships)}
    _assert_refusal(compare(_archive(parts), _archive(changed), exit_code=1))


def test_refuses_non_cube_with_same_bounds_and_face_count(compare, parts):
    model = ET.fromstring(parts[MODEL])
    model.find(f".//{CORE}vertex").set("x", "1.25")  # skew one corner; all extrema are still represented
    cli, reference = _archive(parts), _archive(parts | {MODEL: ET.tostring(model)})
    with Package(cli) as valid, Package(reference) as skewed:
        assert meshes(valid, input_only=False) == meshes(skewed, input_only=False)
    _assert_refusal(compare(cli, reference, exit_code=1))


@pytest.mark.parametrize("member,before,after,code", [
    pytest.param(SETTINGS, b'"wall_loops":"2"', b'"wall_loops":"3"', "effective_settings_mismatch", id="profile-echo"),
    pytest.param(SLICE_INFO, b'type="PLA"', b'type="PETG"', INVALID, id="material-claim"),
    pytest.param(SLICE_INFO, b'key="support_used" value="false"', b'key="support_used" value="true"', INVALID,
                 id="support-claim"),
    pytest.param(GCODE, b"; FEATURE: Outer wall", b"; FEATURE: Support", INVALID, id="support-deposition"),
    pytest.param(GCODE, b"\nT0\n", b"\nT1\n", "toolpath_invalid", id="wrong-tool"),
    pytest.param(MODEL_SETTINGS, b'<object id="1">', b'<object id="2">', INVALID, id="unbound-object"),
    pytest.param(MODEL_SETTINGS, b'key="object_id" value="1"', b'key="object_id" value="2"', INVALID,
                 id="unbound-instance"),
    pytest.param(MODEL_SETTINGS, b'key="instance_id" value="0"', b'key="instance_id" value="1"', INVALID,
                 id="wrong-instance-index"),
    pytest.param(MODEL_SETTINGS, INSTANCE, INSTANCE * 2, INVALID, id="duplicate-instance"),
    pytest.param(MODEL_SETTINGS, b'<part id="1" subtype="normal_part">\n      ' + PART_EXTRUDER,
                 b'<part id="1" subtype="normal_part"><metadata key="extruder" value="2" />', INVALID,
                 id="part-material-override"),
])
def test_refuses_wrong_archive_evidence(compare, parts, member, before, after, code):
    assert before in parts[member]
    changed = parts[member].replace(before, after, 1)
    candidate = _with_gcode(parts, changed) if member == GCODE else parts | {member: changed}
    _assert_refusal(compare(_archive(parts), _archive(candidate), exit_code=1), code)


@pytest.mark.parametrize("seconds,grams,difference", [
    (304, 1.52, "time_estimate"),
    (303, 1.53, "mass_estimate"),
])
def test_reports_estimates_outside_cli_limits(compare, parts, profile, seconds, grams, difference):
    cli = _archive(parts | {SLICE_INFO: _slice_info(profile, 300, 1.5)})
    reference = _archive(parts | {SLICE_INFO: _slice_info(profile, seconds, grams)})
    report = compare(cli, reference, exit_code=2)
    assert report["status"] == "differences_observed" and report["differences"] == [difference]
    assert (report["cli"]["estimatedSeconds"], report["cli"]["estimatedGrams"]) == (300, 1.5)
    assert (report["reference"]["estimatedSeconds"], report["reference"]["estimatedGrams"]) == (seconds, grams)
    _assert_estimate(report, "timeSeconds", seconds - 300, 3, outside=difference == "time_estimate")
    _assert_estimate(report, "massGrams", grams - 1.5, .02, outside=difference == "mass_estimate")


def test_reports_settings_difference_count_without_names_or_values(compare, parts):
    settings = json.loads(parts[SETTINGS])
    settings[PRIVATE + "extra-setting"] = PRIVATE + "extra-value"
    changed = parts | {SETTINGS: json_bytes(settings)}
    report = compare(_archive(parts), _archive(changed), exit_code=2)
    assert report["status"] == "differences_observed"
    assert report["differences"] == ["effective_settings"] and report["differentSettingsKeys"] == 1
