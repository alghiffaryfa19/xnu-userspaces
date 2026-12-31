#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Linux AF_BLUETOOTH HCI_CHANNEL_USER <-> ikernel --bluetooth-socket H4 bridge.

Exposes the Linux host's physical Bluetooth controller (e.g. WCN7850 hci0 on
Xiaomi Pad 6S Pro) directly to macOS bluetoothd via ikernel's H4 virtual HCI
Unix socket. Requires CAP_NET_ADMIN / root or Bluetooth HCI user-channel access.

Usage:
  bt-bridge.py <bt.sock> [hci_index]
"""
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import time

AF_BLUETOOTH = 31
BTPROTO_HCI = 1
HCI_CHANNEL_USER = 1

_stop = False


def _on_signal(_sig, _frame):
    global _stop
    _stop = True


def open_hci_user(hci_idx: int) -> socket.socket:
    # HCI_CHANNEL_USER requires the adapter to be DOWN (not owned by BlueZ)
    subprocess.run(["btmgmt", "--index", str(hci_idx), "power", "off"], capture_output=True, timeout=4)
    subprocess.run(["hciconfig", f"hci{hci_idx}", "down"], capture_output=True, timeout=4)
    time.sleep(0.2)
    s = socket.socket(AF_BLUETOOTH, socket.SOCK_RAW | socket.SOCK_CLOEXEC, BTPROTO_HCI)
    # struct sockaddr_hci { sa_family_t hci_family; unsigned short hci_dev; unsigned short hci_channel; }
    addr = struct.pack("<HHH", AF_BLUETOOTH, hci_idx, HCI_CHANNEL_USER)
    s.bind(addr)
    s.setblocking(False)
    return s


def read_h4_packet(sock: socket.socket) -> bytes:
    """Read one complete HCI H4 packet from a stream Unix socket."""
    def recv_exact(n: int) -> bytes:
        buf = bytearray()
        while len(buf) < n:
            chunk = sock.recv(n - len(buf))
            if not chunk:
                raise EOFError("peer closed")
            buf.extend(chunk)
        return bytes(buf)

    ptype = recv_exact(1)
    t = ptype[0]
    if t == 0x01:  # HCI Command: 2-byte opcode + 1-byte param len
        hdr = recv_exact(3)
        plen = hdr[2]
        return ptype + hdr + (recv_exact(plen) if plen else b"")
    if t == 0x02:  # ACL Data: 2-byte handle + 2-byte len
        hdr = recv_exact(4)
        plen = struct.unpack("<H", hdr[2:4])[0]
        return ptype + hdr + (recv_exact(plen) if plen else b"")
    if t == 0x03:  # SCO Data: 2-byte handle + 1-byte len
        hdr = recv_exact(3)
        plen = hdr[2]
        return ptype + hdr + (recv_exact(plen) if plen else b"")
    if t == 0x04:  # HCI Event: 1-byte event code + 1-byte len
        hdr = recv_exact(2)
        plen = hdr[1]
        return ptype + hdr + (recv_exact(plen) if plen else b"")
    if t == 0x05:  # ISO Data: 2-byte handle + 2-byte len (14-bit)
        hdr = recv_exact(4)
        plen = struct.unpack("<H", hdr[2:4])[0] & 0x3FFF
        return ptype + hdr + (recv_exact(plen) if plen else b"")
    return ptype


def bridge_session(conn: socket.socket, hci_idx: int) -> None:
    hci = None
    try:
        hci = open_hci_user(hci_idx)
        print(f"bt-bridge: bound hci{hci_idx} (HCI_CHANNEL_USER) -> ikernel", flush=True)
        conn.setblocking(True)
        while not _stop:
            rlist, _, _ = select.select([conn, hci], [], [], 0.5)
            if hci in rlist:
                try:
                    pkt = hci.recv(4096)
                    if pkt:
                        conn.sendall(pkt)
                except BlockingIOError:
                    pass
            if conn in rlist:
                pkt = read_h4_packet(conn)
                if pkt:
                    hci.send(pkt)
    except EOFError:
        pass
    except OSError as e:
        print(f"bt-bridge: hci{hci_idx} bridge error: {e}", flush=True)
    finally:
        if hci is not None:
            try:
                hci.close()
            except OSError:
                pass
        # Restore adapter to Linux BlueZ cleanly
        subprocess.run(["hciconfig", f"hci{hci_idx}", "up"], capture_output=True, timeout=4)


def main() -> int:
    if len(sys.argv) < 2:
        print(f"Usage: {sys.argv[0]} <bt.sock> [hci_index]", file=sys.stderr)
        return 2
    sock_path = sys.argv[1]
    hci_idx = int(sys.argv[2]) if len(sys.argv) >= 3 else 0
    signal.signal(signal.SIGTERM, _on_signal)
    signal.signal(signal.SIGINT, _on_signal)

    os.makedirs(os.path.dirname(os.path.abspath(sock_path)), exist_ok=True)
    try:
        os.unlink(sock_path)
    except FileNotFoundError:
        pass
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(sock_path)
    os.chmod(sock_path, 0o660)
    srv.listen(4)
    srv.settimeout(1.0)
    print(f"bt-bridge: listening on {sock_path} for hci{hci_idx}", flush=True)
    try:
        while not _stop:
            try:
                conn, _ = srv.accept()
            except socket.timeout:
                continue
            print("bt-bridge: ikernel bluetoothd connected", flush=True)
            try:
                bridge_session(conn, hci_idx)
            finally:
                try:
                    conn.close()
                except OSError:
                    pass
    finally:
        try:
            srv.close()
        except OSError:
            pass
        try:
            os.unlink(sock_path)
        except OSError:
            pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
