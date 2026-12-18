# -*- coding: utf-8 -*-
"""Rasterize the Scrollog mark into PNG + ICO.

Geometry mirrors icons/icon.svg on a 512 master canvas:
  base tile : 0,0,512,512  rx=112
  ring      : centre-line rect 98,98,316,316 rx=62, stroke 44
              -> outer edge 76..436 rx=84, inner edge 120..392 rx=40
  core      : 196,196,120,120 rx=28

Usage:  python tools/gen_icons.py [icons_dir]
Needs:  Pillow
"""
import io
import os
import struct
import sys

from PIL import Image, ImageChops, ImageDraw

MASTER = 512
SS = 4

THEMES = {
    "dark": {"base": ((13, 18, 27), (7, 10, 15)), "accent": (94, 230, 192), "edge": None},
    "light": {"base": ((255, 255, 255), (246, 247, 249)), "accent": (11, 143, 120), "edge": (223, 228, 234)},
}

ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]
PNG_FILES = [(16, "16x16.png"), (32, "32x32.png"), (48, "48x48.png"), (64, "64x64.png"),
             (128, "128x128.png"), (256, "256x256.png"), (512, "icon.png")]


def _mask(size, inset, w, h, r, ss=SS):
    s = size * ss
    k = s / MASTER
    m = Image.new("L", (s, s), 0)
    ImageDraw.Draw(m).rounded_rectangle(
        [inset * k, inset * k, (inset + w) * k - 1, (inset + h) * k - 1],
        radius=r * k,
        fill=255,
    )
    return m


def render(size, theme, base=True, ss=SS):
    """Return an RGBA image of the mark at size x size."""
    s = size * ss
    k = s / MASTER
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    if base:
        top, bot = theme["base"]
        grad = Image.new("RGBA", (1, s))
        for y in range(s):
            t = y / max(1, s - 1)
            grad.putpixel((0, y), tuple(round(top[i] + (bot[i] - top[i]) * t) for i in range(3)) + (255,))
        img.paste(grad.resize((s, s)), (0, 0), _mask(size, 0, MASTER, MASTER, 112, ss))
        if theme["edge"]:
            edge_mask = Image.new("L", (s, s), 0)
            ImageDraw.Draw(edge_mask).rounded_rectangle(
                [0, 0, s - 1, s - 1], radius=112 * k, outline=255, width=max(1, round(2 * k))
            )
            img.paste(Image.new("RGBA", (s, s), theme["edge"] + (255,)), (0, 0), edge_mask)
    accent = Image.new("RGBA", (s, s), theme["accent"] + (255,))
    ring = ImageChops.subtract(_mask(size, 76, 360, 360, 84, ss), _mask(size, 120, 272, 272, 40, ss))
    img.paste(accent, (0, 0), ring)
    img.paste(accent, (0, 0), _mask(size, 196, 120, 120, 28, ss))
    return img.resize((size, size), Image.LANCZOS)


def _png_bytes(img):
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


def write_ico(path, frames):
    """frames: list of (size, png_bytes). Writes a PNG-frame ICO (Vista+)."""
    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries, blobs = [], []
    for size, data in frames:
        dim = 0 if size >= 256 else size
        entries.append(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
        blobs.append(data)
        offset += len(data)
    with open(path, "wb") as f:
        f.write(header)
        for e in entries:
            f.write(e)
        for b in blobs:
            f.write(b)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(here, "..", "icons")
    os.makedirs(out, exist_ok=True)
    dark = THEMES["dark"]
    for size, name in PNG_FILES:
        render(size, dark).save(os.path.join(out, name))
    render(512, THEMES["light"]).save(os.path.join(out, "icon-light.png"))
    write_ico(os.path.join(out, "icon.ico"), [(s, _png_bytes(render(s, dark))) for s in ICO_SIZES])
    print("icons written to", out)


if __name__ == "__main__":
    main()
