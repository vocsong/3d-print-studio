"""Defensive provider transport checks; resolver, TLS and socket I/O are local fakes."""

import socket
import time

import pytest

from services.api.adapters.sources import egress


def _record(address):
    version = 6 if ':' in address else 4
    family = socket.AF_INET6 if version == 6 else socket.AF_INET
    return family, socket.SOCK_STREAM, socket.IPPROTO_TCP, '', (address, 443, 0, 0) if version == 6 else (address, 443)


@pytest.mark.parametrize('address', ['127.0.0.1', '169.254.169.254', '10.0.0.4', '100.64.0.4', '224.0.0.2',
                                      '::1', 'fe80::10', 'fc00::1', '::ffff:127.0.0.1', '64:ff9b::7f00:1', '2002::1', 'ff02::1'])
def test_t22_rejects_mixed_dns_answers_even_when_first_is_public(monkeypatch, address):
    def dns(host, port, **_):
        assert (host, port) == ('public.example.', 443)
        return [_record('8.8.8.8'), _record(address)]

    monkeypatch.setattr(egress.socket, 'getaddrinfo', dns)
    with pytest.raises(egress.ExternalFailure, match='OUTBOUND_ADDRESS_REJECTED'):
        egress._resolve('public.example', time.monotonic() + 1)


class Wire:
    def __init__(self, monkeypatch, *responses):
        self.responses = iter(responses)
        self.dials = []
        self.tls = []
        self.requests = []

        def fake_socket(*_):
            return self.Socket(self, next(self.responses))

        self.transport = egress.PublicTransport()
        self.transport._tls = self
        monkeypatch.setattr(egress.socket, 'socket', fake_socket)

    def wrap_socket(self, sock, *, server_hostname):
        self.tls.append(server_hostname)
        return sock

    class Socket:
        def __init__(self, wire, response):
            self.wire, self.remaining = wire, response

        def connect(self, address):
            self.address = address
            self.wire.dials.append(address)

        def getpeername(self):
            return self.address

        def sendall(self, data):
            self.wire.requests.append(data)

        def recv_into(self, buf):
            n = min(len(self.remaining), len(buf))
            buf[:n], self.remaining = self.remaining[:n], self.remaining[n:]
            return n

        def close(self):
            pass

        def settimeout(self, limit):
            assert 0 < limit <= 20


def _get(host, address='8.8.8.8'):
    def resolve(name, port, **_):
        assert (name, port) == (host + '.', 443)
        return [_record(address)]
    return resolve


def test_t22_pins_dial_keeps_tls_name_and_never_redirects_credentials(monkeypatch):
    host = 'public.example'
    monkeypatch.setattr(egress.socket, 'getaddrinfo', _get(host))
    wire = Wire(monkeypatch, b'HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: /different\r\n\r\n')
    with pytest.raises(egress.ExternalFailure, match='OUTBOUND_REDIRECT_REJECTED'):
        wire.transport.json('GET', f'https://{host}/models', hosts={host}, headers={'Authorization': 'Bearer fixture-only'})
    assert wire.dials == [('8.8.8.8', 443)] and wire.tls == [host]
    assert len(wire.requests) == 1 and b'Host: public.example\r\n' in wire.requests[0]


def test_t22_unsigned_download_revalidates_dns_after_relative_redirect(monkeypatch, tmp_path):
    host = 'assets.example'
    resolved = []

    def dns(name, port, **_):
        assert (name, port) == (host + '.', 443)
        resolved.append(name)
        return [_record('8.8.8.8' if len(resolved) == 1 else '169.254.169.254')]

    monkeypatch.setattr(egress.socket, 'getaddrinfo', dns)
    wire = Wire(monkeypatch, b'HTTP/1.1 302 Found\r\nContent-Length: 0\r\nLocation: /moved\r\n\r\n')
    with pytest.raises(egress.ExternalFailure, match='OUTBOUND_ADDRESS_REJECTED'):
        wire.transport.download(f'https://{host}/original', tmp_path / 'fake', hosts={host}, max_bytes=10)
    assert resolved == [host + '.', host + '.'] and wire.dials == [('8.8.8.8', 443)]
    assert b'Authorization:' not in wire.requests[0] and b'Cookie:' not in wire.requests[0]


def test_t22_download_does_not_follow_redirect_to_unapproved_host(monkeypatch, tmp_path):
    host = 'assets.example'
    monkeypatch.setattr(egress.socket, 'getaddrinfo', _get(host))
    wire = Wire(monkeypatch, b'HTTP/1.1 303 See Other\r\nContent-Length: 0\r\nLocation: https://other.example/new\r\n\r\n')
    with pytest.raises(egress.ExternalFailure, match='OUTBOUND_URL_REJECTED'):
        wire.transport.download(f'https://{host}/original', tmp_path / 'fake', hosts={host}, max_bytes=10)
    assert len(wire.dials) == 1


def test_t22_response_byte_cap_and_strict_json(monkeypatch):
    host = 'public.example'
    monkeypatch.setattr(egress.socket, 'getaddrinfo', _get(host))
    wire = Wire(monkeypatch, b'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{"a":1}',
                b'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n123456\r\n0\r\n\r\n',
                b'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{"a":1,"a":2}')
    url = f'https://{host}/test'
    assert wire.transport.json('GET', url, hosts={host}) == ({'a': 1}, None)
    with pytest.raises(egress.ExternalFailure, match='PROVIDER_RESPONSE_TOO_LARGE'):
        wire.transport.json('GET', url, hosts={host}, max_bytes=5)
    with pytest.raises(egress.ExternalFailure, match='PROVIDER_SCHEMA_CHANGED'):
        wire.transport.json('GET', url, hosts={host})
