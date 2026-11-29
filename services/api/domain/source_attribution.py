"""Allowlisted source metadata for readback and export, not a rewrite of file bytes."""

import json
import re
import unicodedata
from datetime import datetime

from services.api.adapters.ai.meshy import GENERATION_MODELS
from services.api.adapters.sources.catalogue import PROVIDERS, model_reference
from services.api.adapters.sources.egress import ExternalFailure

_SOURCE_ID = re.compile(r'[A-Za-z0-9][A-Za-z0-9_-]{0,299}')
_LOCAL_ID = re.compile(r'[a-f0-9]{32}')
_REMOTE_TASK_ID = re.compile(r'[A-Za-z0-9][A-Za-z0-9_-]{0,127}')
_FILE_SHA = re.compile(r'[a-f0-9]{64}')
_GENERATED_ROLE = re.compile(r'(?:model|(?:alpha_)?thumbnail|texture_[0-2]_(?:base_color|metallic|normal|roughness|emission))')
_LINK_TEXT = re.compile(r'(?:https?://|(?<![\w+.-])[a-z][a-z0-9+.-]*://|//|www\.|javascript:|data:|file:|blob:|mailto:)\S*', re.I)


def _token(value, pattern):
    return value if isinstance(value, str) and pattern.fullmatch(value) else None


def object_json(value):
    try:
        obj = json.loads(value)
    except (TypeError, ValueError):
        return {}
    return obj if isinstance(obj, dict) else {}


def _plain_text(value, limit):
    if not isinstance(value, str):
        return None
    # Dropping a newline outright could join a licence note to a pasted link.
    text = ''.join(' ' if c.isspace() else c for c in value[:limit]
                   if c.isspace() or not unicodedata.category(c).startswith('C'))
    return ' '.join(_LINK_TEXT.sub('', text).split()) or None


def _model_ref(value):
    if isinstance(value, str) and len(value) <= 8192:
        try:
            return model_reference(value.strip())
        except ExternalFailure:
            pass
    return None


def canonical_source_url(source):
    ref = _model_ref(source.get('canonicalUrl'))
    if ref and source.get('provider') in (None, ref['provider']) and source.get('sourceId') in (None, ref['sourceId']):
        return ref['canonicalUrl']
    return None


def _evidence(value):
    ref = _model_ref(value)
    url = ref['canonicalUrl'] if ref else None
    return url if url and len(url) <= 1000 else _plain_text(value, 1000)


def bookmark_fields(fields):
    """Normalize only supplied keys; omission and explicit clearing differ."""
    result = {k: _plain_text(fields[k], 240) for k in ('title', 'creator', 'license') if k in fields}
    if 'licenseEvidence' in fields:
        result['licenseEvidence'] = _evidence(fields['licenseEvidence'])
    return result


def _recorded_time(value):
    if isinstance(value, str) and len(value) <= 64 and value.isascii() and value.isprintable():
        try:
            if datetime.fromisoformat(value).tzinfo is not None:
                return value
        except ValueError:
            pass
    return None


def _generation_model(value):
    return value if isinstance(value, str) and value in GENERATION_MODELS else None


def source_view(source, *, include_remote_task=False):
    if not isinstance(source, dict):
        return None
    provider = source.get('provider')
    projected = {**bookmark_fields(source), 'acquiredAt': _recorded_time(source.get('acquiredAt'))}
    if provider == 'meshy':
        projected.update(provider='meshy', model=_generation_model(source.get('model')),
                         accessRoute='cloud_generation' if source.get('accessRoute') == 'cloud_generation' else None,
                         generationId=_token(source.get('generationId'), _LOCAL_ID),
                         requiresDimensionReview=True if source.get('requiresDimensionReview') is True else None)
        # The owner project API retains its known task reference. Portable files don't need it.
        if include_remote_task and projected['generationId'] and projected['accessRoute']:
            projected['sourceId'] = _token(source.get('sourceId'), _REMOTE_TASK_ID)
    else:
        verified_provider = provider if isinstance(provider, str) and provider in PROVIDERS else None
        projected.update(provider=verified_provider, sourceId=_token(source.get('sourceId'), _SOURCE_ID) if verified_provider else None,
                         canonicalUrl=canonical_source_url(source),
                         accessRoute='assisted_import' if source.get('accessRoute') == 'assisted_import' else None)
    projected['fileSha256'] = _token(source.get('fileSha256'), _FILE_SHA)
    return {key: value for key, value in projected.items() if value is not None} or None


def original_attribution(asset):
    saved = object_json(asset['provenance'])
    # Registration time is not verification of when a file was downloaded.
    registered = _recorded_time(asset['created_at'])
    if asset['kind'] == 'generated':
        if saved.get('provider') != 'meshy':
            return None
        return {'provider': 'meshy', 'model': _generation_model(saved.get('model')),
                'acquiredAt': _recorded_time(saved.get('completedAt')) or registered}
    source = {k: v for k, v in (source_view(saved.get('source')) or {}).items()
              if k not in ('fileSha256', 'generationId', 'requiresDimensionReview')}
    return {**source, 'acquiredAt': source.get('acquiredAt') or registered} if source else None


def export_provenance(asset):
    saved = object_json(asset['provenance'])
    if asset['kind'] == 'original':
        source = source_view(saved.get('source'))
        return {'source': source} if source else {}
    if asset['kind'] == 'generated':
        if saved.get('provider') != 'meshy':
            return {}
        fields = {'provider': 'meshy', 'model': _generation_model(saved.get('model')),
                  'generationId': _token(saved.get('generationId'), _LOCAL_ID), 'role': _token(saved.get('role'), _GENERATED_ROLE),
                  'completedAt': _recorded_time(saved.get('completedAt')), 'fileSha256': asset['sha256']}
        return {k: v for k, v in fields.items() if v is not None}
    return saved  # Studio-authored asset lineage is not external source attribution.
