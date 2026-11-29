"""Native planar measurements: saved occurrence receipts, not mesh face IDs."""

import re
from math import pi

import pytest
from test_geometry_edits import select
from test_solid_measurement import _assets, _run, saved as saved
from test_studio import request

from services.api.core import json_text, new_id, utcnow
from services.api.domain import studio as studio_domain

INVENTORY = 'brepPlanarFaces'
AREA = 'brepFaceArea'
METHOD = 'occt-brep-planar-v1'
REQUIRED = 'PLANAR_FACE_INVENTORY_REQUIRED'


def _command(project, obj, name, parameters, *, operation='measure'):
    return {'operation': operation, 'source': 'user', 'projectId': project['id'], 'commandId': name,
            'expectedRevision': project['currentRevision'], 'selections': [select(obj)], 'parameters': parameters}


def _inventory(project, obj, name='list-planar-faces'):
    return _command(project, obj, name, {'mode': INVENTORY, 'solidRevision': obj['solidRevision']})


def _area(project, obj, preview_id, handle, name='measure-native-face'):
    return _command(project, obj, name, {'mode': AREA, 'solidRevision': obj['solidRevision'],
                                         'inventoryPreviewId': preview_id, 'faceHandle': handle})


def _preview(client, command, *, expected=202):
    return request(client, 'POST', f"/projects/{command['projectId']}/operations/preview", expected=expected, json=command)


def _finish(app, client, command):
    queued = _preview(client, command)
    assert queued['state'] == 'queued'
    return _run(app, client, queued)


def _apply(client, path, project, job, *, expected=200):
    return request(client, 'POST', path + '/operations/apply', expected=expected,
                   json={'previewId': job['id'], 'expectedRevision': project['currentRevision']})


def _row(job, mode):
    report = job['result']['measurements']
    assert report.keys() == {'mode', 'method', 'objects'}
    assert (report['mode'], report['method']) == (mode, METHOD)
    row, = report['objects']
    return row


def _assets_snapshot(app):
    root = app.state.assets.root
    return _assets(app), {entry.relative_to(root) for entry in root.rglob('*') if entry.is_file()}


def _not_published(app, job, code):
    assert job['result'] is None and job['error']['code'] == code
    with app.state.db.read() as conn:
        receipt = conn.execute('SELECT scene,result,applied_revision FROM edit_previews WHERE id=?', (job['id'],)).fetchone()
        assert tuple(receipt) == (None, None, None)


def _required(client, command):
    error = _preview(client, command, expected=409)
    assert error['code'] == REQUIRED
    public = {key: value for key, value in error.items() if key != 'correlationId'}
    for key in ('inventoryPreviewId', 'faceHandle'):
        assert command['parameters'][key] not in json_text(public)
    return public


@pytest.fixture
def inventory(saved):
    app, client, _, project = saved
    obj, = project['scene']['objects']
    return _finish(app, client, _inventory(project, obj))


def test_saved_inventory_and_selected_cap_area_are_analytic_and_read_only(saved):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    # Uniform 2x scale, turn the cylinder axis onto +X, and reflect Y.
    matrix = [0, 0, 2, 100, 0, -2, 0, 90, -2, 0, 0, 130, 0, 0, 0, 1]
    placement = _command(project, obj, 'place-cylinder', {'matrix': matrix}, operation='setTransform')
    project = _apply(client, path, project, _finish(app, client, placement))
    obj, = project['scene']['objects']
    plate, = project['scene']['plates']
    history = request(client, 'GET', path + '/history')
    assets = _assets_snapshot(app)

    listed = _finish(app, client, _inventory(project, obj))
    row = _row(listed, INVENTORY)
    binding = {'projectId': project['id'], 'revision': project['currentRevision'], 'objectId': obj['objectId'],
               'plate': plate['id'], 'geometryRevision': obj['geometryRevision'], 'solidRevision': obj['solidRevision'],
               'matrix': obj['matrix'], 'surface': 'brep', 'family': 'capped-cylinder'}
    assert {key: value for key, value in row.items() if key != 'faces'} == binding
    # Pick by placed geometry, not by the OCCT traversal order or the equal areas.
    bottom, top = sorted(row['faces'], key=lambda face: face['centroidMm'][0])
    assert bottom['handle'] != top['handle'] and bottom['ordinal'] != top['ordinal']
    for face, x, nx in [(bottom, 116, -1), (top, 186, 1)]:
        assert face.keys() == {'handle', 'ordinal', 'centroidMm', 'normal', 'innerLoops'}
        assert type(face['ordinal']) is int and face['ordinal'] >= 0
        assert re.fullmatch(rf"bf1:{face['ordinal']}:[0-9a-f]{{64}}", face['handle'])
        assert type(face['innerLoops']) is int and face['innerLoops'] == 0
        assert face['centroidMm'] == pytest.approx([x, 96, 122], abs=2e-7, rel=0)
        assert face['normal'] == pytest.approx([nx, 0, 0], abs=2e-7, rel=0)

    measured = _finish(app, client, _area(project, obj, listed['id'], top['handle']))
    area = _row(measured, AREA)
    assert area == {**binding, 'face': top, 'inventoryPreviewId': listed['id'],
                    'areaMm2': pytest.approx(pi * 40**2, abs=1e-6, rel=0)}
    full = {job['id']: job for job in request(client, 'GET', '/jobs')}
    for job, mode in ((listed, INVENTORY), (measured, AREA)):
        assert job['kind'] == 'edit' and job['attempts'] == 1
        assert request(client, 'GET', '/jobs/' + job['id']) == full[job['id']] == job
        result = job['result']
        assert result['measurementMode'] == mode
        assert result['changes'] == result['artifactIds'] == result['invalidated'] == result['diagnostics'] == []
        assert 'scene' not in result
        assert result['baseRevision'] == project['currentRevision'] and result['appliedRevision'] is None
        assert result['stale'] is False
        assert _apply(client, path, project, job, expected=422)['code'] == 'MEASUREMENT_ONLY'
    assert request(client, 'GET', path) == project
    assert request(client, 'GET', path + '/history') == history and _assets_snapshot(app) == assets


@pytest.mark.parametrize('mode', [INVENTORY, AREA])
def test_invalid_shape_and_stale_selection_or_revision_do_not_queue(saved, mode):
    _, client, _, project = saved
    obj, = project['scene']['objects']
    command = (_inventory(project, obj) if mode == INVENTORY
               else _area(project, obj, new_id(), 'bf1:0:' + '0' * 64))
    params = command['parameters']
    jobs = request(client, 'GET', '/jobs')
    invalid = {
        'agent': {'source': 'ai'},
        'no-selection': {'selections': []},
        'two-selections': {'selections': [select(obj), select(obj)]},
        'mesh-face-selection': {'selections': [select(obj, 'face_set', ['f:0'])]},
        'object-with-elements': {'selections': [select(obj, ids=['f:0'])]},
        'extra-parameter': {'parameters': {**params, 'bedSize': [256, 256, 256]}},
    }
    if mode == AREA:
        invalid['mesh-handle'] = {'parameters': {**params, 'faceHandle': 'f:0'}}
        invalid['missing-id-field'] = {'parameters': {k: v for k, v in params.items() if k != 'inventoryPreviewId'}}
    for name, override in invalid.items():
        _preview(client, {**command, **override, 'commandId': name}, expected=422)
    stale = {
        'STALE_PROJECT_REVISION': {'expectedRevision': project['currentRevision'] + 1},
        'STALE_SELECTION': {'selections': [{**select(obj), 'geometryRevision': '0' * 64}]},
        'STALE_SOLID_REVISION': {'parameters': {**params, 'solidRevision': '0' * 64}},
    }
    for code, override in stale.items():
        assert _preview(client, {**command, **override, 'commandId': code}, expected=409)['code'] == code
    assert request(client, 'GET', '/jobs') == jobs


def test_receipt_does_not_transfer_to_another_revision_or_duplicate_occurrence(saved, inventory):
    app, client, path, before = saved
    obj, = before['scene']['objects']
    old_handle = _row(inventory, INVENTORY)['faces'][0]['handle']
    # No displacement: if the receipt only binds geometry, solid or matrix, the copy looks identical.
    duplicate = _command(before, obj, 'coincident-copy', {'offset': [0, 0, 0]}, operation='duplicate')
    project = _apply(client, path, before, _finish(app, client, duplicate))
    original, copy = project['scene']['objects']
    assert original == obj and original['objectId'] != copy['objectId']
    for key in ('geometryRevision', 'solidRevision', 'matrix'):
        assert original[key] == copy[key]
    assert any({original['objectId'], copy['objectId']} <= set(p['objectIds']) for p in project['scene']['plates'])
    assets = _assets_snapshot(app)
    original_list = _finish(app, client, _inventory(project, original, 'list-original'))
    copy_list = _finish(app, client, _inventory(project, copy, 'list-copy'))
    face = _row(original_list, INVENTORY)['faces'][0]
    copied_face = next(f for f in _row(copy_list, INVENTORY)['faces'] if f['ordinal'] == face['ordinal'])
    assert copied_face['handle'] != face['handle']
    jobs = request(client, 'GET', '/jobs')
    missing = _required(client, _area(project, original, new_id(), face['handle'], 'missing-receipt'))
    for selected, receipt, handle, name in [
        (original, inventory, old_handle, 'old-revision-receipt'),
        (copy, original_list, face['handle'], 'other-occurrence-receipt'),
        (copy, copy_list, face['handle'], 'other-occurrence-handle'),
    ]:
        assert _required(client, _area(project, selected, receipt['id'], handle, name)) == missing
    stale = request(client, 'GET', '/jobs/' + inventory['id'])['result']
    assert stale['stale'] is True and stale['measurements'] == inventory['result']['measurements']
    assert request(client, 'GET', '/jobs') == jobs

    measured = _finish(app, client, _area(project, copy, copy_list['id'], copied_face['handle'], 'measure-copy'))
    row = _row(measured, AREA)
    assert row['objectId'] == copy['objectId'] and row['face'] == copied_face
    assert request(client, 'GET', path) == project and _assets_snapshot(app) == assets


def test_receipt_must_be_completed_and_in_the_same_project_and_workspace(saved, inventory):
    app, client, _, project = saved
    obj, = project['scene']['objects']
    handle = _row(inventory, INVENTORY)['faces'][0]['handle']
    job_id = inventory['id']
    missing = _required(client, _area(project, obj, new_id(), handle, 'no-such-receipt'))
    other = request(client, 'POST', '/projects', expected=201, json={'title': 'Same solid, another project'})
    with app.state.db.tx() as conn:
        # Match the same saved occurrence and revision; only the project changes.
        conn.execute('UPDATE revisions SET scene=(SELECT scene FROM revisions WHERE project_id=? AND number=?) '
                     'WHERE project_id=? AND number=?',
                     (project['id'], project['currentRevision'], other['id'], other['currentRevision']))
        conn.execute("UPDATE jobs SET state='running' WHERE id=?", (job_id,))
    assert _required(client, _area(project, obj, job_id, handle, 'unfinished-receipt')) == missing
    with app.state.db.tx() as conn:
        conn.execute("UPDATE jobs SET state='completed' WHERE id=?", (job_id,))
    assert _required(client, _area(other, obj, job_id, handle, 'foreign-project-receipt')) == missing

    foreign = new_id()
    with app.state.db.tx() as conn:
        # Isolate workspace scope without changing the report or its project/occurrence binding.
        conn.execute('INSERT INTO workspaces VALUES (?,?,?)', (foreign, 'Fixture foreign workspace', utcnow()))
        conn.execute('UPDATE jobs SET workspace_id=? WHERE id=?', (foreign, job_id))
        conn.execute('UPDATE edit_previews SET workspace_id=? WHERE id=?', (foreign, job_id))
    assert _required(client, _area(project, obj, job_id, handle, 'foreign-workspace-receipt')) == missing
    assert {job['kind'] for job in request(client, 'GET', '/jobs')} == {'import'}


@pytest.mark.parametrize('fault', ['boolean-area', 'extra-row', 'foreign-project', 'different-cap', 'altered-descriptor',
                                   'wrong-receipt', 'artifact', 'changed-scene', 'invalidated', 'duplicate-inventory-face',
                                   'missing-inventory-cap', 'forged-inventory-inner-loops', 'forged-inventory-ordinal'])
def test_forged_child_results_are_not_published(saved, inventory, monkeypatch, fault):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    selected, other = _row(inventory, INVENTORY)['faces']
    inventory_faults = {'duplicate-inventory-face', 'missing-inventory-cap', 'forged-inventory-inner-loops',
                        'forged-inventory-ordinal'}
    command = (_inventory(project, obj, 'forged-inventory') if fault in inventory_faults
               else _area(project, obj, inventory['id'], selected['handle'], 'forged-area'))
    assets = _assets_snapshot(app)
    history = request(client, 'GET', path + '/history')
    compute = studio_domain.compute

    def forged(data, work, checkpoint, **limits):
        # Keep every unmodified field genuine, including the immutable scene and its scope.
        result, out = compute(data, work, checkpoint, **limits)
        rows = result['measurements']['objects']
        row, = rows
        if fault == 'boolean-area':
            row['areaMm2'] = True
        elif fault == 'extra-row':
            rows.append(dict(row))
        elif fault == 'foreign-project':
            row['projectId'] = new_id()
        elif fault == 'different-cap':
            row['face'] = other  # A real descriptor from the same receipt with exactly the same area.
        elif fault == 'altered-descriptor':
            row['face']['centroidMm'][0] += 1  # The correct handle is not enough.
        elif fault == 'wrong-receipt':
            row['inventoryPreviewId'] = new_id()
        elif fault == 'artifact':
            (out / 'staged.json').write_text('{"unexpectedPlanarArtifact":true}', encoding='utf-8')
            result['_files'] = {'unexpected-planar-asset': 'staged.json'}
        elif fault == 'changed-scene':
            result['objects'][0]['name'] = 'Injected object change'
        elif fault == 'invalidated':
            result['invalidated'] = [obj['objectId'] + ':selection']
        else:
            faces = row['faces']
            first, last = faces
            if fault == 'duplicate-inventory-face':
                faces.append(dict(first))
            elif fault == 'missing-inventory-cap':
                faces.pop()
            elif fault == 'forged-inventory-inner-loops':
                last['innerLoops'] += 1
            else:
                # Keep the ordinals sorted and the handle prefix consistent with the false ordinal.
                suffix = last['handle'].rsplit(':', 1)[1]
                last['ordinal'] += 1
                last['handle'] = f"bf1:{last['ordinal']}:{suffix}"
        return result, out

    monkeypatch.setattr(studio_domain, 'compute', forged)
    failed = _run(app, client, _preview(client, command), expected='failed')
    _not_published(app, failed, 'INVALID_OUTPUT')
    assert _assets_snapshot(app) == assets
    assert request(client, 'GET', path) == project and request(client, 'GET', path + '/history') == history


@pytest.mark.parametrize('corruption', ['bad-json', 'wrong-occurrence'])
def test_area_revalidates_the_inventory_at_execution(saved, inventory, monkeypatch, corruption):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    handle = _row(inventory, INVENTORY)['faces'][0]['handle']
    queued = _preview(client, _area(project, obj, inventory['id'], handle))
    assets = _assets_snapshot(app)
    foreign_object = new_id()
    with app.state.db.tx() as conn:
        for table in ('jobs', 'edit_previews'):
            if corruption == 'bad-json':
                conn.execute(f'UPDATE {table} SET result=? WHERE id=?', ('{', inventory['id']))
            else:
                conn.execute(f"UPDATE {table} SET result=json_set(result,'$.measurements.objects[0].objectId',?) WHERE id=?",
                             (foreign_object, inventory['id']))

    def unexpected_compute(*args, **kwargs):
        pytest.fail('Do not dispatch native area work after the inventory receipt becomes invalid')

    monkeypatch.setattr(studio_domain, 'compute', unexpected_compute)
    _not_published(app, _run(app, client, queued, expected='failed'), REQUIRED)
    assert request(client, 'GET', path) == project and _assets_snapshot(app) == assets


def test_corrupt_area_job_result_withholds_measurements_and_cannot_apply(saved, inventory):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    selected, other = _row(inventory, INVENTORY)['faces']
    assets = _assets_snapshot(app)
    history = request(client, 'GET', path + '/history')
    area = _finish(app, client, _area(project, obj, inventory['id'], selected['handle']))
    assert _row(area, AREA)['face'] == selected and other['handle'] != selected['handle']
    compact = request(client, 'GET', '/jobs?view=history')
    link = next(job['result'] for job in compact if job['id'] == area['id'])
    assert link['measurement'] is True

    with app.state.db.tx() as conn:
        # Change only the face in the job's report, leaving the matching edit preview intact.
        conn.execute("UPDATE jobs SET result=json_set(result,'$.measurements.objects[0].face',json(?)) WHERE id=?",
                     (json_text(other), area['id']))

    assert _apply(client, path, project, area, expected=422)['code'] == 'MEASUREMENT_ONLY'
    assert request(client, 'GET', path) == project
    assert request(client, 'GET', path + '/history') == history and _assets_snapshot(app) == assets
    assert request(client, 'GET', '/jobs?view=history') == compact
    full = {job['id']: job for job in request(client, 'GET', '/jobs')}
    detail = request(client, 'GET', '/jobs/' + area['id'])
    assert detail == full[area['id']] and detail['state'] == 'completed'
    result = detail['result']
    assert result.get('measurements') is None
    assert result['measurementMode'] == AREA and 'scene' not in result


def test_area_requires_matching_inventory_job_base_revision(saved, inventory):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    cap = _row(inventory, INVENTORY)['faces'][0]
    assets = _assets_snapshot(app)
    history = request(client, 'GET', path + '/history')
    control = _area(project, obj, inventory['id'], cap['handle'])
    assert _row(_finish(app, client, control), AREA)['face'] == cap

    with app.state.db.tx() as conn:
        # The current project and edit preview still agree; only the job's base revision diverges.
        conn.execute("UPDATE jobs SET result=json_set(result,'$.baseRevision',?) WHERE id=?",
                     (project['currentRevision'] + 1, inventory['id']))

    jobs = request(client, 'GET', '/jobs')
    _required(client, {**control, 'commandId': 'area-with-mismatched-inventory-revision'})
    assert request(client, 'GET', '/jobs') == jobs
    assert request(client, 'GET', path) == project
    assert request(client, 'GET', path + '/history') == history and _assets_snapshot(app) == assets


@pytest.mark.parametrize('mode', [INVENTORY, AREA])
def test_planar_replay_uses_current_stale_job_projection(saved, mode):
    app, client, path, project = saved
    obj, = project['scene']['objects']
    command = _inventory(project, obj)
    if mode == AREA:
        listed = _finish(app, client, command)
        handle = _row(listed, INVENTORY)['faces'][0]['handle']
        command = _area(project, obj, listed['id'], handle)
    original = _finish(app, client, command)
    assert original['result']['stale'] is False and original['result']['measurementMode'] == mode

    move = _command(project, obj, 'move-after-measurement', {'offset': [30, 0, 0]}, operation='move')
    moved = _apply(client, path, project, _finish(app, client, move))
    shifted, = moved['scene']['objects']
    assert moved['currentRevision'] == project['currentRevision'] + 1 and shifted['matrix'] != obj['matrix']
    assert all(shifted[k] == obj[k] for k in ('objectId', 'geometryRevision', 'solidRevision'))
    assets = _assets_snapshot(app)
    history = request(client, 'GET', path + '/history')
    jobs = request(client, 'GET', '/jobs')
    detail = request(client, 'GET', '/jobs/' + original['id'])
    assert detail['state'] == 'completed' and detail['result']['baseRevision'] == project['currentRevision']
    assert detail['result']['stale'] is True and detail['result']['measurementMode'] == mode
    assert detail['result']['measurements'] == original['result']['measurements']

    replay = _preview(client, command)
    assert replay['id'] == original['id']
    assert request(client, 'GET', '/jobs') == jobs
    assert request(client, 'GET', path) == moved
    assert request(client, 'GET', path + '/history') == history and _assets_snapshot(app) == assets
    stale, measurement_mode = (replay['result'].get(k) for k in ('stale', 'measurementMode'))
    assert stale is True and measurement_mode == mode, (stale, measurement_mode)
    assert replay == detail and 'scene' not in replay['result']


def test_job_mode_and_compact_history_survive_missing_measurement_reports(saved, inventory):
    app, client, _, project = saved
    obj, = project['scene']['objects']
    handle = _row(inventory, INVENTORY)['faces'][0]['handle']
    area = _finish(app, client, _area(project, obj, inventory['id'], handle))
    bounds = _finish(app, client, _command(project, obj, 'legacy-bounds', {'mode': 'brepBounds',
                                                                         'solidRevision': obj['solidRevision']}))
    native = {inventory['id']: INVENTORY, area['id']: AREA}
    for removed in (False, True):
        full = {job['id']: job for job in request(client, 'GET', '/jobs')}
        compact = {job['id']: job for job in request(client, 'GET', '/jobs?view=history')}
        for job_id, mode in native.items():
            detail = request(client, 'GET', '/jobs/' + job_id)
            assert detail == full[job_id] and detail['state'] == 'completed'
            result, link = detail['result'], compact[job_id]['result']
            assert result['measurementMode'] == mode
            assert (result.get('measurements') is None) == removed
            assert link['measurement'] is True
            assert (link['previewId'], link['projectId'], link['baseRevision']) == (job_id, project['id'], project['currentRevision'])
            assert not (link.keys() & {'scene', 'measurements', 'objects', 'faces', 'face'})
            assert handle not in json_text(link)
        assert 'measurementMode' not in full[bounds['id']]['result']
        assert full[bounds['id']]['result']['scene'] == bounds['result']['scene']
        assert compact[bounds['id']]['result']['measurement'] is True
        if not removed:
            with app.state.db.tx() as conn:
                for job_id in native:
                    conn.execute("UPDATE jobs SET result=json_remove(result,'$.measurements','$.scene.measurements','$.measurementMode') "
                                 'WHERE id=?', (job_id,))
                    conn.execute("UPDATE edit_previews SET result=json_remove(result,'$.measurements','$.measurementMode'), "
                                 "scene=json_remove(scene,'$.measurements') WHERE id=?", (job_id,))
                # A mode string in an untrusted result cannot turn a saved bounds command into a native face job.
                conn.execute("UPDATE jobs SET result=json_set(result,'$.measurements.mode',?,'$.measurementMode',?) "
                             'WHERE id=?', (AREA, AREA, bounds['id']))
                conn.execute("UPDATE edit_previews SET result=json_set(result,'$.measurements.mode',?) WHERE id=?", (AREA, bounds['id']))
