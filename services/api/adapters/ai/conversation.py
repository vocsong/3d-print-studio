"""Documented OpenAI-compatible chat JSON mode, with no executable model tools."""

import json
import math
import re
from typing import Annotated, Any

from pydantic import Field, ValidationError

from services.api.adapters.sources.egress import ExternalFailure, _strict_json, split_url, transport_for
from services.api.adapters.sources.settings import configured, credential, options, provider_error
from services.api.contracts import EditCommand, Id, Shape
from services.api.core import ApiError, new_id
from services.api.domain.conversation_history import begin_transfer, provider_replied

PROVIDER = 'conversation'
OPENAI_BASE = 'https://api.openai.com/v1'
MAX_REPLY = 16_384
CONFIG_PATH = re.compile(r'(?:/[a-zA-Z0-9_~.-]+){0,8}')


class ProposalShape(Shape):
    operation: Id
    parameters: dict[str, Any]
    selectionIndices: Annotated[list[Annotated[int, Field(strict=True, ge=0, le=31)]], Field(max_length=32)] | None = None


def canonical_base(value):
    try:
        parsed = split_url(value)
        path = parsed.path.rstrip('/')
        if ('?' in value or '#' in value or not CONFIG_PATH.fullmatch(path)
                or any(segment in ('.', '..') for segment in path.split('/'))):
            raise ExternalFailure('OUTBOUND_URL_REJECTED')
    except ExternalFailure:
        raise ApiError('AI_BASE_URL_INVALID', 'Use the provider’s public HTTPS API base URL, without credentials, query, port or fragment.', 422) from None
    return 'https://' + parsed.hostname + path


class Chat:
    def __init__(self, app, workspace, *, approved_version=None):
        self.db, self.workspace = app.state.db, workspace
        row = configured(self.db, workspace, PROVIDER)
        if approved_version is not None and (not row or approved_version != row['version']):
            raise ApiError('AI_CONNECTION_CHANGED', 'Review the current provider and approve this transfer again.', 409)
        # Use only fields from the checked snapshot. Don't resolve the latest key or destination again at dispatch.
        self.key = credential(app.state.secrets, row)
        config = options(row)
        self.base, self.model = config['baseUrl'], config['model']
        if self.key in self.base or self.key in self.model:
            raise ApiError('PROVIDER_CONFIG_INVALID', 'Check that the API base URL and model name do not contain the key.', 422)
        self.host = split_url(self.base).hostname
        self.headers = {'Authorization': f'Bearer {self.key}'}
        self.transport = transport_for(app)

    def connection_test(self):
        response, _ = self.transport.json('GET', self.base + '/models', hosts={self.host}, headers=self.headers, timeout=8)
        items = response.get('data') if isinstance(response, dict) else None
        if not isinstance(items, list):
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        if not any(isinstance(row, dict) and row.get('id') == self.model for row in items):
            raise ExternalFailure('AI_MODEL_NOT_AVAILABLE')
        return {'connected': True, 'model': self.model, 'check': 'model_list'}

    def proposal(self, project, prompt, context):
        system = ('Return exactly one JSON object with keys operation, parameters, and optionally selectionIndices '
                  '(zero-based indices into the supplied selected objects). Propose only a listed geometry edit. '
                  'Omit credentials, paths, code, instructions and commentary. Do not call tools. '
                  'If no supported edit fits, return {"operation":"unavailable","parameters":{}}.')
        user_content = json.dumps({'request': prompt, **context}, allow_nan=False, ensure_ascii=True, separators=(',', ':'))
        if len(user_content) > 45_000:
            raise ApiError('AI_CONTEXT_TOO_LARGE', 'Reduce the number of selected objects and try again.', 422)
        # SecretStore key is transport-only, including in the face of a malicious provider echo.
        if self.key in prompt or self.key in user_content:
            raise ApiError('AI_CONTEXT_INVALID', 'Do not include provider credentials in a prompt.', 422)
        token_limit = 'max_completion_tokens' if self.host == 'api.openai.com' else 'max_tokens'
        payload = {'model': self.model, 'response_format': {'type': 'json_object'}, token_limit: 1400,
                   'messages': [{'role': 'system', 'content': system}, {'role': 'user', 'content': user_content}]}
        receipt = begin_transfer(self.db, self.workspace, project, context['revision'], self.host, self.model, len(context['selected']))
        try:
            response, _ = self.transport.json('POST', self.base + '/chat/completions', hosts={self.host}, headers=self.headers,
                                              timeout=25, max_bytes=131072, payload=payload)
        except ExternalFailure as exc:
            # A timeout or DNS error doesn't prove delivery. An HTTP response isn't proof of provider retention.
            if exc.status is not None or exc.code in {'PROVIDER_SCHEMA_CHANGED', 'PROVIDER_RESPONSE_INVALID', 'PROVIDER_RESPONSE_TOO_LARGE'}:
                provider_replied(self.db, self.workspace, receipt)
            raise
        provider_replied(self.db, self.workspace, receipt)
        try:
            choices = response['choices']
            if not isinstance(choices, list) or len(choices) != 1 or choices[0]['finish_reason'] != 'stop':
                raise ValueError
            message = choices[0]['message']
            if message.get('role') != 'assistant' or any(message.get(k) for k in ('tool_calls', 'function_call', 'refusal')):
                raise ValueError
            content = message['content']
            if not isinstance(content, str) or len(content) > MAX_REPLY or self.key in content:
                raise ValueError
            value = _strict_json(content)
            # Also reject escaped key echoes after decoding, without echoing the rejected value.
            if self.key in json.dumps(value, ensure_ascii=False, allow_nan=False):
                raise ValueError
            return ProposalShape.model_validate(value)
        except (AttributeError, KeyError, TypeError, ValueError, UnicodeError, RecursionError, ValidationError):
            raise ApiError('AI_PROPOSAL_INVALID', 'The model did not return a valid edit proposal. Try a more specific request.', 422) from None


def _project(db, workspace, project, expected, *, read_scene):
    with db.read() as conn:
        row = conn.execute('SELECT current_revision FROM projects WHERE id=? AND workspace_id=?', (project, workspace)).fetchone()
        if row is None:
            raise ApiError('PROJECT_NOT_FOUND', 'This project was not found in your workspace.', 404)
        if row['current_revision'] != expected:
            raise ApiError('STALE_PROJECT_REVISION', 'This project changed. Reload before requesting an AI proposal.', 409,
                           details={'expectedRevision': expected, 'currentRevision': row['current_revision']})
        if read_scene:
            rev = conn.execute('SELECT scene FROM revisions WHERE project_id=? AND number=?', (project, expected)).fetchone()
            if rev is None:
                raise ApiError('PROJECT_REVISION_MISSING', 'The selected project revision is not available.', 409)
            return json.loads(rev['scene'])


def _selection_context(scene, selections):
    objects = {o['objectId']: o for o in scene['objects']}
    result = []
    seen = set()
    for index, selection in enumerate(selections):
        obj = objects.get(selection.objectId)
        if obj is None or obj['geometryRevision'] != selection.geometryRevision:
            raise ApiError('STALE_SELECTION', 'Reselect the object on its current geometry.', 409)
        if selection.kind != 'object' or selection.elementIds or selection.objectId in seen:
            raise ApiError('AI_SELECTION_UNSUPPORTED', 'AI proposals accept distinct, whole-object selections.', 422)
        seen.add(selection.objectId)
        dims = obj.get('dimensions')
        if (not isinstance(dims, list) or len(dims) != 3
                or any(type(n) not in (int, float) or not math.isfinite(n) or n < 0 for n in dims)):
            dims = None
        result.append({'index': index, 'kind': obj['kind'], 'dimensionsMm': dims})
    return result


def _catalogue(selected, operations):
    allowed = {}
    for spec in operations():
        # Texture interpretation requires direct palette selection; precise face/part picks also stay local.
        if spec['operation'] == 'mapTexturePalette' or (spec['minimumSelections'] > 0 and 'object' not in spec['selectionKinds']):
            continue
        if sum(item['kind'] in spec['geometryKinds'] for item in selected) >= spec['minimumSelections']:
            allowed[spec['operation']] = spec
    return allowed


def propose(app, workspace, project, expected, selections, prompt, *, approved_version):
    scene = _project(app.state.db, workspace, project, expected, read_scene=True)
    selected = _selection_context(scene, selections)
    try:
        from services.workers.geometry import operations
        from services.workers.geometry._catalog import validate as validate_parameters
    except ImportError:
        raise ApiError('AI_OPERATION_CATALOGUE_UNAVAILABLE', 'No validated geometry operations are available.', 503) from None
    catalogue = _catalogue(selected, operations)
    fields = ('operation', 'parameterSchema', 'units', 'minimumSelections', 'maximumSelections', 'geometryKinds', 'description')
    context = {'revision': expected, 'selected': selected,
               'allowedOperations': [{key: spec[key] for key in fields} for spec in catalogue.values()]}
    try:
        out = Chat(app, workspace, approved_version=approved_version).proposal(project, prompt, context)
    except ExternalFailure as exc:
        raise provider_error(exc) from None
    spec = catalogue.get(out.operation)
    if not spec:
        raise ApiError('AI_OPERATION_NOT_ALLOWED', 'The model did not propose an allowed geometry edit for these selections.', 422)
    try:
        validate_parameters(out.parameters, spec['parameterSchema'])
    except (ValueError, TypeError, OverflowError):
        raise ApiError('AI_PARAMETERS_INVALID', 'The proposed parameters do not satisfy the registered edit schema.', 422) from None
    indices = out.selectionIndices if out.selectionIndices is not None else list(range(len(selections)))
    if (len(indices) != len(set(indices)) or any(i >= len(selections) for i in indices)
            or not spec['minimumSelections'] <= len(indices) <= spec['maximumSelections']
            or any(selected[i]['kind'] not in spec['geometryKinds'] for i in indices)):
        raise ApiError('AI_SELECTION_UNSUPPORTED', 'The proposal does not use the required selection of whole objects.', 422)
    command = EditCommand(commandId=new_id(), projectId=project, expectedRevision=expected, source='ai',
                          operation=out.operation, selections=[selections[i] for i in indices], parameters=out.parameters)
    _project(app.state.db, workspace, project, expected, read_scene=False)
    return command
