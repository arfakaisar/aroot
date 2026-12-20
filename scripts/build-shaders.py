"""Precompile Aroot's HLSL shaders to DXBC (src/ui/shaders/*.dxbc).

Usage (after editing a SHADER string in src/ui/liquid.rs or src/ui/genie_gpu.rs):
    python -I scripts/build-shaders.py

Each blob is compiled with d3dcompiler_47.dll's D3DCompile, with exactly the entry points,
targets and flags the Rust code uses at runtime (no source name, no macros, no include handler,
D3DCOMPILE_OPTIMIZATION_LEVEL3), so it is byte for byte what the runtime compile would give.
Next to the blobs, `<module>.fnv` holds the FNV-1a 64 hash of the SHADER source they were built
from. The Rust code uses the blobs only while that hash matches its current SHADER string. An
edited shader without regenerated blobs falls back to the runtime compile in debug builds; a
release build stops with a compile-time error until this script has been run.
"""

import ctypes
import pathlib
import re
import sys
from ctypes import wintypes

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "src" / "ui" / "shaders"

# (module, Rust file, [(entry, target)])
MODULES = [
    ("liquid", ROOT / "src" / "ui" / "liquid.rs", [("vs", "vs_4_0"), ("blur1", "ps_4_0"), ("sdr", "ps_4_0"), ("glass", "ps_4_0")]),
    ("genie", ROOT / "src" / "ui" / "genie_gpu.rs", [("vs", "vs_4_0"), ("ps", "ps_4_0")]),
]

D3DCOMPILE_OPTIMIZATION_LEVEL3 = 1 << 15


def shader_source(path: pathlib.Path) -> bytes:
    """The `const SHADER: &str = r#"..."#;` literal, as rustc sees it (CRLF -> LF)."""
    text = path.read_bytes().replace(b"\r\n", b"\n")
    m = re.search(rb'const SHADER: &str = r#"(.*?)"#;', text, re.S)
    if not m:
        sys.exit(f"no SHADER literal in {path}")
    return m.group(1)


def fnv1a64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


class Blob:
    """Minimal ID3DBlob access through its vtable."""

    PROTO_RELEASE = ctypes.WINFUNCTYPE(wintypes.ULONG, ctypes.c_void_p)
    PROTO_PTR = ctypes.WINFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p)
    PROTO_SIZE = ctypes.WINFUNCTYPE(ctypes.c_size_t, ctypes.c_void_p)

    def __init__(self, ptr: ctypes.c_void_p):
        self.ptr = ptr
        self.vtbl = ctypes.cast(ctypes.cast(ptr, ctypes.POINTER(ctypes.c_void_p))[0], ctypes.POINTER(ctypes.c_void_p))

    def data(self) -> bytes:
        p = self.PROTO_PTR(self.vtbl[3])(self.ptr)
        n = self.PROTO_SIZE(self.vtbl[4])(self.ptr)
        return ctypes.string_at(p, n)

    def release(self):
        self.PROTO_RELEASE(self.vtbl[2])(self.ptr)


def main():
    dll = ctypes.WinDLL("d3dcompiler_47.dll")
    compile_ = dll.D3DCompile
    compile_.restype = ctypes.c_long
    compile_.argtypes = [
        ctypes.c_void_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_void_p, ctypes.c_void_p,
        ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint, ctypes.c_uint,
        ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(ctypes.c_void_p),
    ]
    OUT.mkdir(parents=True, exist_ok=True)
    for module, path, entries in MODULES:
        src = shader_source(path)
        buf = ctypes.create_string_buffer(src, len(src))
        for entry, target in entries:
            code, err = ctypes.c_void_p(), ctypes.c_void_p()
            hr = compile_(buf, len(src), None, None, None, entry.encode(), target.encode(),
                          D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, ctypes.byref(code), ctypes.byref(err))
            msg = b""
            if err.value:
                e = Blob(err)
                msg = e.data()
                e.release()
            if hr < 0 or not code.value:
                sys.exit(f"{module}/{entry}: D3DCompile failed 0x{hr & 0xFFFFFFFF:08X}\n{msg.decode(errors='replace')}")
            c = Blob(code)
            data = c.data()
            c.release()
            (OUT / f"{module}_{entry}.dxbc").write_bytes(data)
            print(f"{module}_{entry}.dxbc  {len(data)} bytes")
        h = fnv1a64(src)
        (OUT / f"{module}.fnv").write_text(f"{h:016x}", encoding="ascii", newline="")
        print(f"{module}.fnv  {h:016x}")


if __name__ == "__main__":
    main()
