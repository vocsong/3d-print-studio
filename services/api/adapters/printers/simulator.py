"""Deterministic in-process simulator. No sockets or physical-printer protocol."""

from __future__ import annotations

import hashlib
import threading
import time
from dataclasses import replace
from typing import BinaryIO

from . import ACTIVE, PHYSICAL, TERMINAL, AdapterError, Control, Job, Observation, Receipt, Start, Tray, UploadReceipt, capabilities

_MODEL = 'P2S Simulator'
_FIXTURE_FIRMWARE = 'sim-1'
_CAMERA = b'''<svg xmlns="http://www.w3.org/2000/svg" width="400" height="225" viewBox="0 0 400 225">
<rect width="400" height="225" fill="#16232c"/><path d="M40 170h320l-35-70H75z" fill="#324e61"/>
<text x="200" y="200" text-anchor="middle" fill="white" font-size="15">Simulator snapshot - not a live camera</text></svg>'''


class Simulator:
    def __init__(self, serial: str, clock=time.time):
        self.clock = clock
        self._lock = threading.RLock()
        self.state = Observation(
            'READY', serial=serial, model=_MODEL, firmware=_FIXTURE_FIRMWARE, identity_verified=True,
            execution='IDLE', inventory_complete=True, nozzle_mm=0.4, plate_type='textured_plate', free_bytes=2**30,
            control='ready', transfer='ready', camera='ready', trays=(
                Tray('sim-ams', 'tray-A', 'PLA', 'FFFFFF', 'spool-1'),
                Tray('sim-ams', 'tray-B', 'PLA', '223344', 'spool-2'),
                Tray('sim-ams', 'tray-C', 'PETG', 'AA7733', 'spool-3'),
                Tray('sim-ams', 'tray-D', None, None, 'spool-4'),
            ),
        )
        self._last = self.state
        self.frozen = False
        self.start_reply_lost = False
        self.control_reply_lost = False
        self._uploads: dict[str, UploadReceipt] = {}
        self.starts: list[Start] = []
        self.controls: list[Control] = []

    def capabilities(self, obs: Observation) -> dict:
        states = dict.fromkeys(('status', 'inventory', 'camera'), 'supported')
        if obs.firmware == _FIXTURE_FIRMWARE and obs.model == _MODEL:
            states.update(dict.fromkeys(PHYSICAL, 'supported'))
        states.update(officialHandoff='unsupported', offlineFirmware='unsupported')
        return capabilities(obs, 'simulator/1', states, 'Local deterministic simulator fixture only.')

    def poll(self) -> None:
        pass

    def request_snapshot(self) -> Observation:
        with self._lock:
            if not self.frozen:
                self._last = replace(self.state, sampled_at=self.clock() if self.state.connection == 'READY' else None)
            return self._last

    def set_state(self, **changes) -> None:
        """Fixture hook; never exposed as an HTTP path to mutate a real printer."""
        with self._lock:
            self.state = replace(self.state, **changes)

    def external_job(self, job_id: str) -> None:
        self.set_state(execution='PRINTING', job=Job(job_id, 'PRINTING'))

    def finish(self, execution: str = 'COMPLETED_REPORTED') -> None:
        if execution not in TERMINAL:
            raise ValueError('Expected a terminal simulated execution state.')
        with self._lock:
            if self.state.job is None or self.state.execution not in ACTIVE:
                raise AdapterError('NO_ACTIVE_JOB')
            self.set_state(execution=execution, job=replace(self.state.job, execution=execution))

    def upload(self, stream: BinaryIO, upload_key: str) -> UploadReceipt:
        sha = hashlib.sha256()
        size = 0
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            size += len(block)
            sha.update(block)
        with self._lock:
            if self.state.connection != 'READY' or self.state.transfer != 'ready':
                raise AdapterError('TRANSFER_UNAVAILABLE')
            receipt = UploadReceipt(upload_key, sha.hexdigest(), size)
            if upload_key in self._uploads:
                raise AdapterError('DESTINATION_ALREADY_EXISTS')
            self._uploads[upload_key] = receipt
            return receipt

    def request_start(self, cmd: Start) -> Receipt:
        with self._lock:
            if (self.clock() >= cmd.deadline or self.state.connection != 'READY' or self.state.control != 'ready'
                    or self.state.execution not in TERMINAL | {'IDLE'} or self.state.firmware != _FIXTURE_FIRMWARE
                    or self._uploads.get(cmd.receipt.uploadKey) != cmd.receipt):
                raise AdapterError('SIMULATOR_START_REJECTED')
            self._uploads.pop(cmd.receipt.uploadKey)
            self.starts.append(cmd)
            self.set_state(execution='PRINTING', job=Job(
                cmd.job_id, 'PRINTING', cmd.attempt_id, cmd.receipt.sha256, cmd.plate, cmd.internal_path,
            ))
            return Receipt(not self.start_reply_lost)

    def request_control(self, cmd: Control) -> Receipt:
        with self._lock:
            job = self.state.job
            if (self.clock() >= cmd.deadline or self.state.connection != 'READY' or self.state.control != 'ready'
                    or self.state.firmware != _FIXTURE_FIRMWARE or job is None or job.id != cmd.job_id
                    or self.state.execution != cmd.expected_execution or self.state.execution not in ACTIVE):
                raise AdapterError('SIMULATOR_CONTROL_REJECTED')
            self.controls.append(cmd)
            execution = {'pause': 'PAUSED', 'resume': 'PRINTING', 'stop': 'CANCELLED'}[cmd.action]
            self.set_state(execution=execution, job=replace(job, execution=execution))
            return Receipt(not self.control_reply_lost)

    def camera_frame(self) -> bytes:
        with self._lock:
            if self.state.camera != 'ready':
                raise AdapterError('CAMERA_UNAVAILABLE')
            return _CAMERA

    def close(self) -> None:
        pass
