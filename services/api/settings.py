from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import urlsplit
import os

from .core import REPO


@dataclass(frozen=True)
class Settings:
    state: Path
    mode: str = 'development'
    origin: str = 'http://127.0.0.1:8000'
    web: Path = REPO / 'apps' / 'web' / 'dist'
    slicers: dict = field(default_factory=dict)
    simulator: bool = False
    event_retention_days: int = 30
    runtime_log_retention_days: int = 30

    def __post_init__(self):
        origin = urlsplit(self.origin)
        if self.mode not in ('development', 'production') or not origin.hostname or origin.path or origin.query or origin.fragment or origin.username or origin.password:
            raise ValueError('Configure a complete origin without a path, e.g. https://studio.lan:8443')
        if self.mode == 'production' and origin.scheme != 'https':
            raise ValueError('Production requires a trusted HTTPS origin.')
        if self.mode == 'development' and (origin.hostname not in ('127.0.0.1', 'localhost') or origin.scheme != 'http'):
            raise ValueError('Development is available on HTTP loopback only.')
        if self.mode == 'production' and self.simulator:
            raise ValueError('The printer simulator is only for loopback development.')
        if not 1 <= self.event_retention_days <= 365:
            raise ValueError('Detailed event retention must be between 1 and 365 days.')
        if type(self.runtime_log_retention_days) is not int or not 1 <= self.runtime_log_retention_days <= 365:
            raise ValueError('Runtime log retention must be between 1 and 365 days.')

    @property
    def secure(self):
        return self.mode == 'production'

    @staticmethod
    def state_from_env():
        default = (Path.home() / 'Library' / 'Application Support' / 'Vocs 3D Studio'
                   if os.environ.get('STUDIO_MODE') == 'production' else REPO / '.studio-state')
        return Path(os.environ.get('STUDIO_STATE', str(default)))

    @classmethod
    def from_env(cls):
        try:
            runtime_log_days = int(os.environ.get('STUDIO_RUNTIME_LOG_RETENTION_DAYS', '30'))
        except ValueError:
            raise ValueError('Runtime log retention must be between 1 and 365 days.') from None
        return cls(
            state=cls.state_from_env(),
            mode=os.environ.get('STUDIO_MODE', 'development'),
            origin=os.environ.get('STUDIO_ORIGIN', 'http://127.0.0.1:8000'),
            web=Path(os.environ.get('STUDIO_WEB', str(REPO / 'apps' / 'web' / 'dist'))),
            slicers={key: os.environ[var] for key, var in {
                'bambuExecutable': 'STUDIO_BAMBU_BIN', 'orcaExecutable': 'STUDIO_ORCA_BIN',
            }.items() if var in os.environ},
            simulator=os.environ.get('STUDIO_SIMULATOR') == '1',
            event_retention_days=int(os.environ.get('STUDIO_EVENT_RETENTION_DAYS', '30')),
            runtime_log_retention_days=runtime_log_days,
        )
