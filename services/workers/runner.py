"""Data-only child entry point. Never imports the application, sessions or credential stores."""

import json
import sys
from pathlib import Path

from services.api.core import insufficient_disk, is_disk_full

DISK_FULL_EXIT = 74  # The child could not persist even the error envelope.


def run(data, out):
    kind = data['kind']
    if kind == 'import':
        from services.workers.geometry import import_model

        return import_model(Path(data['input']), data['filename'], out, data['units'])
    paths = {key: Path(value) for key, value in data['assets'].items()}
    if kind == 'printability':
        from services.workers.geometry._printability import inspect_plate

        return inspect_plate(data['objects'], paths, data['hints'], crossing_deadline=data.get('crossingDeadline'),
                             bed_reference=data.get('bedReference'), horizontal_skip=data.get('horizontalSkip'))
    from services.workers.geometry import edit_scene, write_3mf, write_step

    if kind == 'edit':
        return edit_scene(data['scene'], data['command'], paths, out)
    if kind == 'step':
        destination = out / 'object.step'
        write_step(data['scene'], data['objectId'], paths, destination)
        return {'artifact': destination.name}
    if kind in {'slice', '3mf'}:
        model = out / 'reviewed-input.3mf'
        if kind == '3mf':
            write_3mf(data['scene'], paths, model, data.get('plate'))
            return {'artifact': model.name}
        from services.api.adapters.slicers import run_slice
        from services.workers.slice_input import write_slice_input

        write_slice_input(data['scene'], paths, model, data['plate'])
        return run_slice(model, out, data['options'])
    raise ValueError('unregistered computation')


def main():
    request_path, output_dir = map(Path, sys.argv[1:3])
    try:
        result = run(json.loads(request_path.read_text(encoding='utf-8')), output_dir)
        envelope = {'ok': True, 'result': result}
    except Exception as exc:
        # Only intentionally typed, adapter-owned error messages traverse the boundary.
        code = getattr(exc, 'code', None)
        if is_disk_full(exc):
            disk = insufficient_disk()
            envelope = {'ok': False, 'code': disk.code, 'message': disk.message}
        elif isinstance(code, str) and code.replace('_', '').isalnum() and len(code) <= 64:
            message = getattr(exc, 'message', None) or str(exc)
            envelope = {'ok': False, 'code': code, 'message': str(message)[:500]}
        elif type(exc).__name__ == 'GeometryError' and type(exc).__module__.startswith('services.workers.geometry'):
            envelope = {'ok': False, 'code': 'INVALID_GEOMETRY', 'message': str(exc)[:500]}
        else:
            envelope = {'ok': False, 'code': 'COMPUTATION_FAILED', 'message': 'The model or computation could not be processed. Check the file and its settings.'}
    destination = output_dir / '.result.tmp'
    try:
        destination.write_text(json.dumps(envelope, allow_nan=False, ensure_ascii=False, separators=(',', ':')), encoding='utf-8')
        destination.replace(output_dir / 'result.json')
    except OSError as exc:
        if not is_disk_full(exc):
            raise
        raise SystemExit(DISK_FULL_EXIT) from None


if __name__ == '__main__':
    main()
