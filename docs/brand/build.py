# /// script
# requires-python = ">=3.11"
# dependencies = ["fonttools>=4.50"]
# ///
"""Build every Waft logo file from the mark defined below.

Run from the repo root:  uv run docs/brand/build.py
Writes SVGs to docs/brand/assets/, platform icons to src-tauri/icons/ (via `pnpm tauri icon`)
and PNGs to docs/brand/assets/png/ (via ImageMagick). Change this script, not the output.
"""

import shutil
import subprocess
from pathlib import Path

from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parents[2]
BRAND = ROOT / "docs/brand"
DIST = BRAND / "assets"  # not "dist": the root .gitignore ignores dist/
FONT = BRAND / "fonts/PlusJakartaSans[wght].ttf"

PERIWINKLE, MINT, INK, WHITE = "#6f7cf7", "#4fd1b8", "#1b1f3b", "#ffffff"
GRADIENT = (
    '<linearGradient id="g" x1=".29" y1=".05" x2=".71" y2=".95">'
    f'<stop offset="0" stop-color="{PERIWINKLE}"/><stop offset="1" stop-color="{MINT}"/></linearGradient>'
)


def glyph(color: str, flat: bool = False) -> str:
    """The P3 mark in a 64-unit box: a folded paper plane climbing a breeze swoosh.

    flat=True draws every fold at full opacity (for one-colour and template icons).
    """
    lower, keel = ("1", "1") if flat else (".78", ".55")
    return (
        f'<path d="M4 56C18 58 30 50 36 38" fill="none" stroke="{color}" stroke-width="5" stroke-linecap="round"/>'
        f'<g transform="translate(16 -4) scale(.74)" fill="{color}">'
        '<path d="M6 28 58 8 32 38z"/>'
        f'<path d="M32 38 58 8 44 56z" opacity="{lower}"/>'
        f'<path d="M32 38 30 52 38 46z" opacity="{keel}"/></g>'
    )


def small_glyph(color: str) -> str:
    """16 px fallback: the plane alone, larger, with no swoosh."""
    return (
        f'<g fill="{color}"><path d="M6 28 58 8 32 38z"/>'
        '<path d="M32 38 58 8 44 56z" opacity=".78"/><path d="M32 38 30 52 38 46z" opacity=".55"/></g>'
    )


def svg(w: int, h: int, body: str) -> str:
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">{body}</svg>\n'


def placed(inner: str, x: float, y: float, size: float) -> str:
    return f'<g transform="translate({x} {y}) scale({size / 64})">{inner}</g>'


def text_path(text: str, weight: int, height_px: float, color: str) -> tuple[str, float, float]:
    """Return (svg <path>, width, cap height) for text set in Plus Jakarta Sans, converted to outlines."""
    font = instantiateVariableFont(TTFont(FONT), {"wght": weight})
    gs, cmap = font.getGlyphSet(), font.getBestCmap()
    scale = height_px / font["OS/2"].sCapHeight
    pen = SVGPathPen(gs)
    bounds = BoundsPen(gs)
    x = 0.0
    tracking = -0.02 * font["head"].unitsPerEm if weight >= 800 else 0
    for ch in text:
        name = cmap[ord(ch)]
        # Flip y so the baseline sits at y=0 and text grows upward (SVG y points down).
        tp = TransformPen(pen, (1, 0, 0, -1, x, 0))
        gs[name].draw(tp)
        gs[name].draw(TransformPen(bounds, (1, 0, 0, -1, x, 0)))
        x += gs[name].width + tracking
    x -= tracking
    d = pen.getCommands()
    return (
        f'<path transform="scale({scale})" fill="{color}" d="{d}"/>',
        x * scale,
        font["OS/2"].sCapHeight * scale,
    )


def build_svgs() -> dict[str, str]:
    files: dict[str, str] = {}
    bg = f'<defs>{GRADIENT}</defs>'
    # Gradient in user space so a gradient-filled mark shares one sweep, not one per shape.
    user_gradient = GRADIENT.replace('x1=".29" y1=".05" x2=".71" y2=".95"', 'gradientUnits="userSpaceOnUse" x1="10" y1="0" x2="54" y2="64"')

    # App icon for desktop: rounded tile on the macOS 1024 grid (824 tile, 100 margin).
    files["icon.svg"] = svg(1024, 1024, bg + '<rect x="100" y="100" width="824" height="824" rx="185" fill="url(#g)"/>'
                            + placed(glyph(WHITE), 248, 244, 528))
    # Full-bleed square for iOS and stores: the OS applies its own mask.
    files["icon-fullbleed.svg"] = svg(1024, 1024, bg + '<rect width="1024" height="1024" fill="url(#g)"/>'
                                      + placed(glyph(WHITE), 192, 186, 640))
    # Android adaptive layers (108 dp canvas; keep the mark inside the 66 dp safe circle).
    files["android-bg.svg"] = svg(1024, 1024, bg + '<rect width="1024" height="1024" fill="url(#g)"/>')
    files["android-fg.svg"] = svg(1024, 1024, placed(glyph(WHITE), 272, 268, 480))
    files["android-monochrome.svg"] = svg(1024, 1024, placed(glyph(WHITE, flat=True), 272, 268, 480))
    # iOS 18 dark and tinted variants.
    files["icon-ios-dark.svg"] = svg(1024, 1024, f"<defs>{user_gradient}</defs>" + '<rect width="1024" height="1024" fill="#12142a"/>'
                                     + placed(glyph("url(#g)"), 192, 186, 640))
    files["icon-ios-tinted.svg"] = svg(1024, 1024, '<rect width="1024" height="1024" fill="#000"/>'
                                       + placed(glyph("#fff"), 192, 186, 640))
    # One-colour marks.
    for name, color in (("white", WHITE), ("ink", INK)):
        files[f"mark-{name}.svg"] = svg(64, 64, glyph(color, flat=True))
    files["mark-color.svg"] = svg(64, 64, f"<defs>{user_gradient}</defs>" + glyph("url(#g)", flat=True))
    # Tray icons: plane only, flat. macOS template must be black on transparent.
    files["tray-template.svg"] = svg(64, 64, small_glyph("#000").replace('opacity=".78"', "").replace('opacity=".55"', ""))
    files["tray-white.svg"] = svg(64, 64, small_glyph(WHITE).replace('opacity=".78"', "").replace('opacity=".55"', ""))
    # Favicon: tile with the small plane so it reads at 16 px.
    files["favicon.svg"] = svg(64, 64, bg + '<rect width="64" height="64" rx="14" fill="url(#g)"/>'
                               + placed(small_glyph(WHITE), 10, 10, 44))

    # Wordmark and lockup.
    for name, color in (("ink", INK), ("white", WHITE)):
        word, w, cap = text_path("waft", 800, 100, color)
        h = round(cap * 1.45)
        files[f"wordmark-{name}.svg"] = svg(round(w), h, f'<g transform="translate(0 {h - cap * 0.2})">{word}</g>')
        tile = f'<rect width="{h}" height="{h}" rx="{h * 0.225}" fill="url(#g)"/>' + placed(glyph(WHITE), h * 0.16, h * 0.15, h * 0.68)
        gap = h * 0.3
        files[f"lockup-{name}.svg"] = svg(round(h + gap + w), h, bg + tile
                                          + f'<g transform="translate({h + gap} {h - cap * 0.2})">{word}</g>')

    # Social preview, 1280 x 640.
    word, w, cap = text_path("waft", 800, 120, WHITE)
    tagline = "Send files to your devices and the people near you."
    _, lw, _ = text_path(tagline, 600, 30, WHITE)
    size = min(30, 30 * 700 / lw)  # fit the longer line in 700 px
    line, _, _ = text_path(tagline, 600, size, WHITE)
    line2, _, _ = text_path("Directly, privately, no account.", 600, size, WHITE)
    files["social.svg"] = svg(1280, 640, bg + '<rect width="1280" height="640" fill="url(#g)"/>'
                              + placed(glyph(WHITE), 110, 190, 240)
                              + f'<g transform="translate(420 330)">{word}</g>'
                              + f'<g transform="translate(424 {330 + size * 2.4})">{line}</g>'
                              + f'<g transform="translate(424 {330 + size * 4})">{line2}</g>')
    return files


def main() -> None:
    DIST.mkdir(exist_ok=True)
    for name, body in build_svgs().items():
        (DIST / name).write_text(body, encoding="utf-8")

    manifest = DIST / "tauri-icon.json"
    manifest.write_text(
        '{"default": "icon.svg", "android_bg": "android-bg.svg", "android_fg": "android-fg.svg",'
        ' "android_monochrome": "android-monochrome.svg", "bg_color": "#6f7cf7"}\n',
        encoding="utf-8",
    )
    tauri = ["pnpm", "--dir", str(ROOT), "tauri", "icon"]
    icons = ROOT / "src-tauri/icons"
    subprocess.run([*tauri, str(manifest), "-o", str(icons)], check=True, shell=True)
    # iOS needs the full-bleed square, not the desktop tile with transparent margins.
    tmp = DIST / "_ios"
    subprocess.run([*tauri, str(DIST / "icon-fullbleed.svg"), "-o", str(tmp)], check=True, shell=True)
    if (tmp / "ios").exists():
        shutil.rmtree(icons / "ios", ignore_errors=True)
        shutil.copytree(tmp / "ios", icons / "ios")
    shutil.rmtree(tmp, ignore_errors=True)

    # PNGs for the web, stores and social. Web favicons come from favicon.svg.
    png = DIST / "png"
    png.mkdir(exist_ok=True)
    jobs = [("favicon.svg", s, f"favicon-{s}.png") for s in (16, 32, 48)]
    jobs += [("icon-fullbleed.svg", s, f"icon-{s}.png") for s in (180, 192, 512, 1024)]
    jobs += [("icon-ios-dark.svg", 1024, "icon-ios-dark-1024.png"), ("icon-ios-tinted.svg", 1024, "icon-ios-tinted-1024.png")]
    for src, size, out in jobs:
        subprocess.run(["magick", "-background", "none", "-density", "600", str(DIST / src), "-resize", f"{size}x{size}", "-depth", "8", str(png / out)], check=True)
    subprocess.run(["magick", "-density", "144", str(DIST / "social.svg"), "-resize", "1280x640", "-depth", "8", str(png / "social-1280x640.png")], check=True)
    subprocess.run(["magick", *[str(png / f"favicon-{s}.png") for s in (16, 32, 48)], str(DIST / "favicon.ico")], check=True)


if __name__ == "__main__":
    main()
