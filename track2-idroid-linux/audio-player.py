#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Plays iOS sound from ikernel's audio link (127.0.0.1:<panel port + 1>) on the Debian host.

The link (upstream iDroid kernel/hostlink.h) sends a 16-byte header
(u32 'IDAU', u32 sample rate, u32 channels, u32 bits per sample) and then interleaved PCM
while something plays. The listener only exists once audiomxd has opened /dev/idroid-audio
(iDroidAudio.driver installed in /Library/Audio/Plug-Ins/HAL), so this keeps retrying.
"""
import os
import shutil
import socket
import struct
import subprocess
import sys
import time

MAGIC = 0x55414449  # 'IDAU'


def player_cmd(rate: int, channels: int, bits: int) -> list[str]:
    fmt = {16: "s16", 24: "s24", 32: "s32"}.get(bits, "s16")
    lat_ms = os.environ.get("IDROID_AUDIO_LATENCY_MS", "200")
    if shutil.which("pw-cat"):
        return ["pw-cat", "--playback", "--raw", "--rate", str(rate), "--channels", str(channels),
                "--format", fmt, "--latency", f"{lat_ms}ms", "-"]
    if shutil.which("pacat"):
        return ["pacat", "--playback", "--raw", f"--rate={rate}", f"--channels={channels}",
                f"--format={fmt}le", f"--latency-msec={lat_ms}"]
    return ["aplay", "-q", "-t", "raw", "-f", f"S{bits}_LE", "-r", str(rate), "-c", str(channels)]


def recv_exact(s: socket.socket, n: int) -> bytes:
    buf = b""
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk:
            raise ConnectionError("closed")
        buf += chunk
    return buf


def main() -> int:
    try:
        os.nice(-10)
    except OSError:
        pass
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 27043
    announced = False
    while True:
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=2)
        except OSError:
            time.sleep(1)
            continue
        proc = None
        try:
            s.settimeout(None)
            magic, rate, channels, bits = struct.unpack("<IIII", recv_exact(s, 16))
            if magic != MAGIC or not rate or not channels or not bits:
                raise ConnectionError("bad header")
            if not announced:
                print(f"idroid-audio: {rate} Hz, {channels} ch, {bits} bit -> host speaker", flush=True)
                announced = True
            proc = subprocess.Popen(player_cmd(rate, channels, bits), stdin=subprocess.PIPE, bufsize=0)
            pcm_bytes = 0
            first_logged = False
            pcm_logged = False
            while True:
                data = s.recv(65536)
                if not data:
                    break
                pcm_bytes += len(data)
                if not first_logged:
                    peak = max((abs(v) for v in struct.unpack(f"<{len(data)//2}h", data[:len(data)-(len(data)%2)])), default=0)
                    print(f"idroid-audio: first PCM chunk ({len(data)} bytes, peak={peak})", flush=True)
                    first_logged = True
                if not pcm_logged and any(b != 0 for b in data):
                    peak = max((abs(v) for v in struct.unpack(f"<{len(data)//2}h", data[:len(data)-(len(data)%2)])), default=0)
                    print(f"idroid-audio: playing non-zero PCM (peak={peak}, total={pcm_bytes} bytes)", flush=True)
                    pcm_logged = True
                proc.stdin.write(data)
                proc.stdin.flush()
        except (OSError, ConnectionError, BrokenPipeError):
            pass
        finally:
            s.close()
            if proc:
                try:
                    proc.stdin.close()
                except OSError:
                    pass
                proc.terminate()
        time.sleep(0.5)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(0)
