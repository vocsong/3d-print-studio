"""Core application schemas. OpenAPI is the frontend's source of truth."""

from typing import Annotated, Any, Literal

from pydantic import BaseModel, ConfigDict, Field, StringConstraints

Id = Annotated[str, StringConstraints(min_length=1, max_length=96, pattern=r'^[A-Za-z0-9_.:-]+$')]
Title = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=120)]
Tag = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=40)]
Revision = Annotated[int, Field(strict=True, ge=1, le=2**53 - 1)]
Sha256 = Annotated[str, StringConstraints(pattern=r'^[a-f0-9]{64}$')]
Units = Literal['mm', 'cm', 'm', 'in']
AttributionText = Annotated[str, StringConstraints(max_length=240)]
LIBRARY_PAGE_SIZE = 48
LIBRARY_CURSOR_LENGTH = 384
ORIGINALS_PAGE_SIZE = 50
PRINT_ARCHIVE_PAGE_SIZE = 50
PRINT_ARCHIVE_BYTES = 64 * 1024 * 1024
PrintArchiveFormat = Literal['gcode', 'gcode.3mf']


class Shape(BaseModel):
    model_config = ConfigDict(extra='forbid', allow_inf_nan=False)


class Credentials(Shape):
    username: Annotated[str, StringConstraints(min_length=2, max_length=40)]
    password: Annotated[str, StringConstraints(min_length=1, max_length=256)]


class Session(Shape):
    authenticated: bool
    setupRequired: bool
    canSetup: bool
    owner: str | None = None


class ErrorEnvelope(Shape):
    code: str
    message: str
    retryable: bool = False
    correlationId: str | None = None
    details: dict[str, Any] | list[Any] | None = None
    nextAction: Annotated[str, StringConstraints(min_length=1, max_length=240)] | None = Field(
        default=None, exclude_if=lambda value: value is None,
    )


class Job(Shape):
    id: str
    kind: str
    state: Literal['queued', 'running', 'completed', 'failed', 'cancelled']
    createdAt: str
    updatedAt: str
    cancelRequested: bool
    attempts: int
    result: dict[str, Any] | None = None
    error: ErrorEnvelope | None = None
    sliceRetryId: Id | None = Field(default=None, exclude_if=lambda value: value is None)


class ProjectFields(Shape):
    title: Title
    collection: Title | None = None
    tags: Annotated[list[Tag], Field(max_length=32)] = []


class ProjectChange(ProjectFields):
    expectedMetaVersion: Revision


class ProjectSummary(ProjectFields):
    id: str
    currentRevision: int
    metaVersion: int
    source: dict[str, Any] | None = None
    createdAt: str
    updatedAt: str


class ProjectLibraryPage(Shape):
    items: Annotated[list[ProjectSummary], Field(max_length=LIBRARY_PAGE_SIZE)]
    nextCursor: Annotated[str, StringConstraints(min_length=1, max_length=LIBRARY_CURSOR_LENGTH)] | None


class SceneObject(BaseModel):
    model_config = ConfigDict(extra='allow')
    objectId: str
    name: str
    kind: Literal['mesh', 'parametric', 'imported_solid']
    geometryRevision: str
    meshAssetId: str
    previewAssetId: str
    matrix: Annotated[list[float], Field(min_length=16, max_length=16)]
    dimensions: Annotated[list[float], Field(min_length=3, max_length=3)]


class Plate(BaseModel):
    model_config = ConfigDict(extra='allow')
    id: str
    objectIds: list[str]


class Filament(BaseModel):
    model_config = ConfigDict(extra='allow')
    id: str
    material: str
    color: str


class Scene(BaseModel):
    model_config = ConfigDict(extra='allow')
    schemaVersion: Literal[1]
    objects: list[SceneObject]
    plates: list[Plate]
    filaments: list[Filament]
    preservation: dict[str, Any] | list[Any] | None = None


class Project(ProjectSummary):
    scene: Scene
    dimensionReviewPending: bool = False


class OriginalAttribution(Shape):
    provider: Id | None = None
    sourceId: Annotated[str, StringConstraints(max_length=300)] | None = None
    canonicalUrl: Annotated[str, StringConstraints(max_length=8192, pattern=r'^https://')] | None = None
    title: AttributionText | None = None
    creator: AttributionText | None = None
    license: AttributionText | None = None
    licenseEvidence: Annotated[str, StringConstraints(max_length=1000)] | None = None
    accessRoute: Id | None = None
    acquiredAt: Annotated[str, StringConstraints(max_length=64)] | None = Field(
        default=None, description='Recorded source or asset registration time, not a verified external download time.',
    )
    model: AttributionText | None = None


class OriginalFile(Shape):
    assetId: Id
    filename: str
    sha256: Sha256
    bytes: Annotated[int, Field(ge=0)]
    kind: str
    source: OriginalAttribution | None


class ProjectOriginals(Shape):
    projectId: Id
    revision: Revision
    total: Annotated[int, Field(ge=0)]
    offset: Annotated[int, Field(ge=0)]
    items: Annotated[list[OriginalFile], Field(max_length=ORIGINALS_PAGE_SIZE)]


class ArchivedPrintFile(Shape):
    assetId: Id
    filename: Annotated[str, StringConstraints(min_length=1, max_length=160)]
    sha256: Sha256
    bytes: Annotated[int, Field(ge=1, le=PRINT_ARCHIVE_BYTES)]
    kind: Literal['external_print_archive']
    format: PrintArchiveFormat = Field(description='Filename extension only, not a validated print format.')
    createdAt: str


class PrintArchivePage(Shape):
    items: Annotated[list[ArchivedPrintFile], Field(max_length=PRINT_ARCHIVE_PAGE_SIZE)]
    nextBefore: Id | None


class RevisionEntry(Shape):
    number: int
    parent: int | None
    createdAt: str
    operation: dict[str, Any]


class SelectionRef(Shape):
    objectId: Id
    geometryRevision: Id
    kind: Literal['object', 'part', 'face_set', 'edge_set'] = 'object'
    elementIds: Annotated[list[Id], Field(max_length=25000)] = []


class EditCommand(Shape):
    commandId: Id
    projectId: Id
    expectedRevision: Revision
    source: Literal['user', 'ai'] = 'user'
    operation: Id
    selections: Annotated[list[SelectionRef], Field(max_length=256)] = []
    parameters: dict[str, Any] = {}


class ApplyEdit(Shape):
    previewId: Id
    expectedRevision: Revision


class RestoreRevision(Shape):
    revision: Revision
    expectedRevision: Revision


class DimensionReview(Shape):
    expectedRevision: Revision
    reviewedDimensions: Literal[True]


class BuildEnvelopeMm(Shape):
    min: tuple[float, float, float]
    max: tuple[float, float, float]


class ProcessReview(Shape):
    firstLayerHeightMm: float | None
    wallLoops: int | None
    sparseInfillPercent: float | None
    supportsEnabled: bool | None
    brimPolicy: Literal['auto', 'none'] | None


class PresetEntrySpan(Shape):
    """Bounds among stock preset entries, not an editable or achieved range."""

    min: Annotated[float, Field(gt=0)]
    max: Annotated[float, Field(gt=0)]


class AdvancedProfileReview(Shape):
    sparseInfillPattern: Literal['grid', 'gyroid'] | None
    nominalOuterWallWidthMm: float | None
    initialLayerSpeedEntriesMmPerSecond: PresetEntrySpan | None
    outerWallSpeedEntriesMmPerSecond: PresetEntrySpan | None
    volumetricLimitEntriesMm3PerSecond: PresetEntrySpan | None
    firstLayerNozzleC: float | None
    laterLayerNozzleC: float | None
    firstLayerBedC: float | None
    laterLayerBedC: float | None
    flowRatio: float | None


class PreparationProfile(Shape):
    id: Id
    label: str
    engine: Id
    variant: Id
    machine: str
    bedType: str
    nozzleMm: float
    material: str
    layerHeightMm: float
    presets: dict[str, str]
    effectiveHashes: dict[str, str]
    sourceHashes: dict[str, str]
    profileHash: Sha256
    usedFilaments: list[int]
    upstreamFilamentId: str
    approvedFor: Literal['local-slice-review']
    buildEnvelopeMm: BuildEnvelopeMm
    processReview: ProcessReview
    advancedReview: AdvancedProfileReview | None = None


class PrintabilityProfile(Shape):
    engine: Id
    id: Id
    profileHash: Sha256


class PrintabilityRequest(Shape):
    expectedRevision: Revision
    plate: Id
    profile: PrintabilityProfile | None = None


class SliceRequest(Shape):
    expectedRevision: Revision
    profileId: Id
    engine: Id
    variant: Id
    profileHash: Sha256
    plate: Id = '1'
    options: dict[str, Any] = {}


class ExportRequest(Shape):
    projectId: Id
    revision: Revision | None = None
    format: Literal['project', '3mf', 'stl', 'glb', 'step'] = 'project'
    plate: Id | None = None
    objectId: Id | None = None
