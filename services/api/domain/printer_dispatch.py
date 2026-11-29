"""Durable preflight approval, dispatch journals and observation reconciliation."""

from __future__ import annotations

import hashlib
import math
import re
from contextlib import contextmanager
from dataclasses import asdict
from datetime import datetime
from secrets import token_urlsafe

from services.api.adapters.printers import ACTIVE, TERMINAL, Control, Start
from services.api.adapters.slicers.package import ZIP_BYTES
from services.api.core import ApiError, digest, json_text, new_id, utcnow
from services.api.error_guidance import present_error

from .printer_types import CompletedSliceReview, IntentInput, QueuedSliceReview, iso, obj, prepare, problem, required
from .slice_integration import PREVIEW_BYTES

PREFLIGHT_TTL = 60
START_TTL = 600
CONTROL_TTL = 15
START_INFLIGHT = "(state IN ('UPLOADING','UPLOADED','START_PENDING','START_UNKNOWN') OR (state='START_ACCEPTED' AND observed_execution IS NULL))"
CONTROL_INFLIGHT = "observed_effect IS NULL AND command_outcome IN ('REQUESTED','MAY_HAVE_BEEN_SENT','ACKNOWLEDGED','UNKNOWN')"
SAVED_SLICE_ERROR = 'The saved slice no longer matches this queued intent. No tray mapping was prepared.'
_COMPLETED_SLICE_UNAVAILABLE = ('COMPLETED_SLICE_UNAVAILABLE', 'No verified saved slice matches this completed print.')
_COMPLETION_TIME = re.compile(r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{3}Z')


class Dispatch:
    @staticmethod
    def _intent(conn, workspace, intent_id):
        return required(conn.execute('SELECT * FROM print_intents WHERE workspace_id=? AND id=?', (workspace, intent_id)).fetchone())

    @staticmethod
    def _attempt(conn, workspace, attempt_id):
        return required(conn.execute('SELECT * FROM print_attempts WHERE workspace_id=? AND id=?', (workspace, attempt_id)).fetchone())

    @staticmethod
    def _action(conn, workspace, action_id):
        return required(conn.execute('SELECT * FROM printer_job_actions WHERE workspace_id=? AND id=?', (workspace, action_id)).fetchone())

    @staticmethod
    def _inflight_start(conn, printer_id):
        return conn.execute(f'SELECT * FROM print_attempts WHERE printer_id=? AND {START_INFLIGHT}', (printer_id,)).fetchone()

    @staticmethod
    def _inflight_control(conn, printer_id):
        return conn.execute(f'SELECT * FROM printer_job_actions WHERE printer_id=? AND {CONTROL_INFLIGHT}', (printer_id,)).fetchone()

    @staticmethod
    def _intent_payload(row):
        p = obj(row['prepared'])
        if digest(p) != row['fingerprint'] or p['printerId'] != row['printer_id'] or p['sliceArtifactId'] != row['slice_artifact_id']:
            raise problem('INTENT_INTEGRITY', 'The prepared job fingerprint is inconsistent. Create a new reviewed intent.')
        return p

    def _intent_view(self, row):
        return {'id': row['id'], 'prepared': self._intent_payload(row), 'fingerprint': row['fingerprint'],
                'queuePosition': row['queue_position'], 'retryOf': row['retry_of'], 'createdAt': row['created_at']}

    @staticmethod
    def _attempt_view(row):
        return {
            'id': row['id'], 'printerId': row['printer_id'], 'intentId': row['intent_id'], 'state': row['state'],
            'dispatchDeadline': iso(row['dispatch_deadline']), 'startMayHaveBeenSentAt': iso(row['start_marker_at']),
            'commandOutcome': row['command_outcome'], 'observedExecution': row['observed_execution'],
            'observedJobId': row['expected_job_id'] if row['observed_execution'] else None,
            'uploadReceipt': obj(row['upload_receipt']), 'issue': row['issue'], 'resolution': obj(row['resolution']),
            'createdAt': row['created_at'], 'updatedAt': row['updated_at'],
        }

    @staticmethod
    def _action_view(row):
        phase = row['observed_effect'] or row['command_outcome']
        if row['observed_effect'] is None and row['marker_at'] is not None:
            phase = 'OUTCOME_UNKNOWN' if row['command_outcome'] == 'UNKNOWN' or row['issue'] == 'OBSERVATION_MISSING' else (
                'STOP_PENDING' if row['action'] == 'stop' else 'OBSERVATION_PENDING'
            )
        return {'id': row['id'], 'printerId': row['printer_id'], 'jobId': row['job_id'], 'action': row['action'],
                'expectedExecution': row['expected_execution'], 'commandOutcome': row['command_outcome'],
                'phase': phase, 'commandMayHaveBeenSentAt': iso(row['marker_at']), 'observedEffect': row['observed_effect'],
                'dispatchDeadline': iso(row['dispatch_deadline']), 'issue': row['issue'],
                'createdAt': row['created_at'], 'updatedAt': row['updated_at']}

    @staticmethod
    def _append_queue(conn, printer_id):
        conn.execute('UPDATE printers SET queue_version=queue_version+1 WHERE id=?', (printer_id,))
        return conn.execute('SELECT COALESCE(MAX(queue_position),0)+1 FROM print_intents WHERE printer_id=?', (printer_id,)).fetchone()[0]

    def _review_simulator_enabled(self, row):
        return row['adapter'] == 'simulator' and self.simulator_enabled

    def _require_review_simulator(self, row, source):
        if not self._review_simulator_enabled(row):
            raise problem('PRINTER_CAPABILITY_UNVERIFIED', f'Remapping from a {source} review is enabled only for the local simulator.')

    def _completed_remap_source(self, conn, workspace, printer, body):
        self._require_review_simulator(printer, 'completed print')
        binding = body.fromCompletedReview
        result, prepared, artifact = self._read_completed_slice(conn, workspace, printer, binding.jobId)
        if (result.attemptId != binding.attemptId or result.intentId != binding.intentId
                or result.intentFingerprint != binding.intentFingerprint or artifact['id'] != body.sliceArtifactId
                or artifact['preview_asset_id'] != binding.previewAssetId or artifact['preview_sha'] != binding.previewSha256):
            raise problem(*_COMPLETED_SLICE_UNAVAILABLE)
        return result, prepared, artifact

    def create_intent(self, workspace, body, correlation):
        completed, binding = body.fromCompletedReview, body.fromQueueReview
        proof = None
        if completed is not None:
            self._need_owner()
            with self.db.read() as conn:
                row = self._row(conn, workspace, body.printerId)
                proof = self._completed_remap_source(conn, workspace, row, body)
            _, original, artifact = proof
            prepared = prepare(artifact, {'sha256': artifact['archive_sha']}, body)
            if {**prepared, 'mapping': original['mapping']} != original:
                raise problem(*_COMPLETED_SLICE_UNAVAILABLE)
            # Verify disk bytes before taking the coordinator gate. Registered
            # blobs are immutable; the metadata is rechecked at commit time.
            self._verify_completed_files(workspace, original, artifact)
        with self._gate:
            self._need_owner()
            if completed is not None:
                self._observe_under_gate(workspace, body.printerId, completed_remap=True)
            elif binding is not None:
                with self.db.read() as conn:
                    row = self._row(conn, workspace, body.printerId)
                    self._require_review_simulator(row, 'queued')
                self._observe_under_gate(workspace, body.printerId)
            with self.db.tx() as conn:
                row = self._row(conn, workspace, body.printerId)
                if proof is not None:
                    current = self._completed_remap_source(conn, workspace, row, body)
                    if current != proof:
                        raise problem(*_COMPLETED_SLICE_UNAVAILABLE)
                    _, _, artifact = current
                    p = prepared
                    obs = self._require_fresh(row)
                    # Refuse ambiguous inventory instead of letting the last
                    # occurrence of a tray win. Use only observed materials.
                    trays = obs['trays']
                    if len(trays) > 64 or len({(t['amsUnitId'], t['trayId']) for t in trays}) != len(trays):
                        raise problem('INVENTORY_UNAVAILABLE', 'Wait for a complete, unambiguous AMS inventory observation.')
                    self._check_mapping(row, obs, {'spools': []}, p)
                elif binding is not None:
                    saved, _, artifact = self._read_queued_slice(conn, workspace, binding.intentId)
                    if (saved.printerId != body.printerId or saved.intentFingerprint != binding.intentFingerprint
                            or saved.slice['id'] != body.sliceArtifactId or saved.slice['previewAssetId'] != binding.previewAssetId
                            or saved.slice['provenance']['previewSha256'] != binding.previewSha256):
                        raise problem('SAVED_SLICE_UNAVAILABLE', SAVED_SLICE_ERROR)
                    p = prepare(artifact, {'sha256': artifact['archive_sha']}, body)
                    obs = self._require_fresh(row)
                    self._check_mapping(row, obs, self._readiness_view(row, obs), p)
                else:
                    artifact = required(conn.execute('SELECT * FROM slice_artifacts WHERE workspace_id=? AND id=?',
                                                     (workspace, body.sliceArtifactId)).fetchone(), 'The validated slice artifact was not found.')
                    p = prepare(artifact, self.assets.get(workspace, artifact['asset_id'], conn), body)
                ident, pos = new_id(), self._append_queue(conn, body.printerId)
                conn.execute('''INSERT INTO print_intents(id,workspace_id,printer_id,slice_artifact_id,prepared,fingerprint,queue_position,created_at)
                                VALUES (?,?,?,?,?,?,?,?)''',
                             (ident, workspace, body.printerId, artifact['id'], json_text(p), digest(p), pos, utcnow()))
                event = {'printerId': body.printerId}
                if completed is not None:
                    event['fromCompletedReview'] = completed.model_dump()
                self.db.event(conn, workspace, 'print_intent', ident, 'print_intent.prepared', correlation, event)
                return self._intent_view(self._intent(conn, workspace, ident))

    def get_intent(self, workspace, intent_id):
        with self.db.read() as conn:
            return self._intent_view(self._intent(conn, workspace, intent_id))

    def get_queued_slice(self, workspace, intent_id):
        """Resolve the saved slice, not the current project or a new slicing run."""
        with self.db.read() as conn:
            result, p, _ = self._read_queued_slice(conn, workspace, intent_id)
        # Do not hold the DB snapshot or a printer coordinator lock over disk I/O.
        # Preview bytes are checked by the same viewer used by Prepare and History.
        with self._verified_file(workspace, p, max_size=ZIP_BYTES):
            pass
        return result.model_dump()

    def _read_queued_slice(self, conn, workspace, intent_id):
        intent = self._intent(conn, workspace, intent_id)
        self._row(conn, workspace, intent['printer_id'])
        self._check_queued(conn, intent)
        unavailable = ('SAVED_SLICE_UNAVAILABLE', SAVED_SLICE_ERROR)
        review, p, bound = self._bound_intent_slice(conn, workspace, intent, unavailable)
        try:
            result = QueuedSliceReview(intentId=intent_id, intentFingerprint=intent['fingerprint'],
                                       printerId=p['printerId'], slice=review)
        except ValueError:
            raise problem(*unavailable) from None
        return result, p, bound

    def _bound_intent_slice(self, conn, workspace, intent, unavailable):
        # Both JSON copies and both asset records were published together.
        # Callers separately prove whether the intent is queued or completed.
        bound = conn.execute('''
            SELECT s.*, a.sha256 AS archive_sha, t.sha256 AS preview_sha, a.size AS archive_size,
                        t.size AS preview_size, a.provenance AS archive_origin, t.provenance AS preview_origin
            FROM slice_artifacts AS s
            JOIN jobs AS j ON j.id=s.id AND j.workspace_id=s.workspace_id
                AND j.kind='slice' AND j.state='completed' AND j.result=s.payload
            JOIN projects AS p ON p.id=s.project_id AND p.workspace_id=s.workspace_id
            JOIN revisions AS r ON r.project_id=p.id AND r.number=s.revision
            JOIN assets AS a ON a.id=s.asset_id AND a.workspace_id=s.workspace_id AND a.kind='slice'
                AND a.size BETWEEN 1 AND ?
            JOIN assets AS t ON t.id=s.preview_asset_id AND t.workspace_id=s.workspace_id AND t.kind='toolpath'
            WHERE s.id=? AND s.workspace_id=?
        ''', (ZIP_BYTES, intent['slice_artifact_id'], workspace)).fetchone()
        if bound is None:
            raise problem(*unavailable)
        try:
            p, review = self._intent_payload(intent), obj(bound['payload'])
            # Re-derive immutable assumptions with the saved mapping, not with
            # today's catalogue, dimensions, configuration or trays.
            request = IntentInput(printerId=p['printerId'], sliceArtifactId=p['sliceArtifactId'],
                                  mapping=[entry for entry in p['mapping'] if entry is not None], options=p['options'])
            derived = prepare(bound, {'sha256': bound['archive_sha']}, request)
            lineage = {'producer': 'slice', 'jobId': bound['id'], 'sliceFingerprint': review['sliceFingerprint']}
            if (digest(derived) != intent['fingerprint'] or review['scope'] != 'local-slice-review'
                    or review['id'] != bound['id'] or review['projectId'] != bound['project_id']
                    or type(review['revision']) is not int or review['revision'] != bound['revision']
                    or review['assetId'] != bound['asset_id'] or review['previewAssetId'] != bound['preview_asset_id']
                    or review['artifactSha256'] != bound['archive_sha']
                    or not re.fullmatch(r'[a-f0-9]{64}', bound['preview_sha'])
                    or review['provenance']['previewSha256'] != bound['preview_sha']
                    or not re.fullmatch(r'[a-f0-9]{64}', review['sliceFingerprint'])
                    or any(obj(bound[column])[key] != value for column in ('archive_origin', 'preview_origin')
                           for key, value in lineage.items())):
                raise ValueError('Changed binding')
        except (ApiError, KeyError, TypeError, ValueError, IndexError):
            raise problem(*unavailable) from None
        return review, p, bound

    def _check_completion(self, printer, attempt, intent, job_id, artifact):
        # An observation can confirm completion even if the Start reply was lost.
        # Compare timestamps at the precision actually persisted by the matcher.
        marker, deadline = attempt['start_marker_at'], attempt['dispatch_deadline']
        if (intent['queue_position'] is not None or not all(type(t) in (int, float) and math.isfinite(t) for t in (marker, deadline))
                or not 0 < marker < deadline or attempt['command_outcome'] not in ('ACKNOWLEDGED', 'UNKNOWN', 'START_MAY_HAVE_BEEN_SENT')):
            raise ValueError('No completed start')
        resolution = obj(attempt['resolution'])
        observed = resolution['observedAt']
        if (not _COMPLETION_TIME.fullmatch(observed) or observed < iso(marker)
                or resolution['kind'] != 'matchingObservation' or resolution['jobId'] != job_id
                or resolution['execution'] != 'COMPLETED_REPORTED'):
            raise ValueError('No matching completion')
        datetime.fromisoformat(observed)  # Reject impossible dates, even when the text sorts after the marker.
        binding = obj(attempt['start_binding'])
        # Configuring a different serial requires a new printer row. Changes to
        # its firmware, address, credentials and trays don't rewrite history.
        if (binding['intentFingerprint'] != intent['fingerprint']
                or (binding['serial'], binding['model']) != (printer['serial'], self._configured_model(printer))):
            raise ValueError('Changed start binding')
        upload = obj(attempt['upload_receipt'])
        if (upload['uploadKey'] != attempt['id'] or upload['sha256'] != artifact['archive_sha']
                or type(upload['size']) is not int or upload['size'] != artifact['archive_size']):
            raise ValueError('Changed upload binding')

    def _read_completed_slice(self, conn, workspace, printer, job_id):
        printer_id, unavailable = printer['id'], _COMPLETED_SLICE_UNAVAILABLE
        history = required(conn.execute('SELECT * FROM printer_job_history WHERE printer_id=? AND job_id=?',
                                        (printer_id, job_id)).fetchone())
        # History is an observed display list, not authority: its upsert can
        # retain an older attempt_id even for a later unmatched observation.
        attempt = conn.execute('''SELECT * FROM print_attempts WHERE id=? AND workspace_id=? AND printer_id=?
            AND expected_job_id=? AND state='START_ACCEPTED' AND observed_execution='COMPLETED_REPORTED' ''',
                               (history['attempt_id'], workspace, printer_id, job_id)).fetchone()
        if history['execution'] != 'COMPLETED_REPORTED' or attempt is None:
            raise problem(*unavailable)
        intent = conn.execute('SELECT * FROM print_intents WHERE id=? AND workspace_id=? AND printer_id=?',
                              (attempt['intent_id'], workspace, printer_id)).fetchone()
        if intent is None:
            raise problem(*unavailable)
        review, prepared, artifact = self._bound_intent_slice(conn, workspace, intent, unavailable)
        try:
            self._check_completion(printer, attempt, intent, job_id, artifact)
            result = CompletedSliceReview(printerId=printer_id, jobId=job_id, attemptId=attempt['id'],
                                          intentId=intent['id'], intentFingerprint=intent['fingerprint'],
                                          observedExecution='COMPLETED_REPORTED', slice=review,
                                          simulatorRemapEnabled=self._review_simulator_enabled(printer))
        except (KeyError, TypeError, ValueError, OverflowError, OSError):
            raise problem(*unavailable) from None
        return result, prepared, artifact

    def _verify_completed_files(self, workspace, prepared, artifact):
        preview = {'assetId': artifact['preview_asset_id'], 'artifactSha256': artifact['preview_sha']}
        try:
            with self._verified_file(workspace, prepared, max_size=ZIP_BYTES) as (_, size):
                if size != artifact['archive_size']:
                    raise problem('ARTIFACT_INTEGRITY', 'Saved archive size changed.')
            with self._verified_file(workspace, preview, max_size=PREVIEW_BYTES) as (_, size):
                if size != artifact['preview_size']:
                    raise problem('ARTIFACT_INTEGRITY', 'Saved toolpath preview size changed.')
        except ApiError:
            raise problem('ARTIFACT_INTEGRITY', 'The saved archive or toolpaths no longer match this completed print.') from None

    def get_completed_slice(self, workspace, printer_id, job_id):
        """Reopen one matched print without observing or taking ownership of the printer."""
        with self.db.read() as conn:
            printer = self._row(conn, workspace, printer_id)
            result, prepared, artifact = self._read_completed_slice(conn, workspace, printer, job_id)
        # The verified upload must match these exact bytes. Disk I/O happens
        # outside the snapshot and never under the printer coordination lock.
        self._verify_completed_files(workspace, prepared, artifact)
        return result.model_dump()

    def get_attempt(self, workspace, attempt_id):
        with self.db.read() as conn:
            return self._attempt_view(self._attempt(conn, workspace, attempt_id))

    def get_action(self, workspace, action_id):
        with self.db.read() as conn:
            return self._action_view(self._action(conn, workspace, action_id))

    @contextmanager
    def _verified_file(self, workspace, p, *, max_size=None):
        source = None
        try:
            try:
                asset = dict(self.assets.get(workspace, p['assetId']))
                if asset['sha256'] != p['artifactSha256']:
                    raise ValueError('Metadata mismatch')
                source = self.assets.path(workspace, p['assetId']).open('rb')
                sha, size = hashlib.sha256(), 0
                for block in iter(lambda: source.read(1024 * 1024), b''):
                    size += len(block)
                    if max_size is not None and size > max_size:
                        raise ValueError('File exceeds the review limit')
                    sha.update(block)
                if size == 0 or sha.hexdigest() != p['artifactSha256'] or asset.get('size', size) != size:
                    raise ValueError('File mismatch')
                source.seek(0)
            except (ApiError, OSError, ValueError):
                raise problem('ARTIFACT_INTEGRITY', 'The stored slice bytes no longer match this prepared print. Restore or slice again.') from None
            yield source, size
        finally:
            if source is not None:
                source.close()

    def _check_start(self, conn, row, intent, p, size, *, excluding=None, after_upload=False):
        self._holds(conn, row, exclude=excluding)
        obs = self._require_fresh(row)
        self._require_capabilities(row, obs, 'upload', 'start')
        self._require_idle(obs)
        if obs['control'] != 'ready' or obs['transfer'] != 'ready':
            raise problem('PRINTER_CHANNEL_UNAVAILABLE', 'Both control and transfer must be available before starting.', retryable=True)
        facts = self._readiness_view(row, obs)
        if facts['nozzleMm'] != p['nozzleMm']:
            raise problem('NOZZLE_MISMATCH', 'Verify the installed nozzle and use a matching slice profile.')
        if facts['plateType'] != p['plateType']:
            raise problem('BUILD_PLATE_MISMATCH', 'Verify the installed build plate and use a matching slice profile.')
        self._check_mapping(row, obs, facts, p)
        if not after_upload and obs['free_bytes'] is not None and obs['free_bytes'] < size:
            raise problem('PRINTER_STORAGE_FULL', 'Free printer storage before accepting or uploading the artifact.')
        return {**self._binding(row), 'intentFingerprint': intent['fingerprint']}

    @staticmethod
    def _check_mapping(row, obs, facts, p):
        if not obs['inventory_complete']:
            raise problem('INVENTORY_UNAVAILABLE', 'Wait for a complete AMS inventory observation.')
        tray_materials = {(tray['amsUnitId'], tray['trayId']): tray['material'] for tray in obs['trays']}
        for spool in facts['spools']:
            tray_materials[(spool['amsUnitId'], spool['trayId'])] = spool['material']
        for entry in p['mapping']:
            if entry is None:
                continue
            if entry['inventoryRevision'] != row['inventory_revision']:
                raise problem('INVENTORY_CHANGED', 'Refresh the inventory, review the trays and prepare a new intent.')
            material = tray_materials.get((entry['amsUnitId'], entry['trayId']))
            if not material or material.upper().strip() != entry['material']:
                raise problem('MATERIAL_MISMATCH', 'The observed tray is missing or does not contain the required material.',
                              details={'projectFilamentId': entry['projectFilamentId']})

    @staticmethod
    def _compare_binding(current, approved):
        if current == approved:
            return
        if current['intentFingerprint'] != approved['intentFingerprint']:
            raise problem('INTENT_INTEGRITY', 'The intent changed since it was reviewed.')
        if current['inventoryRevision'] != approved['inventoryRevision']:
            raise problem('INVENTORY_CHANGED', 'The AMS inventory changed after approval.')
        raise problem('PREFLIGHT_CHANGED', 'Printer state, firmware or configuration changed. Review and preflight again.')

    def _check_queued(self, conn, intent):
        if conn.execute('SELECT 1 FROM print_attempts WHERE intent_id=?', (intent['id'],)).fetchone():
            raise problem('INTENT_ALREADY_SUBMITTED', 'This intent already has an attempt. Use a new reviewed intent to reprint.')
        if intent['queue_position'] is None:
            raise problem('INTENT_NOT_QUEUED', 'This intent is no longer in the print queue.')

    def preflight(self, workspace, intent_id, body, correlation):
        with self.db.read() as conn:
            intent = self._intent(conn, workspace, intent_id)
        try:
            p = self._intent_payload(intent)
            with self._verified_file(workspace, p) as (_, size):
                pass
            with self._gate:
                self._observe_under_gate(workspace, intent['printer_id'])
                with self.db.tx() as conn:
                    intent = self._intent(conn, workspace, intent_id)
                    self._check_queued(conn, intent)
                    row = self._row(conn, workspace, intent['printer_id'])
                    current = self._intent_payload(intent)
                    if current != p:
                        raise problem('INTENT_INTEGRITY', 'The prepared print changed during review.')
                    binding = self._check_start(conn, row, intent, p, size)
                    missing = [name for name in ('plateClear', 'materialsChecked') if not getattr(body, name)]
                    if missing:
                        raise problem('PRINT_NOT_READY', 'Check the build plate and installed materials in person.', details={'required': missing})
                    token = token_urlsafe(32)
                    now = self.clock()
                    expiry = now + PREFLIGHT_TTL
                    conn.execute('DELETE FROM printer_preflights WHERE expires_at<=?', (now,))
                    conn.execute('INSERT INTO printer_preflights(token_hash,intent_id,binding,expires_at) VALUES (?,?,?,?)',
                                 (digest(token), intent_id, json_text(binding), expiry))
                    self.db.event(conn, workspace, 'print_intent', intent_id, 'print_intent.preflight_ready', correlation, {'expiresAt': iso(expiry)})
                    return {'ready': True, 'findings': [], 'preflightToken': token, 'expiresAt': iso(expiry), 'intentFingerprint': intent['fingerprint']}
        except ApiError as exc:
            if exc.status == 503:
                raise
            finding = present_error({'code': exc.code, 'message': exc.message, 'details': exc.details, 'retryable': exc.retryable})
            return {'ready': False, 'findings': [finding], 'preflightToken': None, 'expiresAt': None,
                    'intentFingerprint': intent['fingerprint']}

    @staticmethod
    def _check_key(key):
        if not isinstance(key, str) or not re.fullmatch(r'[A-Za-z0-9_.:-]{1,128}', key):
            raise problem('IDEMPOTENCY_KEY_REQUIRED', 'Supply a stable Idempotency-Key header for this request.', status=422)

    @staticmethod
    def _same_request(row, request_hash):
        if row['request_hash'] != request_hash:
            raise problem('IDEMPOTENCY_KEY_CONFLICT', 'This key already names a different request.')
        return row

    def submit(self, workspace, intent_id, body, key, correlation):
        self._check_key(key)
        token_hash = digest(body.preflightToken)
        request_hash = digest({'intentId': intent_id, 'tokenHash': token_hash, 'explicitStart': body.explicitStart})
        with self.db.read() as conn:
            row = conn.execute('SELECT * FROM print_attempts WHERE workspace_id=? AND idempotency_key=?', (workspace, key)).fetchone()
            if row:
                return self._attempt_view(self._same_request(row, request_hash))
            intent = self._intent(conn, workspace, intent_id)
        p = self._intent_payload(intent)
        with self._verified_file(workspace, p) as (_, size):
            pass
        with self._gate:
            self._observe_under_gate(workspace, intent['printer_id'])
            with self.db.tx() as conn:
                dup = conn.execute('SELECT * FROM print_attempts WHERE workspace_id=? AND idempotency_key=?', (workspace, key)).fetchone()
                if dup:
                    return self._attempt_view(self._same_request(dup, request_hash))
                intent = self._intent(conn, workspace, intent_id)
                self._check_queued(conn, intent)
                if p != self._intent_payload(intent):
                    raise problem('INTENT_INTEGRITY', 'The prepared print changed during review.')
                row = self._row(conn, workspace, intent['printer_id'])
                binding = self._check_start(conn, row, intent, p, size)
                token = conn.execute('SELECT * FROM printer_preflights WHERE intent_id=? AND token_hash=?', (intent_id, token_hash)).fetchone()
                now, created = self.clock(), utcnow()
                if not token or token['consumed_at'] or now >= token['expires_at'] or now < token['expires_at'] - PREFLIGHT_TTL:
                    raise problem('PREFLIGHT_EXPIRED', 'Run preflight again before explicitly requesting a start.')
                self._compare_binding(binding, obj(token['binding']))
                attempt = new_id()
                conn.execute('UPDATE printer_preflights SET consumed_at=? WHERE token_hash=?', (created, token_hash))
                conn.execute('''INSERT INTO print_attempts(id,workspace_id,printer_id,intent_id,state,idempotency_key,request_hash,
                                start_binding,dispatch_deadline,expected_job_id,correlation_id,created_at,updated_at)
                                VALUES (?,?,?,?,'UPLOADING',?,?,?,?,?,?,?,?)''',
                             (attempt, workspace, row['id'], intent_id, key, request_hash, json_text(binding), now + START_TTL,
                              new_id(), correlation, created, created))
                conn.execute('UPDATE print_intents SET queue_position=NULL WHERE id=?', (intent_id,))
                conn.execute('UPDATE printers SET queue_version=queue_version+1 WHERE id=?', (row['id'],))
                self.db.event(conn, workspace, 'print_attempt', attempt, 'print_attempt.accepted', correlation, {'intentId': intent_id})
                response = self._attempt_view(self._attempt(conn, workspace, attempt))
        self._wake.set()
        return response

    def _set_attempt(self, conn, attempt, state, *, outcome=None, issue=None):
        conn.execute('UPDATE print_attempts SET state=?,command_outcome=?,issue=?,updated_at=? WHERE id=?',
                     (state, outcome or attempt['command_outcome'], issue, utcnow(), attempt['id']))
        self.db.event(conn, attempt['workspace_id'], 'print_attempt', attempt['id'], f'print_attempt.{state.lower()}',
                      attempt['correlation_id'], {'state': state, 'issue': issue})

    def _before_start(self, conn, attempt, p, size, expected_phase):
        self._need_owner()
        if attempt['state'] != expected_phase or attempt['start_marker_at'] is not None:
            raise problem('ATTEMPT_NOT_DISPATCHABLE', 'The attempt is no longer eligible for dispatch.')
        now = self.clock()
        if not attempt['dispatch_deadline'] - START_TTL <= now < attempt['dispatch_deadline']:
            raise problem('DISPATCH_EXPIRED', 'The accepted approval expired. Review a new attempt.')
        row = self._row(conn, attempt['workspace_id'], attempt['printer_id'])
        intent = self._intent(conn, attempt['workspace_id'], attempt['intent_id'])
        if p != self._intent_payload(intent):
            raise problem('INTENT_INTEGRITY', 'The immutable intent does not match its accepted submission.')
        binding = self._check_start(conn, row, intent, p, size, excluding=attempt['id'], after_upload=expected_phase == 'UPLOADED')
        self._compare_binding(binding, obj(attempt['start_binding']))

    def _run_start(self, pending):
        workspace, printer_id, attempt_id = (pending[key] for key in ('workspace_id', 'printer_id', 'id'))
        try:
            with self.db.read() as conn:
                p = self._intent_payload(self._intent(conn, workspace, pending['intent_id']))
            with self._verified_file(workspace, p) as (source, size):
                with self._gate:
                    adapter = self._observe_under_gate(workspace, printer_id)
                    with self.db.tx() as conn:
                        current = self._attempt(conn, workspace, attempt_id)
                        self._before_start(conn, current, p, size, 'UPLOADING')
                receipt = adapter.upload(source, attempt_id)
            if (receipt.uploadKey, receipt.sha256, receipt.size) != (attempt_id, p['artifactSha256'], size):
                raise problem('UPLOAD_VERIFICATION_FAILED', 'The upload receipt did not match the unique attempt and artifact.')
            with self._gate, self.db.tx() as conn:
                current = self._attempt(conn, workspace, attempt_id)
                conn.execute('UPDATE print_attempts SET upload_receipt=? WHERE id=?', (json_text(asdict(receipt)), attempt_id))
                self._set_attempt(conn, current, 'UPLOADED')
            # Rehash local bytes and obtain a fresh sample after upload, not just at click time.
            with self._verified_file(workspace, p) as (_, verified_size):
                pass
            mapping = tuple(None if entry is None else (entry['amsUnitId'], entry['trayId']) for entry in p['mapping'])
            with self._gate:
                adapter = self._observe_under_gate(workspace, printer_id)
                with self.db.tx() as conn:
                    current = self._attempt(conn, workspace, attempt_id)
                    self._before_start(conn, current, p, verified_size, 'UPLOADED')
                    marker = self.clock()
                    conn.execute('UPDATE print_attempts SET start_marker_at=? WHERE id=?', (marker, attempt_id))
                    self._set_attempt(conn, current, 'START_PENDING', outcome='START_MAY_HAVE_BEEN_SENT')
                # Durable marker committed. Keep the same coordination boundary through the single write.
                self._need_owner()
                if not marker <= self.clock() < current['dispatch_deadline']:
                    with self.db.tx() as conn:
                        self._set_attempt(conn, current, 'ABORTED', outcome='NOT_SENT', issue='DISPATCH_EXPIRED')
                    return
                cmd = Start(attempt_id, current['expected_job_id'], receipt, p['plate'], p['internalPath'], mapping,
                            p['options'], current['dispatch_deadline'])
                reply = adapter.request_start(cmd)
                with self.db.tx() as conn:
                    if reply.acknowledged:
                        self._set_attempt(conn, current, 'START_ACCEPTED', outcome='ACKNOWLEDGED')
                    else:
                        self._set_attempt(conn, current, 'START_UNKNOWN', outcome='UNKNOWN', issue='START_REPLY_MISSING')
        except Exception as exc:
            with self._gate, self.db.tx() as conn:
                current = self._attempt(conn, workspace, attempt_id)
                if current['state'] in ('UPLOADING', 'UPLOADED'):
                    self._set_attempt(conn, current, 'ABORTED', issue=exc.code if isinstance(exc, ApiError) else 'UPLOAD_OR_DISPATCH_FAILED')
                elif current['state'] == 'START_PENDING':
                    self._set_attempt(conn, current, 'START_UNKNOWN', outcome='UNKNOWN', issue='START_REPLY_MISSING')

    def submit_action(self, workspace, printer_id, body, key, correlation):
        self._check_key(key)
        fingerprint = digest({'printerId': printer_id, **body.model_dump()})
        with self.db.read() as conn:
            dup = conn.execute('SELECT * FROM printer_job_actions WHERE workspace_id=? AND idempotency_key=?', (workspace, key)).fetchone()
            if dup:
                return self._action_view(self._same_request(dup, fingerprint))
        with self._gate:
            self._observe_under_gate(workspace, printer_id)
            with self.db.tx() as conn:
                row = self._row(conn, workspace, printer_id)
                dup = conn.execute('SELECT * FROM printer_job_actions WHERE workspace_id=? AND idempotency_key=?', (workspace, key)).fetchone()
                if dup:
                    return self._action_view(self._same_request(dup, fingerprint))
                self._check_control(conn, row, body.action, body.jobId, body.expectedExecution)
                ident, now = new_id(), utcnow()
                conn.execute('''INSERT INTO printer_job_actions(id,workspace_id,printer_id,job_id,action,expected_execution,target_binding,
                                idempotency_key,request_hash,command_outcome,dispatch_deadline,correlation_id,created_at,updated_at)
                                VALUES (?,?,?,?,?,?,?,?,?,'REQUESTED',?,?,?,?)''',
                             (ident, workspace, printer_id, body.jobId, body.action, body.expectedExecution, json_text(self._binding(row)),
                              key, fingerprint, self.clock() + CONTROL_TTL, correlation, now, now))
                self.db.event(conn, workspace, 'printer_job_action', ident, 'printer_job_action.requested', correlation, {'jobId': body.jobId})
                output = self._action_view(self._action(conn, workspace, ident))
        self._wake.set()
        return output

    def _check_control(self, conn, row, action, job_id, expected_execution, *, exclude=None):
        self._holds(conn, row, exclude=exclude)
        obs = self._require_fresh(row)
        self._require_capabilities(row, obs, action)
        if obs['control'] != 'ready':
            raise problem('PRINTER_CHANNEL_UNAVAILABLE', 'Printer control is not currently available.')
        job = obs['job']
        if (not job or job['id'] != job_id or job['confidence'] != 'verified' or expected_execution not in ACTIVE
                or obs['execution'] != expected_execution or job['execution'] != expected_execution):
            raise problem('PRINTER_TARGET_CHANGED', 'The reviewed job or its state changed. Review the current observation before requesting another action.')
        if (action == 'pause' and expected_execution != 'PRINTING') or (action == 'resume' and expected_execution != 'PAUSED'):
            raise problem('PRINTER_ACTION_NOT_APPLICABLE', 'This action is not available in the reviewed job state.')

    def _set_action(self, conn, action, outcome, *, effect=None, issue=None):
        conn.execute('UPDATE printer_job_actions SET command_outcome=?,observed_effect=?,issue=?,updated_at=? WHERE id=?',
                     (outcome, effect, issue, utcnow(), action['id']))
        self.db.event(conn, action['workspace_id'], 'printer_job_action', action['id'], 'printer_job_action.updated',
                      action['correlation_id'], {'commandOutcome': outcome, 'observedEffect': effect, 'issue': issue})

    def _run_action(self, pending):
        workspace, printer_id, action_id = (pending[key] for key in ('workspace_id', 'printer_id', 'id'))
        with self._gate:
            try:
                adapter = self._observe_under_gate(workspace, printer_id)
                with self.db.tx() as conn:
                    action = self._action(conn, workspace, action_id)
                    if action['command_outcome'] != 'REQUESTED' or action['marker_at'] is not None:
                        return
                    marker, expiry = self.clock(), action['dispatch_deadline']
                    if not expiry - CONTROL_TTL <= marker < expiry:
                        raise problem('DISPATCH_EXPIRED', 'The requested action expired without sending.')
                    row = self._row(conn, workspace, printer_id)
                    self._check_control(conn, row, action['action'], action['job_id'], action['expected_execution'], exclude=action_id)
                    if self._binding(row) != obj(action['target_binding']):
                        raise problem('PRINTER_TARGET_CHANGED', 'The originally observed job, state or configuration changed.')
                    conn.execute('UPDATE printer_job_actions SET marker_at=? WHERE id=?', (marker, action_id))
                    self._set_action(conn, action, 'MAY_HAVE_BEEN_SENT')
                self._need_owner()
                if not marker <= self.clock() < expiry:
                    with self.db.tx() as conn:
                        self._set_action(conn, action, 'NOT_SENT', issue='DISPATCH_EXPIRED')
                    return
                reply = adapter.request_control(Control(action_id, action['action'], action['job_id'], action['expected_execution'], expiry))
                with self.db.tx() as conn:
                    self._set_action(conn, action, 'ACKNOWLEDGED' if reply.acknowledged else 'UNKNOWN',
                                     issue=None if reply.acknowledged else 'ACTION_REPLY_MISSING')
            except Exception as exc:
                with self.db.tx() as conn:
                    action = self._action(conn, workspace, action_id)
                    if action['command_outcome'] == 'REQUESTED':
                        self._set_action(conn, action, 'NOT_SENT', issue=exc.code if isinstance(exc, ApiError) else 'ACTION_DISPATCH_FAILED')
                    elif action['command_outcome'] == 'MAY_HAVE_BEEN_SENT':
                        self._set_action(conn, action, 'UNKNOWN', issue='ACTION_REPLY_MISSING')

    def dispatch_once(self):
        with self._dispatch_guard:
            if not self.owns_transport:
                return False
            with self.db.read() as conn:
                action = conn.execute("SELECT * FROM printer_job_actions WHERE command_outcome='REQUESTED' ORDER BY created_at LIMIT 1").fetchone()
                attempt = None if action else conn.execute("SELECT * FROM print_attempts WHERE state='UPLOADING' ORDER BY created_at LIMIT 1").fetchone()
            if action:
                self._run_action(action)
            elif attempt:
                self._run_start(attempt)
            return action is not None or attempt is not None

    def _apply_observed_jobs(self, conn, row, obs):
        job = obs['job']
        if not job or job['confidence'] != 'verified' or job['execution'] != obs['execution'] or obs['execution'] not in ACTIVE | TERMINAL:
            return  # Candidate identifiers (including live passive LAN hints) are never reconciliation evidence.
        attempt = conn.execute('''SELECT * FROM print_attempts WHERE printer_id=? AND expected_job_id=? AND start_marker_at IS NOT NULL
                                  AND state IN ('START_PENDING','START_UNKNOWN','START_ACCEPTED')''', (row['id'], job['id'])).fetchone()
        matched = None
        if attempt and job['attemptId'] == attempt['id'] and obs['sampled_at'] >= attempt['start_marker_at']:
            try:
                p = self._intent_payload(self._intent(conn, row['workspace_id'], attempt['intent_id']))
            except ApiError:
                p = {}  # Tampered intent is not valid reconciliation evidence.
            binding = obj(attempt['start_binding'])
            if (obs['serial'], obs['model']) == (binding['serial'], binding['model']) and (
                job['artifactSha256'], job['plate'], job['internalPath']
            ) == (p.get('artifactSha256'), p.get('plate'), p.get('internalPath')) and p:
                matched = attempt['id']
                if attempt['observed_execution'] != job['execution']:
                    evidence = {'kind': 'matchingObservation', 'jobId': job['id'], 'observedAt': iso(obs['sampled_at']), 'execution': job['execution']}
                    conn.execute('''UPDATE print_attempts SET state='START_ACCEPTED',observed_execution=?,resolution=?,updated_at=?
                                    WHERE id=?''', (job['execution'], json_text(evidence), utcnow(), matched))
                    self.db.event(conn, row['workspace_id'], 'print_attempt', matched, 'print_attempt.observed', attempt['correlation_id'], evidence)
        now = utcnow()
        conn.execute('''INSERT INTO printer_job_history(printer_id,job_id,attempt_id,execution,first_seen,updated_at) VALUES (?,?,?,?,?,?)
                        ON CONFLICT(printer_id,job_id) DO UPDATE SET attempt_id=COALESCE(excluded.attempt_id,printer_job_history.attempt_id),
                        execution=excluded.execution,updated_at=excluded.updated_at
                        WHERE excluded.execution<>printer_job_history.execution OR (excluded.attempt_id IS NOT NULL AND printer_job_history.attempt_id IS NULL)''',
                     (row['id'], job['id'], matched, job['execution'], now, now))
        action = self._inflight_control(conn, row['id'])
        if action and action['marker_at'] is not None and obs['sampled_at'] >= action['marker_at']:
            target = obj(action['target_binding'])
            if (obs['serial'], obs['model']) != (target['serial'], target['model']):
                return
            if job['id'] != action['job_id']:
                self._set_action(conn, action, action['command_outcome'], effect='TARGET_REPLACED', issue='PRINTER_TARGET_CHANGED')
            else:
                outcome = {'pause': 'PAUSED', 'resume': 'PRINTING', 'stop': 'CANCELLED'}[action['action']]
                if job['execution'] == outcome:
                    self._set_action(conn, action, action['command_outcome'], effect=outcome, issue=action['issue'])
                elif job['execution'] in TERMINAL:
                    self._set_action(conn, action, action['command_outcome'], effect='TARGET_ENDED', issue='ACTION_EFFECT_NOT_OBSERVED')

    def _expire_unobserved(self, conn, row, now):
        attempt = self._inflight_start(conn, row['id'])
        if attempt and attempt['dispatch_deadline'] <= now and attempt['state'] in ('START_ACCEPTED', 'START_PENDING'):
            outcome = 'UNKNOWN' if attempt['state'] == 'START_PENDING' else None
            self._set_attempt(conn, attempt, 'START_UNKNOWN', outcome=outcome, issue='START_OBSERVATION_MISSING')
        action = self._inflight_control(conn, row['id'])
        if action and action['dispatch_deadline'] <= now:
            outcome = action['command_outcome']
            if outcome == 'MAY_HAVE_BEEN_SENT':
                self._set_action(conn, action, 'UNKNOWN', issue='ACTION_REPLY_MISSING')
            elif outcome == 'ACKNOWLEDGED' and action['issue'] is None:
                self._set_action(conn, action, outcome, issue='OBSERVATION_MISSING')

    def reconcile_start(self, workspace, attempt_id, body, correlation):
        with self._gate:
            with self.db.read() as conn:
                attempt = self._attempt(conn, workspace, attempt_id)
            self._observe_under_gate(workspace, attempt['printer_id'])
            with self.db.tx() as conn:
                attempt = self._attempt(conn, workspace, attempt_id)
                if body.decision == 'observe':
                    return {'attempt': self._attempt_view(attempt)}
                if not body.confirmedPrinterAndPlateChecked:
                    raise problem('RECONCILIATION_CONFIRMATION_REQUIRED', 'Inspect the printer and plate before resolving an unknown outcome.')
                row = self._row(conn, workspace, attempt['printer_id'])
                obs = self._require_fresh(row)
                self._require_idle(obs)
                if attempt['state'] in ('START_UNKNOWN', 'START_ACCEPTED') and attempt['observed_execution'] is None:
                    evidence = {'kind': 'ownerConfirmedNotFound', 'observedAt': iso(obs['sampled_at']), 'execution': obs['execution']}
                    conn.execute('UPDATE print_attempts SET resolution=? WHERE id=?', (json_text(evidence), attempt_id))
                    self._set_attempt(conn, attempt, 'RESOLVED_NO_MATCH')
                elif attempt['state'] not in ('RESOLVED_NO_MATCH', 'ABORTED'):
                    raise problem('ATTEMPT_NOT_RESOLVABLE', 'The attempt is in flight or an observed job has already matched it.')
                retry = None
                if body.decision == 'prepareRetry':
                    retry = conn.execute('SELECT * FROM print_intents WHERE retry_of=?', (attempt_id,)).fetchone()
                    if retry is None:
                        ident, pos = new_id(), self._append_queue(conn, row['id'])
                        prior = self._intent(conn, workspace, attempt['intent_id'])
                        conn.execute('''INSERT INTO print_intents(id,workspace_id,printer_id,slice_artifact_id,prepared,fingerprint,queue_position,retry_of,created_at)
                                        VALUES (?,?,?,?,?,?,?,?,?)''',
                                     (ident, workspace, row['id'], prior['slice_artifact_id'], prior['prepared'], prior['fingerprint'], pos, attempt_id, utcnow()))
                        self.db.event(conn, workspace, 'print_intent', ident, 'print_intent.retry_prepared', correlation, {'attemptId': attempt_id})
                        retry = self._intent(conn, workspace, ident)
                return {'attempt': self._attempt_view(self._attempt(conn, workspace, attempt_id)),
                        'retryIntent': self._intent_view(retry) if retry else None}

    def reconcile_action(self, workspace, action_id, body):
        with self._gate:
            with self.db.read() as conn:
                action = self._action(conn, workspace, action_id)
            self._observe_under_gate(workspace, action['printer_id'])
            with self.db.tx() as conn:
                action = self._action(conn, workspace, action_id)
                if action['observed_effect'] is not None:
                    return self._action_view(action)
                row = self._row(conn, workspace, action['printer_id'])
                self._require_fresh(row)
                if not body.confirmedTargetAndPrinterChecked or action['command_outcome'] not in ('ACKNOWLEDGED', 'UNKNOWN'):
                    raise problem('ACTION_NOT_RESOLVABLE', 'Inspect the originally targeted job before recording any unresolved action.')
                self._set_action(conn, action, action['command_outcome'], effect='OWNER_RESOLVED', issue='ACTION_EFFECT_NOT_OBSERVED')
                return self._action_view(self._action(conn, workspace, action_id))
