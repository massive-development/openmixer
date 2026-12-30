#!/usr/bin/env python3
"""Checks release binaries against the system they will run on (issue #455).

Three subcommands, stdlib only so they run on Linux, Windows and macOS CI runners:

  pe-imports FILE...        print every DLL each PE file imports
  verify-pe FILE...         fail if a release executable or its bundled DLLs import a Visual C++
                            runtime DLL that is not shipped; warn about other DLLs that are
                            neither shipped, a known Windows system DLL nor an API set. Pass the
                            DLLs shipped beside the executable with --shipped NAME or
                            --shipped-dir DIR (all *.dll in it).
  macho-min-os FILE         lowest macOS version a Mach-O file is built for (LC_BUILD_VERSION /
                            LC_VERSION_MIN_MACOSX), so a bundle can be checked against
                            minimumSystemVersion
  elf-glibc FILE...         highest GLIBC_* symbol version each ELF file requires (shells out to
                            readelf -V), so a runtime library can be checked against the package's
                            glibc floor
"""
from __future__ import annotations

import argparse
import mmap
from pathlib import Path
import re
import struct
import subprocess
import sys

# Imported by Windows itself or by the WebView2 loader; never shipped by us.
SYSTEM_DLLS = {
    "advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll", "cfgmgr32.dll", "combase.dll",
    "comctl32.dll", "comdlg32.dll", "crypt32.dll", "d3d11.dll", "d3d12.dll", "dcomp.dll",
    "dnsapi.dll", "dwmapi.dll", "dxgi.dll", "gdi32.dll", "gdiplus.dll", "hid.dll", "imm32.dll",
    "iphlpapi.dll", "kernel32.dll", "kernelbase.dll", "mswsock.dll", "netapi32.dll",
    "ntdll.dll", "ole32.dll", "oleaut32.dll", "powrprof.dll", "propsys.dll", "psapi.dll",
    "rpcrt4.dll", "secur32.dll", "setupapi.dll", "shell32.dll", "shlwapi.dll", "user32.dll",
    "userenv.dll", "uxtheme.dll", "version.dll", "winhttp.dll", "winmm.dll", "winspool.drv",
    "wintrust.dll", "ws2_32.dll", "wtsapi32.dll", "dxcore.dll", "dwrite.dll", "avrt.dll",
    "dbghelp.dll",
}
# The Visual C++ runtime: must be shipped with the app (bundleVCRuntime), never assumed present.
VCRUNTIME = {
    "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll", "vcruntime140.dll",
    "vcruntime140_1.dll", "concrt140.dll",
}


def pe_imports(path: str) -> list[str]:
    """Names of the DLLs a PE32/PE32+ file imports, lowercased, in file order."""
    with open(path, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        return _pe_imports(path, data)


def _pe_imports(path: str, data: mmap.mmap) -> list[str]:
    if data[:2] != b"MZ":
        raise ValueError(f"{path}: not a PE file")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError(f"{path}: not a PE file")
    sections = struct.unpack_from("<H", data, pe + 6)[0]
    opt_size = struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    if magic == 0x20B:
        import_dir = opt + 120  # data directory entry 1 (import table)
    elif magic == 0x10B:
        import_dir = opt + 104
    else:
        raise ValueError(f"{path}: unknown PE magic {magic:#x}")
    rva, size = struct.unpack_from("<II", data, import_dir)
    if rva == 0 or size == 0:
        return []
    secs = []
    sec_base = opt + opt_size
    for i in range(sections):
        off = sec_base + i * 40
        vsize, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, off + 8)
        secs.append((vaddr, max(vsize, rsize), rptr))

    def rva_to_off(value: int) -> int:
        for vaddr, size, rptr in secs:
            if vaddr <= value < vaddr + size:
                return rptr + value - vaddr
        raise ValueError(f"{path}: RVA {value:#x} outside sections")

    names = []
    off = rva_to_off(rva)
    while True:
        desc = struct.unpack_from("<IIIII", data, off)
        if desc[3] == 0:  # Name RVA
            break
        name_off = rva_to_off(desc[3])
        end = data.find(b"\0", name_off)
        names.append(data[name_off:end].decode("ascii", "replace").lower())
        off += 20
    return names


def is_api_set(name: str) -> bool:
    return name.startswith("api-ms-win-") or name.startswith("ext-ms-")


def verify_pe(files: list[str], shipped: list[str], shipped_dirs: list[str] | None = None) -> int:
    shipped_set = {s.lower() for s in shipped}
    for directory in shipped_dirs or []:
        shipped_set.update(p.name.lower() for p in Path(directory).glob("*.dll"))
    problems = []
    warnings = []
    for path in files:
        base = path.replace("\\", "/").rsplit("/", 1)[-1].lower()
        for name in pe_imports(path):
            if name in shipped_set or name in SYSTEM_DLLS or is_api_set(name):
                continue
            if name in VCRUNTIME:
                problems.append(
                    f"{base}: imports {name} but the package does not ship it "
                    "(set bundleVCRuntime or link the runtime statically)"
                )
            else:
                # A Windows component or WebView2 DLL should ship or be in the list; warn so
                # the check still catches the VC runtime on any runner without breaking on a
                # system DLL that is new to the list.
                warnings.append(f"{base}: imports {name}, which is neither shipped nor a known system DLL")
    for w in sorted(set(warnings)):
        print("WARN", w, file=sys.stderr)
    for p in sorted(set(problems)):
        print("FAIL", p, file=sys.stderr)
    if not problems:
        print(f"PE imports OK: {len(files)} file(s), {len(shipped_set)} shipped DLL(s)")
    return 1 if problems else 0


def macho_min_os(path: str) -> str:
    """e.g. '11.0' for a Mach-O file's minimum macOS version."""
    with open(path, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        return _macho_min_os(path, data)


def _macho_min_os(path: str, data: mmap.mmap) -> str:
    magic = struct.unpack_from("<I", data, 0)[0]
    if magic == 0xFEEDFACF:  # MH_MAGIC_64
        ncmds = struct.unpack_from("<I", data, 16)[0]
        offset = 32
        slice_data = data
    elif magic == 0xCAFEBABE:  # universal binary: take the first slice
        n = struct.unpack_from(">I", data, 4)[0]
        cpu, _, slice_off, slice_size = struct.unpack_from(">IIII", data, 8)
        if n < 1:
            raise ValueError(f"{path}: empty universal binary")
        slice_data = data[slice_off : slice_off + slice_size]
        if struct.unpack_from("<I", slice_data, 0)[0] != 0xFEEDFACF:
            raise ValueError(f"{path}: first slice is not 64-bit Mach-O")
        ncmds = struct.unpack_from("<I", slice_data, 16)[0]
        offset = 32
        data = slice_data
    elif magic == 0xFEEDFACE:  # MH_MAGIC (32-bit)
        ncmds = struct.unpack_from("<I", data, 16)[0]
        offset = 28
    else:
        raise ValueError(f"{path}: not a Mach-O file")
    best = None
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", data, offset)
        if cmd == 0x32:  # LC_BUILD_VERSION: platform, minos, sdk, ntools
            platform, minos = struct.unpack_from("<II", data, offset + 8)
            if platform == 1:  # PLATFORM_MACOS
                best = minos
        elif cmd == 0x24:  # LC_VERSION_MIN_MACOSX: version
            best = struct.unpack_from("<I", data, offset + 8)[0]
        offset += size
    if best is None:
        raise ValueError(f"{path}: no macOS minimum version load command")
    major, minor, patch = best >> 16, (best >> 8) & 0xFF, best & 0xFF
    return f"{major}.{minor}.{patch}"


def version_tuple(v: str) -> tuple[int, ...]:
    return tuple(int(p) for p in v.split("."))


def elf_glibc(path: str) -> str:
    out = subprocess.run(
        ["readelf", "-V", "--wide", path], check=True, capture_output=True, text=True
    ).stdout
    found = re.findall(r"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?", out)
    if not found:
        return "0.0"
    versions = {".".join(str(int(x)) for x in g if x) for g in found}
    best = max(versions, key=version_tuple)
    # "2.28" from "2.28.0" for a clean message.
    return ".".join(best.split(".")[:2])


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    pe = sub.add_parser("pe-imports")
    pe.add_argument("files", nargs="+")
    check = sub.add_parser("verify-pe")
    check.add_argument("--shipped", action="append", default=[], metavar="DLL")
    check.add_argument("--shipped-dir", action="append", default=[], metavar="DIR")
    check.add_argument("files", nargs="+")
    macho = sub.add_parser("macho-min-os")
    macho.add_argument("file")
    elf = sub.add_parser("elf-glibc")
    elf.add_argument("files", nargs="+")
    args = parser.parse_args(argv)
    if args.cmd == "pe-imports":
        for path in args.files:
            print(f"{path}: {' '.join(pe_imports(path))}")
        return 0
    if args.cmd == "verify-pe":
        return verify_pe(args.files, args.shipped, args.shipped_dir)
    if args.cmd == "macho-min-os":
        print(macho_min_os(args.file))
        return 0
    if args.cmd == "elf-glibc":
        for path in args.files:
            print(f"{path}: GLIBC_{elf_glibc(path)}")
        return 0
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
