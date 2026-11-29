"""Exercise the macOS plist data on any platform without running the installer."""

import plistlib
from pathlib import Path
from runpy import run_path

import pytest

INSTALLER = Path(__file__).resolve().parents[2] / 'scripts' / 'install-macos'


@pytest.mark.parametrize('with_options', [False, True], ids=['defaults', 'optional-environment'])
def test_launchagent_plist_round_trip(tmp_path, with_options):
    build_plist = run_path(str(INSTALLER))['build_launchagent_plist']
    root = tmp_path / 'Studio checkout'
    python = root / '.venv' / 'bin' / 'python'
    state = tmp_path / 'Studio state'
    cert = tmp_path / 'Fixture TLS' / 'cert.pem'
    key = cert.with_name('key.pem')
    origin = 'https://studio.example.invalid:8443'
    options = {}
    if with_options:
        options = {
            'STUDIO_BAMBU_BIN': str(tmp_path / 'Fixture Bambu'),
            'STUDIO_ORCA_BIN': str(tmp_path / 'Fixture Orca'),
            'STUDIO_EVENT_RETENTION_DAYS': '14',
            'STUDIO_RUNTIME_LOG_RETENTION_DAYS': '7',
        }
    logs = state / 'logs'
    logs.mkdir(parents=True)
    legacy_logs = {logs / 'service.log': b'fixture stdout', logs / 'service-errors.log': b'fixture stderr'}
    for path, content in legacy_logs.items():
        path.write_bytes(content)

    data = build_plist(
        root=root, python=python, state=state, origin=origin, host='127.0.0.1', port=8443, cert=cert, key=key,
        environ={'STUDIO_MODE': 'development', 'UNRELATED_ENV': 'not forwarded', **options},
    )
    plist = plistlib.loads(plistlib.dumps(data))

    assert {path: path.read_bytes() for path in legacy_logs} == legacy_logs
    assert plist == {
        'Label': 'org.vocs.studio',
        'WorkingDirectory': str(root),
        'RunAtLoad': True,
        'KeepAlive': {'SuccessfulExit': False},
        'ThrottleInterval': 8,
        'Umask': 63,
        'ProgramArguments': [
            str(python), '-m', 'services.api.cli', 'serve', '--host', '127.0.0.1', '--port', '8443',
            '--cert', str(cert), '--key', str(key),
        ],
        'EnvironmentVariables': {
            'STUDIO_MODE': 'production',
            'STUDIO_STATE': str(state),
            'STUDIO_ORIGIN': origin,
            'STUDIO_WEB': str(root / 'apps' / 'web' / 'dist'),
            'PYTHONUTF8': '1',
            **options,
        },
        'StandardOutPath': '/dev/null',
        'StandardErrorPath': '/dev/null',
    }
