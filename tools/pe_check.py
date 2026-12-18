"""Check which DLLs the files of a Windows package import.

Usage: python -I tools/pe_check.py <package_dir>

Reads the import tables of every .exe and .dll under the folder (no code is run).
Fails (exit 1) when:
  - an .exe or .dll imports the Visual C++ runtime (vcruntime*, msvcp*, concrt*, vcomp*), or
  - a file imports a DLL that is neither a Windows system DLL nor shipped in the folder, or
  - vela-player.exe is missing or is not a Windows GUI program (PE subsystem 2), which
    would open a console window when started.
Windows system DLLs are the api-ms-win-* / ext-ms-* API sets and the list below.
"""
import os
import re
import struct
import sys

SYSTEM_DLLS = {
    "advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll", "cfgmgr32.dll", "combase.dll",
    "comctl32.dll", "comdlg32.dll", "crypt32.dll", "d2d1.dll", "d3d11.dll", "d3d9.dll",
    "dnsapi.dll", "dsound.dll", "dwmapi.dll", "dwrite.dll", "dxgi.dll", "gdi32.dll",
    "hid.dll", "imm32.dll", "iphlpapi.dll", "windowscodecs.dll", "wtsapi32.dll",
    "kernel32.dll", "mpr.dll", "msimg32.dll", "msvcrt.dll", "netapi32.dll", "ntdll.dll",
    "ole32.dll", "oleaut32.dll", "opengl32.dll", "psapi.dll", "rpcrt4.dll", "secur32.dll",
    "setupapi.dll", "shcore.dll", "shell32.dll", "shlwapi.dll", "ucrtbase.dll",
    "usp10.dll", "user32.dll", "userenv.dll", "uxtheme.dll", "version.dll", "winhttp.dll",
    "wininet.dll", "winmm.dll", "winscard.dll", "wintrust.dll", "ws2_32.dll", "wsock32.dll",
}
WINDOWS_GUI = 2
VC_RUNTIME = re.compile(r"^(vcruntime\d+(_\d+)?|msvcp\d+(_\w+)?|concrt\d+|vcomp\d+)\.dll$")


def is_system(name):
    return name.startswith("api-ms-win-") or name.startswith("ext-ms-") or name in SYSTEM_DLLS


def read_subsystem(path):
    """Return the PE subsystem from the optional header (2 = Windows GUI, 3 = console)."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:2] != b"MZ":
        raise ValueError("not a PE file")
    e_lfanew = struct.unpack_from("<I", data, 0x3C)[0]
    if data[e_lfanew:e_lfanew + 4] != b"PE\0\0":
        raise ValueError("bad PE signature")
    opt = e_lfanew + 24
    # Subsystem is at offset 68 of the optional header in both PE32 and PE32+.
    return struct.unpack_from("<H", data, opt + 68)[0]


def read_imports(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:2] != b"MZ":
        raise ValueError("not a PE file")
    e_lfanew = struct.unpack_from("<I", data, 0x3C)[0]
    if data[e_lfanew:e_lfanew + 4] != b"PE\0\0":
        raise ValueError("bad PE signature")
    num_sections = struct.unpack_from("<H", data, e_lfanew + 6)[0]
    opt_size = struct.unpack_from("<H", data, e_lfanew + 20)[0]
    opt = e_lfanew + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    dd_off = opt + (112 if magic == 0x20B else 96)
    num_dd = struct.unpack_from("<I", data, dd_off - 4)[0]
    dirs = [struct.unpack_from("<II", data, dd_off + 8 * i) for i in range(min(num_dd, 16))]
    sec_off = opt + opt_size
    sections = []
    for i in range(num_sections):
        base = sec_off + 40 * i
        vsize, vaddr, rawsize, rawptr = struct.unpack_from("<IIII", data, base + 8)
        sections.append((vaddr, max(vsize, rawsize), rawptr))

    def to_off(rva):
        for vaddr, size, rawptr in sections:
            if vaddr <= rva < vaddr + size:
                return rva - vaddr + rawptr
        return None

    def cstr(rva):
        off = to_off(rva)
        if off is None:
            raise ValueError("bad import name")
        return data[off:data.index(b"\0", off)].decode("ascii", "replace").lower()

    names = set()
    for idx, delay in ((1, False), (13, True)):
        if idx >= len(dirs) or dirs[idx][0] == 0:
            continue
        off = to_off(dirs[idx][0])
        if off is None:
            raise ValueError("bad import directory")
        entry_size = 32 if delay else 20
        name_field = 4 if delay else 12
        while True:
            name_rva = struct.unpack_from("<I", data, off + name_field)[0]
            if name_rva == 0:
                break
            names.add(cstr(name_rva))
            off += entry_size
    return sorted(names)


def main():
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    root = sys.argv[1]
    present = set()
    files = []
    for dirpath, _, filenames in os.walk(root):
        for fn in filenames:
            present.add(fn.lower())
            if fn.lower().endswith((".exe", ".dll")):
                files.append(os.path.join(dirpath, fn))
    failures = []
    unknown = {}
    app_found = False
    for path in sorted(files):
        rel = os.path.relpath(path, root)
        try:
            imports = read_imports(path)
        except ValueError as e:
            failures.append(f"{rel}: {e}")
            continue
        for name in imports:
            if VC_RUNTIME.match(name):
                failures.append(f"{rel} needs {name} (the Visual C++ runtime is not in the package)")
            elif not is_system(name) and name not in present:
                unknown.setdefault(name, []).append(rel)
        if os.path.basename(path).lower() == "vela-player.exe":
            app_found = True
            print("vela-player.exe imports: " + ", ".join(imports))
            try:
                subsystem = read_subsystem(path)
            except ValueError as e:
                failures.append(f"{rel}: {e}")
                continue
            if subsystem == WINDOWS_GUI:
                print("vela-player.exe subsystem: 2 (WINDOWS_GUI, no console window)")
            else:
                failures.append(f"{rel} has PE subsystem {subsystem}; it must be 2 (WINDOWS_GUI) so no console window opens")
    if not app_found:
        failures.append("vela-player.exe is missing from the package")
    for name, users in sorted(unknown.items()):
        failures.append(f"{name} is not a Windows system DLL and is not in the package (used by {', '.join(users[:3])})")
    print(f"checked {len(files)} files under {root}")
    if failures:
        for f in failures:
            print("FAIL " + f)
        return 1
    print("all imports are Windows system DLLs or files shipped in the package")
    return 0


if __name__ == "__main__":
    sys.exit(main())
