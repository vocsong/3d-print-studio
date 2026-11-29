"""Admit at most one explicit local retry for an exact failed disk-full slice."""

import json
import re

from pydantic import ValidationError

from services.api.contracts import SliceRequest
from services.api.core import ApiError, json_text

from .jobs import job_payload

_MAX_RECEIPT_CHARS = 128 * 1024
_PROJECT_ID = re.compile(r'[0-9a-f]{32}')


def _unavailable():
    return ApiError('SLICE_RETRY_UNAVAILABLE', 'This job cannot be retried from History. Review its errors or open Prepare.', 409)


def _saved_json(text):
    if not isinstance(text, str) or not 0 < len(text) <= _MAX_RECEIPT_CHARS:
        raise _unavailable()
    try:
        data = json.loads(text)
        if not isinstance(data, dict) or json_text(data) != text:
            raise _unavailable()
        return data
    except (ValueError, RecursionError) as exc:
        raise _unavailable() from exc


def _source(studio, conn, workspace, failed_id):
    source = studio.jobs.get(workspace, failed_id, conn)
    if (source['kind'] != 'slice' or source['state'] != 'failed' or source['result'] is not None
            or source['cancel_requested'] or source['attempts'] < 1
            or source['lease_owner'] is not None or source['lease_until'] is not None
            or conn.execute('SELECT 1 FROM slice_artifacts WHERE id=?', (failed_id,)).fetchone()):
        raise _unavailable()
    error = _saved_json(source['error'])
    if (error.get('code') != 'INSUFFICIENT_DISK' or error.get('retryable') is not True
            or error.get('correlationId') != source['correlation_id']):
        raise _unavailable()
    link = conn.execute('SELECT retry_job_id FROM local_slice_retries WHERE failed_job_id=?', (failed_id,)).fetchone()
    if link is None:
        return source, None
    row = conn.execute("SELECT * FROM jobs WHERE id=? AND workspace_id=? AND kind='slice' AND payload=?",
                       (link[0], workspace, source['payload'])).fetchone()
    if row is None:
        raise _unavailable()
    return source, job_payload(row)


def _binding(source):
    payload = _saved_json(source['payload'])
    project = payload.pop('projectId', None)
    profile = payload.pop('profileSnapshot', None)
    try:
        data = SliceRequest.model_validate(payload, strict=True)
    except ValidationError as exc:
        raise _unavailable() from exc
    if (not isinstance(project, str) or not _PROJECT_ID.fullmatch(project) or not isinstance(profile, dict)
            or not isinstance(profile.get('material'), str) or not profile['material']
            or (profile.get('engine'), profile.get('id'), profile.get('variant'), profile.get('profileHash'))
            != (data.engine, data.profileId, data.variant, data.profileHash)
            or json_text(data.model_dump()) != json_text(payload)):
        raise _unavailable()
    return project, data, profile


def retry(studio, workspace, failed_id, correlation):
    # Reusing a committed receipt never reads a live profile or tries to admit work again.
    with studio.db.read() as conn:
        source, prior = _source(studio, conn, workspace, failed_id)
        if prior is not None:
            return prior
        project, data, profile = _binding(source)
    try:
        selected = studio._slice_profile(data)
    except Exception:
        # A competing request may have committed while discovery was failing.
        # Recover that receipt without re-running discovery or taking a write lock.
        with studio.db.read() as conn:
            _, prior = _source(studio, conn, workspace, failed_id)
            if prior is not None:
                return prior
        raise
    with studio.db.tx() as conn:
        current, prior = _source(studio, conn, workspace, failed_id)
        if prior is not None:
            return prior
        if (source['payload'], source['error']) != (current['payload'], current['error']):
            raise _unavailable()
        new_job = studio._enqueue_bound_slice(conn, workspace, project, data, selected, correlation,
                                              profile_snapshot=profile)
        conn.execute('INSERT INTO local_slice_retries (failed_job_id,retry_job_id) VALUES (?,?)', (failed_id, new_job['id']))
        return new_job
