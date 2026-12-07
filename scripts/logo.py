"""Draws the application icon. No third party modules.

usage: logo.py ico <dial|line|orb>     writes crates/app/glasscap.ico and docs/icon.png
       logo.py sheet <out.png>         writes a comparison sheet of all variants
"""
import math
import os
import struct
import sys
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')


def clamp(v, lo=0.0, hi=1.0):
    return lo if v < lo else hi if v > hi else v


def mix(a, b, t):
    return [a[i] + (b[i] - a[i]) * t for i in range(3)]


def over(base, colour, a):
    return mix(base, colour, clamp(a))


def rounded_box(x, y, half, radius):
    qx, qy = abs(x) - (half - radius), abs(y) - (half - radius)
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - radius


def segment(x, y, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    t = clamp(((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy))
    return math.hypot(x - ax - t * dx, y - ay - t * dy), t


CYAN = [84, 224, 255]
BLUE = [74, 132, 255]
VIOLET = [160, 92, 255]


def tile(x, y):
    """The shared dark glass squircle; coordinates run from -16 to 16."""
    d = rounded_box(x, y, 15.4, 8.2)
    t = clamp((y + 16) / 32)
    c = mix([30, 36, 66], [6, 8, 16], t ** 0.8)
    # light pooling in the upper left corner
    c = over(c, [96, 130, 220], 0.34 * clamp(1 - math.hypot(x + 9, y + 12) / 20) ** 2)
    # rim: bright where it faces the top left, fainter at the bottom right
    if d > -1.0:
        n = math.hypot(x, y) or 1
        facing = -(x * 0.6 + y * 0.8) / n
        light = facing ** 3 if facing > 0 else 0.6 * (-facing) ** 3
        c = over(c, [220, 235, 255], (0.14 + 0.62 * light) * clamp(1 + d / 1.0))
    return d, c


def dial(x, y, bold):
    """A limiter dial: an arc that stops at the cap, marked by a bead."""
    d, c = tile(x, y)
    radius, width = 8.2, 2.3 if bold else 1.75
    r = math.hypot(x, y)
    # angle clockwise from the lower left end of the arc
    angle = (math.degrees(math.atan2(y, x)) - 135) % 360
    sweep = 232.0
    c = over(c, [255, 255, 255], 0.10 * clamp((width - abs(r - radius)) * 3))
    if angle <= sweep:
        dist = abs(r - radius)
    else:
        ends = [math.radians(135), math.radians(135 + sweep)]
        dist = min(math.hypot(x - radius * math.cos(a), y - radius * math.sin(a)) for a in ends)
    t = clamp(angle / sweep) if angle <= sweep else (1.0 if angle < (360 + sweep) / 2 else 0.0)
    colour = mix(VIOLET, BLUE, t * 2) if t < 0.5 else mix(BLUE, CYAN, t * 2 - 1)
    c = over(c, colour, 0.42 * clamp(1 - (dist - width) / 3.5) ** 2)
    c = over(c, colour, clamp((width - dist) * 3))
    end = math.radians(135 + sweep)
    bx, by = radius * math.cos(end), radius * math.sin(end)
    bead = math.hypot(x - bx, y - by)
    c = over(c, [190, 240, 255], 0.55 * clamp(1 - bead / 6) ** 2)
    c = over(c, [255, 255, 255], clamp(((3.2 if bold else 2.7) - bead) * 3))
    return d, c


def line(x, y, bold):
    """Uneven frame times settling into a flat line."""
    d, c = tile(x, y)
    points = [(-11, 2), (-8, -7), (-5, 7), (-2, -4), (1, 0), (11, 0)]
    best, at = 99.0, 0.0
    for i in range(len(points) - 1):
        dist, t = segment(x, y, *points[i], *points[i + 1])
        if dist < best:
            best, at = dist, (points[i][0] + (points[i + 1][0] - points[i][0]) * t + 11) / 22
    width = 1.9 if bold else 1.35
    colour = mix(VIOLET, BLUE, at * 2) if at < 0.5 else mix(BLUE, CYAN, at * 2 - 1)
    c = over(c, colour, 0.5 * clamp(1 - (best - width) / 4) ** 2)
    c = over(c, mix(colour, [255, 255, 255], 0.18), clamp((width - best) * 3))
    end = math.hypot(x - 11, y)
    c = over(c, [255, 255, 255], clamp(((2.8 if bold else 2.2) - end) * 3))
    return d, c


def orb(x, y, bold):
    """A glass sphere filled up to a flat level: the cap."""
    d, c = tile(x, y)
    radius = 11.0
    r = math.hypot(x, y)
    c = over(c, BLUE, 0.35 * clamp(1 - (r - radius) / 5) ** 2 if r > radius else 0)
    if r <= radius + 0.4:
        inside = clamp((radius - r) * 3)
        glass = mix(c, [150, 175, 235], 0.16)
        level = -1.0
        if y > level:
            depth = clamp((y - level) / (radius - level))
            glass = mix(CYAN, mix(BLUE, VIOLET, depth), clamp(depth * 1.4))
        glass = over(glass, [255, 255, 255], clamp(1 - abs(y - level) / (1.1 if bold else 0.8)) * 0.95)
        edge = clamp((r - radius + 2.6) / 2.6)
        glass = over(glass, [255, 255, 255], 0.42 * edge ** 3)
        spot = math.hypot((x + 3.8) / 1.5, (y + 6.2) / 0.9)
        glass = over(glass, [255, 255, 255], 0.85 * clamp(1.9 - spot))
        c = mix(c, glass, inside)
    return d, c


VARIANTS = {'dial': dial, 'line': line, 'orb': orb}


def render(name, size):
    """RGBA rows of the icon at `size` pixels."""
    draw, bold = VARIANTS[name], size <= 32
    n = 4 if size < 100 else 3
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            acc, covered = [0.0, 0.0, 0.0], 0
            for sy in range(n):
                for sx in range(n):
                    x = (px + (sx + 0.5) / n) / size * 32 - 16
                    y = (py + (sy + 0.5) / n) / size * 32 - 16
                    d, colour = draw(x, y, bold)
                    if d <= 0:
                        covered += 1
                        acc = [acc[i] + colour[i] for i in range(3)]
            if covered:
                row += bytes([round(clamp(acc[i] / covered, 0, 255)) for i in range(3)])
                row.append(round(255 * covered / (n * n)))
            else:
                row += b'\0\0\0\0'
        rows.append(bytes(row))
    return rows


def png_bytes(w, h, rows):
    def chunk(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    raw = b''.join(b'\0' + r for r in rows)
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))


def bmp_entry(size, rows):
    data = struct.pack('<IiiHHIIiiII', 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    for row in reversed(rows):
        for i in range(0, len(row), 4):
            r, g, b, a = row[i:i + 4]
            data += bytes((b, g, r, a))
    return data + bytes(((size + 31) // 32) * 4 * size)


def write_ico(name):
    sizes = [16, 20, 24, 32, 40, 48, 64, 256]
    entries = []
    for size in sizes:
        rows = render(name, size)
        if size == 256:
            png = png_bytes(size, size, rows)
            entries.append(png)
            os.makedirs(os.path.join(ROOT, 'docs'), exist_ok=True)
            open(os.path.join(ROOT, 'docs', 'icon.png'), 'wb').write(png)
        else:
            entries.append(bmp_entry(size, rows))
    offset = 6 + 16 * len(sizes)
    head = struct.pack('<HHH', 0, 1, len(sizes))
    for size, entry in zip(sizes, entries):
        head += struct.pack('<BBBBHHII', size % 256, size % 256, 0, 0, 1, 32, len(entry), offset)
        offset += len(entry)
    open(os.path.join(ROOT, 'crates', 'app', 'glasscap.ico'), 'wb').write(head + b''.join(entries))


def sheet(path):
    names = list(VARIANTS)
    cell, w, h = 300, 900, 400
    canvas = [bytearray(bytes((28, 28, 32, 255)) * w) for _ in range(h)]

    def paste(rows, left, top):
        for y, row in enumerate(rows):
            for x in range(len(row) // 4):
                r, g, b, a = row[x * 4:x * 4 + 4]
                i = (left + x) * 4
                for k, v in enumerate((r, g, b)):
                    canvas[top + y][i + k] = (v * a + canvas[top + y][i + k] * (255 - a)) // 255

    for column, name in enumerate(names):
        left = column * cell
        paste(render(name, 256), left + 22, 22)
        # actual taskbar and tray sizes
        paste(render(name, 48), left + 70, 310)
        paste(render(name, 32), left + 150, 318)
        paste(render(name, 16), left + 214, 326)
    open(path, 'wb').write(png_bytes(w, h, [bytes(r) for r in canvas]))


if __name__ == '__main__':
    if sys.argv[1] == 'ico':
        write_ico(sys.argv[2])
    else:
        sheet(sys.argv[2])
