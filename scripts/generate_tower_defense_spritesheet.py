#!/usr/bin/env python3
"""
Generate the sprite sheet used by the Frontide tower defense example.

Layout:
    - Each tile is 72x72 pixels (matching TILE_PIXELS in the example).
    - Atlas grid: 4 columns x 6 rows (24 frames total).
        Row 0: Lane creeps (lanes A/B/C) + boss.
        Row 1: Arrow towers levels I-III + spare.
        Row 2: Cannon towers levels I-III + spare.
        Row 3: Frost towers levels I-III + spare.
        Row 4: Projectile visuals (arrow, shell, shard, nova).
        Row 5: Terrain tiles (grass background, build pad, road, goal core).
"""

from __future__ import annotations

import math
import os
import struct
import zlib
from typing import Tuple

TILE = 72
COLUMNS = 4
ROWS = 6
WIDTH = TILE * COLUMNS
HEIGHT = TILE * ROWS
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
        row_start = pixel_index(width, 0, y)
        buf[row_start : row_start + width * 4] = bytes(color) * width


def draw_circle(
    buf: bytearray,
    width: int,
    height: int,
    cx: float,
    cy: float,
    radius: float,
    color: RGBA,
    fade_inner: float = 0.0,
) -> None:
    r2 = radius * radius
    fade_radius = radius * fade_inner
    for y in range(height):
        for x in range(width):
            dx = x - cx
            dy = y - cy
            dist2 = dx * dx + dy * dy
            if dist2 > r2:
                continue
            if fade_inner > 0 and dist2 > fade_radius * fade_radius:
                dist = math.sqrt(dist2)
                t = (dist - fade_radius) / max(1e-6, radius - fade_radius)
                alpha = clamp(color[3] * (1.0 - t))
                blend_pixel(buf, width, x, y, (color[0], color[1], color[2], alpha))
            else:
                blend_pixel(buf, width, x, y, color)


def draw_rect(
    buf: bytearray, width: int, height: int, x0: int, y0: int, x1: int, y1: int, color: RGBA
) -> None:
    for yy in range(max(0, y0), min(height, y1)):
        for xx in range(max(0, x0), min(width, x1)):
            blend_pixel(buf, width, xx, yy, color)


def draw_ring(
    buf: bytearray,
    width: int,
    height: int,
    cx: float,
    cy: float,
    inner: float,
    outer: float,
    color: RGBA,
) -> None:
    inner2 = inner * inner
    outer2 = outer * outer
    for y in range(height):
        for x in range(width):
            dx = x - cx
            dy = y - cy
            dist2 = dx * dx + dy * dy
            if inner2 <= dist2 <= outer2:
                blend_pixel(buf, width, x, y, color)


def draw_triangle(
    buf: bytearray,
    width: int,
    height: int,
    points: Tuple[Tuple[float, float], Tuple[float, float], Tuple[float, float]],
    color: RGBA,
) -> None:
    (x1, y1), (x2, y2), (x3, y3) = points
    min_x = int(math.floor(min(x1, x2, x3)))
    max_x = int(math.ceil(max(x1, x2, x3)))
    min_y = int(math.floor(min(y1, y2, y3)))
    max_y = int(math.ceil(max(y1, y2, y3)))
    det = (y2 - y3) * (x1 - x3) + (x3 - x2) * (y1 - y3)
    if abs(det) < 1e-6:
        return
    for y in range(min_y, max_y + 1):
        for x in range(min_x, max_x + 1):
            l1 = ((y2 - y3) * (x - x3) + (x3 - x2) * (y - y3)) / det
            l2 = ((y3 - y1) * (x - x3) + (x1 - x3) * (y - y3)) / det
            l3 = 1.0 - l1 - l2
            if l1 >= 0 and l2 >= 0 and l3 >= 0:
                blend_pixel(buf, width, x, y, color)


def blit_tile(canvas: bytearray, tile: bytearray, row: int, col: int) -> None:
    for ty in range(TILE):
        dest_y = row * TILE + ty
        src_start = ty * TILE * 4
        dest_start = pixel_index(WIDTH, col * TILE, dest_y)
        canvas[dest_start : dest_start + TILE * 4] = tile[src_start : src_start + TILE * 4]


def new_tile(bg_top: RGBA, bg_bottom: RGBA) -> bytearray:
    tile = make_canvas(TILE, TILE, (0, 0, 0, 0))
    fill_gradient(tile, TILE, TILE, bg_top, bg_bottom)
    return tile


def paint_lane_creep(
    hue_color: Tuple[int, int, int], glow_color: Tuple[int, int, int], boss: bool = False
) -> bytearray:
    tile = new_tile((12, 14, 18, 255), (8, 8, 12, 255))
    scale = 22 if boss else 16
    body_alpha = 230 if boss else 210
    draw_circle(tile, TILE, TILE, 36, 40, scale, (*hue_color, body_alpha), 0.3)
    draw_circle(tile, TILE, TILE, 36, 30, scale * 0.75, (250, 245, 240, 200), 0.6)
    eye_offset = 8 if boss else 6
    eye_radius = 7 if boss else 5
    draw_circle(tile, TILE, TILE, 36 - eye_offset, 28, eye_radius, (250, 255, 255, 255))
    draw_circle(tile, TILE, TILE, 36 + eye_offset, 28, eye_radius, (250, 255, 255, 255))
    pupil_radius = 4 if boss else 3
    draw_circle(tile, TILE, TILE, 36 - eye_offset, 28, pupil_radius, (20, 40, 40, 255))
    draw_circle(tile, TILE, TILE, 36 + eye_offset, 28, pupil_radius, (20, 40, 40, 255))
    draw_ring(tile, TILE, TILE, 36, 36, scale + 2, scale + 8, (*glow_color, 80))
    draw_ring(tile, TILE, TILE, 36, 36, scale + 8, scale + 12, (*glow_color, 45))
    return tile


def paint_arrow_tower(level: int) -> bytearray:
    tile = new_tile((16, 18, 24, 255), (8, 10, 14, 255))
    base_height = 38
    draw_rect(tile, TILE, TILE, 20, base_height, 52, 66, (70, 70, 90, 255))
    draw_rect(tile, TILE, TILE, 24, base_height - 10, 48, 66, (110, 120, 150, 255))
    draw_rect(tile, TILE, TILE, 28, base_height - 18, 44, base_height + 4, (150, 165, 210, 255))
    accent = [
        (220, 240, 255),
        (190, 220, 255),
        (255, 255, 180),
    ][level]
    draw_triangle(
        tile,
        TILE,
        TILE,
        (
            (36, base_height - 26),
            (24, base_height - 6),
            (48, base_height - 6),
        ),
        (*accent, 255),
    )
    draw_circle(tile, TILE, TILE, 36, base_height - 10, 8, (40, 50, 60, 200))
    draw_circle(tile, TILE, TILE, 36, base_height - 10, 4, ((*accent, 255)))
    return tile


def paint_cannon_tower(level: int) -> bytearray:
    tile = new_tile((22, 18, 16, 255), (12, 10, 8, 255))
    draw_rect(tile, TILE, TILE, 18, 46, 54, 66, (60, 40, 28, 255))
    draw_rect(tile, TILE, TILE, 22, 50, 50, 66, (110, 70, 40, 255))
    draw_circle(tile, TILE, TILE, 36, 40, 16, (180, 110, 60, 255), 0.4)
    barrel_length = 20 + level * 4
    barrel_color = [
        (90, 100, 120, 255),
        (120, 130, 150, 255),
        (160, 170, 185, 255),
    ][level]
    draw_rect(tile, TILE, TILE, 32, 26, 32 + barrel_length, 34, barrel_color)
    draw_rect(tile, TILE, TILE, 30, 32, 34, 50, (60, 60, 70, 255))
    draw_circle(tile, TILE, TILE, 32 + barrel_length, 30, 6, (30, 30, 35, 255))
    draw_circle(tile, TILE, TILE, 36, 40, 6, (250, 240, 230, 220))
    return tile


def paint_frost_tower(level: int) -> bytearray:
    tile = new_tile((16, 20, 32, 255), (10, 12, 20, 255))
    draw_circle(tile, TILE, TILE, 36, 52, 16, (60, 90, 140, 255))
    draw_circle(tile, TILE, TILE, 36, 52, 12, (110, 150, 210, 255))
    spike_color = [
        (150, 200, 255, 255),
        (180, 220, 255, 255),
        (220, 240, 255, 255),
    ][level]
    for angle_deg in range(0, 360, 60):
        angle = math.radians(angle_deg)
        x0 = 36 + math.cos(angle) * 6
        y0 = 46 + math.sin(angle) * 6
        x1 = 36 + math.cos(angle) * (18 + level * 2)
        y1 = 36 + math.sin(angle) * (18 + level * 2)
        draw_triangle(
            tile,
            TILE,
            TILE,
            (
                (36, 32),
                (x0, y0),
                (x1, y1),
            ),
            spike_color,
        )
    draw_circle(tile, TILE, TILE, 36, 32, 10 + level * 2, spike_color)
    draw_circle(tile, TILE, TILE, 36, 28, 6, (255, 255, 255, 240))
    return tile


def paint_arrow_projectile() -> bytearray:
    tile = new_tile((0, 0, 0, 0), (0, 0, 0, 0))
    draw_triangle(tile, TILE, TILE, ((12, 36), (42, 28), (42, 44)), (220, 230, 255, 255))
    draw_rect(tile, TILE, TILE, 42, 30, 60, 42, (160, 200, 255, 240))
    draw_triangle(tile, TILE, TILE, ((60, 28), (60, 44), (68, 36)), (255, 255, 255, 240))
    return tile


def paint_shell_projectile() -> bytearray:
    tile = new_tile((0, 0, 0, 0), (0, 0, 0, 0))
    draw_circle(tile, TILE, TILE, 36, 36, 12, (220, 180, 90, 255), 0.4)
    draw_circle(tile, TILE, TILE, 36, 36, 8, (255, 230, 150, 255))
    draw_ring(tile, TILE, TILE, 36, 36, 14, 20, (255, 210, 120, 120))
    return tile


def paint_frost_projectile() -> bytearray:
    tile = new_tile((0, 0, 0, 0), (0, 0, 0, 0))
    draw_triangle(tile, TILE, TILE, ((12, 24), (60, 36), (12, 48)), (180, 220, 255, 220))
    draw_triangle(tile, TILE, TILE, ((16, 30), (52, 36), (16, 42)), (120, 200, 255, 240))
    draw_circle(tile, TILE, TILE, 18, 36, 6, (255, 255, 255, 240))
    return tile


def paint_nova_projectile() -> bytearray:
    tile = new_tile((0, 0, 0, 0), (0, 0, 0, 0))
    draw_circle(tile, TILE, TILE, 36, 36, 16, (255, 180, 110, 240), 0.6)
    draw_ring(tile, TILE, TILE, 36, 36, 18, 26, (255, 220, 160, 160))
    draw_circle(tile, TILE, TILE, 36, 36, 6, (255, 255, 255, 255))
    return tile


def paint_grass_background() -> bytearray:
    tile = new_tile((34, 72, 44, 255), (18, 46, 26, 255))
    for y in range(0, TILE, 6):
        for x in range(0, TILE, 6):
            shade = int((x * 13 + y * 9) % 40)
            draw_circle(tile, TILE, TILE, x + 4, y + 4, 4, (70 + shade, 140 + shade, 80, 110), 0.65)
    for offset in range(-TILE, TILE, 12):
        draw_rect(tile, TILE, TILE, 0, offset + TILE // 2, TILE, offset + TILE // 2 + 2, (58, 110, 62, 70))
        draw_rect(tile, TILE, TILE, offset + TILE // 2, 0, offset + TILE // 2 + 2, TILE, (58, 110, 62, 70))
    draw_ring(tile, TILE, TILE, 36, 36, 18, 30, (96, 160, 102, 65))
    return tile


def paint_build_pad() -> bytearray:
    tile = new_tile((26, 58, 68, 255), (12, 32, 44, 255))
    draw_rect(tile, TILE, TILE, 10, 10, 62, 62, (30, 88, 108, 240))
    draw_rect(tile, TILE, TILE, 18, 18, 54, 54, (56, 170, 200, 240))
    draw_rect(tile, TILE, TILE, 24, 24, 48, 48, (120, 240, 255, 255))
    draw_ring(tile, TILE, TILE, 36, 36, 16, 32, (255, 255, 255, 180))
    draw_ring(tile, TILE, TILE, 36, 36, 20, 26, (255, 220, 160, 160))
    return tile


def paint_road_tile() -> bytearray:
    tile = new_tile((48, 52, 60, 255), (28, 30, 36, 255))
    draw_rect(tile, TILE, TILE, 6, 14, 66, 58, (38, 40, 48, 255))
    draw_rect(tile, TILE, TILE, 12, 20, 60, 52, (82, 86, 96, 255))
    draw_rect(tile, TILE, TILE, 32, 18, 40, 54, (220, 180, 52, 200))
    draw_rect(tile, TILE, TILE, 34, 18, 38, 54, (255, 240, 90, 255))
    draw_ring(tile, TILE, TILE, 36, 36, 18, 34, (200, 180, 120, 80))
    return tile


def paint_goal_tile() -> bytearray:
    tile = new_tile((78, 42, 38, 255), (42, 20, 18, 255))
    draw_rect(tile, TILE, TILE, 14, 14, 58, 58, (96, 40, 30, 255))
    draw_circle(tile, TILE, TILE, 36, 36, 22, (255, 120, 40, 255), 0.25)
    draw_circle(tile, TILE, TILE, 36, 36, 16, (255, 210, 120, 255), 0.4)
    draw_ring(tile, TILE, TILE, 36, 36, 16, 30, (255, 140, 80, 200))
    draw_circle(tile, TILE, TILE, 36, 36, 7, (255, 255, 240, 255))
    return tile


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
        raw.append(0)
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
    canvas = make_canvas(WIDTH, HEIGHT, (0, 0, 0, 0))

    # Row 0: creeps and boss.
    creeps = [
        paint_lane_creep((70, 200, 130), (80, 220, 160)),
        paint_lane_creep((220, 140, 60), (255, 190, 120)),
        paint_lane_creep((160, 120, 220), (200, 160, 255)),
        paint_lane_creep((200, 80, 160), (255, 140, 220), boss=True),
    ]
    for col, tile in enumerate(creeps):
        blit_tile(canvas, tile, 0, col)

    # Row 1: Arrow towers.
    for col in range(3):
        blit_tile(canvas, paint_arrow_tower(col), 1, col)

    # Row 2: Cannon towers.
    for col in range(3):
        blit_tile(canvas, paint_cannon_tower(col), 2, col)

    # Row 3: Frost towers.
    for col in range(3):
        blit_tile(canvas, paint_frost_tower(col), 3, col)

    # Row 4: Projectiles.
    projectiles = [
        paint_arrow_projectile(),
        paint_shell_projectile(),
        paint_frost_projectile(),
        paint_nova_projectile(),
    ]
    for col, tile in enumerate(projectiles):
        blit_tile(canvas, tile, 4, col)

    # Row 5: Terrain.
    terrain = [
        paint_grass_background(),
        paint_build_pad(),
        paint_road_tile(),
        paint_goal_tile(),
    ]
    for col, tile in enumerate(terrain):
        blit_tile(canvas, tile, 5, col)

    output_dir = os.path.join("frontide", "examples", "tower_defense", "assets")
    os.makedirs(output_dir, exist_ok=True)
    output_path = os.path.join(output_dir, "tower_defense_spritesheet.png")
    write_png(output_path, WIDTH, HEIGHT, bytes(canvas))
    print(f"Wrote {output_path} ({WIDTH}x{HEIGHT})")


if __name__ == "__main__":
    main()
