#!/usr/bin/env python3
"""Patch NativeAdrenoMetal Mach-O for arm64e PAC compatibility with Rust codegen:

1. Rewrite unauthenticated `blr x0..x29` -> `bl _nmb_pac_call_x0..x29` (strips PAC before
   indirect call; NEVER touches `br xN` internal switch jump tables where x16 may be live!).
2. Redirect `bl` / `b` calls to `__auth_stubs` for C-runtime callback registrations
   (`_pthread_create`, `__tlv_atexit`, `_atexit`, `___cxa_atexit`,
    `__dyld_register_func_for_add_image`, `__Unwind_Backtrace`) -> `_nmb_pac_*` wrappers
   in `RustPacBoundary.c` (which strip-then-sign the callback pointer with IA/0).
"""
import pathlib
import struct
import sys

LC_SYMTAB = 0x2
LC_DYSYMTAB = 0xB
LC_SEGMENT_64 = 0x19

CALLBACK_MAP = {
    "_pthread_create": "_nmb_pac_pthread_create",
    "__tlv_atexit": "_nmb_pac_tlv_atexit",
    "_atexit": "_nmb_pac_atexit",
    "___cxa_atexit": "_nmb_pac_cxa_atexit",
    "__dyld_register_func_for_add_image": "_nmb_pac_dyld_register_func_for_add_image",
    "__Unwind_Backtrace": "_nmb_pac_Unwind_Backtrace",
}


def main() -> int:
    if len(sys.argv) != 2:
        print(f"Usage: {sys.argv[0]} <NativeAdrenoMetal>", file=sys.stderr)
        return 2

    path = pathlib.Path(sys.argv[1])
    buf = bytearray(path.read_bytes())
    ncmds = struct.unpack_from("<I", buf, 16)[0]
    off = 32
    symoff = nsyms = stroff = 0
    indirectsymoff = 0
    text_addr = text_size = text_foff = 0
    stub_sections = []
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", buf, off)
        if cmd == LC_SYMTAB:
            symoff, nsyms, stroff, _ = struct.unpack_from("<IIII", buf, off + 8)
        elif cmd == LC_DYSYMTAB:
            indirectsymoff = struct.unpack_from("<I", buf, off + 56)[0]
        elif cmd == LC_SEGMENT_64:
            nsects = struct.unpack_from("<I", buf, off + 64)[0]
            soff = off + 72
            for _ in range(nsects):
                sname = buf[soff : soff + 16].split(b"\x00", 1)[0].decode("ascii", "ignore")
                if sname == "__text":
                    text_addr, text_size, text_foff = struct.unpack_from("<QQI", buf, soff + 32)
                elif sname in ("__auth_stubs", "__stubs"):
                    addr, size = struct.unpack_from("<QQ", buf, soff + 32)
                    idx, stride = struct.unpack_from("<II", buf, soff + 68)
                    if stride:
                        stub_sections.append((addr, size, idx, stride))
                soff += 80
        off += cmdsize

    trampolines: dict[int, int] = {}
    wrappers: dict[str, int] = {}
    pac_min = None
    pac_max = None
    for i in range(nsyms):
        n_strx, _n_type, n_sect, _n_desc, n_value = struct.unpack_from("<IBBHQ", buf, symoff + i * 16)
        if n_sect == 1 and n_value > 0:
            end = buf.index(b"\x00", stroff + n_strx)
            name = buf[stroff + n_strx : end].decode("ascii", "ignore")
            if name.startswith("_nmb_pac_call_x"):
                reg = int(name[len("_nmb_pac_call_x") :])
                trampolines[reg] = n_value
            if name in CALLBACK_MAP.values():
                wrappers[name] = n_value
            if name.startswith("_nmb_pac_"):
                pac_min = n_value if pac_min is None else min(pac_min, n_value)
                pac_max = n_value if pac_max is None else max(pac_max, n_value)

    if len(trampolines) != 30:
        raise SystemExit(f"Expected 30 _nmb_pac_call_x0..x29 trampolines, found {len(trampolines)}")

    # Map stub_addr -> wrapper_addr
    stub_redirects: dict[int, tuple[int, str]] = {}
    for addr, size, idx, stride in stub_sections:
        for i in range(size // stride):
            sym_idx = struct.unpack_from("<I", buf, indirectsymoff + (idx + i) * 4)[0]
            if sym_idx >= nsyms:
                continue
            n_strx = struct.unpack_from("<I", buf, symoff + sym_idx * 16)[0]
            end = buf.index(b"\x00", stroff + n_strx)
            name = buf[stroff + n_strx : end].decode("ascii", "ignore")
            if name in CALLBACK_MAP:
                wname = CALLBACK_MAP[name]
                if wname in wrappers:
                    stub_redirects[addr + i * stride] = (wrappers[wname], name)

    # Skip RustPacBoundary.c functions themselves [pac_min .. pac_max + 0x200)
    skip_lo = pac_min
    skip_hi = pac_max + 0x200

    blr_patched = 0
    cb_patched = 0
    for delta in range(0, text_size, 4):
        pc = text_addr + delta
        if skip_lo <= pc < skip_hi:
            continue
        foff = text_foff + delta
        insn = struct.unpack_from("<I", buf, foff)[0]

        # 1. Unauthenticated blr x0..x29 -> bl _nmb_pac_call_xN (NEVER touch br xN jump tables!)
        if (insn & 0xFFFFFC1F) == 0xD63F0000:
            rn = (insn >> 5) & 31
            if rn <= 29:
                target = trampolines[rn]
                rel = (target - pc) >> 2
                if rel < -(1 << 25) or rel >= (1 << 25):
                    raise SystemExit(f"Branch out of ±128 MiB range at 0x{pc:x} -> 0x{target:x}")
                struct.pack_into("<I", buf, foff, 0x94000000 | (rel & 0x03FFFFFF))
                blr_patched += 1
                continue

        # 2. Direct bl/b to C-runtime callback stub -> _nmb_pac_* wrapper
        op = insn & 0xFC000000
        if op in (0x94000000, 0x14000000):
            imm = insn & 0x03FFFFFF
            if imm & (1 << 25):
                imm -= 1 << 26
            tgt = pc + (imm << 2)
            if tgt in stub_redirects:
                waddr, _name = stub_redirects[tgt]
                rel = (waddr - pc) >> 2
                struct.pack_into("<I", buf, foff, op | (rel & 0x03FFFFFF))
                cb_patched += 1

    path.write_bytes(bytes(buf))
    print(f"Patched {path}: {blr_patched} blr -> _nmb_pac_call_xN, {cb_patched} callback stubs -> _nmb_pac_*")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
