"""Bambu Windows 02.09.01.70 CLI recipe and output checks. Not shared with Orca."""

from hashlib import md5, sha256
from pathlib import Path
import re

from .errors import SliceError
from .package import FORMAT_ERRORS, Package, ZIP_BYTES, compare_meshes, finite, meshes, need
from .presets import PROFILE_LIMIT, bounded_read, load_json
from .toolpath import parse
from .windows import run

DIAGNOSTIC_DIALECT = "bambu-win-diagnostics-v1"
PROTOCOL = "bambu-win-p2s-3mf-v1"
INTERNAL_PATH = "Metadata/plate_1.gcode"
SETTINGS_PATH = "Metadata/project_settings.config"
_GCODE_REL = "http://schemas.bambulab.com/package/2021/gcode"
_FATAL = re.compile(r"\[(?:fatal|error)\]|\b(?:fatal error|segmentation fault|uncaught exception)\b", re.I)
_GEOMETRY = re.compile(r"geometry loss|(?:object|mesh|part|volume|geometry).{0,80}(?:lost|skipped|dropped|removed|empty|vanish|outside|overlap)|no layers|no suitable objects|gcode path conflict|non[- ]manifold", re.I)
_LOG_PREFIX = re.compile(r"\[[0-9 .:\-]+\] \[0x[0-9a-f]+\] (\[(?:warning|error)\]\s+.*)\Z")
# Exact 02.09.01.70 messages only. The shutdown sentinel is accepted only if
# archive toolpath validation also confines T65535 to the approved shutdown block.
_KNOWN_MESSAGES = {
    "[warning] [BambuStudio.cpp:1845 run] cli mode, Current BambuStudio Version 02.09.01.70": "cli_mode",
    "[warning] [BambuStudio.cpp:4326 run] no filament colors found in projects": "profile_default_color",
    "[warning] [SupportParameters.hpp:204 SupportParameters] tree support default to organic support": "unused_support_default",
    "[error] [GCodeProcessor.cpp:5973 process_T] Invalid T command (T65535).": "shutdown_tool_sentinel",
}


def diagnostics(run_result, report):
    result = {"classifier": DIAGNOSTIC_DIALECT, "exitCode": run_result["exitCode"],
              "visibleWindow": run_result["visibleWindow"], "warnings": []}
    warnings = set()
    stdout, stderr = (run_result[k] for k in ("stdout", "stderr"))
    for line in (stdout + "\n" + stderr).splitlines():
        known = _LOG_PREFIX.fullmatch(line.strip())
        code = _KNOWN_MESSAGES.get(" ".join(known[1].split())) if known else None
        if code:
            warnings.add(code)
            continue
        if _GEOMETRY.search(line):
            raise SliceError("geometry_diagnostic", "The slicer reported missing or invalid geometry.", diagnostics=result)
        if _FATAL.search(line):
            raise SliceError("slice_failed", "The slicer reported a fatal or unknown error diagnostic.", diagnostics=result)
        if "[warning]" in line.lower() or "[warn]" in line.lower():
            raise SliceError("slice_diagnostic", "The slicer reported an unclassified warning; output was not accepted.", diagnostics=result)
    result["warnings"] = sorted(warnings - {"cli_mode"})
    if run_result["exitCode"] != 0 or run_result["visibleWindow"]:
        if isinstance(report, dict) and _GEOMETRY.search(str(report.get("error_string", ""))):
            raise SliceError("geometry_diagnostic", "The slicer reported missing or invalid geometry.", diagnostics=result)
        raise SliceError("slice_failed", "The slicer did not exit successfully in CLI mode.", diagnostics=result)
    if stderr.strip():
        raise SliceError("slice_diagnostic", "The slicer wrote an unexpected diagnostic to stderr.", diagnostics=result)
    if (not isinstance(report, dict) or type(report.get("return_code")) is not int or report["return_code"] != 0 or
            report.get("error_string") != "Success." or type(report.get("plate_index")) is not int or
            report["plate_index"] not in (0, 1)):
        raise SliceError("slice_diagnostic", "No successful, version-matched slicer exit report was found.", diagnostics=result)
    layers = report.get("sliced_plates")
    if not (isinstance(layers, list) and len(layers) == 1 and isinstance(layers[0], dict) and layers[0].get("id") == 1):
        raise SliceError("slice_diagnostic", "The slicer did not report exactly the requested plate.", diagnostics=result)
    warning = layers[0].get("warning_message")
    if warning != "":
        code = "geometry_diagnostic" if isinstance(warning, str) and _GEOMETRY.search(warning) else "slice_diagnostic"
        raise SliceError(code, "The slicer reported a warning instead of a clean plate result.", diagnostics=result)
    return result, layers[0]


def invoke(exe: Path, stage: Path, profile):
    for role, data in profile.effective.items():
        (stage / f"{role}.json").write_bytes(data)
    args = [str(exe), "--datadir", str(stage / "config"), "--debug", "2", "--load-settings", "machine.json;process.json",
            "--load-filaments", "filament.json", "--check-preset", "--arrange", "0", "--orient", "0",
            "--mstpp", "75", "--mtcpp", "250000", "--outputdir", str(stage), "--slice", "0",
            "--export-3mf", "output.gcode.3mf", "input.3mf"]
    result = run(args, stage, timeout=95)
    try:
        report = load_json(bounded_read(stage / "result.json", PROFILE_LIMIT))
    except FORMAT_ERRORS:
        report = None
    return diagnostics(result, report)


def _fields(element, tag="metadata"):
    data = {}
    for child in element.findall(tag):
        if "key" in child.attrib:
            need(set(child.attrib) == {"key", "value"} and child.get("key") not in data, "Invalid metadata field")
            data[child.get("key")] = child.get("value")
    return data


def _one(elements):
    need(len(elements) == 1, "Missing or ambiguous output record")
    return elements[0]


def _check_settings(settings, profile):
    p = profile.info
    expected = dict(printer_model=p["machine"], printer_variant="0.4", nozzle_diameter=["0.4"],
                    default_nozzle_volume_type=["Standard"], printer_settings_id=p["presets"]["machine"],
                    print_settings_id=p["presets"]["process"], filament_settings_id=[p["presets"]["filament"]],
                    filament_type=[p["material"]], curr_bed_type=p["bedType"], printable_height="256",
                    printable_area=["0x0", "256x0", "256x256", "0x256"], bed_exclude_area=[], gcode_flavor="marlin",
                    enable_support="0", layer_height="0.2")
    required_echo = {
        "machine": "machine_start_gcode machine_end_gcode layer_change_gcode change_filament_gcode retraction_length",
        # For this build, a matching process name is not proof of application.
        # Require the reviewed stock process fields in their native scalar/vector form.
        "process": ("initial_layer_print_height wall_loops sparse_infill_density spiral_mode enable_support brim_width "
                    "default_acceleration inner_wall_speed internal_solid_infill_speed outer_wall_acceleration outer_wall_speed "
                    "overhang_1_4_speed overhang_2_4_speed overhang_3_4_speed prime_tower_brim_width prime_tower_width "
                    "sparse_infill_pattern sparse_infill_speed top_surface_speed"),
        "filament": "filament_flow_ratio nozzle_temperature nozzle_temperature_initial_layer textured_plate_temp "
                    "textured_plate_temp_initial_layer filament_max_volumetric_speed filament_density",
    }
    for role, keys in required_echo.items():
        resolved = load_json(profile.effective[role])
        expected.update({key: resolved[key] for key in keys.split()})
    if not all(settings.get(key) == value for key, value in expected.items()):
        raise SliceError("effective_settings_mismatch", "The result did not use the approved machine, material or process settings.")


def _check_models(pkg, geometry):
    actual = meshes(pkg, input_only=False)
    try:
        compare_meshes(geometry, actual)
    except ValueError as exc:
        raise SliceError("geometry_diagnostic", "The selected plate did not contain the intended objects, bounds and face counts.") from exc
    file = pkg.xml("Metadata/model_settings.config", PROFILE_LIMIT)
    need(file.tag == "config", "Unexpected model settings format")
    plate = _fields(_one(file.findall("plate")))
    need(plate.get("plater_id") == "1" and plate.get("gcode_file") == INTERNAL_PATH and plate.get("filament_maps") == "1",
         "Plate-to-G-code mapping differs")
    actual_counts = []
    for obj in file.findall("object"):
        if _fields(obj).get("extruder") != "1":
            raise SliceError("material_mismatch", "The exported object material does not match its logical filament.")
        part = _one(obj.findall("part"))
        need(part.get("subtype") == "normal_part", "Unexpected output part type")
        stat = _one(part.findall("mesh_stat"))
        counters = ("edges_fixed", "degenerate_facets", "facets_removed", "facets_reversed", "backwards_edges")
        if any(stat.get(key) != "0" for key in counters):
            raise SliceError("geometry_diagnostic", "The slicer reported changes or losses in an intended mesh.")
        actual_counts.append(stat.get("face_count"))
    need(sorted(actual_counts) == sorted(str(obj.faces) for obj in geometry), "Output mesh counters differ")
    return actual


def _check_materials(pkg, settings, profile, plate_report, slice_plate):
    p = profile.info
    plate_info = load_json(pkg.read("Metadata/plate_1.json", PROFILE_LIMIT))
    material = _one(slice_plate.findall("filament"))
    nozzle = _one(slice_plate.findall("nozzle"))
    nozzle_mm = finite(plate_info.get("nozzle_diameter"), 0.39, 0.41)
    series = load_json(pkg.read("Metadata/filament_sequence.json", PROFILE_LIMIT))
    attrs = material.attrib
    colors = settings.get("filament_colour")
    if not (plate_info.get("version") == 2 and plate_info.get("bed_type") == "textured_plate"
            and type(plate_info.get("first_extruder")) is int and plate_info["first_extruder"] == 0
            and plate_info.get("filament_ids") == [0] and plate_info.get("is_seq_print") is False
            and abs(nozzle_mm - 0.4) < 1e-4 and isinstance(colors, list) and len(colors) == 1
            and plate_info.get("filament_colors") == colors and colors[0] == attrs.get("color")
            and attrs.get("id") == "1" and attrs.get("type") == p["material"] and attrs.get("directly_used") == "true"
            and attrs.get("tray_info_idx") == p["upstreamFilamentId"]
            and attrs.get("nozzle_diameter") == "0.40" and attrs.get("volume_type") == "Standard"
            and attrs.get("used_for_object") == "true" and attrs.get("used_for_support") == "false"
            and nozzle.attrib == {"id": "0", "extruder_id": "1", "nozzle_diameter": "0.4", "volume_type": "Standard"}
            and series == {"plate_1": {"nozzle_sequence": [0], "optimal_assignment": [0], "sequence": [1]}}):
        raise SliceError("material_mismatch", "The archive did not consistently use the requested material and logical filament index.")
    rows = plate_report.get("filaments")
    if not (isinstance(rows, list) and len(rows) == 1 and rows[0].get("id") == 1
            and rows[0].get("filament_id") == p["upstreamFilamentId"]):
        raise SliceError("material_mismatch", "The slicer report did not use the approved logical filament.")
    used = rows[0]
    grams = finite(used.get("total_used_g"), 1e-6, 1e6)
    main_grams = finite(used.get("main_used_g"), 0, grams + 0.001)
    rounded_grams = finite(attrs.get("used_g"), 0, 1e6)
    need(abs(grams - rounded_grams) <= 0.015, "Filament estimates disagree")
    return {"filamentId": 1, "engineToolIndex": 0, "material": p["material"], "color": colors[0],
            "grams": grams, "engineMainGrams": main_grams, "meters": finite(attrs.get("used_m"), 0, 1e5)}, plate_info


def validate_artifact(source, plate_report, profile, geometry, version):
    try:
        with Package(source) as pkg:
            pkg.check_root()
            need(pkg.zip.testzip() is None, "CRC validation failed")
            need({name for name in pkg.names if name.casefold().endswith(".gcode")} == {INTERNAL_PATH},
                 "Wrong number or name of G-code parts")
            need(pkg.check_relationships("Metadata/_rels/model_settings.config.rels") == [(_GCODE_REL, INTERNAL_PATH)],
                 "G-code relationship differs")
            actual = _check_models(pkg, geometry)
            settings_source = pkg.read(SETTINGS_PATH, PROFILE_LIMIT)
            settings = load_json(settings_source)
            _check_settings(settings, profile)
            info = pkg.xml("Metadata/slice_info.config", PROFILE_LIMIT)
            head = _fields(_one(info.findall("header")), "header_item")
            need(info.tag == "config" and head.get("X-BBL-Client-Type") == "slicer" and
                 head.get("X-BBL-Client-Version") == version, "Unexpected archive producer")
            slice_plate = _one(info.findall("plate"))
            plate = _fields(slice_plate)
            need(plate.get("index") == "1" and plate.get("nozzle_diameters") == "0.4" and plate.get("filament_maps") == "1"
                 and plate.get("pause_count") == "0" and plate.get("support_used") == "false", "Unexpected slice plate settings")
            if plate.get("outside") != "false":
                raise SliceError("out_of_envelope", "The slicer marked its result outside the approved build envelope.")
            need(plate_report.get("triangle_count") == sum(obj.faces for obj in actual), "Slice report mesh size differs")
            filament, plate_info = _check_materials(pkg, settings, profile, plate_report, slice_plate)
            need(isinstance(plate_info.get("bbox_objects"), list) and len(plate_info["bbox_objects"]) == len(actual),
                 "Plate object summary differs")
            seconds = finite(plate_report.get("total_predication"), 1, 30 * 86400)
            need(abs(seconds - finite(plate.get("prediction"), 0, 30 * 86400)) <= 2, "Print estimates disagree")
            need(abs(filament["grams"] - finite(plate.get("weight"), 0, 1e6)) <= 0.015, "Plate weight differs")
            gcode = pkg.read(INTERNAL_PATH)
            need(pkg.read(INTERNAL_PATH + ".md5", 64).decode("ascii").lower() ==
                 md5(gcode, usedforsecurity=False).hexdigest(), "G-code checksum differs")
            preview = parse(gcode, profile.envelope, 1, version, expected_objects=len(actual))
            need(abs(preview["layers"][-1]["z"] - max(obj.high[2] for obj in actual)) <= 0.25,
                 "Maximum layer height disagrees with sliced geometry")
    except FORMAT_ERRORS as exc:
        raise SliceError("artifact_invalid", "The sliced archive did not pass structural, plate or consistency checks.") from exc
    summary = {"plate": 1, "estimatedSeconds": seconds, "estimatedGrams": filament["grams"],
               "usedFilaments": [1], "filaments": [filament], "layerCount": len(preview["layers"]),
               "segmentCount": preview["segmentCount"], "objectCount": len(actual),
               "boundsMm": {"min": [min(x.low[i] for x in actual) for i in range(3)],
                            "max": [max(x.high[i] for x in actual) for i in range(3)]},
               "envelopeMm": [256, 256, 256], "estimatesSource": "Bambu Studio CLI result.json + slice_info.config",
               "excludesCustomStartEndFromPreview": True}
    provenance = {"settingsSha256": sha256(settings_source).hexdigest(), "settingsPath": SETTINGS_PATH,
                  "gcodeSha256": sha256(gcode).hexdigest(), "gcodePath": INTERNAL_PATH}
    return preview, summary, provenance


def read_output(stage):
    try:
        return bounded_read(stage / "output.gcode.3mf", ZIP_BYTES)
    except FORMAT_ERRORS as exc:
        raise SliceError("artifact_missing", "The slicer did not produce a readable, bounded slice archive.") from exc
