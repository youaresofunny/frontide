#!/usr/bin/env python3
"""
Generate the Frontide placeholder sprite sheet with hand-crafted pixel art.

The script emits `frontide/examples/tower_defense/assets/frontide_spritesheet.png`
and keeps the layout expected by the game (4 frames wide x 8 rows, 64px tiles). Each row is
styled to match the current placeholder usage:
    - Rows 0-2: Hero silhouettes (bio / tech / ether factions)
    - Rows 3-5: Harvest field anchors + projectile pulses
    - Row 6: Resource towers
    - Row 7: Neutral cores / bosses
"""

from __future__ import annotations

import math
import os
import struct
import zlib
from typing import Iterable, Tuple

FRAME_SIZE = 64
COLUMNS = 4
ROWS = 8
WIDTH = FRAME_SIZE * COLUMNS
HEIGHT = FRAME_SIZE * ROWS
RGBA = Tuple[int, int, int, int]


def clamp(value: float) -> int:
    return max(0, min(255, int(round(value))))


def lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def lerp_color(a: RGBA, b: RGBA, t: float) -> RGBA:
    return tuple(clamp(lerp(ca, cb, t)) for ca, cb in zip(a, b))  # type: ignore[arg-type]


def make_canvas(width: int, height: int, color: RGBA = (0, 0, 0, 0)) -> bytearray:
    r, g, b, a = color
    return bytearray([r, g, b, a] * width * height)


def pixel_index(width: int, x: int, y: int) -> int:
    return (y * width + x) * 4


def blend_pixel(buf: bytearray, width: int, x: int, y: int, color: RGBA) -> None:
    if not (0 <= x < width and 0 <= y < HEIGHT):
        return
    idx = pixel_index(width, x, y)
    sr, sg, sb, sa = buf[idx : idx + 4]
    dr, dg, db, da = color
    alpha = da / 255.0
    inv = 1.0 - alpha
    buf[idx] = clamp(dr * alpha + sr * inv)
    buf[idx + 1] = clamp(dg * alpha + sg * inv)
    buf[idx + 2] = clamp(db * alpha + sb * inv)
    buf[idx + 3] = clamp(da + sa * inv)


def fill_gradient(buf: bytearray, width: int, height: int, top: RGBA, bottom: RGBA) -> None:
    for y in range(height):
        t = y / max(1, height - 1)
        color = lerp_color(top, bottom, t)
        for x in range(width):
            idx = pixel_index(width, x, y)
            buf[idx : idx + 4] = bytes(color)


def draw_circle(
    buf: bytearray,
    width: int,
    height: int,
    cx: float,
    cy: float,
    radius: float,
    color: RGBA,
    inner_falloff: float = 0.0,
) -> None:
    r2 = radius * radius
    falloff = inner_falloff * radius
    for y in range(height):
        for x in range(width):
            dx = x - cx
            dy = y - cy
            dist2 = dx * dx + dy * dy
            if dist2 <= r2:
                dist = math.sqrt(dist2)
                if falloff > 0 and dist > falloff:
                    t = (dist - falloff) / (radius - falloff)
                    alpha = clamp(color[3] * (1.0 - t))
                    blend_pixel(buf, width, x, y, (color[0], color[1], color[2], alpha))
                else:
                    blend_pixel(buf, width, x, y, color)


def draw_rect(
    buf: bytearray,
    width: int,
    height: int,
    x0: int,
    y0: int,
    x1: int,
    y1: int,
    color: RGBA,
) -> None:
    for y in range(max(0, y0), min(height, y1)):
        for x in range(max(0, x0), min(width, x1)):
            blend_pixel(buf, width, x, y, color)


def draw_horizontal_glow(
    buf: bytearray,
    width: int,
    height: int,
    y: float,
    thickness: float,
    color: RGBA,
) -> None:
    half = thickness / 2.0
    for ix in range(width):
        for iy in range(height):
            dist = abs(iy - y)
            if dist <= thickness:
                strength = max(0.0, 1.0 - dist / (thickness + 1e-6))
                alpha = clamp(color[3] * strength)
                blend_pixel(buf, width, ix, iy, (color[0], color[1], color[2], alpha))


def draw_radial_energy(
    buf: bytearray,
    width: int,
    height: int,
    cx: float,
    cy: float,
    radius: float,
    colors: Iterable[Tuple[float, RGBA]],
) -> None:
    sorted_stops = sorted(colors, key=lambda stop: stop[0])
    for y in range(height):
        for x in range(width):
            dist = math.hypot(x - cx, y - cy) / radius
            for idx, (stop, color) in enumerate(sorted_stops):
                if dist <= stop:
                    prev_stop, prev_color = sorted_stops[max(0, idx - 1)]
                    if stop == prev_stop:
                        blend_pixel(buf, width, x, y, color)
                        break
                    t = (dist - prev_stop) / (stop - prev_stop)
                    mixed = lerp_color(prev_color, color, max(0.0, min(1.0, t)))
                    blend_pixel(buf, width, x, y, mixed)
                    break
            else:
                blend_pixel(buf, width, x, y, sorted_stops[-1][1])


def blit_tile(canvas: bytearray, tile: bytearray, row: int, col: int) -> None:
    for ty in range(FRAME_SIZE):
        dest_y = row * FRAME_SIZE + ty
        src_idx = ty * FRAME_SIZE * 4
        dest_idx = pixel_index(WIDTH, col * FRAME_SIZE, dest_y)
        canvas[dest_idx : dest_idx + FRAME_SIZE * 4] = tile[src_idx : src_idx + FRAME_SIZE * 4]


def tile_canvas() -> bytearray:
    return make_canvas(WIDTH, HEIGHT, (0, 0, 0, 0))


def make_tile() -> bytearray:
    tile = make_canvas(FRAME_SIZE, FRAME_SIZE, (0, 0, 0, 0))
    fill_gradient(
        tile,
        FRAME_SIZE,
        FRAME_SIZE,
        (8, 12, 16, 255),
        (4, 4, 8, 255),
    )
    return tile


def paint_bio_monster(frame: int) -> bytearray:
    tile = make_tile()
    sway = math.sin(math.pi * frame / 6.0)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32 + sway * 2, 36, 24, (40, 125, 60, 255), 0.35)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32 - sway * 3, 18, 14, (70, 180, 90, 255), 0.5)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 22, 20, 6, (250, 255, 210, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 42, 20, 6, (250, 255, 210, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 22 + (1 if frame % 2 else 0), 20, 3, (30, 60, 40, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 42 - (1 if frame % 2 else 0), 20, 3, (30, 60, 40, 255))
    draw_horizontal_glow(tile, FRAME_SIZE, FRAME_SIZE, 44, 8, (190, 255, 140, 80))
    return tile


def paint_tech_mech(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (10, 14, 24, 255), (4, 6, 10, 255))
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 16, 12, 48, 52, (45, 90, 150, 255))
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 20, 16, 44, 48, (20, 40, 70, 255))
    limb_offset = frame % 4
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 10, 32 + limb_offset, 16, 46 + limb_offset, (70, 180, 255, 255))
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 48, 30 - limb_offset, 54, 44 - limb_offset, (70, 180, 255, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 22, 10, (250, 190, 120, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 28, 20, 3, (80, 30, 20, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 36, 20, 3, (80, 30, 20, 255))
    draw_horizontal_glow(tile, FRAME_SIZE, FRAME_SIZE, 50, 6, (120, 220, 255, 120))
    return tile


def paint_ether_avatar(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (24, 8, 30, 255), (6, 2, 12, 255))
    radius = 20 + 2 * math.sin(frame * math.pi / 2.0)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 28, radius, (140, 80, 225, 200), 0.2)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 28, radius * 0.75, (200, 160, 255, 220), 0.5)
    draw_radial_energy(
        tile,
        FRAME_SIZE,
        FRAME_SIZE,
        32,
        32,
        40,
        [
            (0.0, (255, 255, 255, 200)),
            (0.4, (190, 120, 255, 180)),
            (1.0, (80, 20, 110, 40)),
        ],
    )
    return tile


def paint_bio_field(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (16, 24, 12, 255), (6, 12, 6, 255))
    for blade in range(6):
        base_x = 12 + blade * 8
        sway = math.sin(frame * 0.7 + blade)
        draw_rect(tile, FRAME_SIZE, FRAME_SIZE, base_x, 36, base_x + 3, 58, (30, 80, 25, 255))
        draw_circle(tile, FRAME_SIZE, FRAME_SIZE, base_x + 1 + sway * 2, 34, 6, (90, 200, 60, 255), 0.4)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 28, 10 + frame % 2, (220, 120, 60, 160), 0.6)
    return tile


def paint_tech_field(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (18, 22, 28, 255), (8, 10, 12, 255))
    for step in range(0, FRAME_SIZE, 8):
        draw_rect(tile, FRAME_SIZE, FRAME_SIZE, step, 48, step + 3, 64, (60, 80, 120, 255))
    rotation = math.pi * frame / 4.0
    for arm in range(4):
        angle = rotation + arm * math.pi / 2.0
        x0 = 32 + math.cos(angle) * 4
        y0 = 32 + math.sin(angle) * 4
        x1 = 32 + math.cos(angle) * 18
        y1 = 32 + math.sin(angle) * 18
        for i in range(12):
            t = i / 11.0
            xi = int(round(lerp(x0, x1, t)))
            yi = int(round(lerp(y0, y1, t)))
            blend_pixel(tile, FRAME_SIZE, xi, yi, (120, 200, 255, 200))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 32, 9, (80, 160, 255, 220), 0.3)
    return tile


def paint_ether_field(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (20, 14, 36, 255), (8, 6, 18, 255))
    swirl = frame * math.pi / 3.0
    for ring in range(6, 24, 4):
        hue = (ring - 6) / 18.0
        color = (
            clamp(lerp(80, 220, hue)),
            clamp(lerp(40, 120, hue)),
            clamp(lerp(200, 255, 1 - hue)),
            180,
        )
        draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32 + math.cos(swirl + ring) * 2, 32, ring, color, 0.85)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 32, 6, (255, 255, 255, 230), 0.2)
    return tile


def paint_resource_tower(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (28, 18, 12, 255), (10, 6, 4, 255))
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 20, 20, 44, 54, (100, 70, 40, 255))
    draw_rect(tile, FRAME_SIZE, FRAME_SIZE, 24, 24, 40, 54, (160, 110, 60, 255))
    glow = 8 + frame
    draw_horizontal_glow(tile, FRAME_SIZE, FRAME_SIZE, 30, 6, (255, 220, 140, 120))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 16, 10 + frame % 3, (255, 210, 90, 220), 0.5)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 16, 5, (255, 255, 255, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 48, glow, (120, 200, 100, 120), 0.7)
    return tile


def paint_neutral_core(frame: int) -> bytearray:
    tile = make_tile()
    fill_gradient(tile, FRAME_SIZE, FRAME_SIZE, (32, 16, 8, 255), (8, 4, 2, 255))
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 36, 22, (120, 60, 30, 255), 0.2)
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 34, 16, (220, 120, 60, 255), 0.5)
    pulse = 10 + math.sin(frame * math.pi / 2.0) * 4
    draw_circle(tile, FRAME_SIZE, FRAME_SIZE, 32, 28, pulse, (255, 180, 90, 220), 0.6)
    draw_radial_energy(
        tile,
        FRAME_SIZE,
        FRAME_SIZE,
        32,
        32,
        36,
        [
            (0.0, (255, 255, 200, 240)),
            (0.6, (255, 140, 80, 180)),
            (1.0, (90, 30, 10, 60)),
        ],
    )
    return tile


PAINTERS = [
    paint_bio_monster,
    paint_tech_mech,
    paint_ether_avatar,
    paint_bio_field,
    paint_tech_field,
    paint_ether_field,
    paint_resource_tower,
    paint_neutral_core,
]


def write_png(path: str, width: int, height: int, pixels: bytes) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)  # no filter
        start = y * stride
        raw.extend(pixels[start : start + stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    compressed = zlib.compress(bytes(raw), level=9)
    png_bytes = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", compressed)
        + chunk(b"IEND", b"")
    )
    with open(path, "wb") as handle:
        handle.write(png_bytes)


def main() -> None:
    canvas = tile_canvas()
    for row, painter in enumerate(PAINTERS):
        for col in range(COLUMNS):
            tile = painter(col)
            blit_tile(canvas, tile, row, col)
    out_dir = os.path.join("frontide", "examples", "tower_defense", "assets")
    os.makedirs(out_dir, exist_ok=True)
    out_path = os.path.join(out_dir, "frontide_spritesheet.png")
    write_png(out_path, WIDTH, HEIGHT, bytes(canvas))
    print(f"Wrote {out_path} ({WIDTH}x{HEIGHT})")


if __name__ == "__main__":
    main()
