"""Passive P2S LAN observation candidate. Deliberately contains no publish path."""

from __future__ import annotations

import hashlib
import hmac
import ipaddress
import json
import math
import re
import socket
import ssl
import time
from importlib.metadata import PackageNotFoundError, version
from typing import BinaryIO

from . import AdapterError, Control, Job, Observation, Receipt, Start, Tray, UploadReceipt, capabilities

PORT = 8883
MAX_REPORT = 128 * 1024
# Read labels, not command codes; see docs/compatibility/printer.md for provenance.
_EXECUTION = {'IDLE': 'IDLE', 'PREPARE': 'PREPARING', 'SLICING': 'PREPARING', 'RUNNING': 'PRINTING',
              'PAUSE': 'PAUSED', 'FINISH': 'COMPLETED_REPORTED', 'FAILED': 'FAILED'}
_PRIVATE = tuple(ipaddress.ip_network(prefix) for prefix in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16', 'fc00::/7'))
_WIRE_ID = re.compile(r'[0-9]{1,10}')
_LABEL = re.compile(r'[A-Za-z0-9 _+-]{1,20}')
_PIN = re.compile(r'[a-fA-F0-9]{64}')
_SERIAL = re.compile(r'[A-Za-z0-9_-]{1,64}')
_DNS = re.compile(r'[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?')


def _allowed(ip) -> bool:
    return any(ip in net for net in _PRIVATE)


def valid_host(host: str) -> bool:
    if '%' in host:  # No addresses scoped to an OS interface.
        return False
    try:
        return _allowed(ipaddress.ip_address(host))
    except ValueError:
        parts = host.rstrip('.').split('.')
        return (len(host) <= 253 and all(_DNS.fullmatch(part) for part in parts)
                and any(c.isalpha() for c in parts[-1]))


def _lan_address(host: str) -> str:
    if not valid_host(host):
        raise AdapterError('PRINTER_ADDRESS_NOT_LOCAL')
    try:
        return str(ipaddress.ip_address(host))
    except ValueError:
        addresses = list(dict.fromkeys(
            info[4][0] for info in socket.getaddrinfo(host, PORT, type=socket.SOCK_STREAM)
        ))
        if not addresses or not all(_allowed(ipaddress.ip_address(address)) for address in addresses):
            raise AdapterError('PRINTER_ADDRESS_NOT_LOCAL')
        # Connect to the validated address, never resolve the hostname a second time.
        return addresses[0]


def _id(val) -> str | None:
    if type(val) is int and 0 <= val < 10**10:
        return str(val)
    return val if isinstance(val, str) and _WIRE_ID.fullmatch(val) else None


def _trays(raw) -> tuple[Tray, ...]:
    units = raw.get('ams') if isinstance(raw, dict) else None
    if not isinstance(units, list):
        return ()
    result = {}
    for unit in units[:16]:
        uid = _id(unit.get('id')) if isinstance(unit, dict) else None
        if uid is None or not isinstance(unit.get('tray'), list):
            continue
        for tray in unit['tray'][:16]:
            tid = _id(tray.get('id')) if isinstance(tray, dict) else None
            if tid is None:
                continue
            material, color = tray.get('tray_type'), tray.get('tray_color')
            result[(uid, tid)] = Tray(
                uid, tid, material.upper() if isinstance(material, str) and _LABEL.fullmatch(material) else None,
                color if isinstance(color, str) and re.fullmatch(r'[0-9a-fA-F]{6}(?:[0-9a-fA-F]{2})?', color) else None,
            )
    return tuple(result.values())


def _number(value, lo, hi) -> float | None:
    if type(value) in (int, float) and lo <= value <= hi and math.isfinite(value):
        return float(value)
    return None


def _firmware(value) -> str | None:
    if not isinstance(value, dict) or value.get('command') != 'get_version' or not isinstance(value.get('module'), list):
        return None
    versions = [entry.get('sw_ver') for entry in value['module'][:32]
                if isinstance(entry, dict) and entry.get('name') == 'ota']
    if len(versions) == 1 and isinstance(versions[0], str) and re.fullmatch(r'\d{1,3}(?:\.\d{1,3}){2,4}', versions[0], re.ASCII):
        return versions[0]
    return None


def _no_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError('Duplicate report key')
        result[key] = value
    return result


def decode_report(raw: bytes, serial: str, received_at: float, firmware: str | None) -> tuple[Observation | None, str | None]:
    """Normalize a report that has already passed the transport's pin and topic checks.

    Each emitted execution/inventory sample refers to just one report. In particular,
    an info response or a progress-only delta cannot renew a previous IDLE sample.
    """
    if len(raw) > MAX_REPORT:
        return None, firmware
    try:
        data = json.loads(raw, object_pairs_hook=_no_duplicate_keys)
    except (ValueError, RecursionError):
        return None, firmware
    if not isinstance(data, dict):
        return None, firmware
    firmware = _firmware(data.get('info')) or firmware
    frame = data.get('print')
    if not isinstance(frame, dict) or frame.get('command') != 'push_status':
        return None, firmware
    label = frame.get('gcode_state')
    execution = _EXECUTION.get(label, 'UNKNOWN') if isinstance(label, str) else 'UNKNOWN'
    task = _id(frame.get('subtask_id'))
    job = None
    if execution not in ('IDLE', 'UNKNOWN') and task is not None:
        # No raw identifiers in diagnostics/history. This hint is not a reconciliation identity.
        job = Job(hashlib.sha256(f'{serial}:{task}'.encode()).hexdigest()[:24], execution, confidence='candidate')
    known = {'command', 'gcode_state', 'subtask_id', 'ams', 'mc_percent', 'bed_temper', 'nozzle_temper', 'mc_remaining_time'}
    remaining = frame.get('mc_remaining_time')
    return Observation(
        'READY', received_at, serial, 'P2S', firmware, True, execution, job,
        _trays(frame.get('ams')), False, control='read-only', transfer='unverified', camera='unverified',
        progress=_number(frame.get('mc_percent'), 0, 100), bed_c=_number(frame.get('bed_temper'), -40, 200),
        nozzle_c=_number(frame.get('nozzle_temper'), -40, 400),
        remaining_minutes=remaining if type(remaining) is int and 0 <= remaining <= 10_080 else None,
        diagnostics={'unknownReportFields': min(len(set(data) - {'print', 'info'}), 100),
                     'unknownPrintFields': min(len(set(frame) - known), 100)},
    ), firmware


def _require_pin(sock, pin: str) -> None:
    der = sock.getpeercert(binary_form=True)
    if not der or not hmac.compare_digest(hashlib.sha256(der).hexdigest(), pin):
        # Raising from Paho 2.1.0 on_socket_open prevents its subsequent MQTT CONNECT.
        raise AdapterError('PRINTER_CERTIFICATE_CHANGED')


class P2SLan:
    def __init__(self, host: str, serial: str, pin: str, get_secret, clock=time.time):
        if not valid_host(host) or not _SERIAL.fullmatch(serial) or not _PIN.fullmatch(pin):
            raise AdapterError('INVALID_PRINTER_SETUP')
        self.host, self.serial, self.pin = host, serial, pin.lower()
        self._topic = f'device/{serial}/report'
        self._get_secret, self._clock = get_secret, clock
        self._client = None
        self._sample = Observation('CONNECTING')
        self._subscribed = False
        self._subscription = None
        self._firmware = None
        self._retry_after = 0.0
        self._connect_deadline = 0.0
        self._retry_delay = 1.0

    def capabilities(self, obs: Observation) -> dict:
        return capabilities(obs, 'p2s-lan-passive/1', {}, 'S01/S02, Bambuddy reference; no target P2S evidence.')

    def request_snapshot(self) -> Observation:
        return self._sample

    def _drop(self, connection: str, issue: str) -> None:
        self.close()
        self._sample = Observation(connection, issue=issue)
        self._retry_after = self._clock() + self._retry_delay
        self._retry_delay = min(self._retry_delay * 2, 30)

    def _connect(self) -> None:
        try:
            if version('paho-mqtt') != '2.1.0':
                raise AdapterError('MQTT_VERSION_UNVERIFIED')
            import paho.mqtt.client as mqtt
        except (ImportError, PackageNotFoundError):
            raise AdapterError('MQTT_DEPENDENCY_MISSING') from None
        # Connect and run loop() on the owner observation thread only. No loop_start,
        # auto-reconnect or resubmission of application commands.
        client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2, protocol=mqtt.MQTTv311,
                             clean_session=True, reconnect_on_failure=False)
        self._client = client
        client.connect_timeout = 2.0
        client.suppress_exceptions = False
        # Exact leaf DER pin is the trust anchor for this instance. Don't disable TLS
        # verification on other connections or send credentials before the pin check.
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        client.tls_set_context(ctx)
        client.tls_insecure_set(True)  # Use pin rather than Paho's fallback DNS/CA check.
        client.on_socket_open = lambda _client, _userdata, sock: _require_pin(sock, self.pin)
        client.on_connect = self._on_connect
        client.on_subscribe = self._on_subscribe
        client.on_message = self._on_message
        try:
            secret = self._get_secret()
        except Exception:
            raise AdapterError('PRINTER_SECRET_UNAVAILABLE') from None
        if not isinstance(secret, str) or not secret:
            raise AdapterError('PRINTER_SECRET_UNAVAILABLE')
        client.username_pw_set('bblp', secret)
        self._connect_deadline = self._clock() + 8
        self._sample = Observation('CONNECTING')
        if client.connect(_lan_address(self.host), PORT, keepalive=20) != mqtt.MQTT_ERR_SUCCESS:
            raise AdapterError('PRINTER_UNREACHABLE')

    def _on_connect(self, client, _userdata, _flags, reason, _properties):
        if reason.is_failure:
            raise AdapterError('PRINTER_AUTH_FAILED' if reason.value in (134, 135) else 'PRINTER_MQTT_REFUSED')
        result, mid = client.subscribe(self._topic, qos=0)
        if result != 0:
            raise AdapterError('REPORT_SUBSCRIPTION_REFUSED')
        self._subscription = mid

    def _on_subscribe(self, _client, _userdata, mid, reasons, _properties):
        if mid != self._subscription or len(reasons) != 1 or reasons[0].is_failure:
            raise AdapterError('REPORT_SUBSCRIPTION_REFUSED')
        self._subscribed = True
        self._retry_delay = 1
        self._sample = Observation('CONNECTING', issue='WAITING_FOR_PASSIVE_REPORT')

    def _on_message(self, _client, _userdata, message):
        if not self._subscribed or message.topic != self._topic or message.retain:
            return
        previous_firmware = self._firmware
        obs, self._firmware = decode_report(message.payload, self.serial, self._clock(), previous_firmware)
        if obs is not None:
            self._sample = obs
        elif self._firmware != previous_firmware:
            self._sample = Observation('CONNECTING', issue='WAITING_FOR_PASSIVE_REPORT')

    def poll(self) -> None:
        try:
            if self._client is None:
                if self._clock() < self._retry_after:
                    return
                self._connect()
            if self._client.loop(timeout=0.04) != 0:
                raise AdapterError('PRINTER_UNREACHABLE')
            if not self._subscribed and self._clock() >= self._connect_deadline:
                raise AdapterError('PRINTER_UNREACHABLE')
        except AdapterError as exc:
            status = 'AUTH_FAILED' if exc.code in {
                'PRINTER_CERTIFICATE_CHANGED', 'PRINTER_AUTH_FAILED', 'PRINTER_SECRET_UNAVAILABLE',
            } else 'UNREACHABLE'
            self._drop(status, exc.code)
        except (OSError, ValueError):
            self._drop('UNREACHABLE', 'PRINTER_UNREACHABLE')

    def close(self) -> None:
        client, self._client = self._client, None
        self._subscribed, self._subscription, self._firmware = False, None, None
        if client is not None:
            sock = client.socket()
            if sock is not None:
                sock.close()

    def upload(self, stream: BinaryIO, upload_key: str) -> UploadReceipt:
        raise AdapterError('PHYSICAL_CAPABILITY_UNVERIFIED')

    def request_start(self, cmd: Start) -> Receipt:
        raise AdapterError('PHYSICAL_CAPABILITY_UNVERIFIED')

    def request_control(self, cmd: Control) -> Receipt:
        raise AdapterError('PHYSICAL_CAPABILITY_UNVERIFIED')

    def camera_frame(self) -> bytes:
        raise AdapterError('CAMERA_UNVERIFIED')
