"""Seed Library pagination fixtures in one initialized, disposable E2E state."""

import json
import os
import sqlite3
import stat
import sys
from contextlib import closing
from pathlib import Path


def deny_egress(event, _args):
    if event.startswith(('socket.', 'os.startfile')) or event in {
        'subprocess.Popen', 'os.system', 'os.exec', 'os.fork', 'os.forkpty', 'os.posix_spawn', 'os.spawn',
    }:
        raise PermissionError('The Library seeder cannot use networking or launch processes.')


sys.addaudithook(deny_egress)


def fixture_database(argument):
    path = Path(argument)
    root = os.environ.get('STUDIO_E2E_TEMP_ROOT')
    if (not sys.flags.isolated or not sys.flags.no_site or not root or not Path(root).is_absolute()
            or not path.is_absolute() or not path.name.startswith('se2e-') or path.is_symlink() or path.is_junction()):
        raise ValueError('Expected isolated Python and a disposable Studio E2E state directory.')
    state = path.resolve(strict=True)
    if state != Path.cwd().resolve() or state.parent != Path(root).resolve(strict=True):
        raise ValueError('Expected the fixture working directory under the E2E temporary root.')
    assets = state / 'assets'
    if not assets.is_dir() or assets.is_symlink() or assets.is_junction():
        raise ValueError('Expected an initialized Studio E2E asset directory.')
    db_path = state / 'studio.sqlite3'
    for suffix in ('', '-wal', '-shm', '-journal'):
        try:
            info = db_path.with_name(db_path.name + suffix).lstat()
        except FileNotFoundError:
            if suffix:
                continue
            raise
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
            raise ValueError('Expected regular, unlinked Studio E2E database files.')
    return db_path


def seed(db_path):
    older = '2025-01-01T00:00:00.000Z'
    newer = '2025-01-02T00:00:00.000Z'
    latest = '2025-01-03T00:00:00.000Z'
    match_id, decoy_id, other_workspace = 'e' * 32, 'f' * 32, 'd' * 32
    match = ('Straße fixture', 'Kept fixtures', '["retained"]')
    # No app imports, migrations, assets, events, credentials or worker jobs.
    with closing(sqlite3.connect(db_path.as_uri() + '?mode=rw', uri=True, timeout=5)) as conn, conn:
        conn.execute('PRAGMA foreign_keys=ON')
        conn.execute('PRAGMA trusted_schema=OFF')
        conn.execute('BEGIN IMMEDIATE')
        owners = conn.execute('SELECT username, workspace_id FROM owners').fetchall()
        if len(owners) != 1 or owners[0][0] != 'e2e-owner':
            raise ValueError('Expected the synthetic Studio E2E owner.')
        workspace = owners[0][1]
        if (conn.execute('SELECT id FROM workspaces').fetchall() != [(workspace,)]
                or conn.execute('SELECT 1 FROM projects LIMIT 1').fetchone()):
            raise ValueError('Expected a fresh Studio E2E workspace.')
        conn.execute('INSERT INTO workspaces (id,name,created_at) VALUES (?,?,?)',
                     (other_workspace, 'Synthetic foreign workspace', latest))
        # All noise ties on update time, and the oldest match has a greater ID than any noise row.
        # Two noise rows share one facet apiece, but neither matches the full filter.
        rows = [(f'{n:032x}', workspace, f'Noise fixture {n:04d}',
                 match[1] if n == 1000 else 'Bulk fixtures', match[2] if n == 999 else '["noise"]', newer)
                for n in range(1, 1001)]
        rows.extend([(match_id, workspace, *match, older), (decoy_id, other_workspace, *match, latest)])
        conn.executemany('''INSERT INTO projects (id,workspace_id,title,current_revision,collection,tags,created_at,updated_at)
                            VALUES (?,?,?,1,?,?,?,?)''', ((*row, row[-1]) for row in rows))
        scene = '{"schemaVersion":1,"objects":[],"plates":[{"id":"1","objectIds":[]}],"filaments":[]}'
        conn.executemany('''INSERT INTO revisions (project_id,number,scene,operation,created_at)
                            VALUES (?,1,?, '{"operation":"create","source":"user"}',?)''',
                         ((row[0], scene, row[-1]) for row in rows))
    return {'matchId': match_id}


if __name__ == '__main__':
    if len(sys.argv) != 2:
        raise SystemExit('Usage: seed-library-pages.py STATE')
    print(json.dumps(seed(fixture_database(sys.argv[1]))))
