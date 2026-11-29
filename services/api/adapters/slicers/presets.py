"""Resolve pinned upstream BBL presets; never consult writable Studio preset stores."""

from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import re
import stat

from .errors import SliceError

PROFILE_LIMIT = 512 * 1024
_META = frozenset({"name", "inherits", "include", "type", "from", "setting_id", "instantiation",
                   "description", "version", "filament_id"})
_KINDS = frozenset({"machine", "process", "filament"})
_NAME = re.compile(r"[A-Za-z0-9@ ._+()\-]{1,160}\Z")


def json_bytes(value) -> bytes:
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False) + "\n").encode("utf-8")


def load_json(data: bytes):
    def object_pairs(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("Duplicate JSON key")
            result[key] = value
        return result

    def nonfinite(_):
        raise ValueError("Nonfinite JSON constant")

    return json.loads(data.decode("utf-8-sig"), object_pairs_hook=object_pairs, parse_constant=nonfinite)


def regular_file(path: Path):
    """Reject symlinks, reparse points and non-files at the final component."""
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
        raise OSError("Expected a regular file")
    return info


def bounded_read(path: Path, maximum: int) -> bytes:
    if regular_file(path).st_size > maximum:
        raise ValueError("File limit exceeded")
    with path.open("rb") as f:
        data = f.read(maximum + 1)
    if len(data) > maximum:
        raise ValueError("File limit exceeded")
    return data


def file_hash(path: Path, maximum: int = 256 * 1024**2) -> str:
    if regular_file(path).st_size > maximum:
        raise ValueError("File limit exceeded")
    digest = sha256()
    total = 0
    with path.open("rb") as f:
        while block := f.read(1024**2):
            total += len(block)
            if total > maximum:
                raise ValueError("File limit exceeded")
            digest.update(block)
    return digest.hexdigest()


def _profile_name(name):
    return (isinstance(name, str) and bool(_NAME.fullmatch(name)) and name not in {".", ".."}
            and name == name.strip() and not name.endswith("."))


@dataclass(frozen=True)
class Resolved:
    settings: dict
    sources: dict[str, str]


class BblResolver:
    def __init__(self, root: Path, approved: dict[str, str] | None = None):
        self.root = root.resolve(strict=True)
        self.approved = approved
        self._memo: dict[tuple[str, str], Resolved] = {}

    def resolve(self, kind: str, name: str) -> Resolved:
        return self._resolve(kind, name, ())

    def _resolve(self, kind, name, trail):
        if kind not in _KINDS or not _profile_name(name):
            raise SliceError("profile_invalid", "Unsafe upstream preset reference.")
        key = kind, name
        if key in trail:
            raise SliceError("profile_cycle", "An upstream preset inheritance/include cycle was found.")
        if len(trail) >= 24 or len(self._memo) >= 80:
            raise SliceError("profile_invalid", "Upstream preset graph exceeds its bounds.")
        if key in self._memo:
            return self._memo[key]
        relative = f"{kind}/{name}.json"
        path = self.root / relative
        try:
            # Preset names are literal names within a category, never relative paths or aliases.
            if path.resolve() != path:
                raise ValueError("Linked preset")
            source = bounded_read(path, PROFILE_LIMIT)
        except FileNotFoundError as exc:
            raise SliceError("profile_missing", "An upstream preset or dependency is missing.") from exc
        except (OSError, ValueError) as exc:
            raise SliceError("profile_invalid", "Cannot read an upstream preset safely.") from exc
        digest = sha256(source).hexdigest()
        if self.approved is not None and self.approved.get(relative) != digest:
            raise SliceError("profile_unapproved", "An upstream preset does not match the approved snapshot.")
        try:
            data = load_json(source)
            if (not isinstance(data, dict) or data.get("name") != name or data.get("type", kind) != kind):
                raise ValueError("Unexpected preset identity")
            parent = data.get("inherits", "")
            includes = data.get("include", [])
            if not isinstance(parent, str) or not isinstance(includes, list) or len(includes) > 16:
                raise ValueError("Invalid dependency list")
            if not all(_profile_name(item) for item in includes) or len(set(includes)) != len(includes):
                raise ValueError("Invalid include reference")
            for setting, value in data.items():
                if setting not in _META and not (isinstance(value, str) or
                        (isinstance(value, list) and all(isinstance(x, str) for x in value))):
                    raise ValueError("Unknown upstream setting encoding")
        except (ValueError, RecursionError) as exc:
            raise SliceError("profile_invalid", "An upstream preset does not match the supported JSON format.") from exc

        # This BBL dialect uses a single parent, ordered include fragments, and then leaf overrides.
        # Metadata identifying a parent/fragment must not leak into the CLI leaf identity.
        settings, sources = {}, {}
        for dep in ([parent] if parent else []) + includes:
            part = self._resolve(kind, dep, (*trail, key))
            settings.update({k: v for k, v in part.settings.items() if k not in _META or
                             (kind == "filament" and dep == parent and k == "filament_id")})
            sources.update(part.sources)
        settings.update({k: v for k, v in data.items() if k not in {"inherits", "include"}})
        settings["type"] = kind
        sources[relative] = digest
        result = Resolved(settings, sources)
        self._memo[key] = result
        return result
