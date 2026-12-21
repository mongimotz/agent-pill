"""Draws the app icon: the sparkle inside a Rust-style gear on a dark rounded square.

Usage: python scripts/make_icon.py icons   (writes icons/icon.png and icons/icon.ico)
Small sizes (16, 24 px) leave out the teeth, which would only be noise there.
"""
import math, sys
from PIL import Image, ImageDraw

ORANGE = (217, 119, 87, 255)
BG = (20, 20, 22, 255)
SS = 4  # supersampling


def draw(size, teeth=True):
    S = size * SS
    k = S / 512
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((16 * k, 16 * k, S - 16 * k, S - 16 * k), radius=110 * k, fill=BG)
    c = S / 2
    if teeth:
        # gear: ring with 32 blunt teeth, like the gear around the Rust logo
        n, r_out, r_root = 32, 214 * k, 190 * k
        pts = []
        for i in range(n):
            a0 = 2 * math.pi * i / n
            step = 2 * math.pi / n
            for frac, r in ((0.0, r_root), (0.18, r_out), (0.52, r_out), (0.70, r_root)):
                a = a0 + frac * step
                pts.append((c + r * math.cos(a), c + r * math.sin(a)))
        d.polygon(pts, fill=ORANGE)
        ring_in = 160 * k
    else:
        d.ellipse((c - 205 * k, c - 205 * k, c + 205 * k, c + 205 * k), fill=ORANGE)
        ring_in = 160 * k
    d.ellipse((c - ring_in, c - ring_in, c + ring_in, c + ring_in), fill=BG)
    # sparkle
    R, r = 128 * k, 30 * k
    pts = []
    for i in range(8):
        a = math.pi / 4 * i - math.pi / 2
        rad = R if i % 2 == 0 else r
        pts.append((c + rad * math.cos(a), c + rad * math.sin(a)))
    d.polygon(pts, fill=ORANGE)
    return img.resize((size, size), Image.LANCZOS)


out = sys.argv[1]
draw(512).save(out + "/icon.png")
frames = [draw(s, teeth=s >= 32) for s in (16, 24, 32, 48, 64, 256)]
frames[-1].save(out + "/icon.ico", sizes=[f.size for f in frames], append_images=frames[:-1])
