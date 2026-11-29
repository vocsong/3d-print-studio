"""Only loaded in the E2E Uvicorn process. Reject outbound Python sockets/DNS."""

import sys


def loopback_only(event, args):
    host = None
    if event == 'socket.connect' or event == 'socket.sendto':
        address = args[-1]
        if isinstance(address, tuple):
            host = address[0]
    elif event in {'socket.getaddrinfo', 'socket.gethostbyname', 'socket.gethostbyaddr', 'socket.getnameinfo'}:
        host = args[0][0] if event == 'socket.getnameinfo' else args[0]
        if host is None:  # local bind via getaddrinfo
            return
    if host is not None and host not in {'127.0.0.1', '::1'}:
        print('STUDIO_E2E_EGRESS_BLOCKED', file=sys.stderr, flush=True)
        raise PermissionError('Studio E2E permits only numeric loopback.')


sys.addaudithook(loopback_only)
print('STUDIO_E2E_LOOPBACK_ONLY', file=sys.stderr, flush=True)
