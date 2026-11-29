"""Local slicer boundary. Only reviewed, installed engines may create artifacts."""

from hashlib import sha256
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from threading import BoundedSemaphore
from uuid import uuid4

from services.api.core import digest, is_disk_full

from . import bambu, catalog, windows
from .errors import SliceError
from .package import read_input
from .presets import json_bytes, load_json
from .process_review import advanced_review, process_review

__all__ = ["SliceError", "capabilities", "preparation_profiles", "profiles", "run_slice"]
_LOCAL_JOB = BoundedSemaphore(1)


def _config(config):
    if not isinstance(config, dict):
        raise SliceError("invalid_options", "Expected a trusted slicer configuration object.")
    return config


def _recipe(record):
    # A capability row is necessary but does not itself register an executable recipe.
    # In particular, loading an Orca executable never reuses Bambu flags or profile semantics.
    if record["id"] != "bambu" or record.get("recipe") != bambu.PROTOCOL:
        raise SliceError("engine_unverified", record.get("reason", "The engine has no verified local CLI recipe."))
    return bambu


def _entries(config):
    for record in catalog.records():
        try:
            recipe = _recipe(record)
            exe = catalog.verify(config, record)
        except SliceError as exc:
            yield record, None, None, [], exc
            continue
        ok, rejected = [], []
        for row in record["profiles"]:
            try:
                ok.append(catalog.profile(exe, record, row["id"]))
            except SliceError as exc:
                rejected.append({"profileId": row["id"], "code": exc.code, "reason": str(exc)})
        yield record, recipe, exe, ok, rejected


def capabilities(config: dict) -> dict:
    """Read installed evidence; it never spawns an executable or reads user preset stores."""
    variants = []
    for record, _, _, approved, issues in _entries(_config(config)):
        item = {key: record[key] for key in ("id", "variant", "platform", "verified", "version", "architecture",
                                             "runner", "fingerprints") if key in record}
        item.update(available=bool(approved), profileIds=[p.info["id"] for p in approved])
        if isinstance(issues, SliceError):
            item.update(code=issues.code, reason=str(issues))
        elif issues:
            item["rejectedProfiles"] = issues
        variants.append(item)
    engines = []
    for name in dict.fromkeys(v["id"] for v in variants):
        candidates = [v for v in variants if v["id"] == name]
        active = next((v for v in candidates if v["available"]), None)
        engines.append({"id": name, "available": active is not None, "activeVariant": active["variant"] if active else None,
                        "profileIds": active["profileIds"] if active else [], "variants": candidates})
    return {"schemaVersion": 1, "engines": engines, "scope": "local-slice-review", "transmit": False,
            "limitations": {"input": "geometry-only-3mf", "plates": [1], "logicalFilaments": [1],
                            "customSettings": False, "annotations": False, "guiParityVerified": False}}


def _approved_profiles(config):
    for _, _, _, approved, _ in _entries(_config(config)):
        yield from approved


def profiles(config: dict) -> list[dict]:
    """Return immutable job profile snapshots, exactly as emitted by the native adapter."""
    return [p.info for p in _approved_profiles(config)]


def preparation_profiles(config: dict) -> list[dict]:
    """Expose allowlisted display facts without changing queued or native slice snapshots."""
    result = []
    for p in _approved_profiles(config):
        process = load_json(p.effective["process"])
        filament = load_json(p.effective["filament"])
        result.append(p.info | {"buildEnvelopeMm": {"min": [0, 0, 0], "max": list(p.envelope.high)},
                                "processReview": process_review(process),
                                "advancedReview": advanced_review(process, filament, p.info.get("bedType"))})
    return result


def _select(options):
    if not isinstance(options, dict):
        raise SliceError("invalid_options", "Expected a slice options object.")
    if options.keys() - {"config", "engine", "profileId", "variant", "profileHash", "profileSnapshotHash", "plate", "usedFilaments"}:
        raise SliceError("unsupported_settings", "Custom settings, transformations and annotations are not supported by this slicer.")
    plate = options.get("plate")
    used = options.get("usedFilaments")
    if type(plate) is not int or plate != 1:
        raise SliceError("unsupported_plate", "This slicer recipe accepts only plate 1 in a reviewed 3MF export.")
    if type(used) is not list or len(used) != 1 or type(used[0]) is not int or used != [1]:
        raise SliceError("unsupported_materials", "This slicer recipe accepts only one logical filament, with ID 1.")
    engine = options.get("engine")
    candidates = [r for r in catalog.records() if r["id"] == engine]
    if not candidates:
        raise SliceError("engine_unknown", "Choose an explicitly supported slicer engine.")
    record = next((r for r in candidates if r["platform"] == sys.platform), None)
    if record is None:
        raise SliceError("engine_unsupported", "No capability was recorded for this engine on the current platform.")
    recipe = _recipe(record)
    exe = catalog.verify(_config(options.get("config", {})), record)
    profile = catalog.profile(exe, record, options.get("profileId"))
    # These fields are expectations, never settings. The service additionally binds
    # the complete snapshot: effective bytes can stay the same while provenance changes.
    if (any(key in options and options[key] != profile.info[key] for key in ("variant", "profileHash"))
            or "profileSnapshotHash" in options and options["profileSnapshotHash"] != digest(profile.info)):
        raise SliceError("profile_changed", "The slicer build or effective profile changed after queueing. Review the current profile and slice again.")
    return record, recipe, exe, profile


def _publish(output, uid, path_data):
    written = []
    try:
        for suffix, data in path_data.items():
            path = output / (uid + suffix)
            with path.open("xb") as dest:
                written.append(path)
                dest.write(data)
    except BaseException:
        for path in written:
            path.unlink(missing_ok=True)
        raise


def run_slice(input: Path, work: Path, options: dict) -> dict:
    """Slice reviewed transformed geometry; return a result only after archive/preview validation."""
    record, recipe, exe, profile = _select(options)
    if Path(input).suffix.lower() != ".3mf":
        raise SliceError("invalid_geometry", "Slice input must be a reviewed geometry-only 3MF.")
    if not _LOCAL_JOB.acquire(blocking=False):
        raise SliceError("slicer_busy", "Another slice is running in this worker.")
    try:
        return _slice(Path(input), Path(work), record, recipe, exe, profile)
    except OSError as exc:
        if is_disk_full(exc):
            raise  # The worker reports genuine storage exhaustion separately from other slice I/O.
        raise SliceError("slice_io", "Could not prepare, clean up or write the local slice work directory.") from exc
    finally:
        _LOCAL_JOB.release()


def _slice(source, work, record, recipe, exe, profile):
    try:
        work = catalog.local_windows_path(work.absolute())
        source = catalog.local_windows_path(source.absolute())
    except (ValueError, OSError) as exc:
        raise SliceError("slice_io", "The slicer requires local, non-linked paths on a fixed volume.") from exc
    data, staged, geometry = read_input(source, profile.envelope)
    work.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=windows.STAGE_PREFIX, dir=windows.scratch_base(work)) as directory:
        stage = Path(directory)
        (stage / "input.3mf").write_bytes(staged)
        diagnostic, plate = recipe.invoke(exe, stage, profile)
        artifact = recipe.read_output(stage)
        preview, summary, archive_info = recipe.validate_artifact(artifact, plate, profile, geometry, record["version"])
        preview_data = json_bytes(preview)
    uid = "slice-" + uuid4().hex
    _publish(work, uid, {".gcode.3mf": artifact, ".preview.json": preview_data})
    return {"artifact": uid + ".gcode.3mf", "preview": uid + ".preview.json", "internalPath": recipe.INTERNAL_PATH,
            "summary": summary, "diagnostics": diagnostic,
            "provenance": {"schemaVersion": 1, "inputSha256": sha256(data).hexdigest(),
                           "stagedInputSha256": sha256(staged).hexdigest(), "artifactSha256": sha256(artifact).hexdigest(), "previewSha256": sha256(preview_data).hexdigest(),
                           "engine": {key: record[key] for key in ("id", "variant", "version", "fingerprints", "recipe", "runner")},
                           "profile": profile.info, "archive": archive_info}}
