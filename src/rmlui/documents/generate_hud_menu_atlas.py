"""Rasterize the web menu SVGs into hud_menu_atlas.tga (requires Pillow and ImageMagick)."""

from copy import deepcopy
from io import BytesIO
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

from PIL import Image, ImageDraw, ImageFilter

DOCUMENTS = Path(__file__).resolve().parent
MENU_HTML = DOCUMENTS.parents[3] / "rosebrowser/client/gui/dialogs/templates/menu.html"
MAGICK = "/opt/homebrew/bin/magick"
TILE = 64
PREFIX = "rose-menu-"
# SVG presentation values from mobile-menu.less.
CREAM = "#f5edda"
GOLD = "#dfce9b"


def sprite_slots():
    """Use the RCSS sprite rectangles as the packing manifest."""
    rcss = (DOCUMENTS / "hud_menu.rcss").read_text(encoding="utf-8")
    sheet = re.search(r"@spritesheet rose-menu\s*\{([^}]+)\}", rcss)
    if not sheet:
        raise ValueError("Missing rose-menu spritesheet")
    slots = {}
    for declaration in sheet[1].split(";"):
        if not declaration.strip():
            continue
        name, value = map(str.strip, declaration.split(":", 1))
        if name == "src" and value == "?rose-menu-atlas":
            continue
        rect = re.fullmatch(rf"(\d+)px\s+(\d+)px\s+{TILE}px\s+{TILE}px", value)
        if not name.startswith(PREFIX) or not rect:
            raise ValueError(f"Invalid atlas entry: {declaration.strip()}")
        x, y = map(int, rect.groups())
        name = name.removeprefix(PREFIX)
        if x % TILE or y % TILE or name in slots or (x, y) in slots.values():
            raise ValueError(f"Unaligned or duplicate atlas entry: {declaration.strip()}")
        slots[name] = (x, y)
    return slots


def rasterize(view_box, *elements):
    size = str(TILE * 4)
    svg = ET.Element("svg", xmlns="http://www.w3.org/2000/svg", viewBox=view_box, width=size, height=size)
    svg.extend(elements)
    png = subprocess.run(
        [MAGICK, "-background", "none", "MSVG:-", "-depth", "8", "PNG32:-"],
        input=ET.tostring(svg), stdout=subprocess.PIPE, check=True,
    ).stdout
    with Image.open(BytesIO(png)) as image:
        return image.convert("RGBA").resize((TILE, TILE), Image.Resampling.BOX)


def frame(toggle, well_color):
    rim = deepcopy(toggle.find("polygon[@class='hex-rim']"))
    well = deepcopy(toggle.find("polygon[@class='hex-well']"))
    rim.attrib.update(fill="#143c40", stroke=GOLD, **{"stroke-width": "1.3", "stroke-opacity": "1"})
    well.attrib.update(fill=well_color, stroke=GOLD, **{"stroke-width": ".6", "stroke-opacity": ".55"})
    image = rasterize(toggle.attrib["viewBox"], rim, well)

    # Bake a tighter shadow than the web filter, with a transparent sampling gutter.
    alpha = Image.new("L", image.size)
    alpha.paste(image.getchannel("A"), (0, 2))
    alpha = alpha.filter(ImageFilter.GaussianBlur(2)).point(lambda a: round(a * .55))
    ImageDraw.Draw(alpha).rectangle((0, 0, TILE - 1, TILE - 1), outline=0)
    shadow = Image.new("RGBA", image.size, "#001115")
    shadow.putalpha(alpha)
    return Image.alpha_composite(shadow, image)


def pictogram(svg, glyph_class):
    group = deepcopy(next(group for group in svg.findall("g") if glyph_class in group.get("class", "").split()))
    # MSVG starts with zero stroke opacity even when a stroke color is set.
    group.attrib.update(fill="none", stroke=CREAM, **{
        "stroke-width": "1.8", "stroke-opacity": "1", "stroke-linecap": "round", "stroke-linejoin": "round",
    })
    for solid in group.iter():
        if "solid" in solid.get("class", "").split():
            solid.attrib.update(fill=CREAM, **{"stroke-width": "1"})
    return rasterize(svg.attrib["viewBox"], group)


def main():
    slots = sprite_slots()
    menu = ET.parse(MENU_HTML)
    actions = {svg.attrib["data-menu-action"]: svg for svg in menu.iterfind(".//svg[@data-menu-action]")}
    toggle = actions.pop("toggle")
    glyphs = {name: (svg, "pictogram") for name, svg in actions.items()}
    glyphs.update({"toggle-collapsed": (toggle, "menu-glyph"), "toggle-open": (toggle, "close-glyph")})
    frames = {"frame": "#28665f", "frame-highlight": "#3b8a7c"}
    expected = glyphs.keys() | frames.keys()
    if slots.keys() != expected:
        raise ValueError(f"Atlas entries do not match menu SVGs: {sorted(slots.keys() ^ expected)}")

    size = (max(x for x, _ in slots.values()) + TILE, max(y for _, y in slots.values()) + TILE)
    atlas = Image.new("RGBA", size)
    for name, position in slots.items():
        sprite = frame(toggle, frames[name]) if name in frames else pictogram(*glyphs[name])
        if not sprite.getchannel("A").getbbox():
            raise ValueError(f"Empty raster for {PREFIX}{name}")
        atlas.paste(sprite, position)

    output = DOCUMENTS / "hud_menu_atlas.tga"
    atlas.save(output, compression="tga_rle", orientation=1)
    print(f"{output.name}: {atlas.width} x {atlas.height}, {len(slots)} sprites, {output.stat().st_size} bytes")


if __name__ == "__main__":
    main()
