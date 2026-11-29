"""Passive-LAN contract fixtures. No network connection or physical printer is used."""

import hashlib
import json
from types import SimpleNamespace

import pytest

from services.api.adapters.printers import PHYSICAL, AdapterError, Observation
from services.api.adapters.printers.p2s_lan import P2SLan, _lan_address, decode_report, valid_host
from services.api.auth import MemorySecrets
from services.api.core import ApiError, AssetStore, Db, utcnow
from services.api.domain.printer import PrinterService
from services.api.domain.printer_types import Setup


def message(topic='device/fixture/report', retain=False, **fields):
    return SimpleNamespace(topic=topic, retain=retain, payload=json.dumps(fields).encode())


def test_live_reports_are_typed_partial_and_scoped_without_guessing_identity():
    lan = P2SLan('192.168.1.21', 'fixture', '0' * 64, lambda: 'fixture-only', clock=lambda: 100)
    lan._subscribed = True
    payload = {'command': 'push_status', 'gcode_state': 'RUNNING', 'subtask_id': '801', 'bed_temper': 42,
               'new_secret_field': 'never keep raw data', 'nozzle_temper': 'unknown-value',
               'ams': {'ams': [{'id': '6', 'tray': [{'id': '3', 'tray_type': 'PETG'}]}]}}
    lan._on_message(None, None, message(topic='device/other/report', print=payload))
    lan._on_message(None, None, message(retain=True, print=payload))
    assert lan.request_snapshot().sampled_at is None
    lan._on_message(None, None, message(print=payload))
    before = lan.request_snapshot()
    assert before.sampled_at == 100 and before.execution == 'PRINTING' and before.job.confidence == 'candidate'
    assert (before.trays[0].amsUnitId, before.trays[0].trayId) == ('6', '3') and not before.inventory_complete
    assert before.bed_c == 42 and before.nozzle_c is None and before.remaining_minutes is None
    assert before.diagnostics == {'unknownReportFields': 0, 'unknownPrintFields': 1}
    assert 'never keep raw data' not in repr(before)
    lan._on_message(None, None, message(info={'command': 'get_version', 'module': [{'name': 'ota', 'sw_ver': '01.02.03.04'}]}))
    assert lan.request_snapshot().sampled_at is None  # firmware metadata does not refresh old execution
    lan._on_message(None, None, message(print={'command': 'push_status', 'mc_percent': 40}))
    delta = lan.request_snapshot()
    assert delta.execution == 'UNKNOWN' and delta.firmware == '01.02.03.04' and delta.job is None
    assert delta.trays == () and delta.bed_c is None
    assert all(lan.capabilities(delta)['features'][feature]['state'] == 'unverified' for feature in (*PHYSICAL, 'camera', 'officialHandoff'))
    assert decode_report(b'{"print":{},"print":{}}', 'fixture', 100, None) == (None, None)
    assert decode_report(b' ' * (129 * 1024), 'fixture', 100, None) == (None, None)


def test_lan_address_validates_all_dns_answers_once(monkeypatch):
    assert not any(valid_host(value) for value in ('127.0.0.1', '169.254.169.254', '::1', '1.1.1.1', 'https://lan/'))
    assert valid_host('printer.local') and valid_host('192.168.1.20')
    calls = []

    def resolve(host, port, **_):
        calls.append((host, port))
        return [(None, None, None, None, ('192.168.1.20', port))]

    monkeypatch.setattr('socket.getaddrinfo', resolve)
    assert _lan_address('printer.local') == '192.168.1.20'
    assert calls == [('printer.local', 8883)]
    monkeypatch.setattr('socket.getaddrinfo', lambda *_args, **_kw: [(None, None, None, None, ('127.0.0.1', 8883))])
    with pytest.raises(AdapterError, match='PRINTER_ADDRESS_NOT_LOCAL'):
        _lan_address('printer.local')


@pytest.mark.parametrize('pin_matches', [False, True], ids=['wrong-pin-never-connects', 'pin-before-connect'])
def test_paho_210_checks_exact_pin_before_mqtt_connect(monkeypatch, pin_matches):
    mqtt = pytest.importorskip('paho.mqtt.client')
    events = []
    der = b'synthetic server cert bytes'

    class Sock:
        def setblocking(self, _):
            pass

        def getpeercert(self, *, binary_form):
            assert binary_form
            events.append('read-peer-cert')
            return der

        def close(self):
            pass

    def connect_message(_client, _keepalive):
        events.append('mqtt-connect-with-credentials')
        return mqtt.MQTT_ERR_SUCCESS

    # Use the installed client.connect()/reconnect() flow, replacing only the network and write.
    monkeypatch.setattr(mqtt.Client, '_create_socket', lambda _client: Sock())
    monkeypatch.setattr(mqtt.Client, '_send_connect', connect_message)
    monkeypatch.setattr(mqtt.Client, 'loop', lambda *_args, **_kw: mqtt.MQTT_ERR_SUCCESS)
    pin = hashlib.sha256(der).hexdigest() if pin_matches else '0' * 64
    lan = P2SLan('192.168.1.21', 'fixture', pin, lambda: 'fixture-secret')
    try:
        lan.poll()
        if pin_matches:
            assert events == ['read-peer-cert', 'mqtt-connect-with-credentials']
            assert lan.request_snapshot().connection == 'CONNECTING'
        else:
            assert events == ['read-peer-cert']
            assert (lan.request_snapshot().connection, lan.request_snapshot().issue) == ('AUTH_FAILED', 'PRINTER_CERTIFICATE_CHANGED')
    finally:
        lan.close()


def test_live_serial_is_locked_across_state_roots_and_never_implies_control(tmp_path):
    created = []
    services = []
    clock = lambda: 100  # noqa: E731

    class PassiveFixture(P2SLan):
        def poll(self):
            pass

        def request_snapshot(self):
            return Observation('READY', clock(), serial=self.serial, model='P2S', firmware='01.02.03.04',
                               identity_verified=True, execution='IDLE', control='read-only')

    def factory(row):
        created.append(row['id'])
        return PassiveFixture(row['host'], row['serial'], row['pin'], lambda: 'fixture-only', clock)

    def setup(root):
        db = Db(tmp_path / root)
        with db.tx() as conn:
            conn.execute('INSERT INTO workspaces VALUES (?,?,?)', ('w', 'W', utcnow()))
        s = PrinterService(db, AssetStore(db), MemorySecrets(), clock=clock, adapter_factory=factory,
                           background=False, device_lock_dir=tmp_path / 'transport-locks')
        services.append(s)
        assert s.start()
        output = s.setup('w', Setup(name='Read only', adapter='p2s_lan', serial='fixture', host='192.168.1.21',
                                    certificateSha256='0' * 64, accessCode='fixture-only'), 'test')
        assert 'fixture-only' not in repr(output)
        return s, output['id']

    try:
        first, fid = setup('first')
        second, sid = setup('second')
        first.observe_once()
        second.observe_once()
        assert created == [fid]  # a second state directory does not construct a transport
        assert second.get_printer('w', sid)['status']['issue'] == 'PRINTER_DEVICE_LOCKED'
        with pytest.raises(ApiError) as err:
            first.camera_session('w', fid)
        assert err.value.code == 'CAMERA_UNVERIFIED'
        first.close()
        second.observe_once()
        assert created == [fid, sid]
        output = second.get_printer('w', sid)
        assert output['status']['fresh'] and output['identity']['verified']
        assert output['capabilities']['features']['start']['state'] == 'unverified'
    finally:
        for runtime in services:
            runtime.close()
