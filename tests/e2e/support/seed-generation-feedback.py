"""Advance saved Meshy readback snapshots in one disposable E2E database only."""

import base64
import hashlib
import json
import os
import sqlite3
import stat
import struct
import sys
from contextlib import closing
from datetime import datetime, timezone
from pathlib import Path


OWNER = 'e2e-owner'
JOB = 'e2e-generation-feedback'
ESTIMATE = f'{JOB}-estimate'
CORRELATION = 'e2e-seed-generation-feedback'
APPROVED_AT = 1735689600  # 2025-01-01T00:00:00Z
FINISHED_AT = APPROVED_AT + 55
NOT_BEFORE = 253402300799  # Year 9999; neither active snapshot may be claimed by the worker.
MODEL = 'meshy-6-lite'
CREDITS = 5
STAGES = {'running': (None, 25), 'collecting': ('running', 65), 'retained': ('collecting', 125)}


def deny_egress(event, _args):
    if event.startswith(('socket.', 'os.startfile')) or event in {
        'subprocess.Popen', 'os.system', 'os.exec', 'os.fork', 'os.forkpty', 'os.posix_spawn', 'os.spawn',
    }:
        raise PermissionError('The generation feedback seeder cannot use networking or launch processes.')


sys.addaudithook(deny_egress)


def regular_file(path, *, optional=False):
    try:
        info = path.lstat()
    except FileNotFoundError:
        if optional:
            return
        raise
    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
            or getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError('Expected an unlinked, regular Studio E2E database file.')


def fixture_state(argument):
    root_value = os.environ.get('STUDIO_E2E_TEMP_ROOT')
    path = Path(argument)
    if (not sys.flags.isolated or not sys.flags.no_site or not root_value or not Path(root_value).is_absolute()
            or not path.is_absolute() or not path.name.startswith('se2e-') or path.is_symlink() or path.is_junction()):
        raise ValueError('Generation feedback requires isolated Python and a disposable Studio E2E state directory.')
    state = path.resolve(strict=True)
    if state != Path.cwd().resolve() or state.parent != Path(root_value).resolve(strict=True):
        raise ValueError('Expected the fixture working directory under the E2E temporary root.')
    assets = state / 'assets'
    if not assets.is_dir() or assets.is_symlink() or assets.is_junction():
        raise ValueError('Expected a disposable Studio E2E asset directory.')
    for suffix in ('', '-wal', '-shm', '-journal'):
        regular_file(state / ('studio.sqlite3' + suffix), optional=bool(suffix))
    return state


def updated_at(seconds):
    return datetime.fromtimestamp(APPROVED_AT + seconds, timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def model_bytes():
    # Structurally a local GLB, but with no printable geometry or references outside the file.
    document = b'{"asset":{"version":"2.0"},"buffers":[{"byteLength":4}],"scene":0,"scenes":[{}]}'
    document += b' ' * (-len(document) % 4)
    chunks = struct.pack('<I4s', len(document), b'JSON') + document + struct.pack('<I4sI', 4, b'BIN\0', 0)
    return struct.pack('<4sII', b'glTF', 2, 12 + len(chunks)) + chunks


def publish_artifact(conn, state, workspace, role, extension, mime, data, saved_at):
    asset_id, sha = f'{JOB}-{role}', hashlib.sha256(data).hexdigest()
    directory = state / 'assets' / sha[:2]
    directory.mkdir(mode=0o700)  # Refuse an existing directory, including a symlink or junction.
    with (directory / sha[2:]).open('xb') as stream:
        stream.write(data)
    provenance = json.dumps({'synthetic': True, 'generationId': JOB, 'role': role})
    conn.execute('''INSERT INTO assets (id,workspace_id,sha256,size,filename,mime,kind,provenance,created_at)
                    VALUES (?,?,?,?,?,?,'generated',?,?)''',
                 (asset_id, workspace, sha, len(data), f'e2e-{role}.{extension}', mime, provenance, saved_at))
    conn.execute('''INSERT INTO generation_artifacts (workspace_id,generation_id,role,asset_id,sha256)
                    VALUES (?,?,?,?,?)''', (workspace, JOB, role, asset_id, sha))


def seed(state, stage):
    previous, update_seconds = STAGES[stage]
    saved_at = updated_at(update_seconds)
    # Open only the running fixture's already-initialized schema. No app imports, migrations or secrets.
    uri = (state / 'studio.sqlite3').as_uri() + '?mode=rw'
    with closing(sqlite3.connect(uri, uri=True, timeout=5, isolation_level='IMMEDIATE')) as conn, conn:
        conn.execute('PRAGMA foreign_keys=ON')
        conn.execute('PRAGMA trusted_schema=OFF')
        conn.execute('BEGIN IMMEDIATE')
        owners = conn.execute('SELECT username,workspace_id FROM owners').fetchall()
        if len(owners) != 1 or owners[0][0] != OWNER:
            raise ValueError('Expected the synthetic Studio E2E owner.')
        _, workspace = owners[0]
        if any(conn.execute(f'SELECT 1 FROM {table} LIMIT 1').fetchone()
               for table in ('external_connections', 'printers', 'generation_approval_keys')):
            raise ValueError('Generation feedback requires no connections, printers, or approval keys.')
        expected_count = int(previous is not None)
        if any(conn.execute(f'SELECT count(*) FROM {table}').fetchone()[0] != expected_count
               for table in ('generation_estimates', 'generation_jobs')):
            raise ValueError('Expected only the synthetic generation estimate and job, or an empty ledger.')

        if previous is None:
            request = {'kind': 'text', 'model': MODEL, 'prompt': 'Synthetic E2E shape', 'texture': False}
            estimate = {'kind': 'text', 'model': MODEL, 'credits': CREDITS, 'currency': 'credits',
                        'pricingVersion': 'e2e-synthetic', 'texture': False}
            conn.execute('''INSERT INTO generation_estimates (id,workspace_id,request,estimate,connection_version,expires_at)
                            VALUES (?,?,?,?,'e2e-inert',0)''',
                         (ESTIMATE, workspace, json.dumps(request), json.dumps(estimate)))
            # The credential column is NOT NULL. An empty reference is not a credential.
            conn.execute('''INSERT INTO generation_jobs (id,workspace_id,estimate_id,credential_ref,correlation_id,
                            state,remote_task_id,progress,reserved_credits,approved_at,updated_at,next_action_at)
                            VALUES (?,?,?,'',?,'running','e2e-inert-task',35,?,?,?,?)''',
                         (JOB, workspace, ESTIMATE, CORRELATION, CREDITS, APPROVED_AT, saved_at, NOT_BEFORE))
            return

        updated = conn.execute('''UPDATE generation_jobs
                                  SET state=?,progress=100,finished_at=?,updated_at=?,actual_credits=?,reserved_credits=?
                                  WHERE id=? AND workspace_id=? AND estimate_id=? AND correlation_id=? AND state=?
                                  AND credential_ref='' AND next_action_at=? AND lease_token IS NULL AND lease_until=0''',
                               (stage, FINISHED_AT, saved_at, CREDITS, CREDITS if stage == 'collecting' else 0,
                                JOB, workspace, ESTIMATE, CORRELATION, previous, NOT_BEFORE))
        if updated.rowcount != 1:
            raise ValueError('Expected the preceding synthetic generation snapshot.')
        if stage == 'collecting':
            # A model already saved while Studio is still collecting another file.
            publish_artifact(conn, state, workspace, 'model', 'glb', 'model/gltf-binary', model_bytes(), saved_at)
        else:
            png = base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNgYAAAAAMAASsJTYQAAAAASUVORK5CYII=')
            publish_artifact(conn, state, workspace, 'thumbnail', 'png', 'image/png', png, saved_at)


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[2] not in STAGES:
        raise SystemExit('Usage: seed-generation-feedback.py STATE {running,collecting,retained}')
    seed(fixture_state(sys.argv[1]), sys.argv[2])
