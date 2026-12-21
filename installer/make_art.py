#!/usr/bin/env python3
# Makes the installer art for both platforms from assets/app-icon:
#   python3 installer/make_art.py
# Needs Pillow. The .icns step needs macOS (iconutil); elsewhere it is skipped.
# Colours and font follow the site (flint-landing/style.css).
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
ICON = Image.open(ROOT / "assets/app-icon/icon.png").convert("RGBA")
# the Dock-style one, with the macOS margin around the tile
MAC_ICON = Image.open(ROOT / "assets/app-icon/icon@2x.png").convert("RGBA")
FONT = ROOT / "assets/fonts/CascadiaCode.ttf"
WINDOWS = ROOT / "installer/windows/art"
MACOS = ROOT / "installer/macos/art"

TOP = (35, 38, 46)  # --background
BOTTOM = (26, 28, 34)
ACCENT = (116, 199, 236)  # --accent
TEXT = (225, 221, 228)  # --text
MUTED = (138, 138, 143)  # --dim

PAGE = (43, 43, 43)  # dark wizard page colour
SUPERSAMPLE = 4


def font(size, weight=b"Regular"):
    face = ImageFont.truetype(str(FONT), max(1, round(size)))
    face.set_variation_by_name(weight)
    return face


def backdrop(width, height, glow_center, glow_radius):
    """Vertical gradient with a soft accent glow, drawn at full size."""
    column = Image.new("RGB", (1, height))
    for y in range(height):
        t = y / max(1, height - 1)
        column.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)))
    image = column.resize((width, height)).convert("RGBA")
    glow = Image.new("RGBA", (width, height), ACCENT + (0,))
    x, y = glow_center
    ImageDraw.Draw(glow).ellipse(
        (x - glow_radius, y - glow_radius, x + glow_radius, y + glow_radius), fill=ACCENT + (46,)
    )
    glow = glow.filter(ImageFilter.GaussianBlur(glow_radius * 0.6))
    return Image.alpha_composite(image, glow)


def paste_icon(image, center, size):
    icon = ICON.resize((size, size), Image.LANCZOS)
    image.alpha_composite(icon, (round(center[0] - size / 2), round(center[1] - size / 2)))


def centered_text(draw, center, text, face, fill):
    draw.text(center, text, font=face, fill=fill, anchor="mm")


def wizard_image(width, height):
    """Inno's left panel on the welcome and finish pages: the dark page colour and the icon."""
    s = width / 164
    big_w, big_h = width * SUPERSAMPLE, height * SUPERSAMPLE
    image = Image.new("RGBA", (big_w, big_h), PAGE + (255,))
    paste_icon(image, (big_w / 2, big_h * 0.35), round(64 * s * SUPERSAMPLE))
    return image.resize((width, height), Image.LANCZOS).convert("RGB")


def wizard_small_image(width, height):
    """Inno's top-right header image. Transparent (32-bit, WizardImageAlphaFormat=defined) over the dark header.
    The icon sits at the top: the bottom strip stays free for the page content that is moved up over it."""
    s = width / 55
    image = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    size = round(44 * s)
    paste_icon(image, (width / 2, round(3 * s) + size / 2), size)
    return image


def dmg_background(scale):
    width, height = 660 * scale, 400 * scale
    big_w, big_h = width * SUPERSAMPLE, height * SUPERSAMPLE
    S = scale * SUPERSAMPLE
    image = backdrop(big_w, big_h, (big_w / 2, 170 * S), 150 * S)
    draw = ImageDraw.Draw(image)
    # arrow between the app (x 170) and Applications (x 490), at icon height
    y = 172 * S
    stroke = round(3 * S)
    arrow = ACCENT + (200,)
    draw.line((278 * S, y, 378 * S, y), fill=arrow, width=stroke)
    draw.line((364 * S, y - 12 * S, 380 * S, y), fill=arrow, width=stroke, joint="curve")
    draw.line((364 * S, y + 12 * S, 380 * S, y), fill=arrow, width=stroke, joint="curve")
    for x in (278 * S, 380 * S):
        r = stroke / 2
        draw.ellipse((x - r, y - r, x + r, y + r), fill=arrow)
    r = stroke / 2
    for dy in (-12 * S, 12 * S):
        draw.ellipse((364 * S - r, y + dy - r, 364 * S + r, y + dy + r), fill=arrow)
    centered_text(draw, (big_w / 2, 322 * S), "Drag Flint to Applications", font(15 * S), MUTED)
    return image.resize((width, height), Image.LANCZOS).convert("RGB")


def icns(path):
    if not shutil.which("iconutil"):
        print(f"skipped {path.name}: iconutil is macOS only", file=sys.stderr)
        return
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "Flint.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            MAC_ICON.resize((size, size), Image.LANCZOS).save(iconset / f"icon_{size}x{size}.png")
            MAC_ICON.resize((size * 2, size * 2), Image.LANCZOS).save(iconset / f"icon_{size}x{size}@2x.png")
        subprocess.run(["iconutil", "-c", "icns", "-o", str(path), str(iconset)], check=True)


def main():
    WINDOWS.mkdir(parents=True, exist_ok=True)
    MACOS.mkdir(parents=True, exist_ok=True)

    # sizes Inno Setup 6 lists for 100, 125, 150 and 200% scaling
    for percent, (w, h) in {100: (164, 314), 125: (192, 386), 150: (246, 459), 200: (328, 628)}.items():
        wizard_image(w, h).save(WINDOWS / f"wizard-{percent}.bmp")
    for percent, (w, h) in {100: (55, 58), 125: (64, 68), 150: (83, 80), 200: (110, 106)}.items():
        wizard_small_image(w, h).save(WINDOWS / f"wizard-small-{percent}.bmp")
    ICON.save(WINDOWS / "flint.ico", sizes=[(s, s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)])

    dmg_background(1).save(MACOS / "background.png")
    dmg_background(2).save(MACOS / "background@2x.png")
    icns(MACOS / "Flint.icns")


if __name__ == "__main__":
    main()
