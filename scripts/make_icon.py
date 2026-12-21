"""Draws the app icon (sparkle on a dark rounded square)."""
import math, sys
from PIL import Image, ImageDraw
out = sys.argv[1]
S = 512
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle((16, 16, S - 16, S - 16), radius=110, fill=(20, 20, 22, 255))
c, R, r = S / 2, 170, 38
pts = []
for i in range(8):
    a = math.pi / 4 * i - math.pi / 2
    rad = R if i % 2 == 0 else r
    pts.append((c + rad * math.cos(a), c + rad * math.sin(a)))
d.polygon(pts, fill=(217, 119, 87, 255))
img.save(out + "/icon.png")
img.save(out + "/icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (256, 256)])
