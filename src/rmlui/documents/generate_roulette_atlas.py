"""Rasterize the six web roulette SVGs (requires Pillow and ImageMagick)."""

from io import BytesIO
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

from PIL import Image

DOCUMENTS = Path(__file__).resolve().parent
WEB_ROULETTE = DOCUMENTS.parents[3] / "rosebrowser/client/gui/dialogs/dailyroulette.js"
TILE = 64
COLS = 3


def main():
    source = WEB_ROULETTE.read_text(encoding="utf-8")
    declaration = re.search(r"^var ROULETTE_SYMBOL_SVGS = \[\n(.*?)^\];", source, re.M | re.S)
    if not declaration:
        raise ValueError("Missing web roulette symbol artwork")
    # Each array entry concatenates single-quoted SVG fragments. Only commas
    # outside the literals end an entry (path data can also contain commas).
    fragments = re.sub(r"^\s*//[^\n]*", "", declaration[1], flags=re.M)
    entries, parts = [], []
    for literal, delimiter in re.findall(r"'([^']*)'\s*(\+|,|$)", fragments.strip()):
        parts.append(literal)
        if delimiter != "+":
            entries.append("".join(parts))
            parts.clear()
    if parts or len(entries) != 6:
        raise ValueError(f"Expected six roulette symbols, got {len(entries)}")

    atlas = Image.new("RGBA", (COLS * TILE, 2 * TILE))
    size = str(TILE * 4)
    for index, entry in enumerate(entries):
        svg = ET.Element("svg", xmlns="http://www.w3.org/2000/svg", viewBox="0 0 40 40", width=size, height=size)
        svg.extend(ET.fromstring(f"<g>{entry}</g>"))
        # ImageMagick's internal SVG renderer defaults stroke opacity to zero.
        for element in svg:
            if "stroke" in element.attrib:
                element.attrib.setdefault("stroke-opacity", "1")
        png = subprocess.run(
            ["magick", "-background", "none", "MSVG:-", "-depth", "8", "PNG32:-"],
            input=ET.tostring(svg), stdout=subprocess.PIPE, check=True,
        ).stdout
        with Image.open(BytesIO(png)) as image:
            sprite = image.convert("RGBA").resize((TILE, TILE), Image.Resampling.BOX)
        if not sprite.getchannel("A").getbbox():
            raise ValueError(f"Empty raster for roulette symbol {index}")
        atlas.paste(sprite, (index % COLS * TILE, index // COLS * TILE))

    atlas.save(DOCUMENTS / "roulette_atlas.tga", compression="tga_rle", orientation=1)


if __name__ == "__main__":
    main()
