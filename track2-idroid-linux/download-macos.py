#!/usr/bin/env python3
"""Download only the macOS 27.2.1 (26B131, UniversalMac) IPSW members needed by iDroid fwprep
from Apple's CDN using HTTP Range requests (resumable, CRC32-verified).
Includes both MacBook Pro 14" PROLED XDR (j714sap) and MacBook Air M1 (j313ap) DeviceTrees.
"""
import io
import pathlib
import struct
import sys
import urllib.request
import zipfile
import zlib

URL_IPSW = (
    "https://updates.cdn-apple.com/2026FallFCS/c202a724-db7e-4d56-917b-110aa0226507/"
    "UniversalMac_27.2.1_26B131_Restore.ipsw"
)
MEMBERS = [
    ("Firmware/all_flash/DeviceTree.j714sap.im4p", "DeviceTree.j714sap.im4p"),
    ("Firmware/all_flash/DeviceTree.j313ap.im4p", "DeviceTree.j313ap.im4p"),
    ("141-12233-179.dmg", "141-12233-179.dmg"),
    ("141-12293-176.dmg.aea", "141-12293-176.dmg.aea"),
    ("141-12228-174.dmg.aea", "141-12228-174.dmg.aea"),
]


class HttpRangeFile(io.RawIOBase):
    def __init__(self, url: str):
        self.url = url
        self.pos = 0
        req = urllib.request.Request(url, method="HEAD")
        with urllib.request.urlopen(req, timeout=30) as resp:
            self.size = int(resp.headers["Content-Length"])

    def readable(self):
        return True

    def seekable(self):
        return True

    def seek(self, offset, whence=io.SEEK_SET):
        if whence == io.SEEK_SET:
            self.pos = offset
        elif whence == io.SEEK_CUR:
            self.pos += offset
        elif whence == io.SEEK_END:
            self.pos = self.size + offset
        return self.pos

    def tell(self):
        return self.pos

    def read(self, size=-1):
        if size == 0 or self.pos >= self.size:
            return b""
        end = self.size - 1 if size < 0 else min(self.size - 1, self.pos + size - 1)
        req = urllib.request.Request(self.url, headers={"Range": f"bytes={self.pos}-{end}"})
        with urllib.request.urlopen(req, timeout=60) as resp:
            data = resp.read()
        self.pos += len(data)
        return data

    def readinto(self, b):
        data = self.read(len(b))
        n = len(data)
        b[:n] = data
        return n


def download_member(zf: zipfile.ZipFile, zip_name: str, url: str, data_offset: int, comp_size: int, comp_type: int, expected_crc: int, out_path: pathlib.Path):
    if comp_type == zipfile.ZIP_DEFLATED:
        if out_path.exists():
            crc = zlib.crc32(out_path.read_bytes()) & 0xFFFFFFFF
            if crc == expected_crc:
                print(f"Already exists: {out_path.name}", flush=True)
                return
        print(f"Downloading & inflating {out_path.name} ({comp_size / (1024*1024):.2f} MiB compressed)...", flush=True)
        data = zf.read(zip_name)
        crc = zlib.crc32(data) & 0xFFFFFFFF
        if crc != expected_crc:
            raise RuntimeError(f"CRC32 mismatch for {out_path.name}: got 0x{crc:08x}, expected 0x{expected_crc:08x}")
        out_path.write_bytes(data)
        print(f"Verified {out_path.name} (CRC32 0x{crc:08x})", flush=True)
        return
    if out_path.exists() and comp_type == zipfile.ZIP_STORED and out_path.stat().st_size == comp_size:
        print(f"Already exists: {out_path.name} ({comp_size} bytes)", flush=True)
        return
    if comp_type != zipfile.ZIP_STORED:
        raise RuntimeError(f"Unsupported zip method {comp_type} for {out_path.name}")

    part = out_path.with_suffix(out_path.suffix + ".part")
    have = part.stat().st_size if part.exists() else 0
    if have > comp_size:
        have = 0
        part.unlink()

    chunk_size = 16 * 1024 * 1024  # 16 MiB chunks
    print(f"Downloading {out_path.name}: {comp_size / (1024*1024):.1f} MiB (resume from {have / (1024*1024):.1f} MiB)", flush=True)
    mode = "r+b" if have > 0 else "wb"
    with open(part, mode) as f:
        if have > 0:
            f.seek(have)
        while have < comp_size:
            end = min(comp_size, have + chunk_size) - 1
            for attempt in range(1, 11):
                try:
                    req = urllib.request.Request(
                        url,
                        headers={"Range": f"bytes={data_offset + have}-{data_offset + end}"},
                    )
                    with urllib.request.urlopen(req, timeout=120) as resp:
                        while True:
                            buf = resp.read(1024 * 1024)
                            if not buf:
                                break
                            f.write(buf)
                            have += len(buf)
                    break
                except Exception as exc:
                    print(f"  retry {attempt}/10 after error at {have // (1024*1024)} MiB: {exc}", flush=True)
                    f.seek(have)
                    if attempt == 10:
                        raise
            pct = (have * 100.0) / comp_size
            print(f"  {out_path.name}: {pct:.1f}% ({have // (1024*1024)}/{comp_size // (1024*1024)} MiB)", flush=True)

    crc = 0
    with open(part, "rb") as f:
        while True:
            buf = f.read(4 * 1024 * 1024)
            if not buf:
                break
            crc = zlib.crc32(buf, crc)
    crc &= 0xFFFFFFFF
    if crc != expected_crc:
        raise RuntimeError(f"CRC32 mismatch for {out_path.name}: got 0x{crc:08x}, expected 0x{expected_crc:08x}")
    part.rename(out_path)
    print(f"Verified {out_path.name} (CRC32 0x{crc:08x})", flush=True)


def main() -> int:
    out_dir = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "work/idroid-mac/firmware")
    out_dir.mkdir(parents=True, exist_ok=True)

    print("Reading macOS 27.2.1 UniversalMac IPSW zip directory from Apple CDN...", flush=True)
    rf = HttpRangeFile(URL_IPSW)
    zf = zipfile.ZipFile(rf)

    for zip_name, out_name in MEMBERS:
        info = zf.getinfo(zip_name)
        rf.seek(info.header_offset)
        lh = rf.read(30)
        sig, _, _, _, _, _, _, _, _, nlen, xlen = struct.unpack("<IHHHHHIIIHH", lh)
        if sig != 0x04034B50:
            raise RuntimeError(f"Bad local header signature for {zip_name}")
        data_offset = info.header_offset + 30 + nlen + xlen
        download_member(zf, zip_name, URL_IPSW, data_offset, info.compress_size, info.compress_type, info.CRC, out_dir / out_name)

    print("All macOS 27.2.1 firmware members downloaded and verified.", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
