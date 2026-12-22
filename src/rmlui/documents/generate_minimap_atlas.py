"""Bake the Modern minimap glyphs into a 96 x 64 RGBA RLE TGA (ImageMagick + Pillow)."""

from io import BytesIO
from pathlib import Path
import subprocess
import xml.etree.ElementTree as ET

from PIL import Image, ImageOps

DOCUMENTS = Path(__file__).resolve().parent
TEMPLATE = DOCUMENTS.parents[3] / "rosebrowser/client/gui/dialogs/templates/minimap.html"
TILE = 32
CREAM = "#f5edda"
STROKE = {
    "fill": "none",
    "stroke": CREAM,
    "stroke-opacity": "1",
    "stroke-width": "1.4",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
}


def rasterize(view_box, shape, gutter=0):
    size = str(TILE * 4)
    svg = ET.Element("svg", xmlns="http://www.w3.org/2000/svg", viewBox=view_box, width=size, height=size)
    svg.append(shape)
    png = subprocess.run(
        ["magick", "-background", "none", "MSVG:-", "-depth", "8", "PNG32:-"],
        input=ET.tostring(svg), stdout=subprocess.PIPE, check=True,
    ).stdout
    inner = TILE - 2 * gutter
    with Image.open(BytesIO(png)) as image:
        sprite = image.convert("RGBA").resize((inner, inner), Image.Resampling.BOX)
    return ImageOps.expand(sprite, border=gutter) if gutter else sprite


def web_glyph(svg):
    group = ET.Element("g", STROKE)
    for shape in svg:
        kind = shape.get("class")
        if kind in ("day-mark", "knob"):
            shape.attrib.update(fill=CREAM, stroke="none")
        elif kind == "reels":
            shape.set("stroke-width", "1")
        elif kind == "door":
            shape.attrib.update(fill=CREAM, **{"fill-opacity": ".35"})
        group.append(shape)
    return rasterize(svg.attrib["viewBox"], group, gutter=1)


def main():
    buttons = {
        cls: button.find("svg")
        for button in ET.parse(TEMPLATE).getroot().findall("div")
        for cls in button.get("class", "").split()
    }
    glyphs = [web_glyph(buttons[f"{name}-button"]) for name in ("calendar", "roulette", "dungeon")]
    # The web uses a text expand glyph and border geometry for the two triangles.
    glyphs += [
        rasterize("0 0 16 16", ET.Element("path", STROKE | {"d": "M3 13 13 3 M8.5 3H13v4.5 M3 8.5V13h4.5"})),
        rasterize("0 0 16 16", ET.Element("path", d="M8 3 14 13H2Z", fill=CREAM)),
        rasterize("0 0 16 16", ET.Element("path", d="M2 2H14L8 12Z", fill=CREAM)),
    ]

    # Row-major order matches the sprite rectangles in minimap.rcss.
    atlas = Image.new("RGBA", (TILE * 3, TILE * 2))
    for i, glyph in enumerate(glyphs):
        bounds = glyph.getchannel("A").getbbox()
        if not bounds or min(bounds[0], bounds[1], TILE - bounds[2], TILE - bounds[3]) < 1:
            raise ValueError(f"Empty or unpadded minimap glyph in slot {i}")
        atlas.paste(glyph, (i % 3 * TILE, i // 3 * TILE))
    output = DOCUMENTS / "minimap_atlas.tga"
    atlas.save(output, compression="tga_rle", orientation=1)
    print(f"{output.name}: {atlas.width} x {atlas.height}, {len(glyphs)} sprites, {output.stat().st_size} bytes")


if __name__ == "__main__":
    main()
