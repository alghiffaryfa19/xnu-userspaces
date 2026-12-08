#!/usr/bin/env python3
"""Pack NativeAdrenoMetal.bundle into an OneiOS NGPUADD2 sidecar + .cdhashes list.

Automatically re-signs any thin 64-bit Mach-O whose LC_CODE_SIGNATURE uses != 4 KiB pages
(OneiOS's hosted kernel runs 4 KiB pages, so macOS codesign's default 16 KiB pages are
rejected by AMFI with 'unsuitable CT policy 0'). Byte-for-byte compatible with
`oneios-tool ios sign` (`OneiOS/tools/oneios-tool/crates/oneios-ios/src/sign.rs`).
"""
import hashlib
import os
import pathlib
import shutil
import struct
import sys
import zlib

MH_MAGIC_64 = 0xFEEDFACF
MH_EXECUTE = 2
LC_SEGMENT_64 = 0x19
LC_CODE_SIGNATURE = 0x1D
CSMAGIC_EMBEDDED_SIGNATURE = 0xFADE0CC0
CSMAGIC_CODEDIRECTORY = 0xFADE0C02
CSMAGIC_REQUIREMENTS = 0xFADE0C01
CSMAGIC_BLOBWRAPPER = 0xFADE0B01
CS_ADHOC = 0x2
CS_EXECSEG_MAIN_BINARY = 0x1
PAGE_SHIFT = 12
PAGE = 1 << PAGE_SHIFT


def _blob(magic: int, body: bytes) -> bytes:
    return struct.pack(">II", magic, 8 + len(body)) + body


def _build_sig_4k(code: bytes, identifier: str, text_off: int, text_size: int, filetype: int) -> tuple[bytes, str]:
    limit = len(code)
    ident = identifier.encode("utf-8") + b"\x00"
    req_blob = _blob(CSMAGIC_REQUIREMENTS, struct.pack(">I", 0))
    n_special = 2  # SLOT_REQUIREMENTS = 2
    n_code = (limit + PAGE - 1) // PAGE
    header = 88
    hash_offset = header + len(ident) + 32 * n_special

    # Special slots in reverse order: slot 2 (requirements), slot 1 (empty)
    slots = hashlib.sha256(req_blob).digest() + (b"\x00" * 32)
    pages = bytearray()
    for off in range(0, limit, PAGE):
        pages += hashlib.sha256(code[off : off + PAGE]).digest()

    length = hash_offset + 32 * n_code
    exec_flags = CS_EXECSEG_MAIN_BINARY if filetype == MH_EXECUTE else 0
    cd = bytearray()
    cd += struct.pack(
        ">IIIIIIIII",
        CSMAGIC_CODEDIRECTORY,
        length,
        0x20400,
        CS_ADHOC,
        hash_offset,
        header,
        n_special,
        n_code,
        limit,
    )
    cd += bytes([32, 2, 0, PAGE_SHIFT])
    cd += struct.pack(">IIII", 0, 0, 0, 0)
    cd += struct.pack(">QQQQ", 0, text_off, text_size, exec_flags)
    cd += ident
    cd += slots
    cd += pages
    assert len(cd) == length
    cd_bytes = bytes(cd)
    cdhash = hashlib.sha256(cd_bytes).digest()[:20].hex()

    parts = [
        (0, cd_bytes),
        (2, req_blob),
        (0x10000, _blob(CSMAGIC_BLOBWRAPPER, b"")),
    ]
    at = 12 + 8 * len(parts)
    index = bytearray()
    body = bytearray()
    for kind, part in parts:
        index += struct.pack(">II", kind, at + len(body))
        body += part
    sig = struct.pack(">III", CSMAGIC_EMBEDDED_SIGNATURE, at + len(body), len(parts)) + bytes(index) + bytes(body)
    return sig, cdhash


def resign_macho_4k(data: bytes, identifier: str) -> tuple[bytes, str]:
    buf = bytearray(data)
    if len(buf) < 32 or struct.unpack_from("<I", buf, 0)[0] != MH_MAGIC_64:
        raise RuntimeError("Not a 64-bit thin Mach-O")
    filetype = struct.unpack_from("<I", buf, 12)[0]
    ncmds = struct.unpack_from("<I", buf, 16)[0]
    off = 32
    text_off = text_size = 0
    linkedit_cmd_off = None
    linkedit_fileoff = 0
    sig_cmd_off = None
    sig_off = 0
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", buf, off)
        if cmd == LC_SEGMENT_64:
            segname = buf[off + 8 : off + 24].split(b"\x00", 1)[0].decode("ascii", "ignore")
            vmsize, fileoff, filesize = struct.unpack_from("<QQQ", buf, off + 32)
            if segname == "__TEXT":
                text_off, text_size = fileoff, filesize
            elif segname == "__LINKEDIT":
                linkedit_cmd_off = off
                linkedit_fileoff = fileoff
        elif cmd == LC_CODE_SIGNATURE:
            sig_cmd_off = off
            sig_off, _sig_size = struct.unpack_from("<II", buf, off + 8)
        off += cmdsize
    if sig_cmd_off is None or linkedit_cmd_off is None:
        raise RuntimeError("Mach-O missing LC_CODE_SIGNATURE or __LINKEDIT")

    # Truncate existing signature at sig_off
    buf = buf[:sig_off]
    sig0, _ = _build_sig_4k(bytes(buf), identifier, text_off, text_size, filetype)
    room = (len(sig0) + 8 + 15) & ~15

    # Patch LC_CODE_SIGNATURE.datasize and __LINKEDIT filesize/vmsize
    struct.pack_into("<I", buf, sig_cmd_off + 12, room)
    new_le_filesize = (sig_off + room) - linkedit_fileoff
    new_le_vmsize = (new_le_filesize + 16383) & ~16383
    struct.pack_into("<Q", buf, linkedit_cmd_off + 32, new_le_vmsize)
    struct.pack_into("<Q", buf, linkedit_cmd_off + 48, new_le_filesize)

    # Recompute signature over patched Mach-O header + code
    sig, cdhash = _build_sig_4k(bytes(buf), identifier, text_off, text_size, filetype)
    assert len(sig) <= room
    buf += sig + b"\x00" * (room - len(sig))
    return bytes(buf), cdhash


def macho_info(data: bytes) -> tuple[int, str] | None:
    if len(data) < 32 or struct.unpack_from("<I", data, 0)[0] != MH_MAGIC_64:
        return None
    ncmds = struct.unpack_from("<I", data, 16)[0]
    off = 32
    sig_off = sig_size = 0
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", data, off)
        if cmd == LC_CODE_SIGNATURE:
            sig_off, sig_size = struct.unpack_from("<II", data, off + 8)
            break
        off += cmdsize
    if not sig_off or not sig_size:
        return None
    sb = data[sig_off : sig_off + sig_size]
    magic, _length, count = struct.unpack_from(">III", sb, 0)
    if magic != CSMAGIC_EMBEDDED_SIGNATURE:
        return None
    for i in range(count):
        _st, bo = struct.unpack_from(">II", sb, 12 + i * 8)
        bm, bl = struct.unpack_from(">II", sb, bo)
        if bm == CSMAGIC_CODEDIRECTORY:
            cd = sb[bo : bo + bl]
            ps = cd[39]
            cdhash = hashlib.sha256(cd).digest()[:20].hex()
            return ps, cdhash
    return None


def pad8(b: bytes) -> bytes:
    rem = len(b) % 8
    return b if rem == 0 else b + b"\x00" * (8 - rem)


def main() -> int:
    if len(sys.argv) < 3:
        print(f"Usage: {sys.argv[0]} <NativeAdrenoMetal.bundle> <output_gpuaddon> [target_line]", file=sys.stderr)
        return 2

    bundle = pathlib.Path(sys.argv[1]).resolve()
    out_path = pathlib.Path(sys.argv[2]).resolve()
    target_line = sys.argv[3] if len(sys.argv) >= 4 else "iPhone18,2 24B156"

    if not bundle.is_dir() or not bundle.name.endswith(".bundle"):
        raise SystemExit(f"Not a .bundle directory: {bundle}")
    bundle_stem = bundle.name[:-7]

    # Remove macOS _CodeSignature bundle seal (not used by OneiOS dyld, causes AMFI CT policy errors)
    cs_dir = bundle / "_CodeSignature"
    if cs_dir.exists():
        shutil.rmtree(cs_dir)

    # Ensure oneios-target exists inside the bundle so xnuhost validates the build id
    (bundle / "oneios-target").write_text(target_line.strip() + "\n", encoding="utf-8")

    files: list[tuple[str, int, bytes]] = []
    cdhashes: list[tuple[str, str]] = []
    for root, dirs, names in os.walk(bundle):
        dirs.sort()
        names.sort()
        rel_dir = pathlib.Path(root).relative_to(bundle)
        for name in names:
            p = pathlib.Path(root) / name
            rel = name if str(rel_dir) == "." else f"{rel_dir.as_posix()}/{name}"
            mode = p.stat().st_mode & 0o777
            data = p.read_bytes()
            info = macho_info(data)
            if info is not None:
                ps, cdh = info
                if ps != PAGE_SHIFT:
                    ident = f"com.unixnu.{bundle_stem.lower()}"
                    data, cdh = resign_macho_4k(data, ident)
                    p.write_bytes(data)
                    print(f"Re-signed {rel} with 4 KiB pages (was {1<<ps} B): CDHash {cdh}")
                cdhashes.append((cdh, f"addons/{bundle_stem}.bundle/{rel}"))
            files.append((f"addons/{bundle_stem}.bundle/{rel}", mode, data))
    files.append((f"addons/{bundle_stem}.publish", 0o644, b"1\n"))

    body = bytearray()
    for rel_name, mode, data in files:
        enc_name = rel_name.encode("utf-8") + b"\x00"
        packed = zlib.compress(data, 9)
        body += struct.pack("<IIQQ", len(enc_name), mode, len(data), len(packed))
        body += pad8(enc_name)
        body += pad8(packed)

    total = 24 + len(body)
    blob = b"NGPUADD2" + struct.pack("<IIQ", len(files), 0, total) + bytes(body)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    cdh_path = pathlib.Path(str(out_path) + ".cdhashes")
    cdh_text = "".join(f"{h} {n}\n" for h, n in cdhashes)
    cdh_path.write_text(cdh_text, encoding="utf-8")

    print(f"Packed {out_path}: {len(files)} files, {len(blob)} bytes")
    print(f"CDHashes ({cdh_path}):")
    for h, n in cdhashes:
        print(f"  {h}  {n}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
