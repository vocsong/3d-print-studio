"""Bind validated native results to the exact application scene and logical materials."""

from services.api.core import ApiError, digest, file_hash
from .computation import compute, safe_output
from .studio import additional_preservation_reports

PREVIEW_BYTES = 96 * 1024**2


def _report_needs_review(report):
    if isinstance(report, dict):
        if report.get('importedSettings') or report.get('originalOnlyParts'):
            return True
        report = report.get('features')
    return isinstance(report, list) and any(
        isinstance(f, dict) and f.get('status', f.get('disposition')) in ('unsupported', 'invalidated')
        for f in report
    )


def validate_selection(scene, plate_id, profile, options):
    plate = next((p for p in scene['plates'] if p['id'] == plate_id), None)
    if not plate or not plate['objectIds']:
        raise ApiError('EMPTY_PLATE', 'Select a plate with printable objects.', 422)
    if set(options) - {'acknowledgeGeometryOnly'} or ('acknowledgeGeometryOnly' in options and type(options['acknowledgeGeometryOnly']) is not bool):
        raise ApiError('UNSUPPORTED_SLICE_SETTINGS', 'Use an approved profile; this verified engine does not accept custom overrides.', 422)
    used, unassigned, has_visual = set(), False, False
    for obj in scene['objects']:
        if obj['objectId'] not in plate['objectIds']:
            continue
        anns = obj.get('annotations') or {}
        if obj.get('unresolvedAnnotations') or any(value for key, value in anns.items() if key not in ('displayColors', 'measurements', 'geometryRevision')):
            raise ApiError('UNSUPPORTED_PRINT_ANNOTATIONS', 'This plate has paint, support, seam or unresolved annotations. Resolve them in the editor or use a verified compatible external slicer.', 422)
        has_visual |= bool(anns.get('displayColors') or obj.get('displayColor'))
        if obj.get('filamentId'):
            used.add(obj['filamentId'])
        else:
            unassigned = True
    if not options.get('acknowledgeGeometryOnly'):
        # Import reports have no reliable plate attribution, especially after edits.
        reports = [scene.get('preservation'), *additional_preservation_reports(scene)]
        project_review = scene.get('importedSettings') or any(_report_needs_review(report) for report in reports)
        if project_review or has_visual:
            scope = 'the project-wide preservation report' if project_review else 'the selected plate’s display colours'
            raise ApiError('PRESERVATION_REVIEW_REQUIRED', f'Review {scope} and acknowledge local geometry-only slicing before proceeding. Originals are retained.', 422)
    material = profile['material']
    if len(used) > 1 or (used and unassigned):
        raise ApiError('MULTI_MATERIAL_UNVERIFIED', 'The active engine recipe has one logical filament. Assign the same compatible filament to every object.', 422)
    if not used:
        return {'projectFilamentId': 'profile-filament-1', 'material': material, 'used': True, 'index': 0, 'assignment': 'selected_profile'}
    chosen = next((f for f in scene['filaments'] if f['id'] in used), None)
    if chosen is None or chosen['material'].upper() != material.upper():
        raise ApiError('PROFILE_MATERIAL_MISMATCH', 'The logical material does not match the approved profile. Switch the profile or edit the logical filament.', 422)
    return {'projectFilamentId': chosen['id'], 'material': material, 'used': True, 'index': 0, 'color': chosen['color'], 'assignment': 'project'}


def slice_pipeline(studio, scene, payload, data, work, checkpoint, lineage):
    profile = payload['profileSnapshot']
    logical = validate_selection(scene, payload['plate'], profile, payload['options'])
    snapshot_hash = digest(profile)
    data['options'] = {'config': studio.slicers, 'engine': profile['engine'], 'profileId': profile['id'],
                       'variant': profile['variant'], 'profileHash': profile['profileHash'], 'profileSnapshotHash': snapshot_hash,
                       'plate': 1, 'usedFilaments': [1]}
    data['plate'] = payload['plate']
    result, out = compute(data, work, checkpoint, timeout=145)
    artifact = safe_output(out, result['artifact'], 64 * 1024**2)
    preview = safe_output(out, result['preview'], PREVIEW_BYTES)
    evidence = result['provenance']
    plate = result['summary'].get('plate')
    used = result['summary'].get('usedFilaments')
    if (file_hash(artifact) != evidence.get('artifactSha256') or file_hash(preview) != evidence.get('previewSha256')
            or digest(evidence.get('profile')) != snapshot_hash or type(plate) is not int or plate != 1
            or type(used) is not list or used != [1] or type(used[0]) is not int):
        raise ApiError('SLICE_INTEGRITY', 'Engine output does not match the validated slice and profile snapshot.', 409)
    fingerprint = digest({'scene': scene, 'projectId': payload['projectId'], 'revision': payload['expectedRevision'],
                          'plate': payload['plate'], 'options': payload['options'], 'profile': profile,
                          'engine': evidence['engine'], 'inputSha256': evidence['inputSha256']})
    details = {**lineage, 'sliceFingerprint': fingerprint}
    checkpoint()
    archive = studio.assets.stage(artifact, 'reviewed-plate.gcode.3mf', 'model/3mf', 'slice', details)
    checkpoint()
    toolpaths = studio.assets.stage(preview, 'toolpaths.json', 'application/json', 'toolpath', details)
    if archive.sha256 != evidence['artifactSha256'] or toolpaths.sha256 != evidence['previewSha256']:
        raise ApiError('SLICE_INTEGRITY', 'Engine output changed before it could be saved. Slice again.', 409)
    return {'archive': archive, 'toolpaths': toolpaths, 'review': {
        'artifactSha256': archive.sha256, 'internalPath': result['internalPath'], 'plate': 1, 'projectPlate': payload['plate'],
        'profile': {**profile, 'plateType': 'textured_plate'}, 'engine': evidence['engine'], 'filaments': [logical],
        'summary': result['summary'], 'diagnostics': result['diagnostics'], 'sliceFingerprint': fingerprint,
        'provenance': evidence, 'filename': archive.filename, 'scope': 'local-slice-review',
    }}
