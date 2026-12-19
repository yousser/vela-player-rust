"""Compare our library screenshot with the member's real Windows 11 screenshot of the original.

Usage: python -I tools/compare_real.py <reference.jpg> <ours.png> <out_dir>

The reference is a phone-free screenshot of the original app on a real Windows 11 PC.
Its window border and rounded corners sit outside the client area, so the reference is
cropped to the client area (1126 x 720 px, at 9,9 in the screenshot) before comparing.
Writes compare-library-real.png (side by side: original | ours, with a difference strip)
and compare-library-real-diff.png (the difference, brightened), and prints the numbers.
"""
import json
import os
import sys

import numpy as np
from PIL import Image, ImageDraw

# Client area of the original window inside the reference screenshot (left, top, right, bottom).
CLIENT = (9, 9, 1135, 729)
# A pixel counts as different when its colour differs by more than this (0..255, mean of RGB).
DIFF_LEVEL = 24


def main() -> int:
    ref_path, ours_path, out = sys.argv[1], sys.argv[2], sys.argv[3]
    os.makedirs(out, exist_ok=True)
    ref = Image.open(ref_path).convert("RGB").crop(CLIENT)
    ours = Image.open(ours_path).convert("RGB")
    if ours.size != ref.size:
        ours = ours.resize(ref.size, Image.LANCZOS)
    a = np.asarray(ref, dtype=np.float32)
    b = np.asarray(ours, dtype=np.float32)
    diff = np.abs(a - b).mean(axis=2)
    numbers = {
        "reference_client_px": list(ref.size),
        "mean_abs_diff": round(float(diff.mean()), 2),
        "percent_pixels_differ": round(float((diff > DIFF_LEVEL).mean() * 100), 2),
    }
    w, h = ref.size
    gap, top = 12, 30
    sheet = Image.new("RGB", (w * 2 + gap, h + top), (255, 255, 255))
    sheet.paste(ref, (0, top))
    sheet.paste(ours, (w + gap, top))
    draw = ImageDraw.Draw(sheet)
    draw.text((6, 8), "Original (real Windows 11 screenshot, client area)", fill=(0, 0, 0))
    draw.text((w + gap + 6, 8), "Vela Player v0.4.3 (same screen, 1126 x 720)", fill=(0, 0, 0))
    sheet.save(os.path.join(out, "compare-library-real.png"))
    shade = np.clip(diff * 3, 0, 255).astype(np.uint8)
    Image.fromarray(shade).save(os.path.join(out, "compare-library-real-diff.png"))
    with open(os.path.join(out, "fidelity-real.json"), "w", encoding="utf-8") as f:
        json.dump(numbers, f, indent=2)
    print(json.dumps(numbers, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
