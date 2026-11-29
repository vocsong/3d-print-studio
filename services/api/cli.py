"""Local-service administration. LAN binding requires production HTTPS on macOS."""

from __future__ import annotations

import argparse
import getpass
import ipaddress
import json
import os
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

from .auth import Auth
from .core import ApiError, Db
from .domain.cleanup_storage import cleanup_state, read_backup_state, read_existing_state
from .domain.portability import backup_snapshot, restore_backup
from .settings import Settings
from .state_gate import local_state
from .version import VERSION


def _state(args):
    return args.state or Settings.from_env().state


def _serve(args):
    production = os.environ.get('STUDIO_MODE') == 'production'
    phase = (2, 'serve_config_failed')
    try:
        if production:
            import logging
            from logging.config import dictConfig

            from .runtime_diagnostics import console_config

            # A non-propagating logger with no handlers can still write a
            # raw message via lastResort, even with access logging disabled.
            logging.lastResort = logging.NullHandler()
            logging.raiseExceptions = False
            dictConfig(console_config())
            logging.getLogger('uvicorn.access').disabled = True
            logging.captureWarnings(True)
        cfg = Settings.from_env()
        hostname = _serve_bind(args, cfg)
        phase = (6, 'serve_state_init_failed')
        from .app import create_app
        import uvicorn

        app = create_app(cfg, managed_logs=cfg.secure)
        if cfg.secure:
            with local_state(app.state.db.root):
                if not app.state.auth.has_owner():
                    raise ApiError('OWNER_REQUIRED', 'Run setup-owner locally before starting a LAN service.', 409)
        phase = (3, 'serve_server_failed')
        uvicorn.run(
            app,
            host=str(hostname),
            port=args.port,
            proxy_headers=False,
            access_log=False,
            lifespan='on',
            ssl_certfile=str(args.cert) if args.cert else None,
            ssl_keyfile=str(args.key) if args.key else None,
            timeout_keep_alive=8,
            timeout_graceful_shutdown=12,
            limit_concurrency=120,
            workers=1,
            reload=False,
            **({'log_config': None} if cfg.secure else {}),
        )
    except (Exception, SystemExit) as exc:
        if not production or (isinstance(exc, SystemExit) and exc.code == 0):
            raise
        if isinstance(exc, ApiError):
            phase = {'OWNER_REQUIRED': (4, 'serve_owner_required'), 'STATE_BUSY': (5, 'serve_state_busy')}.get(exc.code, phase)
        status, code = phase
        # The generic CLI error path includes exception text. Nothing from a
        # production server fault (including TLS paths) should flow there.
        print(json.dumps({'schemaVersion': 1, 'code': code, 'version': VERSION}), file=sys.stderr)
        raise SystemExit(status) from None


def _serve_bind(args, cfg):
    hostname = ipaddress.ip_address(args.host)
    private_ranges = tuple(map(ipaddress.ip_network, ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7")))
    if cfg.secure:
        if sys.platform != "darwin" or not (hostname.is_loopback or any(hostname in net for net in private_ranges)):
            raise ValueError("Bind the production LaunchAgent to a specific private interface on macOS.")
        if not args.cert or not args.key or not args.cert.is_file() or not args.key.is_file():
            raise ValueError("Configure a trusted certificate and a private key for the LAN host.")
        if args.key.stat().st_mode & 0o077:
            raise ValueError("Restrict the TLS key to its owner (chmod 600).")
        if (urlsplit(cfg.origin).port or 443) != args.port:
            raise ValueError("The HTTPS origin port must match the local service port.")
        if not (cfg.web / "index.html").is_file():
            raise ValueError("Build the web client before starting a LAN service.")
    elif not hostname.is_loopback or args.cert or args.key:
        raise ValueError("Development binds only to HTTP loopback. Use production mode for the LAN.")
    return hostname


def _setup(args):
    if not sys.stdin.isatty():
        raise ValueError("Run setup-owner in an interactive terminal. Never pass the password as an argument.")
    with local_state(_state(args), create=True) as root:
        auth = Auth(Db(root))
        if auth.has_owner():
            raise ValueError("This state directory already has an owner account.")
        password = getpass.getpass("Owner password (14–256 characters): ")
        if password != getpass.getpass("Repeat owner password: "):
            raise ValueError("Passwords did not match.")
        auth.bootstrap(args.username, password)
    print("Owner account created.")


def _backup(args):
    db = read_backup_state(_state(args))
    target = args.output.resolve()
    if target.exists() or not target.parent.is_dir():
        raise ValueError("Choose a new path in an existing, private destination directory.")
    # File identity, not the path's case/spelling, decides containment.
    for directory in ('assets', 'jobs'):
        try:
            managed = (db.root / directory).stat()
        except FileNotFoundError:
            continue
        for parent in set(target.parents) | set(args.output.absolute().parents):
            try:
                same = os.path.samestat(managed, parent.stat())
            except FileNotFoundError:
                continue
            if same:
                raise ApiError('BACKUP_DESTINATION', 'Choose a backup destination outside the asset and job directories.', 409)
    with tempfile.TemporaryDirectory(prefix=".vocs-backup-", dir=target.parent) as temporary:
        work = Path(temporary)
        staged = work / "verified.zip"
        backup_snapshot(db, staged, work)
        # An exclusive hard link both publishes atomically and refuses overwrite.
        os.chmod(staged, 0o600)
        os.link(staged, target)
    print(f"Backup written: {target}")


def _cleanup(args):
    if args.apply and args.include_unregistered:
        raise ApiError('BLOB_CLEANUP_DISABLED', 'Unregistered bytes can be inspected, not deleted. Omit --include-unregistered to apply scratch cleanup only.', 409)
    result = cleanup_state(_state(args), args.apply)
    if args.include_unregistered:
        from .domain.unregistered_assets import inventory

        result['unregisteredAssets'] = inventory(read_existing_state(_state(args)))
    print(json.dumps(result, indent=2))


def _inspect_staging(args):
    from .domain.interrupted_staging import inspect_staging

    print(json.dumps(inspect_staging(args.state or Settings.state_from_env()), indent=2))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Vocs 3D Studio service administration")
    subs = parser.add_subparsers(dest="command", required=True)
    serve = subs.add_parser("serve", help="Start the local service")
    serve.set_defaults(fn=_serve)
    serve.add_argument("--host", default="127.0.0.1")
    serve.add_argument("--port", default=8000, type=int)
    serve.add_argument("--cert", type=Path)
    serve.add_argument("--key", type=Path)
    setup = subs.add_parser("setup-owner", help="Create the first owner account locally")
    setup.set_defaults(fn=_setup)
    setup.add_argument("--state", type=Path)
    setup.add_argument("--username", default="owner")
    backup = subs.add_parser("backup", help="Write a consistent private backup to a new archive")
    backup.set_defaults(fn=_backup)
    backup.add_argument("--state", type=Path)
    backup.add_argument("output", type=Path)
    restore = subs.add_parser("restore", help="Restore a trusted backup into a new state directory")
    restore.set_defaults(
        fn=lambda args: print(
            f"Restored into {restore_backup(args.archive, args.destination)}. Printer hold is active."
        )
    )
    restore.add_argument("archive", type=Path)
    restore.add_argument("destination", type=Path)
    review = subs.add_parser("review-restored-generation", help="Release only the generation hold, after reviewing old tasks with the provider")
    def generation_recovery(args):
        from .adapters.ai.generation import release_restored_generation

        if not args.checked_provider:
            raise ValueError("Review old or ambiguous tasks with the provider, then pass --checked-provider explicitly.")
        with local_state(_state(args)) as root:
            release_restored_generation(Db(root))
        print("Generation hold released for new approvals. Re-enter the provider key; printer holds are unchanged.")
    review.set_defaults(fn=generation_recovery)
    review.add_argument("--state", type=Path)
    review.add_argument("--checked-provider", action="store_true")
    cleanup = subs.add_parser("cleanup", help="Preview or remove eligible old scratch, never asset blobs")
    cleanup.set_defaults(fn=_cleanup)
    cleanup.add_argument("--state", type=Path)
    cleanup.add_argument("--apply", action="store_true", help="Remove eligible scratch only with Studio stopped")
    cleanup.add_argument("--include-unregistered", action="store_true", help="Also count aged unregistered asset bytes (preview only)")
    inspect = subs.add_parser("inspect-staging", help="Count possible interrupted asset staging with Studio stopped")
    inspect.set_defaults(fn=_inspect_staging)
    inspect.add_argument("--state", type=Path)
    args = parser.parse_args(argv)
    os.umask(0o077)
    try:
        args.fn(args)
    except ApiError as exc:
        print(f"{exc.code}: {exc.message}", file=sys.stderr)
        if exc.code == 'CLEANUP_INCOMPLETE' and exc.details:
            print(json.dumps(exc.details, sort_keys=True), file=sys.stderr)
        return 1
    except (OSError, ValueError) as exc:
        print(f"Setup error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
