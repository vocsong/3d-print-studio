"""Sampled model-section separation, not a check of deposited layers or support."""

import os
from hashlib import sha256
from pathlib import Path
from types import SimpleNamespace

import manifold3d
import pytest

from services.api.adapters.slicers import bambu
from services.api.core import ApiError
from services.workers.geometry import _printability as review
from services.workers.geometry._core import parse_stl
from test_printability_jobs import _execute, _import, _inventory, _post, studio as studio
from test_printability_mesh import _asset, _must_not_run, _placement, _read_one, _sampled
from test_printability_residual import _prism, _triangles, parent_review as parent_review
from test_studio import preview, request

_HINTS = {'outerWallWidthMm': 0.42, 'firstLayerHeightMm': 0.2, 'supportsEnabled': False}
_BOUNDS = [[120, 122, 0], [143, 134, 8]]
_FIXTURE_HASHES = {
    'raised': 'dcdc81f859e8347015edee46e3fad5d81205b72b72399c550c87835c6b9e707b',
    'grounded': '73f5111a283adc33682dae3ae117e7f22aaa0d51f3f99fc8211ca3c7107b042c',
}


def _arch_bytes(kind):
    path = Path(__file__).parents[1] / 'fixtures' / f'section-separation-{kind}.stl'
    raw = path.read_bytes().replace(b'\r\n', b'\n')
    assert sha256(raw).hexdigest() == _FIXTURE_HASHES[kind]
    return raw


def _arch(tmp_path, kind='raised', *, placement=None):
    source = parse_stl(_arch_bytes(kind), 'mm')
    assert len(source.faces) == 36
    obj, assets = _asset(tmp_path, kind, source.vertices[source.faces], placement)
    world = source.vertices if placement is None else source.transformed_vertices(placement)
    obj['bounds'] = [world.min(axis=0).tolist(), world.max(axis=0).tolist()]
    return obj, assets


def _state(obj, state='unconfirmed', **fields):
    return {'state': state, 'geometryRevision': obj['geometryRevision'], **fields}


def _observed(obj, *, low=(138, 122), high=(143, 134), z=(3, 4), area=60):
    return _state(obj, 'observed', lowerSample=3, upperSample=4, lowerZMm=z[0], upperZMm=z[1],
                  lowerRegions=1, upperRegions=2, areaMm2=pytest.approx(area, rel=0, abs=1e-7),
                  boundsMm={'min': pytest.approx(low, rel=0, abs=1e-7), 'max': pytest.approx(high, rel=0, abs=1e-7)})


@pytest.mark.parametrize(('kind', 'islands'), [('raised', 10), ('grounded', 13)])
def test_equal_bounds_arches_reuse_the_same_seven_sections(tmp_path, monkeypatch, kind, islands):
    obj, paths = _arch(tmp_path, kind)
    slice_at = manifold3d.Manifold.slice
    planes = []

    def record_slice(solid, z):
        planes.append(z)
        return slice_at(solid, z)

    monkeypatch.setattr(manifold3d.Manifold, 'slice', record_slice)
    item = _read_one(obj, paths, _HINTS)
    assert planes == [1, 2, 3, 4, 5, 6, 7]  # No second native section sweep.
    assert obj['bounds'] == _BOUNDS and item['componentCount'] == 1
    assert item['sectionReview'] == _sampled(0, islands)
    assert item['sectionResidual'] == _state(obj)
    assert item['sectionSeparation'] == (_observed(obj) if kind == 'raised' else _state(obj))


def test_separation_uses_placed_bounds_under_mirrored_scale(tmp_path):
    obj, paths = _arch(tmp_path, placement=_placement((-2, 0.5, 2), (500, -90, 8)))
    item = _read_one(obj, paths, _HINTS)
    assert item['sectionReview'] == _sampled(0, 10)
    assert item['sectionSeparation'] == _observed(obj, low=(214, -29), high=(224, -23), z=(14, 16))


def test_hollow_section_decomposes_to_one_filled_region(tmp_path):
    # A clockwise inner loop is a hole, not a filled island.
    ring = _prism([(0, 0), (8, 0), (8, 6), (0, 6)], [(2, 2), (2, 4), (6, 4), (6, 2)])
    obj, paths = _asset(tmp_path, 'hollow', _triangles(ring))
    item = _read_one(obj, paths, _HINTS)
    assert item['sectionReview'] == _sampled(0)
    assert item['sectionSeparation'] == _state(obj)


def test_plate_with_multiple_placements_does_not_claim_separation(tmp_path):
    obj, paths = _arch(tmp_path)
    other = {**obj, 'objectId': 'other-instance', 'matrix': _placement(origin=(35, 0, 0)).ravel().tolist()}
    report = review.inspect_plate([obj, other], paths, _HINTS)
    for item in report['objects']:
        assert item['sectionReview'] == _sampled(0, 10)
        assert item['sectionSeparation'] == _state(obj, 'unavailable', reason='multi-object-plate')


@pytest.mark.parametrize(('hints', 'reason'), [(None, 'no-profile'), ({**_HINTS, 'outerWallWidthMm': None}, 'unsupported-width')])
def test_section_separation_inherits_the_existing_sweep_gate(tmp_path, monkeypatch, hints, reason):
    obj, paths = _arch(tmp_path)
    monkeypatch.setattr(manifold3d.Manifold, 'slice', _must_not_run)
    item = _read_one(obj, paths, hints)
    assert item['sectionReview'] == {'state': 'unavailable', 'reason': reason}
    assert item['sectionSeparation'] == _state(obj, 'unavailable', reason=reason)


def _rectangle(x, y, width=1, depth=2):
    return SimpleNamespace(bounds=lambda: (x, y, x + width, y + depth), area=lambda: width * depth)


def _samples(low, high):
    return [(i, float(i), piece) for i in range(1, 8) for piece in (low if i < 4 else high)]


@pytest.mark.parametrize('offset', [0, 900_000])
@pytest.mark.parametrize(('gap', 'state'), [(0, 'unconfirmed'), (.00199, 'unconfirmed'), (.002, 'unconfirmed'), (.00201, 'observed')])
def test_box_padding_requires_a_strict_guarded_gap(offset, gap, state):
    first, second = _rectangle(0, 0), _rectangle(1 + gap, 0)
    rows = _samples([first], [first, second])
    result = review._separated_region(rows, (offset, 0, 0), float('inf'))
    assert result['state'] == state
    if state == 'observed':
        assert (result['lowerSample'], result['upperSample']) == (3, 4)
        assert result['boundsMm']['min'] == [offset + 1 + gap, 0]


@pytest.mark.parametrize('blocker', ['other-lower', 'other-upper', 'only-one-upper'])
def test_every_other_region_must_be_disjoint_not_just_the_first_one(blocker):
    left, later = _rectangle(0, 0), _rectangle(6, 0)
    low, high = [left], [left, later]
    if blocker == 'other-lower':
        low.append(_rectangle(6.5, 0))
    elif blocker == 'other-upper':
        # Meets both. Neither isolated upper contour is clear of every upper box.
        high.append(_rectangle(.5, 0, width=6))
    else:
        high = [later]
    assert review._separated_region(_samples(low, high), (0, 0, 0), float('inf')) == {'state': 'unconfirmed'}


@pytest.mark.parametrize(('failure', 'reason'), [('time', 'deadline'), ('kernel', 'section-unavailable'),
                                                ('surface', 'surface-unverified')])
def test_optional_limit_keeps_earlier_findings(tmp_path, monkeypatch, failure, reason):
    obj, paths = _arch(tmp_path)
    expected = _read_one(obj, paths, _HINTS)
    if failure == 'time':
        # Expires after validating contour readback, before a positive can be returned.
        original, clock = review._separate_boxes, review.monotonic
        tick = 0.0

        def advance(*args):
            nonlocal tick
            tick = 1.0
            return original(*args)

        monkeypatch.setattr(review, 'monotonic', lambda: clock() + tick)
        monkeypatch.setattr(review, '_separate_boxes', advance)
    elif failure == 'kernel':
        def fail(_):
            raise RuntimeError('fixture-only native result failure')

        monkeypatch.setattr(manifold3d.CrossSection, 'bounds', fail)
    else:
        original = review._annotate_noncoplanar_contact

        def truncate(reports, *args):
            original(reports, *args)
            reports[0]['noncoplanarContact'].update(state='incomplete', reason='deadline')

        monkeypatch.setattr(review, '_annotate_noncoplanar_contact', truncate)
        expected['noncoplanarContact'].update(state='incomplete', reason='deadline')
    result = _read_one(obj, paths, _HINTS)
    assert result.pop('sectionSeparation') == _state(obj, 'unavailable', reason=reason)
    assert result == {k: v for k, v in expected.items() if k != 'sectionSeparation'}


@pytest.mark.parametrize('mutation', ['missing', 'digest', 'wrong-sample-type', 'nonadjacent', 'wrong-z', 'outside',
                                      'too-much-area', 'impossible-section-counts', 'no-space-outside', 'extra-field',
                                      'conflicting-component-bounds', 'impossible-contact-work'])
def test_parent_refuses_impossible_section_separation(tmp_path, parent_review, mutation):
    obj, paths = _arch(tmp_path)
    fields = {
        'digest': {'geometryRevision': '0' * 64}, 'wrong-sample-type': {'lowerSample': 3.0},
        'nonadjacent': {'lowerSample': 2}, 'wrong-z': {'upperZMm': 4.1},
        'outside': {'boundsMm': {'min': [137, 122], 'max': [144, 134]}},
        'too-much-area': {'areaMm2': 60.01}, 'impossible-section-counts': {'lowerRegions': 3, 'upperRegions': 3},
        'no-space-outside': {'boundsMm': {'min': [120, 122], 'max': [143, 134]}}, 'extra-field': {'clearance': True},
    }

    def forge(items):
        item, = items
        assert item['sectionSeparation'] == _observed(obj)
        if mutation == 'missing':
            del item['sectionSeparation']
        elif mutation == 'conflicting-component-bounds':
            item['components'][0]['boundsMm']['max'][0] = 137  # The witness starts at X138.
        elif mutation == 'impossible-contact-work':
            item['coplanarContact']['testedPairs'] = 1  # Only one component, so no eligible pair.
        else:
            item['sectionSeparation'].update(fields[mutation])

    with pytest.raises(ApiError) as fault:
        parent_review([obj], paths, forge, _HINTS)
    assert (fault.value.code, fault.value.status) == ('INVALID_OUTPUT', 422)


def test_parent_withholds_observed_section_without_saved_placement_bounds(tmp_path, parent_review):
    obj, paths = _arch(tmp_path)
    del obj['bounds']
    item, = parent_review([obj], paths, lambda *_: None, _HINTS)
    assert item['sectionReview'] == _sampled(0, 10)
    assert item['sectionSeparation'] == _state(obj, 'unavailable', reason='bounds-unavailable')


@pytest.mark.skipif(os.environ.get('VOCS_RUN_NATIVE_SLICER') != '1', reason='opt in to read the verified installed presets')
def test_separation_through_pinned_profile_and_old_saved_revision(studio, monkeypatch):
    app, client = studio
    monkeypatch.setattr(bambu, 'invoke', _must_not_run)
    stock, = (p for p in request(client, 'GET', '/profiles') if p['engine'] == 'bambu' and p['material'] == 'PLA')
    profile = {field: stock[field] for field in ('id', 'engine', 'profileHash')}
    pid = _import(app, client, _arch_bytes('raised'))['projectId']
    url = '/projects/' + pid
    project = request(client, 'GET', url)
    mesh, = project['scene']['objects']
    plate, = project['scene']['plates']
    before = _inventory(app)
    finished = _execute(app, client, _post(client, project, profile=profile))
    assert finished['state'] == 'completed', finished
    assert finished['result']['binding'] == {'projectId': pid, 'revision': 1, 'plate': plate['id'], 'profile': profile}
    assert finished['result']['hints'] == _HINTS
    assert finished['result']['objects'][0]['sectionSeparation'] == _observed(mesh)
    assert _inventory(app) == before
    assert request(client, 'GET', url) == project

    draft = _execute(app, client, preview(client, project, 'move', {'offset': [6, -2, 2]}))['result']
    queued = _post(client, project, profile=profile)
    applied = request(client, 'POST', url + '/operations/apply', json={'previewId': draft['previewId'], 'expectedRevision': 1})
    stale = _execute(app, client, queued)['result']
    assert stale['stale'] and stale['objects'][0]['sectionSeparation'] == _observed(mesh)
    assert applied['currentRevision'] == 2 and applied['scene']['objects'][0]['geometryRevision'] == mesh['geometryRevision']
    current = _execute(app, client, _post(client, applied, profile=profile))['result']
    assert current['stale'] is False
    assert current['objects'][0]['sectionSeparation'] == _observed(mesh, low=(144, 120), high=(149, 132), z=(5, 6))
