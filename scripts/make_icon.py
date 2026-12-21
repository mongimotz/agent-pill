"""Draws the app icon: a capsule like the Akira pill inside a gear like the Rust logo's, on a dark rounded square.

Usage: python scripts/make_icon.py icons   (writes icons/icon.png and icons/icon.ico)
Small sizes (16, 24 px) leave out the teeth, which would only be noise there.
"""
import math, sys
from PIL import Image, ImageDraw

ORANGE = (217, 119, 87, 255)
BG = (20, 20, 22, 255)
WHITE = (240, 236, 230, 255)
SS = 4  # supersampling


def draw(size, teeth=True):
    S = size * SS
    k = S / 512
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((16 * k, 16 * k, S - 16 * k, S - 16 * k), radius=110 * k, fill=BG)
    c = S / 2
    if teeth:
        # gear like the one around the Rust logo: 32 pointed teeth on a thick ring
        n, r_out, r_root = 32, 222 * k, 192 * k
        step = 2 * math.pi / n
        pts = []
        for i in range(n):
            for frac, r in ((0.0, r_root), (0.4, r_out), (0.6, r_out)):
                a = step * (i + frac) - math.pi / 2 - step / 2
                pts.append((c + r * math.cos(a), c + r * math.sin(a)))
        d.polygon(pts, fill=ORANGE)
    else:
        d.ellipse((c - 205 * k, c - 205 * k, c + 205 * k, c + 205 * k), fill=ORANGE)
    ring_in = 148 * k
    d.ellipse((c - ring_in, c - ring_in, c + ring_in, c + ring_in), fill=BG)
    if teeth:
        # the five holes in the ring
        hr, hd = 11 * k, 171 * k
        for i in range(5):
            a = -math.pi / 2 + 2 * math.pi * i / 5
            x, y = c + hd * math.cos(a), c + hd * math.sin(a)
            d.ellipse((x - hr, y - hr, x + hr, y + hr), fill=BG)
    # capsule in the style of the Akira pill: tilted, one half orange, one half white
    L, W, o = 250 * k, 104 * k, 9 * k  # length, width, outline
    cap = Image.new("RGBA", (int(L + 4 * o), int(W + 4 * o)), (0, 0, 0, 0))
    cd = ImageDraw.Draw(cap)
    x0, y0 = 2 * o, 2 * o
    x1, y1 = x0 + L, y0 + W
    cd.rounded_rectangle((x0 - o, y0 - o, x1 + o, y1 + o), radius=W / 2 + o, fill=BG)
    mid = (x0 + x1) / 2
    cd.rounded_rectangle((x0, y0, x1, y1), radius=W / 2, fill=WHITE)
    left = Image.new("L", cap.size, 0)
    ImageDraw.Draw(left).rectangle((0, 0, mid, cap.size[1]), fill=255)
    orange = Image.new("RGBA", cap.size, (0, 0, 0, 0))
    ImageDraw.Draw(orange).rounded_rectangle((x0, y0, x1, y1), radius=W / 2, fill=ORANGE)
    cap.paste(orange, (0, 0), Image.composite(orange.split()[3], Image.new("L", cap.size, 0), left))
    cd.rectangle((mid - o / 2, y0, mid + o / 2, y1), fill=BG)  # seam
    cd.rounded_rectangle((x0 + W * 0.3, y0 + W * 0.17, mid - W * 0.25, y0 + W * 0.3), radius=W * 0.07, fill=(244, 190, 170, 255))  # shine
    cap = cap.rotate(40, resample=Image.BICUBIC, expand=True)
    img.alpha_composite(cap, (int(c - cap.size[0] / 2), int(c - cap.size[1] / 2)))
    return img.resize((size, size), Image.LANCZOS)


out = sys.argv[1]
draw(512).save(out + "/icon.png")
frames = [draw(s, teeth=s >= 32) for s in (16, 24, 32, 48, 64, 256)]
frames[-1].save(out + "/icon.ico", sizes=[f.size for f in frames], append_images=frames[:-1])
