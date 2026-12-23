#!/usr/bin/env python3
"""Minimal mock RFB server for manual / GUI smoke testing.

Speaks RFB 3.8 with the None security type, serves a small 64x48 solid
frame on every FramebufferUpdateRequest, and logs KEY / PTR / CUT events
to the log file so client input handling can be inspected.

Usage:
    python3 tests/mock_rfb.py [port] [logfile]
    # defaults: port 15900, logfile /tmp/mock_rfb.log

Then create a profile pointing at 127.0.0.1:<port> (no password) and
connect. Example (from the repository root):

    python3 tests/mock_rfb.py 15900 /tmp/mock_rfb.log &
    glintvnc-app --profile <your-mock-profile> --connect
"""

import socket
import struct
import sys
import threading

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 15900
LOG_PATH = sys.argv[2] if len(sys.argv) > 2 else "/tmp/mock_rfb.log"
LOG = open(LOG_PATH, "a", buffering=1)


def rd(c, n):
    buf = b""
    while len(buf) < n:
        chunk = c.recv(n - len(buf))
        if not chunk:
            raise EOFError
        buf += chunk
    return buf


def handle(c):
    try:
        c.sendall(b"RFB 003.008\n")
        rd(c, 12)  # client version
        c.sendall(bytes([1, 1]))  # 1 security type: None (1)
        rd(c, 1)  # chosen security type
        c.sendall(struct.pack(">I", 0))  # SecurityResult: OK
        rd(c, 1)  # ClientInit (shared flag)
        name = b"mock-rfb"
        # ServerInit: width, height, server-pixel-format (16 bytes), name len, name
        pf = bytes([32, 24, 0, 1]) + struct.pack(">HHH", 255, 255, 255) + bytes([16, 8, 0]) + b"\x00\x00\x00"
        c.sendall(struct.pack(">HH", 64, 48) + pf + struct.pack(">I", len(name)) + name)
        LOG.write("HANDSHAKE ok\n")
        while True:
            t = rd(c, 1)[0]
            if t == 0:  # SetPixelFormat
                rd(c, 19)
            elif t == 2:  # SetEncodings
                h = rd(c, 3)
                n = struct.unpack(">H", h[1:3])[0]
                rd(c, 4 * n)
                LOG.write(f"SETENCODINGS n={n}\n")
            elif t == 3:  # FramebufferUpdateRequest -> send one Raw rect
                rd(c, 9)
                px = bytes([200, 100, 50, 255]) * (64 * 48)
                upd = (
                    struct.pack(">BxH", 0, 1)
                    + struct.pack(">HHHHi", 0, 0, 64, 48, 0)
                    + px
                )
                c.sendall(upd)
            elif t == 4:  # KeyEvent
                d = rd(c, 7)
                LOG.write(f"KEY down={d[0]} keysym=0x{struct.unpack('>I', d[3:7])[0]:x}\n")
            elif t == 5:  # PointerEvent
                d = rd(c, 5)
                LOG.write(
                    f"PTR mask={d[0]} x={int.from_bytes(d[1:3], 'big')} "
                    f"y={int.from_bytes(d[3:5], 'big')}\n"
                )
            elif t == 6:  # ClientCutText
                h = rd(c, 7)
                n = struct.unpack(">I", h[3:7])[0]
                rd(c, n)
                LOG.write(f"CUT len={n}\n")
            else:
                LOG.write(f"UNKNOWN {t}\n")
                break
    except (EOFError, ConnectionResetError, BrokenPipeError):
        LOG.write("client disconnected\n")
    finally:
        c.close()


def main():
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", PORT))
    srv.listen(5)
    LOG.write(f"LISTEN {PORT}\n")
    while True:
        c, _ = srv.accept()
        threading.Thread(target=handle, args=(c,), daemon=True).start()


if __name__ == "__main__":
    main()
