"""T10: exercise the real job fence and storage transaction with synthetic worker output."""

import errno
import hashlib
import json
import os
import sqlite3
import subprocess
from pathlib import Path
from threading import Event
from types import SimpleNamespace

import pytest
from fastapi.testclient import TestClient

from services.api import core
from services.api.adapters import slicers
from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.domain import computation, slice_integration
from services.api.domain.cleanup_storage import cleanup_state, read_existing_state
from services.api.domain.unregistered_assets import inventory
from services.api.settings import Settings
from test_studio import AUTH, imported, request, slice_profile_ref, wait_job

PROFILE = {'id': 'fixture-p2s-pla', 'engine': 'bambu', 'variant': 'fixture', 'profileHash': 'b' * 64, 'material': 'PLA'}
WORKER_FILES = {'fixture.gcode.3mf': b'fixture archive bytes', 'fixture.preview.json': b'{"layers":[]}'}


@pytest.fixture
def rig(tmp_path, monkeypatch):
    def observed_output(data, work, checkpoint, *, timeout):
        # Test the persistence boundary, not a native archive or printability claim.
        assert data['options']['usedFilaments'] == [1] and timeout > 0
        out = work / 'out'
        out.mkdir()
        for name, content in WORKER_FILES.items():
            (out / name).write_bytes(content)
        artifact, preview = WORKER_FILES
        return {'artifact': artifact, 'preview': preview, 'internalPath': 'Metadata/plate_1.gcode',
                'summary': {'usedFilaments': [1], 'plate': 1}, 'diagnostics': {},
                'provenance': {'engine': {'id': 'fixture-engine'}, 'profile': PROFILE, 'inputSha256': 'a' * 64,
                               'artifactSha256': hashlib.sha256(WORKER_FILES[artifact]).hexdigest(),
                               'previewSha256': hashlib.sha256(WORKER_FILES[preview]).hexdigest()}}, out

    monkeypatch.setattr(slicers, 'profiles', lambda _: [PROFILE])
    monkeypatch.setattr(slice_integration, 'compute', observed_output)
    app = create_app(Settings(tmp_path / 'state'), secret_store=MemorySecrets())
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        project = imported(client)['projectId']
        yield app, client, project


def enqueue(client, project):
    return request(client, 'POST', f'/projects/{project}/slices', expected=202,
                   json={'expectedRevision': 1, 'plate': '1', **slice_profile_ref(PROFILE)})


def assert_unpublished(app, job):
    assert job['result'] is None
    with app.state.db.read() as conn:
        assert conn.execute('SELECT id FROM slice_artifacts').fetchall() == []
        assert conn.execute("SELECT id FROM assets WHERE kind IN ('slice','toolpath')").fetchall() == []
        assert conn.execute("SELECT id FROM events WHERE entity_id=? AND type='job.completed'", (job['id'],)).fetchall() == []


@pytest.mark.parametrize('fault', ['preview-write', 'completion-write'])
def test_disk_exhaustion_does_not_publish_partial_slice_and_explicit_retry_recovers(rig, monkeypatch, fault):
    app, client, project = rig
    with monkeypatch.context() as patch:
        if fault == 'preview-write':
            copy = core.shutil.copyfileobj

            def partially_written(source, target, length):
                if Path(source.name).name != 'fixture.preview.json':
                    return copy(source, target, length)
                target.write(source.read(4))
                raise OSError(errno.ENOSPC, 'fixture device is full')

            patch.setattr(core.shutil, 'copyfileobj', partially_written)
        else:
            jobs = app.state.studio.jobs
            mark = jobs._mark

            def completion_write_failed(conn, row, state, **kwargs):
                if state == 'completed':
                    assert conn.execute('SELECT id FROM slice_artifacts').fetchone()[0] == row['id']
                    exc = sqlite3.OperationalError('fixture database volume full')
                    exc.sqlite_errorcode = sqlite3.SQLITE_FULL
                    raise exc
                return mark(conn, row, state, **kwargs)

            patch.setattr(jobs, '_mark', completion_write_failed)
        failed = wait_job(client, enqueue(client, project), status='failed')
        assert_unpublished(app, failed)
        with app.state.db.read() as conn:
            row = conn.execute('SELECT correlation_id,error FROM jobs WHERE id=?', (failed['id'],)).fetchone()
        saved = {'code': 'INSUFFICIENT_DISK', 'message': 'Free disk space and retry.',
                 'retryable': True, 'details': None, 'correlationId': row['correlation_id']}
        assert row['correlation_id'] and json.loads(row['error']) == saved
        assert failed['error'] == saved | {
            'nextAction': 'Free space on Studio’s state volume. If History offers Retry local slice, review that action before using it.',
        }
        assert 'fixture device' not in json.dumps(failed) and 'fixture database' not in json.dumps(failed)
        assert not list(app.state.assets.root.rglob('.incoming-*'))

    assert request(client, 'GET', f'/projects/{project}')['currentRevision'] == 1
    root = app.state.db.root
    contents = list(WORKER_FILES.values())
    stale = contents if fault == 'completion-write' else contents[:1]
    blobs = {content: app.state.assets.blob(hashlib.sha256(content).hexdigest()) for content in stale}
    for content, path in blobs.items():
        assert path.read_bytes() == content
        os.utime(path, (1_700_000_000, 1_700_000_000))
    old_identity = {path: path.stat() for path in blobs.values()}
    storage = read_existing_state(root)
    stage = app.state.assets.stage
    staged, resume = Event(), Event()

    def after_reuse(path, filename, *args, **kwargs):
        item = stage(path, filename, *args, **kwargs)
        if filename == 'reviewed-plate.gcode.3mf':
            # Existing bytes are still rowless after stage returns, before
            # the second file and atomic SQLite publication.
            staged.set()
            assert resume.wait(12), 'fixture retry did not release the worker'
        return item

    try:
        with monkeypatch.context() as patch:
            patch.setattr(app.state.assets, 'stage', after_reuse)
            queued = enqueue(client, project)
            assert staged.wait(12), 'fixture retry did not stage the old archive'
            assert_unpublished(app, queued)
            observed = inventory(storage)
            assert observed['verifiedRowlessCount'] == len(stale)
            assert not observed['deletionAvailable']
            with pytest.raises(core.ApiError) as busy:
                cleanup_state(root, remove=True)
            assert busy.value.code == 'CLEANUP_BUSY'
            resume.set()
            complete = wait_job(client, queued)['result']
    finally:
        resume.set()
    assert inventory(storage)['verifiedRowlessCount'] == 0
    assert all(os.path.samestat(info, path.stat()) for path, info in old_identity.items())
    assert complete['id'] != failed['id']
    with app.state.db.read() as conn:
        saved = conn.execute('SELECT * FROM slice_artifacts').fetchone()
        assert saved['id'] == complete['id'] and json.loads(saved['payload']) == complete
        assert {r[0] for r in conn.execute("SELECT id FROM assets WHERE kind IN ('slice','toolpath')")} == {
            complete['assetId'], complete['previewAssetId'],
        }
    for asset_id, content in zip((complete['assetId'], complete['previewAssetId']), WORKER_FILES.values(), strict=True):
        response = client.get('/api/v1/assets/' + asset_id)
        assert response.status_code == 200 and response.content == content


def test_cancel_between_slice_file_writes_never_publishes_either_asset(rig, monkeypatch):
    app, client, project = rig
    copy = core.shutil.copyfileobj
    preview_written, finish = Event(), Event()

    def paused_copy(source, target, length):
        copy(source, target, length)
        if Path(source.name).name == 'fixture.preview.json':
            preview_written.set()
            assert finish.wait(8), 'fixture did not release the preview write'

    monkeypatch.setattr(core.shutil, 'copyfileobj', paused_copy)
    try:
        job = enqueue(client, project)
        assert preview_written.wait(8), 'fixture did not reach the preview write'
        # Neither the prepared artifact nor its pair is queryable before the fenced commit.
        assert_unpublished(app, job)
        requested = request(client, 'POST', f"/jobs/{job['id']}/cancel")
        assert requested['cancelRequested']
    finally:
        finish.set()
    cancelled = wait_job(client, job, status='cancelled')
    assert_unpublished(app, cancelled)
    assert cancelled['error'] is None


@pytest.mark.parametrize(('fault', 'code'), [
    ('compute-write', 'INSUFFICIENT_DISK'), ('report-write', 'INSUFFICIENT_DISK'), ('crash', 'WORKER_CRASH'),
])
def test_child_failure_never_reports_a_partial_result_as_complete(tmp_path, monkeypatch, fault, code):
    # Keep the real supervisor, child entry point, and result file protocol. Inject only the child fault.
    child = '''
import errno
import sys
from pathlib import Path
from services.workers import runner
fault = sys.argv.pop()

def compute_fixture(data, out):
    (out / 'partial.3mf').write_bytes(b'incomplete')
    if fault == 'compute-write':
        raise OSError(errno.ENOSPC, 'private fixture detail')
    if fault == 'crash':
        raise SystemExit(3)
    return {'artifact': 'partial.3mf'}

runner.run = compute_fixture
if fault == 'report-write':
    def report_full(self, *_args, **_kwargs):
        self.write_bytes(b'partial result')
        raise OSError(errno.ENOSPC, 'private fixture detail')
    Path.write_text = report_full
runner.main()
'''

    def launch(command, **kwargs):
        return subprocess.Popen([command[0], '-c', child, *command[3:], fault], **kwargs)

    monkeypatch.setattr(computation, 'subprocess', SimpleNamespace(Popen=launch, DEVNULL=subprocess.DEVNULL))
    with pytest.raises(core.ApiError) as failed:
        computation.compute({}, tmp_path, lambda: None, timeout=15)
    assert failed.value.code == code
    assert failed.value.retryable is (code == 'INSUFFICIENT_DISK')
    assert failed.value.status == (507 if code == 'INSUFFICIENT_DISK' else 422)
    assert 'private fixture detail' not in failed.value.message
    out = tmp_path / 'out'
    assert (out / 'partial.3mf').is_file()
    if fault == 'compute-write':
        assert json.loads((out / 'result.json').read_bytes()) == {'ok': False, 'code': code, 'message': failed.value.message}
    else:
        assert not (out / 'result.json').exists()
        assert (out / '.result.tmp').exists() is (fault == 'report-write')
