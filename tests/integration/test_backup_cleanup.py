"""The CLI still snapshots a running state and cleanup preserves all published history."""

import json
import os
import shutil
import sqlite3
import zipfile
from contextlib import closing

import pytest
from fastapi.testclient import TestClient

from services.api import core
from services.api.app import create_app
from services.api.cli import main
from services.api.settings import Settings
from test_studio import AUTH, box, imported, preview, request, wait_job


def test_live_cli_backup_and_restore_after_offline_cleanup(tmp_path, capsys):
    app = create_app(Settings(tmp_path / 'state'))
    state = app.state.db.root
    backup = tmp_path / 'snapshot.zip'
    command = ['backup', '--state', str(state)]
    original_bytes = box()
    with TestClient(app) as client:
        request(client, 'POST', '/auth/setup', json=AUTH, expected=201)
        fixture = imported(client, data=original_bytes)
        url = '/projects/' + fixture['projectId']
        base = request(client, 'GET', url)
        queued = preview(client, base, 'move', {'offset': [1, 0, 0]})
        draft = wait_job(client, queued)['result']
        request(client, 'POST', url + '/operations/apply', json={'previewId': draft['previewId'], 'expectedRevision': 1})
        history = request(client, 'GET', url + '/history')
        session = dict(client.cookies)

        for forbidden in ('assets', 'jobs'):
            output = state / forbidden / 'invalid-backup.zip'
            assert main([*command, str(output)]) == 1
            assert capsys.readouterr().err.startswith('BACKUP_DESTINATION:')
            assert not output.exists()

        # This path needs a read-only source, not Db() or the exclusive maintenance lock.
        for name in ('service-errors.log', 'runtime.jsonl', 'runtime.jsonl.1'):
            (state / 'logs' / name).write_text('synthetic private log record', encoding='utf-8')
        assert main([*command, str(backup)]) == 0
        capsys.readouterr()
        with zipfile.ZipFile(backup) as archive:
            assert not any('log' in item.casefold() for item in archive.namelist())
        assert request(client, 'GET', '/health')['status'] == 'ok'

    temp = state / 'jobs' / 'upload-abandoned'
    temp.mkdir()
    payload = temp / 'stale'
    payload.write_bytes(b'only scratch')
    for path in (payload, temp):
        os.utime(path, (1_700_000_000, 1_700_000_000))
    assert main(['cleanup', '--state', str(state), '--apply']) == 0
    proof = json.loads(capsys.readouterr().out)
    assert proof['scratch'] == [{'name': 'upload-abandoned', 'bytes': len(b'only scratch')}]
    assert proof['removed'] is True and not temp.exists()

    restored = (tmp_path / 'restored').absolute()
    assert main(['restore', str(backup), str(restored)]) == 0
    for path, expect_session in ((state, True), (restored, False)):
        with TestClient(create_app(Settings(path), start_workers=False), cookies=session) as client:
            assert client.get('/api/v1' + url).status_code == (200 if expect_session else 401)
            if not expect_session:
                request(client, 'POST', '/auth/login', json=AUTH)
                assert (path / 'restore-hold').is_file()
            assert request(client, 'GET', url + '/history') == history
            assert request(client, 'GET', url)['currentRevision'] == 2
            assert client.get('/api/v1/assets/' + fixture['originalAssetId']).content == original_bytes


def test_cli_backup_preserves_compatible_pre_upgrade_state(tmp_path, capsys, monkeypatch):
    first = min((core.REPO / 'migrations').glob('[0-9]*.sql'))
    old_release = tmp_path / 'earlier release'
    (old_release / 'migrations').mkdir(parents=True)
    shutil.copyfile(first, old_release / 'migrations' / first.name)
    with monkeypatch.context() as baseline:
        baseline.setattr(core, 'REPO', old_release)
        db = core.Db(tmp_path / 'state')
    archive = tmp_path / 'before-upgrade.zip'
    args = ['--state', str(db.root)]
    wal = db.path.with_name(db.path.name + '-wal')
    with closing(sqlite3.connect(db.path)) as conn:
        conn.execute('PRAGMA wal_autocheckpoint=0')
        assert [row[0] for row in conn.execute('SELECT name FROM schema_migrations')] == [first.name]
        source = db.path.read_bytes()
        conn.execute("INSERT INTO workspaces VALUES ('fixture','Fixture','fixture')")
        conn.commit()
        committed = wal.read_bytes()
        assert len(committed) > 32 and db.path.read_bytes() == source
        assert main(['backup', *args, str(archive)]) == 0
        assert main(['cleanup', *args, '--apply']) == 1
        assert 'CLEANUP_INVALID_STATE:' in capsys.readouterr().err
        assert (db.path.read_bytes(), wal.read_bytes()) == (source, committed)

    restored = tmp_path / 'restored'
    assert main(['restore', str(archive), str(restored)]) == 0
    current = core.Db(restored)
    with current.read() as conn:
        assert conn.execute('SELECT name FROM workspaces').fetchone()[0] == 'Fixture'
        assert {row[0] for row in conn.execute('SELECT name FROM schema_migrations')} == {
            p.name for p in (core.REPO / 'migrations').glob('[0-9]*.sql')}
    assert (restored / 'restore-hold').is_file()


def test_cli_restore_upgrades_pre_library_state_before_publication(tmp_path, capsys, monkeypatch):
    from services.api.domain.studio import Studio, empty_scene

    current = core.REPO / 'migrations'
    migration = current / '060_library_projects.sql'
    older = tmp_path / 'pre-library'
    (older / 'migrations').mkdir(parents=True)
    for path in sorted(current.glob('[0-9]*.sql')):
        if path.name < migration.name:
            shutil.copyfile(path, older / 'migrations' / path.name)
    with monkeypatch.context() as legacy:
        legacy.setattr(core, 'REPO', older)
        db = core.Db(tmp_path / 'state')
    archive, restored = tmp_path / 'pre-library.zip', tmp_path / 'restored'
    wal = db.path.with_name(db.path.name + '-wal')
    state = ['--state', str(db.root)]
    stamp = '2026-01-01T00:00:00.000Z'
    with closing(sqlite3.connect(db.path)) as conn:
        conn.execute('PRAGMA wal_autocheckpoint=0')
        prior = list(conn.execute('SELECT * FROM schema_migrations ORDER BY name'))
        assert prior[-1][0] == '050_local_slice_retries.sql'
        in_file = db.path.read_bytes()
        conn.executemany('INSERT INTO workspaces VALUES (?,?,?)', [('here', 'Fixture', stamp), ('other', 'Other fixture', stamp)])
        conn.executemany('INSERT INTO projects (id, workspace_id, title, current_revision, created_at, updated_at) VALUES (?,?,?,1,?,?)',
                         [(f'{i:032x}', 'here' if i < 50 else 'other', 'Fixture project', stamp, stamp) for i in range(1, 51)])
        conn.executemany('INSERT INTO revisions VALUES (?,1,NULL,?,?,?)',
                         [(f'{i:032x}', core.json_text(empty_scene()), '{}', stamp) for i in range(1, 51)])
        conn.commit()
        committed = wal.read_bytes()
        assert len(committed) > 32 and db.path.read_bytes() == in_file
        projects = list(conn.execute('SELECT * FROM projects ORDER BY id'))
        revisions = list(conn.execute('SELECT * FROM revisions ORDER BY project_id'))
        assert main(['backup', *state, str(archive)]) == 0
        assert main(['cleanup', *state, '--apply']) == 1
        assert 'CLEANUP_INVALID_STATE:' in capsys.readouterr().err
        assert (db.path.read_bytes(), wal.read_bytes()) == (in_file, committed)
    assert main(['restore', str(archive), str(restored)]) == 0
    assert (restored / 'restore-hold').is_file()
    # Inspect the CLI's published SQLite first: opening Db could hide a missed restore migration.
    with closing(sqlite3.connect((restored / db.path.name).as_uri() + '?mode=ro', uri=True)) as conn:
        ledger = list(conn.execute('SELECT * FROM schema_migrations ORDER BY name'))
        assert [row for row in ledger if row[0] < migration.name] == prior
        migrated, = [row for row in ledger if row[0] == migration.name]
        assert migrated[1] == core.file_hash(migration)
        assert [row[2] for row in conn.execute('PRAGMA index_info(projects_library_order)')] == ['workspace_id', 'updated_at', 'id']
        assert 'projects_workspace' not in {row[1] for row in conn.execute('PRAGMA index_list(projects)')}
        assert list(conn.execute('SELECT * FROM projects ORDER BY id')) == projects
        assert list(conn.execute('SELECT * FROM revisions ORDER BY project_id')) == revisions
    readback = core.Db(restored)
    studio = Studio(readback, core.AssetStore(readback), None)
    page = studio.library_page('here')
    older_page = studio.library_page('here', cursor=page['nextCursor'])
    assert page['nextCursor'] and older_page['nextCursor'] is None
    assert [p['id'] for p in page['items'] + older_page['items']] == [f'{i:032x}' for i in range(49, 0, -1)]


def test_cli_backup_refuses_case_alias_of_managed_directory(tmp_path, capsys):
    db = core.Db(tmp_path / 'state')
    scratch = db.root / 'jobs' / 'upload-fixture'
    scratch.mkdir()
    alias = db.root / 'Jobs' / scratch.name
    if not alias.is_dir() or not alias.samefile(scratch):
        pytest.skip('requires a case-insensitive volume')
    output = alias / 'backup.zip'
    assert main(['backup', '--state', str(db.root), str(output)]) == 1
    assert capsys.readouterr().err.startswith('BACKUP_DESTINATION:')
    assert not output.exists()
