"""Seed exact-slice readback fixtures; never run a slicer or contact a printer."""

import json
import os
import sys
from dataclasses import asdict
from datetime import datetime, timedelta, timezone
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZipInfo


def deny_egress(event, _args):
    if event.startswith('socket.') or event in {'subprocess.Popen', 'os.system'}:
        raise PermissionError('The queued-slice seeder has no network or subprocess access.')


# The caller uses Python isolated mode. Import only from this checkout and the venv.
sys.addaudithook(deny_egress)
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from services.api.adapters.printers import Job, UploadReceipt  # noqa: E402
from services.api.core import AssetStore, Db, digest, json_text, new_id  # noqa: E402
from services.api.domain.printer import PrinterService  # noqa: E402
from services.api.domain.printer_dispatch import START_TTL  # noqa: E402
from services.api.domain.printer_types import IntentInput, iso, prepare  # noqa: E402
from services.api.domain.studio import Studio  # noqa: E402

CORRELATION = 'e2e-seed-queued-slices'
INTERNAL_PATH = 'Metadata/plate_1.gcode'
PROJECT_PLATE = '1'
ENGINE = {'id': 'bambu', 'version': 'e2e-synthetic', 'variant': 'e2e-synthetic'}
PROFILE = {'id': 'e2e-queued-pla', 'label': 'Synthetic PLA', 'engine': ENGINE['id'], 'variant': ENGINE['variant'],
           'material': 'PLA', 'nozzleMm': 0.4, 'plateType': 'textured_plate', 'layerHeightMm': 0.2}
PROFILE['profileHash'] = digest(PROFILE)
FILAMENTS = [{'projectFilamentId': 'fixture-pla', 'material': 'PLA', 'index': 0, 'used': True, 'color': '#d8ddd9'}]
LAYER_ZS = (0.2, 0.4)
SEGMENT_COUNT = 2 * len(LAYER_ZS)
SUMMARY = {'plate': 1, 'layerCount': len(LAYER_ZS), 'segmentCount': SEGMENT_COUNT, 'envelopeMm': [256, 256, 256],
           'boundsMm': {'min': [40, 40, 0.2], 'max': [60, 60, 0.4]}, 'estimatedSeconds': 120, 'estimatedGrams': 2,
           'usedFilaments': [1], 'filaments': [{'filamentId': 1, 'material': 'PLA'}]}


def fixture_state(argument):
    path = Path(argument)
    temp_root = os.environ.get('STUDIO_E2E_TEMP_ROOT')
    if not temp_root or not path.is_absolute() or not path.name.startswith('se2e-') or path.is_symlink() or path.is_junction():
        raise SystemExit('Expected a disposable Studio E2E state directory.')
    state = path.resolve(strict=True)
    if state != Path.cwd().resolve() or state.parent != Path(temp_root).resolve(strict=True):
        raise SystemExit('Expected the fixture working directory under the E2E temporary root.')
    db_path, assets = state / 'studio.sqlite3', state / 'assets'
    if (not db_path.is_file() or db_path.is_symlink() or db_path.stat().st_nlink != 1
            or not assets.is_dir() or assets.is_symlink() or assets.is_junction()):
        raise SystemExit('Expected an initialized disposable Studio E2E state.')
    return state


def stage_slice(assets, directory, project_id, revision, name, feature, corner):
    job_id = new_id()
    fingerprint = digest({'fixture': CORRELATION, 'projectId': project_id, 'revision': revision, 'plate': PROJECT_PLATE})
    lineage = {'producer': 'slice', 'jobId': job_id, 'sliceFingerprint': fingerprint}

    # A ZIP placeholder with exactly one comment-only member and no printable model or commands.
    filename = f'queued-{name}.gcode.3mf'
    archive_path = directory / filename
    with ZipFile(archive_path, 'w') as archive:
        archive.writestr(ZipInfo(INTERNAL_PATH), f'; E2E {name}: inert placeholder, not for printing\n')
    archive = assets.stage(archive_path, filename, 'model/3mf', 'slice', lineage)

    # Different paths and legends, but the same bounds, segment count and layer heights.
    layers = []
    for index, z in enumerate(LAYER_ZS):
        layers.append({'index': index, 'z': z, 'height': 0.2, 'segments': [
            [40, 40, z, *corner, z, 1, 1, 1], [*corner, z, 60, 60, z, 1, 1, 1],
        ]})
    preview = {'schemaVersion': 1, 'dialect': 'bambu-p2s-gcode-v1', 'units': 'mm', 'coordinateSpace': 'machine',
               'plate': 1, 'legend': ['Travel', feature], 'layers': layers, 'segmentCount': SEGMENT_COUNT,
               'depositionMoveCount': SEGMENT_COUNT,
               'segmentColumns': ['x0', 'y0', 'z0', 'x1', 'y1', 'z1', 'feature', 'filamentId', 'objectId']}
    preview_path = directory / f'{name}-toolpaths.json'
    preview_path.write_bytes(json_text(preview).encode('utf-8'))
    toolpaths = assets.stage(preview_path, 'toolpaths.json', 'application/json', 'toolpath', lineage)

    review = {'artifactSha256': archive.sha256, 'internalPath': INTERNAL_PATH, 'projectPlate': PROJECT_PLATE,
              'plate': 1, 'filename': filename, 'profile': PROFILE, 'engine': ENGINE, 'filaments': FILAMENTS,
              'summary': SUMMARY, 'diagnostics': {}, 'scope': 'local-slice-review', 'sliceFingerprint': fingerprint,
              'provenance': {'schemaVersion': 1, 'synthetic': True, 'artifactSha256': archive.sha256,
                             'previewSha256': toolpaths.sha256}}
    return job_id, {'archive': archive, 'toolpaths': toolpaths, 'review': review}


def publish_slice(studio, conn, project, revision, staged, created_at):
    job_id, output = staged
    workspace = project['workspace_id']
    payload = {'projectId': project['id'], 'expectedRevision': revision, 'plate': PROJECT_PLATE,
               'engine': PROFILE['engine'], 'profileId': PROFILE['id'], 'variant': PROFILE['variant'],
               'profileHash': PROFILE['profileHash'], 'profileSnapshot': PROFILE, 'options': {}}
    conn.execute('''INSERT INTO jobs (id,workspace_id,kind,state,payload,attempts,correlation_id,created_at,updated_at)
                    VALUES (?,?,'slice','completed',?,1,?,?,?)''',
                 (job_id, workspace, json_text(payload), CORRELATION, created_at, created_at))
    row = studio.jobs.get(workspace, job_id, conn)
    result = studio.finalize(conn, row, output)
    studio.jobs._mark(conn, row, 'completed', result=result)
    return result


def seed_completion(conn, studio, workspace, printer_id, original):
    # Use the same configured simulator as the browser, without owning or opening any transport.
    service = PrinterService(studio.db, studio.assets, None, background=False)
    printer = service._row(conn, workspace, printer_id)
    if (printer['adapter'] != 'simulator' or not printer['serial'].startswith('sim-')
            or any(printer[key] is not None for key in ('host', 'pin', 'secret_ref'))
            or conn.execute('SELECT 1 FROM print_intents WHERE printer_id=?', (printer_id,)).fetchone()):
        raise ValueError('The fixture requires an unused local simulator.')
    sample = json.loads(printer['observation'] or '{}')
    completed_at = datetime.now(timezone.utc).timestamp()
    if (not printer['observation_owner'] or not service._is_sample_fresh(sample, completed_at)
            or not sample['identity_verified'] or not sample['inventory_complete'] or sample['execution'] != 'IDLE'
            or (sample['serial'], sample['model']) != (printer['serial'], service._configured_model(printer))):
        raise ValueError('The fixture requires a fresh, verified simulator observation.')

    request = IntentInput(printerId=printer_id, sliceArtifactId=original['id'], mapping=[
        {'projectFilamentId': FILAMENTS[0]['projectFilamentId'], 'material': 'PLA', 'amsUnitId': 'sim-ams',
         'trayId': 'tray-B', 'inventoryRevision': printer['inventory_revision']},
    ])
    artifact = conn.execute('SELECT * FROM slice_artifacts WHERE id=?', (original['id'],)).fetchone()
    archive = studio.assets.get(workspace, original['assetId'], conn)
    prepared = prepare(artifact, archive, request)
    intent_id, attempt_id, job_id = new_id(), new_id(), new_id()
    fingerprint = digest(prepared)
    approved_at = completed_at - 2
    marker = approved_at + 1
    conn.execute('''INSERT INTO print_intents(id,workspace_id,printer_id,slice_artifact_id,prepared,fingerprint,created_at)
                    VALUES (?,?,?,?,?,?,?)''',
                 (intent_id, workspace, printer_id, original['id'], json_text(prepared), fingerprint, iso(approved_at)))
    binding = {**service._binding(printer), 'intentFingerprint': fingerprint}
    upload = UploadReceipt(attempt_id, archive['sha256'], archive['size'])
    # Seed the durable journal after a lost reply, not a dispatchable request or a preflight token.
    conn.execute('''INSERT INTO print_attempts(id,workspace_id,printer_id,intent_id,state,idempotency_key,
                    request_hash,start_binding,dispatch_deadline,expected_job_id,upload_receipt,start_marker_at,
                    command_outcome,issue,correlation_id,created_at,updated_at)
                    VALUES (?,?,?,?,'START_UNKNOWN',?,?,?,?,?,?,?,'UNKNOWN','START_REPLY_MISSING',?,?,?)''',
                 (attempt_id, workspace, printer_id, intent_id, 'e2e-historical-completion', digest(attempt_id),
                  json_text(binding), approved_at + START_TTL, job_id, json_text(asdict(upload)), marker,
                  CORRELATION, iso(approved_at), iso(marker)))
    execution = 'COMPLETED_REPORTED'
    job = Job(job_id, execution, attempt_id, original['artifactSha256'], original['plate'], original['internalPath'])
    # Match one historical sample. Leave the coordinator's real cached inventory and idle status alone.
    service._apply_observed_jobs(conn, printer, {**sample, 'sampled_at': completed_at, 'execution': execution,
                                                'job': asdict(job)})
    if service._attempt(conn, workspace, attempt_id)['observed_execution'] != execution:
        raise ValueError('The synthetic completion did not match its journal.')
    return {'jobId': job_id, 'attemptId': attempt_id, 'intentId': intent_id, 'intentFingerprint': fingerprint}


def seed(state, project_id, printer_id=None):
    db = Db(state)
    assets = AssetStore(db)
    studio = Studio(db, assets, {})
    with TemporaryDirectory(prefix='queued-slices-', dir=state) as work, db.tx() as conn:
        project = conn.execute('SELECT * FROM projects WHERE id=?', (project_id,)).fetchone()
        if project is None or project['current_revision'] != 1:
            raise ValueError('Seed an existing project whose current revision is 1.')
        scene = json.loads(studio.revision(conn, project, 1)['scene'])
        if not any(plate['id'] == PROJECT_PLATE for plate in scene['plates']):
            raise ValueError('The fixture project must have plate 1.')

        # Leave the original below the 100-row History cutoff and the decoy at the top.
        now = datetime.now(timezone.utc)

        def timestamp(before_ms):
            return (now - timedelta(milliseconds=before_ms)).isoformat(timespec='milliseconds').replace('+00:00', 'Z')

        original = publish_slice(studio, conn, project, 1,
                                 stage_slice(assets, Path(work), project_id, 1, 'original', 'Outer wall', (60, 40)),
                                 timestamp(2))
        revision = studio.append(conn, project, scene, {'operation': 'restore', 'source': 'user', 'restoredRevision': 1},
                                 CORRELATION)
        filler_time = timestamp(1)
        conn.executemany('''INSERT INTO jobs (id,workspace_id,kind,state,payload,result,attempts,correlation_id,created_at,updated_at)
                            VALUES (?,?,'printability','completed','{}','{}',1,?,?,?)''',
                         ((new_id(), project['workspace_id'], CORRELATION, filler_time, filler_time) for _ in range(100)))
        decoy = publish_slice(studio, conn, project, revision,
                              stage_slice(assets, Path(work), project_id, revision, 'decoy', 'Inner wall', (40, 60)),
                              timestamp(0))
        result = {'original': original, 'decoy': decoy}
        if printer_id is not None:
            result['completion'] = seed_completion(conn, studio, project['workspace_id'], printer_id, original)
    return result


if __name__ == '__main__':
    if len(sys.argv) not in (3, 4):
        raise SystemExit('Usage: seed-queued-slices.py STATE PROJECT_ID [SIMULATOR_ID]')
    print(json_text(seed(fixture_state(sys.argv[1]), *sys.argv[2:])))
