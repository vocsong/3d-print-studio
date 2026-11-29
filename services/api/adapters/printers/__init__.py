"""Printer transport boundary. Mapping IDs here are opaque, never wire indices."""

from __future__ import annotations

from dataclasses import dataclass
from typing import BinaryIO, Literal, Protocol

ACTIVE = frozenset({'PREPARING', 'PRINTING', 'PAUSED'})
TERMINAL = frozenset({'COMPLETED_REPORTED', 'FAILED', 'CANCELLED'})
PHYSICAL = ('upload', 'start', 'pause', 'resume', 'stop')
CAPABILITIES = ('status', 'inventory', *PHYSICAL, 'camera', 'officialHandoff', 'offlineFirmware')


@dataclass(frozen=True)
class Tray:
    amsUnitId: str
    trayId: str
    material: str | None = None
    color: str | None = None
    spoolKey: str | None = None


@dataclass(frozen=True)
class Job:
    id: str
    execution: str
    attemptId: str | None = None
    artifactSha256: str | None = None
    plate: int | None = None
    internalPath: str | None = None
    confidence: Literal['verified', 'candidate'] = 'verified'


@dataclass(frozen=True)
class Observation:
    connection: str
    sampled_at: float | None = None
    serial: str | None = None
    model: str | None = None
    firmware: str | None = None
    identity_verified: bool = False
    execution: str = 'UNKNOWN'
    job: Job | None = None
    trays: tuple[Tray, ...] = ()
    inventory_complete: bool = False
    nozzle_mm: float | None = None
    plate_type: str | None = None
    free_bytes: int | None = None
    control: str = 'unknown'
    transfer: str = 'unknown'
    camera: str = 'unknown'
    progress: float | None = None
    bed_c: float | None = None
    nozzle_c: float | None = None
    remaining_minutes: int | None = None
    issue: str | None = None
    diagnostics: dict[str, int] | None = None


@dataclass(frozen=True)
class UploadReceipt:
    uploadKey: str
    sha256: str
    size: int


@dataclass(frozen=True)
class Start:
    attempt_id: str
    job_id: str
    receipt: UploadReceipt
    plate: int
    internal_path: str
    mapping: tuple[tuple[str, str] | None, ...]
    options: dict
    deadline: float


@dataclass(frozen=True)
class Control:
    id: str
    action: Literal['pause', 'resume', 'stop']
    job_id: str
    expected_execution: str
    deadline: float


@dataclass(frozen=True)
class Receipt:
    acknowledged: bool


class AdapterError(Exception):
    """Only use fixed adapter codes, never underlying exception/packet data."""

    def __init__(self, code: str):
        super().__init__(code)
        self.code = code


class PrinterAdapter(Protocol):
    def capabilities(self, obs: Observation) -> dict: ...
    def poll(self) -> None: ...
    def request_snapshot(self) -> Observation: ...
    def upload(self, stream: BinaryIO, upload_key: str) -> UploadReceipt: ...
    def request_start(self, cmd: Start) -> Receipt: ...
    def request_control(self, cmd: Control) -> Receipt: ...
    def camera_frame(self) -> bytes: ...
    def close(self) -> None: ...


def capabilities(obs: Observation, version: str, states: dict, evidence: str, last_test: str | None = None) -> dict:
    return {
        'model': obs.model, 'firmware': obs.firmware, 'adapterVersion': version,
        'features': {
            key: {'state': states.get(key, 'unverified'), 'evidence': evidence, 'lastTest': last_test}
            for key in CAPABILITIES
        },
    }
