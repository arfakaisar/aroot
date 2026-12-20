"""Draw Aroot's application icon: assets/aroot.ico (linked into the exes by build.rs).

Usage (after changing the drawing below):
    python -I scripts/build-icon.py [preview folder]

Aroot's own mark, the four rounded squares of the menu bar, in white on a graphite tile with
continuous corners. Every size is drawn for itself: the squares sit on whole pixels, so the small
ones stay sharp. Standard library only. With a folder, each size is also written there as a PNG.
"""

import pathlib
import struct
import sys
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "aroot.ico"

# size: (margin around the tile, side of a square, gap between the squares), in pixels.
SIZES = {
    16: (0, 5, 2),
    20: (0, 6, 2),
    24: (0, 7, 2),
    32: (1, 9, 2),
    40: (1, 11, 4),
    48: (2, 13, 4),
    64: (3, 17, 4),
    256: (12, 58, 16),
}
# From this size on a PNG inside the .ico (smaller), below it a bitmap (read by everything).
PNG_FROM = 64
TOP, BOTTOM = (0x6E, 0x71, 0x7A), (0x2C, 0x2E, 0x35)
# Corner radius of a square, in sides (as in the menu bar).
MARK_RADIUS = 0.3
# Samples per pixel and axis on an edge.
SUB = 8


def in_tile(x, y, size, margin):
    """Superellipse: the continuous corner of macOS icons."""
    r = size / 2 - margin
    return abs((x - size / 2) / r) ** 5 + abs((y - size / 2) / r) ** 5 <= 1


def in_square(x, y, x0, y0, side):
    r = side * MARK_RADIUS
    dx = max(x0 + r - x, x - (x0 + side - r), 0)
    dy = max(y0 + r - y, y - (y0 + side - r), 0)
    return x0 <= x <= x0 + side and y0 <= y <= y0 + side and dx * dx + dy * dy <= r * r


def coverage(px, py, inside):
    """Share of the pixel that is inside (0..1)."""
    corners = [inside(px + dx, py + dy) for dx in (0.001, 0.999) for dy in (0.001, 0.999)]
    if all(corners):
        return 1.0
    hits = sum(inside(px + (i + 0.5) / SUB, py + (j + 0.5) / SUB) for i in range(SUB) for j in range(SUB))
    return hits / (SUB * SUB)


def draw(size):
    """Rows of (r, g, b, a), straight alpha, top down."""
    margin, side, gap = SIZES[size]
    start = (size - 2 * side - gap) / 2
    if start != int(start):
        sys.exit(f"{size}: the mark is not centred on whole pixels")
    squares = [(start + dx, start + dy) for dx in (0, side + gap) for dy in (0, side + gap)]
    rim = max(1.0, size / 128) if size >= 32 else 0
    rows = []
    for y in range(size):
        t = y / (size - 1)
        row = []
        for x in range(size):
            a = coverage(x, y, lambda u, v: in_tile(u, v, size, margin))
            if a == 0:
                row.append((0, 0, 0, 0))
                continue
            c = [TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3)]
            if rim:
                # A thin light edge, strongest at the top.
                edge = 1 - coverage(x, y, lambda u, v: in_tile(u, v, size, margin + rim))
                k = edge * (0.34 * (1 - t) + 0.10 * t)
                c = [v + (255 - v) * k for v in c]
            m = max((coverage(x, y, lambda u, v: in_square(u, v, sx, sy, side)) for sx, sy in squares if sx - 1 < x < sx + side + 1 and sy - 1 < y < sy + side + 1), default=0)
            c = [v + (250 - v) * m for v in c]
            row.append((*(round(v) for v in c), round(a * 255)))
        rows.append(row)
    return rows


def png(rows):
    size = len(rows)
    raw = b"".join(b"\0" + bytes(v for p in row for v in p) for row in rows)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def bitmap(rows):
    """A 32-bit icon bitmap: BGRA bottom up, then the 1-bit mask older readers use."""
    size = len(rows)
    head = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    colour = b"".join(bytes((b, g, r, a)) for row in reversed(rows) for r, g, b, a in row)
    stride = (size + 31) // 32 * 4
    mask = b""
    for row in reversed(rows):
        bits = 0
        for p in row:
            bits = bits << 1 | (p[3] < 128)
        mask += (bits << (stride * 8 - size)).to_bytes(stride, "big")
    return head + colour + mask


def main():
    preview = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else None
    if preview:
        preview.mkdir(parents=True, exist_ok=True)
    images = []
    for size in SIZES:
        rows = draw(size)
        images.append((size, png(rows) if size >= PNG_FROM else bitmap(rows)))
        if preview:
            (preview / f"aroot-{size}.png").write_bytes(png(rows))
    offset = 6 + 16 * len(images)
    out = struct.pack("<HHH", 0, 1, len(images))
    for size, data in images:
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    OUT.write_bytes(out + b"".join(data for _, data in images))
    print(f"{OUT.relative_to(ROOT)}: {OUT.stat().st_size} bytes, sizes {', '.join(map(str, SIZES))}")


if __name__ == "__main__":
    main()
