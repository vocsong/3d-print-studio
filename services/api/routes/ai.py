"""Conversational proposal and explicitly approved paid-generation APIs."""

import tempfile
from pathlib import Path
from typing import Annotated, Literal

from fastapi import APIRouter, File, Header, Request, UploadFile
from pydantic import Field, StringConstraints

from services.api.adapters.ai.conversation import (OPENAI_BASE, PROVIDER as CHAT_PROVIDER, Chat, canonical_base,
                                                    propose)
from services.api.adapters.ai.generation import (CAP_NAMES, PROVIDER as MESHY_PROVIDER, GenerationWorker, approve,
                                                  gate_credential_change, get_job, import_model, list_jobs, make_estimate,
                                                  restore_hold)
from services.api.adapters.ai.generation import freeze_restored_generations as freeze_restored_generations
from services.api.adapters.ai.meshy import GENERATION_MODELS, IMAGE_MAX, PRICING_VERSION, REFINE_MODELS, image_bytes
from services.api.adapters.sources.egress import ExternalFailure
from services.api.adapters.sources.settings import (KeyInput, PrivateRoute, configured, options, provider_error,
                                                      update_connection)
from services.api.contracts import EditCommand, Id, Revision, SelectionRef, Shape, Title
from services.api.core import ApiError, digest
from services.api.domain.conversation_history import clear_transfers, list_transfers

router = APIRouter(route_class=PrivateRoute, tags=['ai'])
StrictBool = Annotated[bool, Field(strict=True)]
Credits = Annotated[int, Field(strict=True, ge=0, le=1_000_000)]
ModelName = Annotated[str, StringConstraints(min_length=1, max_length=120, pattern=r'^[A-Za-z0-9][A-Za-z0-9._:/-]*$')]
BaseURL = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=512)]
ConnectionVersion = Annotated[str, StringConstraints(pattern=r'^[a-f0-9]{32}$')]


class ConnectionUpdate(Shape):
    enabled: StrictBool
    apiKey: KeyInput | None = None
    clearKey: StrictBool = False


class ConversationUpdate(ConnectionUpdate):
    baseUrl: BaseURL | None = None
    model: ModelName | None = None


class ConversationSettings(Shape):
    provider: Literal['openai_compatible']
    baseUrl: str
    model: ModelName | None
    transfer: Literal['prompt_and_selected_geometry_summary']
    enabled: bool
    keyConfigured: bool
    connectionVersion: ConnectionVersion | None


class ConversationTransfer(Shape):
    id: Id
    projectId: Id
    revision: Revision
    providerHost: str
    model: ModelName
    selectedObjectCount: int
    outcome: Literal['delivery_unconfirmed', 'provider_replied']
    attemptedAt: str
    purpose: Literal['edit_proposal']
    dataCategories: list[Literal['prompt', 'revision_number', 'selected_geometry_summary', 'operation_schemas']]


class ProposalRequest(Shape):
    prompt: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=4000)]
    expectedRevision: Revision
    selections: Annotated[list[SelectionRef], Field(max_length=32)] = []
    connectionVersion: ConnectionVersion
    dataSharingApproved: StrictBool


class ProposalResponse(Shape):
    command: EditCommand


class GenerationUpdate(ConnectionUpdate):
    perRequestCredits: Credits | None = None
    dailyCredits: Credits | None = None
    monthlyCredits: Credits | None = None


class GenerationEstimate(Shape):
    kind: Literal['text', 'image', 'refine']
    model: ModelName
    prompt: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=800)] | None = None
    imageAssetId: Id | None = None
    previewGenerationId: Id | None = None
    texture: StrictBool = False


class GenerationApproval(Shape):
    estimateId: Id
    approved: StrictBool
    approvedCredits: Credits


class GeneratedImport(Shape):
    title: Title | None = None
    projectId: Id | None = None


def build_external(app):
    """Parent lifespan owns startup and shutdown; tests can drive a tick offline."""
    return GenerationWorker(app)


def _status(row):
    return {'enabled': bool(row and row['enabled']), 'keyConfigured': bool(row and row['secret_ref'])}


def _chat_settings(row):
    config = options(row)
    return {'provider': 'openai_compatible', 'baseUrl': config.get('baseUrl', OPENAI_BASE), 'model': config.get('model'),
            'transfer': 'prompt_and_selected_geometry_summary', 'connectionVersion': row['version'] if row else None,
            **_status(row)}


def _generation_settings(row, db):
    return {'provider': MESHY_PROVIDER, **_status(row), **{name: options(row).get(name) for name in CAP_NAMES},
            'restoreHold': restore_hold(db), 'pricingVersion': PRICING_VERSION,
            'models': {'text': list(GENERATION_MODELS), 'image': list(GENERATION_MODELS), 'refine': list(REFINE_MODELS)},
            'imageTypes': ['image/png', 'image/jpeg'], 'targetFormats': ['glb']}


@router.get('/ai/conversation', response_model=ConversationSettings)
def conversation_settings(request: Request):
    return _chat_settings(configured(request.app.state.db, request.state.workspace_id, CHAT_PROVIDER))


@router.put('/ai/conversation', response_model=ConversationSettings)
def set_conversation(body: ConversationUpdate, request: Request):
    app, workspace = request.app, request.state.workspace_id
    current = configured(app.state.db, workspace, CHAT_PROVIDER)
    changes = {}
    if 'baseUrl' in body.model_fields_set:
        changes['baseUrl'] = canonical_base(body.baseUrl) if body.baseUrl else OPENAI_BASE
    elif not options(current).get('baseUrl'):
        changes['baseUrl'] = OPENAI_BASE
    if 'model' in body.model_fields_set:
        changes['model'] = body.model
    if body.apiKey and any(body.apiKey.get_secret_value() in field for field in changes.values() if isinstance(field, str)):
        raise ApiError('PROVIDER_CONFIG_INVALID', 'Do not include a key in the model name or API base URL.', 422)
    row = update_connection(app, workspace, CHAT_PROVIDER, enabled=body.enabled, api_key=body.apiKey,
                            clear_key=body.clearKey, changes=changes, require=('baseUrl', 'model'))
    return _chat_settings(row)


@router.post('/ai/conversation/test')
def test_conversation(request: Request):
    try:
        return Chat(request.app, request.state.workspace_id).connection_test()
    except ExternalFailure as exc:
        raise provider_error(exc) from None


@router.post('/projects/{project_id}/ai/proposals', response_model=ProposalResponse)
def propose_edit(project_id: Id, body: ProposalRequest, request: Request):
    if not body.dataSharingApproved:
        raise ApiError('AI_SHARING_APPROVAL_REQUIRED', 'Review and approve the transfer to the configured provider.', 409)
    return {'command': propose(request.app, request.state.workspace_id, project_id, body.expectedRevision,
                               body.selections, body.prompt, approved_version=body.connectionVersion)}


@router.get('/ai/conversation/transfers', response_model=list[ConversationTransfer])
def conversation_transfers(request: Request):
    return list_transfers(request.app.state.db, request.state.workspace_id)


@router.delete('/ai/conversation/transfers', status_code=204)
def clear_conversation_transfers(request: Request):
    clear_transfers(request.app.state.db, request.state.workspace_id)


@router.get('/ai/generation')
def generation_settings(request: Request):
    db = request.app.state.db
    return _generation_settings(configured(db, request.state.workspace_id, MESHY_PROVIDER), db)


@router.put('/ai/generation')
def set_generation(body: GenerationUpdate, request: Request):
    row = update_connection(request.app, request.state.workspace_id, MESHY_PROVIDER, enabled=body.enabled,
                            api_key=body.apiKey, clear_key=body.clearKey,
                            changes={name: getattr(body, name) for name in CAP_NAMES if name in body.model_fields_set},
                            gate=gate_credential_change)
    return _generation_settings(row, request.app.state.db)


@router.post('/ai/generation/image', status_code=201)
def stage_image(request: Request, file: UploadFile = File()):
    """Stage a local image; no provider configuration or transfer is needed yet."""
    app, workspace = request.app, request.state.workspace_id
    with app.state.request_drain.storage_request(), tempfile.TemporaryDirectory(prefix='upload-', dir=app.state.db.root / 'jobs') as work:
        path = Path(work) / 'image'
        data = file.file.read(IMAGE_MAX + 1)
        if len(data) > IMAGE_MAX:
            raise ApiError('GENERATION_IMAGE_TOO_LARGE', 'Use a PNG or JPEG image up to 10 MiB.', 413)
        path.write_bytes(data)
        try:
            ext, mime, _ = image_bytes(path)
        except ExternalFailure:
            raise ApiError('GENERATION_IMAGE_INVALID', 'Use a PNG or JPEG image with valid dimensions of at least 32×32.', 422) from None
        asset = app.state.assets.put(workspace, path, f'generation-input.{ext}', mime=mime, kind='generation_input')
    return {'assetId': asset['id']}


@router.post('/generations/estimate')
def estimate_generation(body: GenerationEstimate, request: Request):
    return make_estimate(request.app, request.state.workspace_id, body.model_dump())


@router.post('/generations', status_code=202)
def create_generation(body: GenerationApproval, request: Request,
                      idempotency_key: Annotated[str | None, Header(min_length=1, max_length=128)] = None):
    if not body.approved:
        raise ApiError('GENERATION_APPROVAL_REQUIRED', 'Explicitly approve the displayed Meshy credit estimate.', 409)
    return approve(request.app, request.state.workspace_id, body.estimateId, body.approvedCredits,
                   request.state.correlation_id, idempotency_key=digest(idempotency_key) if idempotency_key else None)


@router.get('/generations')
def generations(request: Request):
    return {'generations': list_jobs(request.app.state.db, request.state.workspace_id)}


@router.get('/generations/{generation_id}')
def generation(generation_id: Id, request: Request):
    return get_job(request.app.state.db, request.state.workspace_id, generation_id)


@router.post('/generations/{generation_id}/import', status_code=202)
def import_generated_model(generation_id: Id, body: GeneratedImport, request: Request):
    return import_model(request.app, request.state.workspace_id, generation_id, title=body.title,
                        project_id=body.projectId, correlation=request.state.correlation_id)
