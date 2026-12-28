#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Linux Qualcomm Iris V4L2 / FFmpeg Hardware Video Decoder Bridge for iDroid VideoToolbox.

Listens on <idroid-home>/avc.sock and speaks iDroid's AvcProtocol (big-endian u32 framing):
  - Admission byte: 0x80 | AVC(1) | HEVC(2) | VP9(8) | AV1(16) | SURFACES(64) = 0xDB
  - Session header: magic ('IAV1'/'IHV1'/'IVP9'/'IAO1' | optional bit31 surfaces),
    width, height, codec config (SPS/PPS/VPS for H.264/HEVC, config record for VP9/AV1).
  - Streams Annex-B (H.264/HEVC) or IVF (VP9/AV1) into ffmpeg (Qualcomm Iris V4L2 M2M
    h264_v4l2m2m / hevc_v4l2m2m / vp9_v4l2m2m with automatic SW/libdav1d fallback)
    and returns tight NV12 frames to macOS VideoToolbox.
"""
import os
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time

MAGIC_AVC = 0x49415631   # 'IAV1'
MAGIC_HEVC = 0x49485631  # 'IHV1'
MAGIC_VP9 = 0x49565039   # 'IVP9'
MAGIC_AV1 = 0x49414F31   # 'IAO1'
ADMISSION_BYTE = bytes([0x80 | 1 | 2 | 8 | 16])  # AVC | HEVC | VP9 | AV1 (inline NV12; no surface FD mode)
MAX_SAMPLE = 4 * 1024 * 1024


def recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError("peer closed")
        buf.extend(chunk)
    return bytes(buf)


def recv_u32(sock: socket.socket) -> int:
    return struct.unpack(">I", recv_exact(sock, 4))[0]


def send_u32(sock: socket.socket, val: int) -> None:
    sock.sendall(struct.pack(">I", val & 0xFFFFFFFF))


def read_param_nalu(sock: socket.socket) -> bytes:
    n = recv_u32(sock)
    if n > 65536:
        raise ValueError(f"oversized parameter set: {n}")
    data = recv_exact(sock, n) if n else b""
    if data and not (data.startswith(b"\x00\x00\x01") or data.startswith(b"\x00\x00\x00\x01")):
        data = b"\x00\x00\x00\x01" + data
    return data


def ivf_header(fourcc: bytes, width: int, height: int) -> bytes:
    return struct.pack(
        "<4sHH4sHHIIII",
        b"DKIF", 0, 32, fourcc, width, height, 60, 1, 0, 0,
    )


def ivf_frame(payload: bytes, pts: int) -> bytes:
    return struct.pack("<IQ", len(payload), pts) + payload


def has_v4l2_iris() -> bool:
    return os.path.exists("/dev/video17") or any(
        os.path.exists(f"/dev/video{i}") for i in range(16, 36)
    )


class FfmpegDecoder:
    """Streaming Annex-B / IVF -> tight NV12 decoder backed by Qualcomm Iris V4L2 M2M (or SW fallback)."""

    def __init__(self, codec: str, width: int, height: int, init_bytes: bytes):
        self.codec = codec
        self.width = width
        self.height = height
        self.is_ivf = codec in ("vp9", "av1")
        self.frame_bytes = width * height * 3 // 2
        self.proc = None
        self.frames = []
        self.eof = False
        self.pts = 0
        self.lock = threading.Lock()
        self.cond = threading.Condition(self.lock)

        iris = has_v4l2_iris()
        env = os.environ.copy()
        if codec == "h264":
            in_fmt = "h264"
            if iris:
                env["LIBVA_DRIVER_NAME"] = "v4l2"
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD128",
                    "-f", in_fmt, "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "h264_vaapi(iris)"
            else:
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-c:v", "h264", "-f", in_fmt, "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "h264"
        elif codec == "hevc":
            in_fmt = "hevc"
            if iris:
                env["LIBVA_DRIVER_NAME"] = "v4l2"
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD128",
                    "-f", in_fmt, "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "hevc_vaapi(iris)"
            else:
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-c:v", "hevc", "-f", in_fmt, "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "hevc"
        elif codec == "vp9":
            if iris:
                env["LIBVA_DRIVER_NAME"] = "v4l2"
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD128",
                    "-f", "ivf", "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "vp9_vaapi(iris)"
            else:
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-c:v", "vp9", "-f", "ivf", "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "vp9"
        else:
            if iris:
                env["LIBVA_DRIVER_NAME"] = "v4l2"
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD128",
                    "-f", "ivf", "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "av1_vaapi(iris)"
            else:
                cmd = [
                    "ffmpeg", "-hide_banner", "-loglevel", "error",
                    "-fflags", "nobuffer", "-flags", "low_delay",
                    "-c:v", "libdav1d", "-f", "ivf", "-i", "pipe:0",
                    "-vf", f"scale={width}:{height},format=nv12",
                    "-f", "rawvideo", "-pix_fmt", "nv12", "pipe:1",
                ]
                self.decoder_name = "libdav1d"

        p = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
            env=env,
        )
        if init_bytes:
            p.stdin.write(init_bytes)
            p.stdin.flush()
        self.proc = p

        self.reader = threading.Thread(target=self._read_loop, daemon=True)
        self.reader.start()

    def _read_loop(self):
        stdout = self.proc.stdout
        need = self.frame_bytes
        try:
            while True:
                buf = bytearray()
                while len(buf) < need:
                    chunk = stdout.read(need - len(buf))
                    if not chunk:
                        return
                    buf.extend(chunk)
                with self.cond:
                    self.frames.append(bytes(buf))
                    self.cond.notify_all()
        finally:
            with self.cond:
                self.eof = True
                self.cond.notify_all()

    def push(self, au: bytes):
        if self.proc and self.proc.stdin:
            if self.is_ivf:
                self.proc.stdin.write(ivf_frame(au, self.pts))
                self.pts += 1
            else:
                self.proc.stdin.write(au)
            self.proc.stdin.flush()

    def finish_input(self):
        if self.proc and self.proc.stdin:
            try:
                self.proc.stdin.close()
            except OSError:
                pass
            self.proc.stdin = None

    def pop_frame(self, timeout: float):
        deadline = time.monotonic() + timeout
        with self.cond:
            while not self.frames and not self.eof:
                rem = deadline - time.monotonic()
                if rem <= 0:
                    return None
                self.cond.wait(rem)
            if self.frames:
                return self.frames.pop(0)
            return None

    def close(self):
        self.finish_input()
        if self.proc:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=1.0)
            except Exception:
                try:
                    self.proc.kill()
                except Exception:
                    pass
            self.proc = None


def handle_client(conn: socket.socket):
    dec = None
    delivered = 0
    codec = "?"
    try:
        conn.settimeout(10.0)
        conn.sendall(ADMISSION_BYTE)
        magic = recv_u32(conn)
        surfaces = (magic & 0x80000000) != 0
        base_magic = magic & 0x7FFFFFFF
        if base_magic == MAGIC_AVC:
            codec = "h264"
        elif base_magic == MAGIC_HEVC:
            codec = "hevc"
        elif base_magic == MAGIC_VP9:
            codec = "vp9"
        elif base_magic == MAGIC_AV1:
            codec = "av1"
        else:
            print(f"video-bridge: unknown magic 0x{magic:08x}", flush=True)
            return
        width = recv_u32(conn)
        height = recv_u32(conn)
        if width <= 0 or height <= 0 or (width | height) & 1 or width > 4096 or height > 4096:
            print(f"video-bridge: bad dims {width}x{height}", flush=True)
            return
        if codec == "hevc":
            init_bytes = read_param_nalu(conn) + read_param_nalu(conn) + read_param_nalu(conn)
        elif codec == "h264":
            init_bytes = read_param_nalu(conn) + read_param_nalu(conn)
        else:
            cfg_len = recv_u32(conn)
            if cfg_len > 65536:
                raise ValueError(f"oversized config: {cfg_len}")
            if cfg_len:
                _ = recv_exact(conn, cfg_len)
            init_bytes = ivf_header(b"VP90" if codec == "vp9" else b"AV01", width, height)

        dec = FfmpegDecoder(codec, width, height, init_bytes)
        print(
            f"video-bridge: session {codec.upper()} {width}x{height} -> {dec.decoder_name} (surfaces={surfaces})",
            flush=True,
        )
        send_u32(conn, 0)  # 8-bit NV12 ('420v')

        pending_tags = []
        conn.settimeout(300.0)
        while True:
            size = recv_u32(conn)
            if size == 0:
                dec.finish_input()
                while pending_tags:
                    frame = dec.pop_frame(1.5)
                    if frame is None:
                        break
                    tag = pending_tags.pop(0)
                    send_u32(conn, tag)
                    if surfaces:
                        mode = recv_exact(conn, 1)[0]
                        if mode == 0:
                            conn.sendall(frame)
                    else:
                        conn.sendall(frame)
                    delivered += 1
                send_u32(conn, 0)
                send_u32(conn, 0)
                break

            if size > MAX_SAMPLE:
                break
            tag = recv_u32(conn)
            au = recv_exact(conn, size)
            pending_tags.append(tag)
            dec.push(au)

            wait_s = 0.08 if delivered == 0 else 0.005
            while pending_tags:
                frame = dec.pop_frame(wait_s)
                if frame is None:
                    break
                wait_s = 0.0
                out_tag = pending_tags.pop(0)
                send_u32(conn, out_tag)
                if surfaces:
                    mode = recv_exact(conn, 1)[0]
                    if mode == 0:
                        conn.sendall(frame)
                else:
                    conn.sendall(frame)
                delivered += 1
            send_u32(conn, 0)
    except EOFError:
        pass
    except Exception as e:
        print(f"video-bridge: {codec} error after {delivered} frames: {e}", flush=True)
    finally:
        if dec:
            dec.close()
        if delivered:
            print(f"video-bridge: {codec} closed (delivered={delivered} frames)", flush=True)
        try:
            conn.close()
        except OSError:
            pass


def main() -> int:
    if len(sys.argv) < 2:
        print(f"Usage: {sys.argv[0]} <avc.sock>", file=sys.stderr)
        return 2
    if not shutil.which("ffmpeg"):
        print("video-bridge: ffmpeg not installed; hardware video decode disabled", flush=True)
        return 0
    sock_path = sys.argv[1]
    os.makedirs(os.path.dirname(os.path.abspath(sock_path)), exist_ok=True)
    try:
        os.unlink(sock_path)
    except FileNotFoundError:
        pass
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(sock_path)
    os.chmod(sock_path, 0o660)
    srv.listen(8)
    print(f"video-bridge: listening on {sock_path} (iris_v4l2={has_v4l2_iris()})", flush=True)
    try:
        while True:
            conn, _ = srv.accept()
            print("video-bridge: accepted guest decoder connection", flush=True)
            t = threading.Thread(target=handle_client, args=(conn,), daemon=True)
            t.start()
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
