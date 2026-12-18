"""Compare Vela Player screenshots with the original design screenshots.

Usage: python tools/compare.py <original_dir> <ours_dir> <out_dir>
Pairs: library.png, player.png, onboarding.png, settings.png, light.png.
Writes side-by-side images and prints measured numbers (mean absolute
difference, percent of pixels that differ, and a simple SSIM).
"""
import json
import os
import sys

import numpy as np
from PIL import Image, ImageDraw

PAIRS = {
    "library": "library.png",
    "player": "player.png",
    "onboarding": "onboarding.png",
    "settings": "settings.png",
    "equalizer": "settings.png",
    "light": "light.png",
}


# Video stage in the original player screenshot (x 302..1026, y 122..761).
# Only the player comparison reports a number without it, next to the full-image number.
STAGE_BOX = (302, 122, 1027, 762)


def ssim(a, b, exclude=None):
    """Mean SSIM over 8x8 windows on grey values (0..1 scale).

    exclude: optional boolean mask (same shape); windows touching it are left out.
    """
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    h, w = a.shape
    h8, w8 = h - h % 8, w - w % 8
    a = a[:h8, :w8].reshape(h8 // 8, 8, w8 // 8, 8).transpose(0, 2, 1, 3).reshape(-1, 64)
    b = b[:h8, :w8].reshape(h8 // 8, 8, w8 // 8, 8).transpose(0, 2, 1, 3).reshape(-1, 64)
    ma, mb = a.mean(1), b.mean(1)
    va, vb = a.var(1), b.var(1)
    cov = ((a - ma[:, None]) * (b - mb[:, None])).mean(1)
    s = ((2 * ma * mb + c1) * (2 * cov + c2)) / ((ma ** 2 + mb ** 2 + c1) * (va + vb + c2))
    if exclude is not None:
        m = exclude[:h8, :w8].reshape(h8 // 8, 8, w8 // 8, 8).transpose(0, 2, 1, 3).reshape(-1, 64)
        keep = ~m.any(1)
        return float(s[keep].mean()) if keep.any() else float("nan")
    return float(s.mean())


def measure(orig_path, ours_path, out_path, name):
    orig = Image.open(orig_path).convert("RGB")
    ours_img = Image.open(ours_path).convert("RGB")
    size_note = "same size" if orig.size == ours_img.size else f"resized from {ours_img.size[0]}x{ours_img.size[1]}"
    ours = ours_img.resize(orig.size, Image.LANCZOS)
    a = np.asarray(orig, dtype=np.float32)
    b = np.asarray(ours, dtype=np.float32)
    diff = np.abs(a - b)
    mad = float(diff.mean())
    pct = float((diff.max(axis=2) > 24).mean() * 100)
    grey_a = a.mean(axis=2)
    grey_b = b.mean(axis=2)
    s = ssim(grey_a, grey_b)

    w, h = orig.size
    canvas = Image.new("RGB", (w * 2 + 20, h + 60), (40, 40, 40))
    canvas.paste(orig, (0, 60))
    canvas.paste(ours, (w + 20, 60))
    d = ImageDraw.Draw(canvas)
    d.text((10, 8), f"Original ({name})", fill=(255, 255, 255))
    d.text((w + 30, 8), f"Rust replica ({size_note})", fill=(255, 255, 255))
    d.text((10, 30), f"mean abs diff {mad:.2f}  |  pixels differing {pct:.1f}%  |  SSIM {s:.3f}", fill=(255, 200, 120))
    canvas.save(out_path)
    result = {"screen": name, "mean_abs_diff": round(mad, 2), "pixels_differing_pct": round(pct, 2), "ssim": round(s, 4), "size": size_note}
    if name == "player":
        x0, y0, x1, y1 = STAGE_BOX
        mask = np.zeros(grey_a.shape, dtype=bool)
        mask[y0:y1, x0:x1] = True
        result["ssim_outside_video_stage"] = round(ssim(grey_a, grey_b, exclude=mask), 4)
    return result


def main():
    orig_dir, ours_dir, out_dir = sys.argv[1], sys.argv[2], sys.argv[3]
    os.makedirs(out_dir, exist_ok=True)
    results = []
    for name, fname in PAIRS.items():
        orig_path = os.path.join(orig_dir, fname)
        ours_path = os.path.join(ours_dir, f"{name}.png")
        if not (os.path.exists(orig_path) and os.path.exists(ours_path)):
            results.append({"screen": name, "error": "missing file"})
            continue
        out_path = os.path.join(out_dir, f"compare-{name}.png")
        results.append(measure(orig_path, ours_path, out_path, name))
    with open(os.path.join(out_dir, "fidelity.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2)
    for r in results:
        print(r)


if __name__ == "__main__":
    main()
