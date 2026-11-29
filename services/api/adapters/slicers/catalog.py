"""Load only checked-in capability records and their pinned system preset inputs."""

from dataclasses import dataclass
import ctypes
from hashlib import sha256
from pathlib import Path
import platform
import re
import sys

from .errors import SliceError
from .presets import BblResolver, PROFILE_LIMIT, bounded_read, file_hash, json_bytes, load_json
from .toolpath import Envelope

_MANIFEST = Path(__file__).resolve().parents[4] / "profiles" / "slicer-capabilities.json"


@dataclass(frozen=True)
class Profile:
    info: dict
    effective: dict[str, bytes]
    envelope: Envelope
    # An envelope by itself need not be a rectangular bed. Only the checked
    # machine projection below declares a zero-origin rectangle without exclusions.
    rectangular_bed: bool = False


def records():
    try:
        data = load_json(bounded_read(_MANIFEST, PROFILE_LIMIT))
        if data.get("schemaVersion") != 1 or not isinstance(data.get("engines"), list):
            raise ValueError("Unknown capability catalog")
        return data["engines"]
    except (ValueError, AttributeError, OSError) as exc:
        raise SliceError("capability_invalid", "The checked-in slicer capability records could not be read.") from exc


def local_windows_path(value):
    # Reject network/UNC paths before resolving or accessing their contents.
    if not isinstance(value, (str, Path)):
        raise ValueError("Expected a local native path")
    path = Path(value)
    if not path.is_absolute() or not re.fullmatch(r"[A-Za-z]:", path.drive):
        raise ValueError("Expected a drive-qualified local path")
    drive_type = ctypes.WinDLL("kernel32", winmode=0x0800).GetDriveTypeW
    drive_type.argtypes, drive_type.restype = [ctypes.c_wchar_p], ctypes.c_uint
    if drive_type(path.anchor) != 3:  # DRIVE_FIXED; never probe a mounted network store
        raise ValueError("Expected a fixed local volume")
    resolved = path.resolve()
    if resolved != path:
        raise ValueError("Linked paths are not supported")
    return resolved


def verify(config, record):
    if not record.get("verified"):
        raise SliceError("engine_unverified", record["reason"])
    if sys.platform != record["platform"] or platform.machine().upper() != record["architecture"]:
        raise SliceError("engine_unsupported", "This slicer capability is not verified on this platform.")
    try:
        exe = local_windows_path(config.get("bambuExecutable", record["executable"]))
        if exe.name.lower() != "bambu-studio.exe":
            raise ValueError("Wrong executable name")
        for relative, expected in record["fingerprints"].items():
            path = local_windows_path(exe.parent / relative)
            if file_hash(path) != expected:
                raise SliceError("engine_unverified", "The installed Bambu build or its CLI resources do not match the verified capability.")
        return exe
    except FileNotFoundError as exc:
        raise SliceError("engine_missing", "The pinned Bambu installation or a required CLI resource is missing.") from exc
    except (ValueError, OSError) as exc:
        raise SliceError("engine_unverified", "The installed Bambu build could not be verified.") from exc


def profile(exe, record, selection) -> Profile:
    entry = next((x for x in record.get("profiles", []) if x["id"] == selection), None)
    if entry is None:
        raise SliceError("profile_unapproved", "Choose an approved profile for the selected engine.")
    names = entry["presets"]
    try:
        root = local_windows_path(exe.parent / "resources" / "profiles" / "BBL")
        resolver = BblResolver(root, record["presetFingerprints"])
        items = {kind: resolver.resolve(kind, name) for kind, name in names.items()}
    except FileNotFoundError as exc:
        raise SliceError("profile_missing", "The approved system presets are missing.") from exc
    except (OSError, ValueError) as exc:
        raise SliceError("profile_invalid", "The approved system presets could not be read.") from exc
    settings = {kind: dict(item.settings) for kind, item in items.items()}
    machine, process, filament = (settings[key] for key in ("machine", "process", "filament"))
    process["curr_bed_type"] = entry["bedType"]
    # The approved machine is a rectangular (non-exclusion) plate. Do not generalize this to other presets.
    if (machine.get("printer_model") != entry["machine"] or machine.get("nozzle_diameter") != ["0.4"]
            or machine.get("printable_area") != ["0x0", "256x0", "256x256", "0x256"]
            or machine.get("bed_exclude_area") != [] or machine.get("printable_height") != "256"
            or process.get("compatible_printers") != [names["machine"]]
            or filament.get("compatible_printers") != [names["machine"]]
            or filament.get("filament_type") != [entry["material"]]
            or filament.get("filament_id") != entry["filamentId"]):
        raise SliceError("profile_invalid", "The effective profile is not the approved P2S 0.4 mm combination.")
    effective = {kind: json_bytes(d) for kind, d in settings.items()}
    effective_hashes = {kind: sha256(data).hexdigest() for kind, data in effective.items()}
    if effective_hashes != entry["effectiveFingerprints"]:
        raise SliceError("profile_unapproved", "The resolved settings do not match the approved effective profile.")
    source_hashes = {path: digest for item in items.values() for path, digest in item.sources.items()}
    info = {k: entry[k] for k in ("id", "label", "machine", "nozzleMm", "bedType", "material", "layerHeightMm", "presets")}
    info.update(engine=record["id"], variant=record["variant"], effectiveHashes=effective_hashes,
                sourceHashes=source_hashes, profileHash=sha256(json_bytes(effective_hashes)).hexdigest(),
                usedFilaments=[1], upstreamFilamentId=entry["filamentId"], approvedFor="local-slice-review")
    return Profile(info, effective, Envelope((256, 256, 256)), rectangular_bed=True)
