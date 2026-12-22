"""Slice the 200x200 Morpheus pixel art into the layers used by the landing page.

Usage: python scripts/slice_morpheus.py <original-200x200.png>

Writes full-frame 200x200 transparent layers to docs/site/, so every layer lines
up at (0, 0). Body + both hands on black is checked to equal the original.
Needs Pillow and numpy.
"""

import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent.parent / "docs" / "site"
SIZE = 200
RED, BLUE = (225, 50, 50), (110, 190, 250)
BAYER = np.array([[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]]) / 16


def flood(mask, seeds, diagonal):
    """Pixels of `mask` connected to any seed (x, y)."""
    steps = [(0, 1), (1, 0), (0, -1), (-1, 0)]
    if diagonal:
        steps += [(1, 1), (1, -1), (-1, 1), (-1, -1)]
    out = np.zeros_like(mask)
    stack = [(y, x) for x, y in seeds if mask[y, x]]
    while stack:
        y, x = stack.pop()
        if out[y, x]:
            continue
        out[y, x] = True
        for dy, dx in steps:
            ny, nx = y + dy, x + dx
            if 0 <= ny < SIZE and 0 <= nx < SIZE and mask[ny, nx] and not out[ny, nx]:
                stack.append((ny, nx))
    return out


def layer(art, mask):
    return np.dstack([np.where(mask[..., None], art, 0), mask * 255]).astype(np.uint8)


def lit(art, mask, pill, tint):
    """The hand with light from the pill on the skin, in dithered steps."""
    ys, xs = np.nonzero(pill)
    yy, xx = np.mgrid[:SIZE, :SIZE]
    dist = np.hypot(xx - xs.mean(), yy - ys.mean())
    level = np.clip(1 - (dist - 5) / 24, 0, 1) * 3
    level = np.floor(level + BAYER[yy % 4, xx % 4]) / 3
    warm = 0.25 + 0.75 * np.array(tint) / max(tint)
    out = art * (1 - level[..., None] * 0.6 * (1 - warm))
    out[pill] = np.clip(art[pill] * 1.12 + 14, 0, 255)
    return layer(out, mask)


def glint(tint):
    """A small pill reflected in each lens."""
    out = np.zeros((SIZE, SIZE, 4), np.uint8)
    for x0 in (88, 104):
        for y, row in enumerate(["...##", ".###.", "##..."]):
            for x, c in enumerate(row):
                if c == "#":
                    out[47 + y, x0 + x] = (*(int(v * 0.8) for v in tint), 255)
    return out


def body_mask(rest):
    """Body pixels plus the black coat, so the rain stays behind the figure."""
    img = Image.new("1", (SIZE, SIZE))
    ImageDraw.Draw(img).polygon(
        [(77, 60), (75, 74), (40, 88), (34, 100), (32, 122), (34, 148), (50, 152), (52, 199),
         (147, 199), (148, 152), (160, 148), (161, 122), (159, 98), (153, 88), (121, 74), (119, 60)],
        fill=1,
    )
    mask = np.array(img) | rest
    for y in range(SIZE):
        xs = np.nonzero(rest[y])[0]
        if y < 126 and len(xs):
            mask[y, xs[0] : xs[-1] + 1] = True
    return mask


def main():
    art = np.array(Image.open(sys.argv[1]).convert("RGB"))
    if art.shape != (SIZE, SIZE, 3):
        sys.exit(f"expected a {SIZE}x{SIZE} image, got {art.shape[1]}x{art.shape[0]}")
    ink = art.any(axis=2)
    a = art.astype(int)
    pills = {"red": a[..., 0] - a[..., 1] > 80, "blue": a[..., 2] - a[..., 0] > 80}

    layers, hands = {}, np.zeros_like(ink)
    for name, tint in (("red", RED), ("blue", BLUE)):
        ys, xs = np.nonzero(pills[name])
        hand = flood(ink, [(xs[0], ys[0])], diagonal=True)
        # Black enclosed by the hand is drawn shadow; black outside is background.
        hand = ~flood(~hand, [(0, 0)], diagonal=False)
        hands |= hand
        layers[f"hand-{name}"] = layer(art, hand)
        layers[f"hand-{name}-lit"] = lit(art, hand, pills[name], tint)
        layers[f"glint-{name}"] = glint(tint)
    # Blank the hands, or the coat would show copies of them when they move.
    coat = np.where(hands[..., None], 0, art)
    layers["body"] = layer(coat, body_mask(ink & ~hands))

    OUT.mkdir(parents=True, exist_ok=True)
    for name, data in layers.items():
        Image.fromarray(data).save(OUT / f"{name}.png", optimize=True)

    frame = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 255))
    for name in ("body", "hand-red", "hand-blue"):
        frame.alpha_composite(Image.open(OUT / f"{name}.png").convert("RGBA"))
    assert np.array_equal(np.array(frame)[..., :3], art), "layers do not match the original"
    print("layers match the original:", ", ".join(sorted(layers)))


if __name__ == "__main__":
    main()
