"""Build `assets/hc-tabs.ico` from `hc-tabs-mark.svg`.

Run from the repo root:

    python scripts/icon/build_icon.py

Needs Chrome (the rasteriser) and Pillow (the packer). Both are build-time only:
nothing here runs during `cargo build`, and the generator is not part of the
crate. The committed `.ico` is the artefact; this script is how it is rebuilt.

Why a script and not one export: an icon is not a picture that is scaled, it is a
family of pictures that must each read at its own size. Chrome renders the vector
at exactly 16, 20, 24... pixels, and the strokes are floored at ~1.3 px so the
smallest entries do not dissolve into grey. Below 24 px the two title dots merge
into noise, so those entries carry a single bar instead.
"""

import io
import os
import re
import subprocess
import sys
import tempfile

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
SOURCE = os.path.join(HERE, "hc-tabs-mark.svg")
TARGET = os.path.join(ROOT, "assets", "hc-tabs.ico")

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
CHROME = [
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
]
# A stroke thinner than this, at the rendered size, is not a stroke: it is a
# smear of half-lit pixels.
MIN_STROKE_PX = 1.3


def hinted(markup: str, size: int) -> str:
    """The same drawing with the strokes widened just enough to survive `size`."""
    units_per_px = 512 / size
    floor = MIN_STROKE_PX * units_per_px

    def widen(match):
        width = float(match.group(1))
        return 'stroke-width="{}"'.format(round(max(width, floor), 1))

    out = re.sub(r'stroke-width="([\d.]+)"', widen, markup)
    if size <= 24:
        # Two 1-px dots are two smudges; one bar still reads as window content.
        out = re.sub(r'<circle[^>]*/>', "", out)
        out = out.replace(
            '<line x1="52" y1="176"',
            '<rect x="92" y="104" width="150" height="30" fill="#E0DEF4"/>'
            '<line x1="52" y1="176"',
        )
        out = re.sub(r'<rect x="306"[^>]*/>', "", out)
    return out


def render(markup: str, size: int, profile: str) -> Image.Image:
    page = (
        '<!doctype html><meta charset="utf-8">'
        '<style>html,body{{margin:0;background:transparent}}'
        'svg{{display:block;width:{0}px;height:{0}px}}</style>{1}'
    ).format(size, markup)
    html = os.path.join(profile, "page-{}.html".format(size))
    png = os.path.join(profile, "page-{}.png".format(size))
    with open(html, "w", encoding="utf-8") as handle:
        handle.write(page)
    args = [
        CHROME_BIN,
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--no-first-run",
        "--no-default-browser-check",
        "--user-data-dir=" + profile,
        "--window-size={0},{0}".format(size),
        "--screenshot=" + png,
        "--default-background-color=00000000",
        "file:///" + html.replace("\\", "/"),
    ]
    done = subprocess.run(args, capture_output=True, timeout=120)
    if not os.path.exists(png):
        sys.stderr.write(done.stderr.decode("utf-8", "replace")[-1200:])
        raise SystemExit("chrome produced no screenshot at {} px".format(size))
    image = Image.open(png).convert("RGBA")
    os.remove(png)
    os.remove(html)
    return image


def main() -> int:
    global CHROME_BIN
    CHROME_BIN = next((path for path in CHROME if os.path.exists(path)), None)
    if not CHROME_BIN:
        raise SystemExit("no Chrome or Edge found to rasterise the mark")
    with open(SOURCE, encoding="utf-8") as handle:
        markup = handle.read()
    markup = re.sub(r"<!--.*?-->", "", markup, flags=re.S)

    frames = []
    with tempfile.TemporaryDirectory(prefix="hc-icon-") as profile:
        for size in SIZES:
            frames.append(render(hinted(markup, size), size, profile))

    # Pillow writes the largest frame first and keeps the rest as extra sizes.
    biggest = frames[-1]
    rest = frames[:-1]
    os.makedirs(os.path.dirname(TARGET), exist_ok=True)
    biggest.save(TARGET, format="ICO", sizes=[(s, s) for s in SIZES], append_images=rest)
    with open(TARGET, "rb") as handle:
        data = handle.read()
    print("{} bytes, {} entries: {}".format(
        len(data), int.from_bytes(data[4:6], "little"), SIZES))
    return 0


def install() -> int:
    """Copy the family where the shortcuts point, so they cannot drift apart.

    The Start-menu entries use `%LOCALAPPDATA%/hc-tabs/hc-tabs.ico` rather than the
    icon inside the executable: a rebuild renames the `.exe` out from under a running
    window, and a shortcut that pointed at the binary would lose its face for the
    minute a build takes.
    """
    import shutil

    target = os.path.join(
        os.environ.get("LOCALAPPDATA", os.path.expanduser("~")), "hc-tabs", "hc-tabs.ico"
    )
    os.makedirs(os.path.dirname(target), exist_ok=True)
    shutil.copyfile(TARGET, target)
    print("installed to", target)
    return 0


if __name__ == "__main__":
    if "--install" in sys.argv:
        raise SystemExit(install())
    raise SystemExit(main())
