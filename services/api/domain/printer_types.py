"""HTTP input shapes and the normalized, protocol-neutral prepared print contract."""

from __future__ import annotations

import json
import re
from datetime import datetime, timezone
from pathlib import PurePosixPath
from typing import Annotated, Any, Literal

from pydantic import AfterValidator, BaseModel, ConfigDict, Field, SecretStr, StringConstraints, model_validator

from services.api.core import ApiError

Id = Annotated[str, StringConstraints(min_length=1, max_length=96, pattern=r'^[A-Za-z0-9_.:-]+$')]
Name = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=120)]
Text = Annotated[str, StringConstraints(min_length=1, max_length=253)]
Serial = Annotated[str, StringConstraints(pattern=r'^[A-Za-z0-9_-]{1,64}$')]
Pin = Annotated[str, StringConstraints(pattern=r'^[A-Fa-f0-9]{64}$')]
Sha256 = Annotated[str, StringConstraints(pattern=r'^[a-f0-9]{64}$')]
Material = Annotated[str, StringConstraints(pattern=r'^[A-Za-z0-9 _+-]{1,24}$')]
Positive = Annotated[int, Field(ge=1, le=2**53 - 1)]
Plate = Annotated[int, Field(ge=1, le=100)]
Nozzle = Annotated[float, Field(gt=0, le=2)]


def _require_true(value: bool):
    if value is not True:
        raise ValueError('Explicit true confirmation required')
    return value


Confirmed = Annotated[bool, AfterValidator(_require_true)]


class Input(BaseModel):
    model_config = ConfigDict(extra='forbid', allow_inf_nan=False, strict=True, hide_input_in_errors=True)


class Setup(Input):
    name: Name
    adapter: Literal['simulator', 'p2s_lan']
    serial: Serial | None = None
    host: Text | None = None
    certificateSha256: Pin | None = None
    accessCode: Annotated[SecretStr, Field(min_length=1, max_length=128)] | None = None


class ConnectionInput(Input):
    expectedRevision: Positive
    host: Text
    certificateSha256: Pin
    accessCode: Annotated[SecretStr, Field(min_length=1, max_length=128)]


class Mapping(Input):
    projectFilamentId: Id
    material: Material
    amsUnitId: Id
    trayId: Id
    inventoryRevision: Positive


class StartOptions(Input):
    useAms: Confirmed = True


class QueuedSliceBinding(Input):
    intentId: Id
    intentFingerprint: Sha256
    previewAssetId: Id
    previewSha256: Sha256


class CompletedSliceBinding(QueuedSliceBinding):
    jobId: Id
    attemptId: Id


class IntentInput(Input):
    printerId: Id
    sliceArtifactId: Id
    plate: Plate | str | None = None
    mapping: Annotated[list[Mapping], Field(max_length=64)]
    options: StartOptions = Field(default_factory=StartOptions)
    fromQueueReview: QueuedSliceBinding | None = None
    fromCompletedReview: CompletedSliceBinding | None = None

    @model_validator(mode='after')
    def _single_review_source(self):
        if self.fromQueueReview is not None and self.fromCompletedReview is not None:
            raise ValueError('Choose only one saved review source')
        return self


class QueuedSliceReview(Input):
    intentId: Id
    intentFingerprint: Sha256
    printerId: Id
    slice: dict[str, Any]


class CompletedSliceReview(QueuedSliceReview):
    jobId: Id
    attemptId: Id
    observedExecution: Literal['COMPLETED_REPORTED']
    simulatorRemapEnabled: bool


class Confirmations(Input):
    plateClear: bool = False
    materialsChecked: bool = False


class SubmitInput(Input):
    preflightToken: Annotated[str, StringConstraints(pattern=r'^[A-Za-z0-9_-]{43}$')]
    explicitStart: Confirmed


class ReconcileInput(Input):
    decision: Literal['observe', 'confirmNotStarted', 'prepareRetry'] = 'observe'
    confirmedPrinterAndPlateChecked: bool = False


class ActionInput(Input):
    action: Literal['pause', 'resume', 'stop']
    jobId: Id
    expectedExecution: Literal['PREPARING', 'PRINTING', 'PAUSED']


class ControlResolution(Input):
    confirmedTargetAndPrinterChecked: Confirmed


class Spool(Input):
    amsUnitId: Id
    trayId: Id
    material: Material
    remainingGramsEstimate: Annotated[float, Field(ge=0, le=10000)] | None = None


class ReadinessInput(Input):
    expectedRevision: Positive
    inventoryRevision: Positive
    physicallyChecked: Confirmed
    nozzleMm: Nozzle | None = None
    plateType: Id | None = None
    spools: Annotated[list[Spool], Field(max_length=64)] = Field(default_factory=list)


class QueueInput(Input):
    expectedVersion: Annotated[int, Field(ge=0)]
    intentIds: Annotated[list[Id], Field(max_length=500)]


class MaintenanceInput(Input):
    route: Literal['online', 'offline-usb'] = 'online'


class MaintenanceStep(Input):
    expectedVersion: Positive
    step: Literal['cloudSwitchConfirmed', 'officialMaintenanceComplete', 'lanReturnConfirmed', 'verify', 'release']


class RestoreRelease(Input):
    holdId: Id
    confirmedPrinterAndPlateChecked: Confirmed


class ResultInput(Input):
    result: Literal['successful', 'failed', 'needs_improvement']


def obj(value, default=None):
    return json.loads(value) if value is not None else default


def iso(epoch: float | None) -> str | None:
    return None if epoch is None else datetime.fromtimestamp(epoch, timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def problem(code, message, *, details=None, status=409, retryable=False):
    return ApiError(code, message, status, details, retryable)


def required(row, message='The requested printer resource was not found.'):
    if row is None:
        raise problem('NOT_FOUND', message, status=404)
    return row


def plate_number(value):
    if isinstance(value, str) and re.fullmatch(r'[1-9][0-9]?', value):
        value = int(value)
    if type(value) is not int or not 1 <= value <= 100:
        raise ValueError('Invalid plate')
    return value


def prepare(artifact, asset, body: IntentInput) -> dict:
    """Bind trusted slicer output; the request cannot supply a path/profile/used flags."""
    try:
        p = obj(artifact['payload'])
        internal = p['internalPath']
        if (not isinstance(internal, str) or not 1 <= len(internal) <= 255 or '\\' in internal or ':' in internal
                or any(ord(c) < 32 or ord(c) == 127 for c in internal) or PurePosixPath(internal).is_absolute()
                or any(part in ('', '.', '..') for part in internal.split('/'))):
            raise ValueError('Invalid internal path')
        plate = plate_number(p['plate'])
        profile = p['profile']
        engine = p['engine']
        nozzle, plate_type = profile['nozzleMm'], profile['plateType']
        if type(nozzle) not in (float, int) or not 0 < nozzle <= 2 or not isinstance(plate_type, str) or not plate_type:
            raise ValueError('Invalid profile assumptions')
        if not isinstance(engine, (str, dict)) or not engine:
            raise ValueError('Missing engine snapshot')
        entries = p['filaments']
        if not isinstance(entries, list) or not 1 <= len(entries) <= 64:
            raise ValueError('Missing filament table')
        rows, seen = [], set()
        for pos, entry in enumerate(entries):
            logical = entry['projectFilamentId']
            material, used = entry['material'], entry['used']
            if (not isinstance(logical, str) or not re.fullmatch(r'[A-Za-z0-9_.:-]{1,96}', logical) or logical in seen
                    or not isinstance(material, str) or not re.fullmatch(r'[A-Za-z0-9 _+-]{1,24}', material)
                    or type(used) is not bool or type(entry.get('index', pos)) is not int or entry.get('index', pos) != pos):
                raise ValueError('Invalid filament table')
            rows.append({'index': pos, 'projectFilamentId': logical, 'material': material.strip().upper(), 'used': used})
            seen.add(logical)
        if not any(row['used'] for row in rows):
            raise ValueError('No used filament')
        if (not re.fullmatch(r'[a-f0-9]{64}', asset['sha256'])
                or p.get('artifactSha256', asset['sha256']) != asset['sha256']):
            raise ValueError('Invalid artifact hash')
    except (KeyError, ValueError, TypeError, IndexError):
        raise problem('SLICE_CONTRACT_UNVERIFIED', 'This slice does not bind a validated plate, profile and filament table; slice again.') from None
    if body.plate is not None:
        try:
            match = plate_number(body.plate) == plate
        except ValueError:
            match = False
        if not match:
            raise problem('ARTIFACT_PLATE_MISMATCH', 'Select the plate that was sliced or produce another slice.')
    chosen = {entry.projectFilamentId: entry for entry in body.mapping}
    if len(chosen) != len(body.mapping) or set(chosen) != {row['projectFilamentId'] for row in rows if row['used']}:
        raise problem('MATERIAL_MAPPING_INCOMPLETE', 'Choose exactly one tray for each used logical filament only.')
    mapping = []
    for row in rows:
        entry = chosen.get(row['projectFilamentId'])
        if entry is not None and row['material'] != entry.material.strip().upper():
            raise problem('MATERIAL_INCOMPATIBLE', 'The selected material does not match the slice profile.')
        mapping.append(None if entry is None else {**entry.model_dump(), 'material': row['material']})
    return {
        'printerId': body.printerId, 'sliceArtifactId': artifact['id'], 'projectId': artifact['project_id'],
        'projectRevision': artifact['revision'], 'assetId': artifact['asset_id'], 'artifactSha256': asset['sha256'],
        'plate': plate, 'projectPlate': p.get('projectPlate'), 'internalPath': internal, 'engine': engine, 'profile': profile,
        'nozzleMm': float(nozzle), 'plateType': plate_type, 'filaments': rows, 'mapping': mapping,
        'options': body.options.model_dump(),
    }
