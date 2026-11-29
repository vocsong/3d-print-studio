"""Read-through recovery of persisted local drafts, without replaying edits."""

import json

from fastapi.testclient import TestClient

from services.api.app import create_app
from services.api.auth import MemorySecrets
from services.api.core import new_id, utcnow
from services.api.domain.portability import backup_snapshot, restore_backup
from services.api.settings import Settings
from test_studio import AUTH, imported, preview, request, studio as studio, wait_job


def test_saved_preview_disposition_comes_from_current_rows(studio):
    app, client = studio
    project_id = imported(client)['projectId']
    path = '/projects/' + project_id
    base = request(client, 'GET', path)
    first = wait_job(client, preview(client, base, 'scale', {'factors': [1.5, 1, 1]}, command_id='recover-first'))
    other = wait_job(client, preview(client, base, 'scale', {'factors': [2, 1, 1]}, command_id='recover-other'))
    ids = [first['id'], other['id']]

    # Simulate the on-disk result format written before recovery. Readback must
    # resolve project and disposition via the existing edit preview record.
    with app.state.db.tx() as conn:
        original = {}
        for job_id in ids:
            result = json.loads(conn.execute('SELECT result FROM jobs WHERE id=?', (job_id,)).fetchone()[0])
            result.pop('projectId', None)
            result.pop('appliedRevision', None)
            original[job_id] = json.dumps(result, sort_keys=True)
            conn.execute('UPDATE jobs SET result=? WHERE id=?', (original[job_id], job_id))

    def check(dispositions):
        listing = {job['id']: job for job in request(client, 'GET', '/jobs')}
        for job_id, (stale, applied) in zip(ids, dispositions):
            saved = request(client, 'GET', '/jobs/' + job_id)
            assert saved == listing[job_id] and saved['state'] == 'completed' and saved['attempts'] == 1
            assert {key: saved['result'].get(key) for key in ('previewId', 'projectId', 'baseRevision', 'stale', 'appliedRevision')} == {
                'previewId': job_id, 'projectId': project_id, 'baseRevision': 1, 'stale': stale, 'appliedRevision': applied,
            }
            assert 'appliedRevision' in saved['result']
            assert saved['result']['scene'] == json.loads(original[job_id])['scene']
        assert {job['kind'] for job in listing.values()} == {'import', 'edit'}
        assert len(listing) == 3

    check([(False, None), (False, None)])
    assert request(client, 'GET', path) == base
    applied = request(client, 'POST', path + '/operations/apply', json={'previewId': ids[0], 'expectedRevision': 1})
    assert applied['currentRevision'] == 2
    assert applied['scene']['objects'][0]['dimensions'] == [30.0, 20.0, 20.0]
    check([(True, 2), (True, None)])
    revisions = request(client, 'GET', path + '/history')
    assert [entry['number'] for entry in revisions] == [2, 1]
    assert revisions[0]['operation']['previewId'] == ids[0]
    with app.state.db.read() as conn:
        rows = conn.execute("SELECT id,result FROM jobs WHERE kind='edit'").fetchall()
        assert {row['id']: row['result'] for row in rows} == original


def test_preview_recovery_refuses_an_inconsistent_workspace_binding(studio):
    app, client = studio
    source = request(client, 'GET', '/projects/' + imported(client)['projectId'])
    job = wait_job(client, preview(client, source, 'scale', {'factors': [1.5, 1, 1]}))
    job_id, foreign_workspace, foreign_project, now = job['id'], new_id(), new_id(), utcnow()
    with app.state.db.tx() as conn:
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (foreign_workspace, 'Synthetic second workspace', now))
        conn.execute('INSERT INTO projects (id,workspace_id,title,current_revision,created_at,updated_at) VALUES (?,?,?,?,?,?)',
                     (foreign_project, foreign_workspace, 'Synthetic second project', 2, now, now))
        conn.execute('UPDATE edit_previews SET project_id=? WHERE id=?', (foreign_project, job_id))
        # An inconsistent binding must not fall back to remembered JSON metadata.
        stored = {**job['result'], 'projectId': source['id'], 'appliedRevision': 99}
        conn.execute('UPDATE jobs SET result=? WHERE id=?', (json.dumps(stored), job_id))
    detail = request(client, 'GET', '/jobs/' + job_id)
    listing = request(client, 'GET', '/jobs')
    assert detail in listing and detail['state'] == 'completed'
    assert not (detail['result'].keys() & {'projectId', 'appliedRevision'})
    assert foreign_project not in json.dumps(listing)
    request(client, 'POST', f'/projects/{source["id"]}/operations/apply', expected=404,
            json={'previewId': job_id, 'expectedRevision': 1})
    assert request(client, 'GET', '/projects/' + source['id']) == source


def test_backup_readback_keeps_a_saved_preview_but_does_not_replay_it(studio, tmp_path):
    app, client = studio
    path = '/projects/' + imported(client)['projectId']
    source = request(client, 'GET', path)
    saved = wait_job(client, preview(client, source, 'scale', {'factors': [1.5, 1, 1]}, command_id='before-backup'))
    snapshot, staging = tmp_path / 'backup.zip', tmp_path / 'staging'
    staging.mkdir()
    backup_snapshot(app.state.db, snapshot, staging)
    newer = wait_job(client, preview(client, source, 'scale', {'factors': [2, 1, 1]}, command_id='after-backup'))

    restored = restore_backup(snapshot, tmp_path / 'restored')
    with TestClient(create_app(Settings(restored), secret_store=MemorySecrets(), start_workers=False)) as reopened:
        assert reopened.get('/api/v1/jobs/' + saved['id']).status_code == 401
        request(reopened, 'POST', '/auth/login', json=AUTH)
        assert request(reopened, 'GET', '/jobs/' + saved['id']) == saved
        request(reopened, 'GET', '/jobs/' + newer['id'], expected=404)
        assert request(reopened, 'GET', path) == source
        assert {job['kind'] for job in request(reopened, 'GET', '/jobs')} == {'import', 'edit'}
        assert [item['number'] for item in request(reopened, 'GET', path + '/history')] == [1]
