"""The History poll projects links, not the saved computation bodies."""

from contextlib import contextmanager
from threading import get_ident

from services.api.core import json_text, new_id
from test_studio import imported, preview, request, studio as studio, wait_job


def test_history_keeps_edit_disposition_and_measurement_links_without_scenes(studio):
    app, client = studio
    path = '/projects/' + imported(client)['projectId']
    project = request(client, 'GET', path)
    edit = wait_job(client, preview(client, project, 'scale', {'factors': [1.5, 1, 1]}, command_id='fixture-draft'))
    measure = wait_job(client, preview(client, project, 'measure', {}, command_id='fixture-measure'))

    def check(*, applied):
        full = {job['id']: job for job in request(client, 'GET', '/jobs')}
        compact = {job['id']: job for job in request(client, 'GET', '/jobs?view=history')}
        assert list(compact) == list(full)
        for selected, measurement in ((edit, False), (measure, True)):
            jid = selected['id']
            assert compact[jid] == {**full[jid], 'result': {
                'previewId': jid, 'projectId': project['id'], 'baseRevision': 1, 'stale': applied,
                'appliedRevision': 2 if applied and not measurement else None, 'measurement': measurement,
            }}
            assert request(client, 'GET', '/jobs/' + jid) == full[jid]
            assert full[jid]['result']['scene'] == selected['result']['scene']
        imported_job, = (job for job in compact.values() if job['kind'] == 'import')
        assert imported_job['result'] == {'projectId': project['id']}

    check(applied=False)
    assert request(client, 'GET', path) == project
    request(client, 'POST', path + '/operations/apply', json={'previewId': edit['id'], 'expectedRevision': 1})
    check(applied=True)
    assert request(client, 'GET', path)['currentRevision'] == 2
    # Reads did not rewrite the legacy job output with live disposition.
    with app.state.db.read() as conn:
        assert 'appliedRevision' not in conn.execute('SELECT result FROM jobs WHERE id=?', (edit['id'],)).fetchone()[0]


def test_compact_history_caps_the_scoped_mixed_list_in_one_select(studio, monkeypatch):
    app, client = studio
    project = request(client, 'POST', '/projects', expected=201, json={'title': 'Synthetic job history'})
    canary = 'fixture-must-not-enter-history'
    jobs = [(f'{i:032x}', 'printability', 'completed', {'objects': [{'canary': canary}]}) for i in range(1, 101)]
    slice_links = {'assetId': new_id(), 'previewAssetId': new_id(), 'filename': 'synthetic.gcode.3mf'}
    backup_links = {'assetId': new_id(), 'filename': 'synthetic.zip'}
    jobs += [(f'{i:032x}', kind, state, result) for i, (kind, state, result) in enumerate([
        ('import', 'completed', {'projectId': project['id'], 'scene': canary}),
        ('slice', 'completed', {**slice_links, 'summary': canary, 'profile': canary}),
        ('backup', 'completed', {**backup_links, 'sha256': canary}),
        ('export', 'failed', {'assetId': canary}),
        ('edit', 'completed', {'projectId': project['id'], 'baseRevision': 1, 'scene': {}}),
    ], 101)]
    stmt = ('INSERT INTO jobs (id,workspace_id,kind,state,payload,result,correlation_id,created_at,updated_at) '
            'VALUES (?,?,?,?,?,?,?,?,?)')
    with app.state.db.tx() as conn:
        workspace, = conn.execute('SELECT workspace_id FROM owners').fetchone()
        for i, (jid, kind, state, result) in enumerate(jobs, 1):
            at = f'2026-01-01T00:00:00.{i:03d}Z'
            conn.execute(stmt, (jid, workspace, kind, state, '{}', json_text(result), 'fixture', at, at))
        now = '2026-01-02T00:00:00.000Z'
        foreign = new_id()
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (foreign, 'Other test workspace', now))
        conn.execute(stmt, (new_id(), foreign, 'backup', 'completed', '{}', json_text(backup_links), 'fixture', now, now))
    issued = []
    read = app.state.db.read
    measured_thread = get_ident()

    @contextmanager
    def trace():
        with read() as conn:
            # The live printer status coordinator also uses Db.read(). Count
            # only the History read we're measuring, not background polling.
            if get_ident() == measured_thread:
                conn.set_trace_callback(issued.append)
            yield conn

    with monkeypatch.context() as patch:
        patch.setattr(app.state.db, 'read', trace)
        result = app.state.studio.jobs.history(workspace)
    assert result == request(client, 'GET', '/jobs?view=history')
    assert len([statement for statement in issued if statement.lstrip().upper().startswith('SELECT')]) == 1
    assert [item['id'] for item in result] == [job[0] for job in reversed(jobs[-100:])]
    assert [item['result'] for item in result[:5]] == [None, None, backup_links, slice_links, {'projectId': project['id']}]
    assert all(item['result'] is None for item in result[5:])
    assert canary not in json_text(result)
    assert request(client, 'GET', f"/jobs/{jobs[0][0]}")['result'] == jobs[0][3]
    assert request(client, 'GET', '/jobs?view=unrecognised', expected=422)['code']
