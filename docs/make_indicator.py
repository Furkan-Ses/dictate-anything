"""Turns the frames of examples/render_indicator.rs into docs/indicator.webp (needs Pillow)."""

import sys
from pathlib import Path

from PIL import Image

SIZE = (928, 336)
CROP = (136, 32, 792, 272)  # the empty room around the ribbon
STEP = 2  # 30 of the 60 frames per second

frames = []
while len(data := sys.stdin.buffer.read(SIZE[0] * SIZE[1] * 4)) == SIZE[0] * SIZE[1] * 4:
    # Pillow stores plain alpha, the renderer writes premultiplied colors.
    frame = Image.frombytes("RGBa", SIZE, data).convert("RGBA").crop(CROP)
    # The faint shade behind the ribbon (alpha up to 28) turns into bands when compressed.
    frame.putalpha(frame.getchannel("A").point(lambda a: max(0, a - 28) * 255 // 227))
    frames.append(frame)
frames = frames[::STEP]
out = Path(__file__).with_name("indicator.webp")
frames[0].save(
    out, save_all=True, append_images=frames[1:], duration=1000 * STEP // 60, loop=0, quality=60, alpha_quality=60, method=6
)
print(f"{out}: {len(frames)} frames, {out.stat().st_size // 1024} KB")
