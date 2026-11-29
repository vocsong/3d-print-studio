"""Public-only provider egress. No proxy, cookies, implicit redirects or unsafe retry."""

import http.client
import io
import ipaddress
import json
import re
import socket
import ssl
import threading
import time
from pathlib import Path
from urllib.parse import urljoin, urlsplit


class ExternalFailure(Exception):
    def __init__(self, code, *, status=None, retry_after=None):
        super().__init__(code)
        self.code = code
        self.status = status
        self.retry_after = retry_after


_HOST = re.compile(r"(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?", re.ASCII)
_DNS_SLOTS = threading.BoundedSemaphore(12)
_IO_SLOTS = threading.BoundedSemaphore(16)
_REDIRECTS = {301, 302, 303, 307, 308}
_V6_PUBLIC = ipaddress.IPv6Network("2000::/3")
_V6_TRANSITION = tuple(map(ipaddress.IPv6Network, ("2001::/23", "2002::/16")))


def split_url(url: str, *, allow_http=False):
    # Reject ambiguous authorities and anything http.client or a browser might reinterpret.
    try:
        if not isinstance(url, str) or not 1 <= len(url) <= 8192:
            raise ValueError
        if not url.isascii() or any(ord(c) <= 32 or ord(c) == 127 or c == "\\" for c in url):
            raise ValueError
        parsed = urlsplit(url)
        if parsed.scheme not in ({"http", "https"} if allow_http else {"https"}):
            raise ValueError
        if parsed.hostname is None or not _HOST.fullmatch(parsed.hostname):
            raise ValueError
        if parsed.netloc.lower() != parsed.hostname:  # no credentials, ports, or IP literals
            raise ValueError
        return parsed
    except ValueError:
        raise ExternalFailure("OUTBOUND_URL_REJECTED") from None


def _public(address: str):
    ip = ipaddress.ip_address(address)
    return (ip.is_global and not ip.is_multicast and not ip.is_reserved and not ip.is_loopback
            and (ip.version == 4 or (not ip.scope_id and ip in _V6_PUBLIC
                and not any(ip in network for network in _V6_TRANSITION))))


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    return remaining


def _resolve(host, deadline):
    if not _DNS_SLOTS.acquire(blocking=False):
        raise ExternalFailure("PROVIDER_BUSY")
    done = threading.Event()
    records = []

    def lookup():
        try:
            records.extend(socket.getaddrinfo(host + ".", 443, type=socket.SOCK_STREAM, proto=socket.IPPROTO_TCP))
        except OSError:
            pass
        finally:
            _DNS_SLOTS.release()
            done.set()

    try:
        threading.Thread(target=lookup, daemon=True).start()
    except RuntimeError:
        _DNS_SLOTS.release()
        raise ExternalFailure("PROVIDER_BUSY") from None
    if not done.wait(min(3, _remaining(deadline))) or not records:
        raise ExternalFailure("PROVIDER_DNS_FAILED")
    # Fail on a mixed public/private answer, too. Dial only validated numeric addresses directly.
    try:
        if any(family not in (socket.AF_INET, socket.AF_INET6) or not _public(addr[0])
               for family, _, _, _, addr in records):
            raise ValueError
    except ValueError:
        raise ExternalFailure("OUTBOUND_ADDRESS_REJECTED") from None
    return list(dict.fromkeys((family, addr) for family, _, _, _, addr in records))[:6]


class _TimedReader(io.RawIOBase):
    def __init__(self, sock, deadline):
        self.sock = sock
        self.deadline = deadline

    def readable(self):
        return True

    def readinto(self, buf):
        self.sock.settimeout(_remaining(self.deadline))
        return self.sock.recv_into(buf)


class _TimedSocket:
    def __init__(self, sock, deadline):
        self.sock = sock
        self.deadline = deadline

    def makefile(self, mode):
        return io.BufferedReader(_TimedReader(self.sock, self.deadline))

    def sendall(self, data):
        self.sock.settimeout(_remaining(self.deadline))
        self.sock.sendall(data)

    def close(self):
        self.sock.close()


class _PinnedConnection(http.client.HTTPSConnection):
    def __init__(self, host, addresses, deadline, context):
        super().__init__(host, 443, context=context)
        self.addresses = addresses
        self.deadline = deadline

    def connect(self):
        for family, address in self.addresses:
            tcp = socket.socket(family, socket.SOCK_STREAM, socket.IPPROTO_TCP)
            try:
                tcp.settimeout(min(2.5, _remaining(self.deadline)))
                tcp.connect(address)
                if not _public(tcp.getpeername()[0]):
                    raise ExternalFailure("OUTBOUND_ADDRESS_REJECTED")
                tcp.settimeout(min(4, _remaining(self.deadline)))
                tls = self._context.wrap_socket(tcp, server_hostname=self.host)
                self.sock = _TimedSocket(tls, self.deadline)
                return
            except (ssl.SSLError, ExternalFailure):
                tcp.close()
                raise
            except OSError:
                tcp.close()
        raise OSError("no public endpoint reached")

    def getresponse(self):
        # The superclass closes the socket early for `Connection: close`, which is
        # incompatible with our unbuffered deadline reader. The transport owns closure.
        response = self.response_class(self.sock, method=self._method)
        response.begin()
        return response


def _status_error(status, retry_after):
    code = {401: "PROVIDER_AUTH_FAILED", 402: "PROVIDER_PAYMENT_REQUIRED", 403: "PROVIDER_PERMISSION_DENIED",
            404: "PROVIDER_NOT_FOUND", 429: "PROVIDER_RATE_LIMITED"}.get(status)
    return ExternalFailure(code or ("PROVIDER_UNAVAILABLE" if status >= 500 else "PROVIDER_REJECTED"),
                           status=status, retry_after=retry_after)


def _strict_json(data):
    def reject(_):
        raise ValueError

    def unique(pairs):
        result = {}
        for k, v in pairs:
            if k in result:
                raise ValueError
            result[k] = v
        return result

    return json.loads(data, parse_constant=reject, object_pairs_hook=unique)


class PublicTransport:
    def __init__(self):
        self._tls = ssl.create_default_context()

    def _request(self, method, url, *, hosts, headers, body, sink, max_bytes, timeout, redirects):
        if not _IO_SLOTS.acquire(blocking=False):
            raise ExternalFailure("PROVIDER_BUSY")
        try:
            return self._perform(method, url, hosts=hosts, headers=headers, body=body, sink=sink,
                                 max_bytes=max_bytes, timeout=timeout, redirects=redirects)
        finally:
            _IO_SLOTS.release()

    def _perform(self, method, url, *, hosts, headers, body, sink, max_bytes, timeout, redirects):
        deadline = time.monotonic() + timeout
        for attempt in range(redirects + 1):
            connection = response = None
            try:
                parsed = split_url(url)
                if parsed.hostname not in hosts or "#" in url:
                    raise ExternalFailure("OUTBOUND_URL_REJECTED")
                addresses = _resolve(parsed.hostname, deadline)
                connection = _PinnedConnection(parsed.hostname, addresses, deadline, self._tls)
                target = (parsed.path or "/") + ("?" + parsed.query if parsed.query else "")
                connection.request(method, target, body=body, headers={
                    "User-Agent": "Vocs3DStudio/1", "Accept-Encoding": "identity", "Connection": "close", **headers,
                })
                response = connection.getresponse()
                if response.status in _REDIRECTS:
                    location = response.getheader("Location")
                    if attempt == redirects or not location or location != location.strip():
                        raise ExternalFailure("OUTBOUND_REDIRECT_REJECTED", status=response.status)
                    # Check Location before urljoin (which otherwise strips some controls).
                    if not location.isascii() or any(ord(c) <= 32 or ord(c) == 127 or c == "\\" for c in location):
                        raise ExternalFailure("OUTBOUND_REDIRECT_REJECTED")
                    url = urljoin(url, location)
                    continue
                retry_header = response.getheader("Retry-After", "")
                retry_after = min(int(retry_header), 3600) if re.fullmatch(r"[0-9]{1,10}", retry_header) else None
                if not 200 <= response.status < 300:
                    raise _status_error(response.status, retry_after)
                if response.status == 206 or response.getheader("Content-Encoding", "identity").lower() != "identity":
                    raise ExternalFailure("PROVIDER_RESPONSE_INVALID")
                if response.length is not None and response.length > max_bytes:
                    raise ExternalFailure("PROVIDER_RESPONSE_TOO_LARGE")
                expected = response.length
                size = 0
                while True:
                    block = response.read(min(65536, max_bytes - size + 1))
                    if not block:
                        break
                    size += len(block)
                    if size > max_bytes:
                        raise ExternalFailure("PROVIDER_RESPONSE_TOO_LARGE")
                    sink.write(block)
                if expected is not None and size != expected:
                    raise ExternalFailure("PROVIDER_RESPONSE_INVALID")
                return retry_after
            except TimeoutError:
                raise ExternalFailure("PROVIDER_TIMEOUT") from None
            except (OSError, http.client.HTTPException, ValueError):
                raise ExternalFailure("PROVIDER_NETWORK_ERROR") from None
            finally:
                if response is not None:
                    response.close()
                if connection is not None:
                    connection.close()
        raise ExternalFailure("OUTBOUND_REDIRECT_REJECTED")

    def json(self, method, url, *, hosts, headers=None, payload=None, timeout=10, max_bytes=1_048_576):
        sink = io.BytesIO()
        headers = {"Accept": "application/json", **(headers or {})}
        body = None
        if payload is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(payload, allow_nan=False, separators=(",", ":")).encode()
        delay = self._request(method, url, hosts=hosts, headers=headers, body=body, sink=sink,
                              max_bytes=max_bytes, timeout=timeout, redirects=0)
        try:
            return _strict_json(sink.getvalue()), delay
        except (ValueError, RecursionError):
            raise ExternalFailure("PROVIDER_SCHEMA_CHANGED") from None

    def download(self, url, path: Path, *, hosts, max_bytes, timeout=15):
        with path.open("xb") as sink:
            self._request("GET", url, hosts=hosts, headers={}, body=None, sink=sink,
                          max_bytes=max_bytes, timeout=timeout, redirects=2)


_default_transport = PublicTransport()


def transport_for(app):
    return getattr(app.state, "external_transport", _default_transport)
