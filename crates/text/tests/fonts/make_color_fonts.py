#!/usr/bin/env python3
"""Builds the FFTestEmoji-*.ttf color-font fixtures used by the text and render tests.

Run once, offline, from this directory:

    python3 make_color_fonts.py

It needs fontTools (with feaLib) and the `ttx` command on PATH. Every glyph and
bitmap is drawn by this script; the fonts carry no third-party design.

Fonts (1000 units per em, ascender 800, descender -200, every emoji 1000 wide):

- COLRv0: two layers per emoji (CPAL palette 0 with two colors).
- COLRv1: a linear gradient body (PaintLinearGradient inside PaintGlyph) and
  details painted with the text color (palette index 0xFFFF).
- sbix: PNG strikes at 32 and 64 ppem.
- CBDT: CBDT/CBLC with format 17 PNG bitmaps at 109 ppem, compiled from TTX XML.
- Empty: U+1F600 maps to a glyph with no outline and no color data.
- Flags: outline glyphs for regional indicators A to D (U+1F1E6..U+1F1E9) and a
  `ccmp` ligature for B followed by C only (no color data).
- COLRv1Sweep: smile fills its body with one sweep gradient (red at 0 degrees
  to blue at 360); man stacks 100 sweep layers, too costly to draw very large.
- COLRv1Fanout, COLRv1NestedClip, COLRv1Heavy, COLRv1HeavyComposite, CBDTHuge,
  CBDTCorrupt: hostile or edge-case variants, described in README.md.
- COLRv1Remask, COLRv1Tangled, COLRv1Gradients, COLRv1Nested: fonts built to be
  slow or memory-hungry to draw (rebuilt clip masks, self-crossing outlines,
  stacked radial gradients, nested layers), for the drawing-cost limits.
- sbixLarge: 120 bitmap glyphs (U+1FA00 onwards) whose PNG headers declare
  2,048 x 2,048 pixels without the pixel data, for the decoding cost.

All fonts map U+1F600 smile, U+1F468 man, U+1F469 woman, U+1F467 girl,
U+1F44D thumbs and U+1F3FD tone3; U+200D and U+FE0F map to an empty glyph of zero
advance. A `ccmp` feature forms `family` from man ZWJ woman ZWJ girl and
`thumbs_tone3` from thumbs tone3.
"""

import math
import os
import struct
import subprocess
import tempfile
import zlib

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from fontTools.ttLib import newTable
from fontTools.ttLib.tables.DefaultTable import DefaultTable
from fontTools.ttLib.tables.sbixGlyph import Glyph as SbixGlyph
from fontTools.ttLib.tables.sbixStrike import Strike as SbixStrike

UPEM = 1000
# 2026-01-01T00:00:00Z in seconds since 1904-01-01.
TIMESTAMP = 3850070400
ADV = 1000

EMOJI = [
    ("smile", 0x1F600),
    ("man", 0x1F468),
    ("woman", 0x1F469),
    ("girl", 0x1F467),
    ("thumbs", 0x1F44D),
    ("tone3", 0x1F3FD),
]
LIGATURES = ["family", "thumbs_tone3"]
VISIBLE = [n for n, _ in EMOJI] + LIGATURES

FEATURES = """
languagesystem DFLT dflt;
feature ccmp {
    sub man zwj woman zwj girl by family;
    sub thumbs tone3 by thumbs_tone3;
} ccmp;
"""

# --- Shapes (font units, y up) ----------------------------------------------------

def circle(pen, cx, cy, r, n=32, clockwise=True):
    pts = []
    for i in range(n):
        a = 2 * math.pi * i / n
        pts.append((round(cx + r * math.cos(a)), round(cy + r * math.sin(a))))
    if clockwise:
        pts.reverse()
    pen.moveTo(pts[0])
    for p in pts[1:]:
        pen.lineTo(p)
    pen.closePath()


def rect(pen, x0, y0, x1, y1):
    pen.moveTo((x0, y0))
    pen.lineTo((x0, y1))
    pen.lineTo((x1, y1))
    pen.lineTo((x1, y0))
    pen.closePath()


# Body and detail shapes of each visible emoji: lists of ("circle", cx, cy, r) or
# ("rect", x0, y0, x1, y1).
BODY = {
    "smile": [("circle", 500, 300, 420)],
    "man": [("rect", 150, -100, 850, 700)],
    "woman": [("circle", 500, 300, 400)],
    "girl": [("circle", 500, 250, 300)],
    "family": [("circle", 200, 300, 180), ("circle", 500, 300, 180), ("circle", 800, 300, 130)],
    "thumbs": [("rect", 300, -100, 700, 700)],
    "tone3": [("rect", 350, 0, 650, 300)],
    "thumbs_tone3": [("rect", 250, -150, 750, 750)],
}
DETAIL = {
    "smile": [("circle", 350, 420, 60), ("circle", 650, 420, 60)],
    "man": [("rect", 300, 400, 400, 500), ("rect", 600, 400, 700, 500)],
    "woman": [("circle", 380, 400, 50), ("circle", 620, 400, 50)],
    "girl": [("circle", 420, 330, 40), ("circle", 580, 330, 40)],
    "family": [("circle", 500, 300, 50)],
    "thumbs": [("rect", 450, 500, 550, 650)],
    "tone3": [("rect", 450, 100, 550, 200)],
    "thumbs_tone3": [("rect", 400, 450, 600, 650)],
}


def draw(shapes):
    pen = TTGlyphPen(None)
    for s in shapes:
        if s[0] == "circle":
            circle(pen, *s[1:])
        else:
            rect(pen, *s[1:])
    return pen.glyph()


def empty():
    return TTGlyphPen(None).glyph()


# --- PNG writing (RGBA, no external libraries) ----------------------------------

def png(width, height, pixel):
    """`pixel(x, y)` returns (r, g, b, a) for pixel centers, y down."""
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            rows.extend(pixel(x, y))

    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def bitmap(name, size, body_rgb, detail_rgb):
    """Rasterizes the emoji `name` at `size` x `size` pixels (one em)."""

    def inside(shapes, fx, fy):
        for s in shapes:
            if s[0] == "circle":
                _, cx, cy, r = s
                if (fx - cx) ** 2 + (fy - cy) ** 2 <= r * r:
                    return True
            else:
                _, x0, y0, x1, y1 = s
                if x0 <= fx <= x1 and y0 <= fy <= y1:
                    return True
        return False

    def pixel(x, y):
        # Pixel center in font units; the em box spans y -200..800.
        fx = (x + 0.5) * UPEM / size
        fy = 800 - (y + 0.5) * UPEM / size
        if inside(DETAIL[name], fx, fy):
            return (*detail_rgb, 255)
        if inside(BODY[name], fx, fy):
            return (*body_rgb, 255)
        return (0, 0, 0, 0)

    return png(size, size, pixel)


# --- Fonts ----------------------------------------------------------------------

def base_font(family, color_layers, extra=()):
    """A font with the cmap, metrics and ccmp feature shared by every fixture.

    With `color_layers`, visible emoji have no outline of their own and `<name>.body`
    / `<name>.detail` layer glyphs are added; otherwise visible emoji are empty
    (bitmap fonts) when `color_layers` is False.
    """
    order = [".notdef", "space", "zwj"] + VISIBLE + [name for name, _ in extra]
    if color_layers:
        for n in VISIBLE:
            order += [n + ".body", n + ".detail"]
    fb = FontBuilder(UPEM, isTTF=True)
    fb.setupGlyphOrder(order)
    cmap = {0x20: "space", 0x200D: "zwj", 0xFE0F: "zwj"}
    for name, cp in list(EMOJI) + list(extra):
        cmap[cp] = name
    fb.setupCharacterMap(cmap)
    glyphs = {".notdef": draw([("rect", 100, 0, 500, 700)]), "space": empty(), "zwj": empty()}
    for name, _ in extra:
        glyphs[name] = empty()
    for n in VISIBLE:
        glyphs[n] = empty()
        if color_layers:
            glyphs[n + ".body"] = draw(BODY[n])
            glyphs[n + ".detail"] = draw(DETAIL[n])
    fb.setupGlyf(glyphs)
    metrics = {}
    for g in order:
        adv = 0 if g == "zwj" else (300 if g == "space" else (600 if g == ".notdef" else ADV))
        metrics[g] = (adv, 0)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupOS2(
        sTypoAscender=800,
        sTypoDescender=-200,
        usWinAscent=800,
        usWinDescent=200,
        yStrikeoutPosition=300,
        yStrikeoutSize=50,
    )
    fb.setupPost(underlinePosition=-100, underlineThickness=50)
    fb.setupNameTable({"familyName": family, "styleName": "Regular"})
    addOpenTypeFeaturesFromString(fb.font, FEATURES)
    # Fixed timestamps so that running the script again gives the same bytes.
    fb.font["head"].created = fb.font["head"].modified = TIMESTAMP
    fb.font.recalcTimestamp = False
    return fb


def build_colr0(path):
    fb = base_font("FFTestEmoji COLRv0", True)
    layers = {n: [(n + ".body", 0), (n + ".detail", 1)] for n in VISIBLE}
    fb.setupCOLR(layers, version=0)
    # Palette 0: body #ffcc00, detail #402000 (RGBA floats).
    fb.setupCPAL([[(1.0, 0.8, 0.0, 1.0), (0.25, 0.125, 0.0, 1.0)]])
    fb.save(path)


def build_colr1(path):
    fb = base_font("FFTestEmoji COLRv1", True)
    glyphs = {}
    for n in VISIBLE:
        glyphs[n] = {
            "Format": 1,  # PaintColrLayers
            "Layers": [
                {
                    "Format": 10,  # PaintGlyph
                    "Glyph": n + ".body",
                    "Paint": {
                        "Format": 4,  # PaintLinearGradient
                        "ColorLine": {
                            "Extend": "pad",
                            "ColorStop": [
                                {"StopOffset": 0.0, "PaletteIndex": 0, "Alpha": 1.0},
                                {"StopOffset": 1.0, "PaletteIndex": 1, "Alpha": 1.0},
                            ],
                        },
                        "x0": 0,
                        "y0": -200,
                        "x1": 0,
                        "y1": 800,
                        "x2": 1000,
                        "y2": -200,
                    },
                },
                {
                    "Format": 10,  # PaintGlyph
                    "Glyph": n + ".detail",
                    "Paint": {"Format": 2, "PaletteIndex": 0xFFFF, "Alpha": 1.0},
                },
            ],
        }
    fb.setupCOLR(glyphs, version=1)
    # Palette 0: gradient from #ff3060 at the bottom to #3060ff at the top.
    fb.setupCPAL([[(1.0, 0.1875, 0.375, 1.0), (0.1875, 0.375, 1.0, 1.0)]])
    fb.save(path)


def sweep_layer(n):
    """`n.body` filled with a full-turn sweep gradient around the body center."""
    return {
        "Format": 10,  # PaintGlyph
        "Glyph": n + ".body",
        "Paint": {
            "Format": 8,  # PaintSweepGradient
            "ColorLine": {
                "Extend": "pad",
                "ColorStop": [
                    {"StopOffset": 0.0, "PaletteIndex": 0, "Alpha": 1.0},
                    {"StopOffset": 1.0, "PaletteIndex": 1, "Alpha": 1.0},
                ],
            },
            "centerX": 500,
            "centerY": 300,
            "startAngle": 0.0,
            "endAngle": 360.0,
        },
    }


def build_colr1_sweep(path):
    """smile: one sweep gradient body; man: 100 sweep layers (too complex)."""
    fb = base_font("FFTestEmoji COLRv1Sweep", True)
    glyphs = {}
    for n in VISIBLE:
        count = 100 if n == "man" else 1
        glyphs[n] = {
            "Format": 1,  # PaintColrLayers
            "Layers": [sweep_layer(n) for _ in range(count)]
            + [
                {
                    "Format": 10,  # PaintGlyph
                    "Glyph": n + ".detail",
                    "Paint": {"Format": 2, "PaletteIndex": 0xFFFF, "Alpha": 1.0},
                },
            ],
        }
    fb.setupCOLR(glyphs, version=1)
    # Palette 0: #ff0000 at 0 degrees turning to #0000ff at 360 degrees.
    fb.setupCPAL([[(1.0, 0.0, 0.0, 1.0), (0.0, 0.0, 1.0, 1.0)]])
    fb.save(path)


def build_flags(path):
    """Outline glyphs for regional indicators A to D and a flag ligature for B+C only."""
    letters = "abcd"
    order = [".notdef"] + ["ri_" + c for c in letters] + ["flag_bc"]
    fb = FontBuilder(UPEM, isTTF=True)
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap({0x1F1E6 + i: "ri_" + c for i, c in enumerate(letters)})
    glyphs = {".notdef": draw([("rect", 100, 0, 500, 700)])}
    for i, c in enumerate(letters):
        glyphs["ri_" + c] = draw([("rect", 100, 0, 200 + 150 * i, 700)])
    glyphs["flag_bc"] = draw([("rect", 50, 100, 1950, 600)])
    fb.setupGlyf(glyphs)
    metrics = {g: (2000 if g == "flag_bc" else ADV, 0) for g in order}
    metrics[".notdef"] = (600, 0)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupPost()
    fb.setupNameTable({"familyName": "FFTestEmoji Flags", "styleName": "Regular"})
    addOpenTypeFeaturesFromString(
        fb.font,
        "languagesystem DFLT dflt;\nfeature ccmp { sub ri_b ri_c by flag_bc; } ccmp;\n",
    )
    fb.font["head"].created = fb.font["head"].modified = TIMESTAMP
    fb.font.recalcTimestamp = False
    fb.save(path)


def build_sbix(path):
    fb = base_font("FFTestEmoji sbix", False)
    font = fb.font
    sbix = newTable("sbix")
    sbix.version = 1
    sbix.flags = 1
    for ppem in (32, 64):
        strike = SbixStrike(ppem=ppem, resolution=72)
        for n in VISIBLE:
            data = bitmap(n, ppem, (255, 140, 0), (60, 30, 0))
            # The image's bottom-left corner sits at the em box's bottom-left:
            # 200 units below the baseline.
            strike.glyphs[n] = SbixGlyph(
                glyphName=n,
                graphicType="png ",
                originOffsetX=0,
                originOffsetY=-round(200 * ppem / UPEM),
                imageData=data,
            )
        sbix.strikes[ppem] = strike
    font["sbix"] = sbix
    fb.save(path)


def build_sbix_strikes(path, damaged_side):
    """Strikes at 32, 64 and 128 ppem; every image of the 64 ppem strike is
    damaged: a valid header declaring `damaged_side` pixels square, but
    almost no pixel data. Text whose size moves through 33 to 64 px draws
    from that strike on some frames only."""
    fb = base_font("FFTestEmoji sbixStrikes", False)
    font = fb.font
    sbix = newTable("sbix")
    sbix.version = 1
    sbix.flags = 1

    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    damaged = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", damaged_side, damaged_side, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(8)))
        + chunk(b"IEND", b"")
    )
    for ppem in (32, 64, 128):
        strike = SbixStrike(ppem=ppem, resolution=72)
        for n in VISIBLE:
            data = damaged if ppem == 64 else bitmap(n, ppem, (255, 140, 0), (60, 30, 0))
            strike.glyphs[n] = SbixGlyph(
                glyphName=n,
                graphicType="png ",
                originOffsetX=0,
                originOffsetY=-round(200 * ppem / UPEM),
                imageData=data,
            )
        sbix.strikes[ppem] = strike
    font["sbix"] = sbix
    fb.save(path)


# Code points of the glyphs of the `sbixLarge` fixture.
LARGE_GLYPHS = [0x1FA00 + i for i in range(120)]


def build_sbix_large(path):
    """120 glyphs (U+1FA00 to U+1FA77) whose PNGs declare 2,048 x 2,048
    pixels, each different, but hold almost no pixel data: decoding one
    fails. The renderer charges an image's decoding from its header, so text
    with many of them is refused without decoding any."""
    extra = [("large%d" % i, cp) for i, cp in enumerate(LARGE_GLYPHS)]
    fb = base_font("FFTestEmoji sbixLarge", False, extra)
    font = fb.font
    sbix = newTable("sbix")
    sbix.version = 1
    sbix.flags = 1
    strike = SbixStrike(ppem=64, resolution=72)

    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    for i, (name, _) in enumerate(extra):
        data = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 2048, 2048, 8, 6, 0, 0, 0))
            + chunk(b"tEXt", b"n\x00" + str(i).encode())
            + chunk(b"IDAT", zlib.compress(bytes(8)))
            + chunk(b"IEND", b"")
        )
        strike.glyphs[name] = SbixGlyph(
            glyphName=name, graphicType="png ", originOffsetX=0, originOffsetY=-13, imageData=data
        )
    sbix.strikes[64] = strike
    font["sbix"] = sbix
    fb.save(path)


def build_cbdt(path):
    fb = base_font("FFTestEmoji CBDT", False)
    with tempfile.TemporaryDirectory() as tmp:
        base = os.path.join(tmp, "base.ttf")
        fb.save(base)
        order = TTFont(base).getGlyphOrder()
        ppem = 109
        names = [n for n in order if n in VISIBLE]
        ids = [order.index(n) for n in names]
        assert ids == list(range(ids[0], ids[0] + len(ids))), "emoji glyph ids must be consecutive"
        bearing_y = round(800 * ppem / UPEM)
        strike = []
        for n in names:
            data = bitmap(n, ppem, (0, 200, 80), (0, 60, 20))
            strike.append(
                f"""      <cbdt_bitmap_format_17 name="{n}">
        <SmallGlyphMetrics>
          <height value="{ppem}"/>
          <width value="{ppem}"/>
          <BearingX value="0"/>
          <BearingY value="{bearing_y}"/>
          <Advance value="{ppem}"/>
        </SmallGlyphMetrics>
        <rawimagedata>
          {data.hex()}
        </rawimagedata>
      </cbdt_bitmap_format_17>"""
            )
        locs = "\n".join(f'        <glyphLoc name="{n}"/>' for n in names)
        line = "".join(
            f'          <{k} value="{v}"/>\n'
            for k, v in [
                ("ascender", bearing_y),
                ("descender", -(ppem - bearing_y)),
                ("widthMax", ppem),
                ("caretSlopeNumerator", 0),
                ("caretSlopeDenominator", 0),
                ("caretOffset", 0),
                ("minOriginSB", 0),
                ("minAdvanceSB", 0),
                ("maxBeforeBL", 0),
                ("minAfterBL", 0),
                ("pad1", 0),
                ("pad2", 0),
            ]
        )
        xml = f"""<?xml version="1.0" encoding="UTF-8"?>
<ttFont sfntVersion="\\x00\\x01\\x00\\x00" ttLibVersion="4.0">
  <CBDT>
    <header version="3.0"/>
    <strikedata index="0">
{chr(10).join(strike)}
    </strikedata>
  </CBDT>
  <CBLC>
    <header version="3.0"/>
    <strike index="0">
      <bitmapSizeTable>
        <sbitLineMetrics direction="hori">
{line}        </sbitLineMetrics>
        <sbitLineMetrics direction="vert">
{line}        </sbitLineMetrics>
        <colorRef value="0"/>
        <startGlyphIndex value="{ids[0]}"/>
        <endGlyphIndex value="{ids[-1]}"/>
        <ppemX value="{ppem}"/>
        <ppemY value="{ppem}"/>
        <bitDepth value="32"/>
        <flags value="1"/>
      </bitmapSizeTable>
      <eblc_index_sub_table_1 imageFormat="17" firstGlyphIndex="{ids[0]}" lastGlyphIndex="{ids[-1]}">
{locs}
      </eblc_index_sub_table_1>
    </strike>
  </CBLC>
</ttFont>
"""
        ttx = os.path.join(tmp, "cbdt.ttx")
        with open(ttx, "w") as f:
            f.write(xml)
        subprocess.run(["ttx", "-q", "--no-recalc-timestamp", "-m", base, "-o", path, ttx], check=True)


def build_empty(path):
    fb = base_font("FFTestEmoji Empty", False)
    fb.save(path)


def build_colr_fanout(src, path, depth=12, fanout=10):
    """A hostile COLR v1 font: the smile is a chain of `depth` PaintColrLayers,
    each with `fanout` layers that all point at the next level, so the paint
    graph is tiny but expands to fanout**depth leaves."""

    f = TTFont(src, recalcTimestamp=False)
    order = f.getGlyphOrder()
    smile = order.index("smile")
    body = order.index("smile.body")
    header_len = 34
    list_off = header_len
    layers_off = list_off + 4 + 6
    n_layers = depth * fanout
    paints_off = layers_off + 4 + 4 * n_layers
    leaf = paints_off + 6 * depth
    solid = leaf + 6
    base_list = struct.pack(">I", 1) + struct.pack(">HI", smile, paints_off - list_off)
    layer_list = struct.pack(">I", n_layers)
    for i in range(depth):
        target = paints_off + 6 * (i + 1) if i + 1 < depth else leaf
        layer_list += struct.pack(">I", target - layers_off) * fanout
    paints = b"".join(struct.pack(">BBI", 1, fanout, i * fanout) for i in range(depth))
    # PaintGlyph (format 10) of the body filled with PaintSolid (format 2).
    paints += struct.pack(">B", 10) + (solid - leaf).to_bytes(3, "big") + struct.pack(">H", body)
    paints += struct.pack(">BHh", 2, 0, 1 << 14)
    header = struct.pack(">HHIIHIIIII", 1, 0, 0, 0, 0, list_off, layers_off, 0, 0, 0)
    table = DefaultTable("COLR")
    table.data = header + base_list + layer_list + paints
    del f["COLR"]
    f["COLR"] = table
    f.save(path)


class RawColr:
    """A COLR version 1 table written by hand, for paint graphs fontTools would
    reject or flatten. Paints are added with `paint`, which returns an index;
    references to other paints are indices and become offsets in `data`."""

    # A radial gradient is written with its two-stop color line right after it.
    SIZES = {"solid": 5, "glyph": 6, "layers": 6, "composite": 8, "radial": 31}

    def __init__(self):
        self.paints = []
        self.layers = []
        self.bases = []

    def paint(self, kind, *args):
        self.paints.append((kind, args))
        return len(self.paints) - 1

    def colr_layers(self, children):
        first = len(self.layers)
        self.layers += children
        return self.paint("layers", len(children), first)

    def data(self):
        header_len = 34
        list_off = header_len
        layers_off = list_off + 4 + 6 * len(self.bases)
        paints_off = layers_off + 4 + 4 * len(self.layers)
        # Offsets to child paints must be positive, and children are added
        # before their parents, so paints are written last added first.
        order = list(reversed(range(len(self.paints))))
        at = [0] * len(self.paints)
        pos = paints_off
        for i in order:
            at[i] = pos
            kind, args = self.paints[i]
            # A "stops" radial gradient has `args[0]` stops of 6 bytes.
            pos += 19 + 6 * args[0] if kind == "stops" else self.SIZES[kind]
        out = b""
        for i in order:
            kind, args = self.paints[i]
            me = at[i]
            if kind == "solid":  # palette index, alpha 1.0
                out += struct.pack(">BHh", 2, args[0], 1 << 14)
            elif kind == "glyph":  # child paint, glyph id
                out += bytes([10]) + (at[args[0]] - me).to_bytes(3, "big")
                out += struct.pack(">H", args[1])
            elif kind == "layers":  # count, first layer index
                out += struct.pack(">BBI", 1, args[0], args[1])
            elif kind == "composite":  # source, backdrop, mode
                out += bytes([32]) + (at[args[0]] - me).to_bytes(3, "big") + bytes([args[2]])
                out += (at[args[1]] - me).to_bytes(3, "big")
            elif kind == "radial":  # from palette color 0 to 1 over the body
                out += bytes([6]) + (16).to_bytes(3, "big")
                out += struct.pack(">hhHhhH", 500, 300, 0, 500, 300, 420)
                out += struct.pack(">BH", 0, 2)
                out += struct.pack(">hHh", 0, 0, 1 << 14) + struct.pack(">hHh", 1 << 14, 1, 1 << 14)
            elif kind == "stops":  # stop count: palette colors 0 and 1 by turns
                n = args[0]
                out += bytes([6]) + (16).to_bytes(3, "big")
                out += struct.pack(">hhHhhH", 500, 300, 0, 500, 300, 420)
                out += struct.pack(">BH", 0, n)
                for k in range(n):
                    out += struct.pack(">hHh", (k << 14) // max(n - 1, 1), k % 2, 1 << 14)
        base_list = struct.pack(">I", len(self.bases))
        for glyph, paint in sorted(self.bases):
            base_list += struct.pack(">HI", glyph, at[paint] - list_off)
        layer_list = struct.pack(">I", len(self.layers))
        layer_list += b"".join(struct.pack(">I", at[p] - layers_off) for p in self.layers)
        header = struct.pack(">HHIIHIIIII", 1, 0, 0, 0, 0, list_off, layers_off, 0, 0, 0)
        return header + base_list + layer_list + out


def build_raw_colr(src, path, make, outlines=None, cmap=None):
    """A copy of the COLRv1 font whose COLR table is `make(order)`'s RawColr,
    with the outline glyphs `outlines` (name: function drawing with a pen)
    added and `cmap` (code point: glyph name) mapped."""
    f = TTFont(src, recalcTimestamp=False)
    if outlines:
        order = f.getGlyphOrder()[:]
        for name, outline in outlines.items():
            pen = TTGlyphPen(None)
            outline(pen)
            f["glyf"][name] = pen.glyph()
            f["hmtx"][name] = (ADV, 0)
            order.append(name)
        f.setGlyphOrder(order)
        f["glyf"].glyphOrder = order
        f["maxp"].numGlyphs = len(order)
    for table in f["cmap"].tables if cmap else []:
        # Only the format 12 subtable reaches past U+FFFF.
        if table.format == 12:
            table.cmap.update(cmap)
    raw = make(f.getGlyphOrder())
    table = DefaultTable("COLR")
    table.data = raw.data()
    del f["COLR"]
    f["COLR"] = table
    f.save(path)


def nested_clip(order):
    """The smile: the body outline clips three layers: the eyes in palette color
    1, a paint with no glyph of its own (palette color 0) that fills the whole
    body once the eyes' clip is closed, and the eyes again on top."""
    c = RawColr()
    eyes = c.paint("glyph", c.paint("solid", 1), order.index("smile.detail"))
    layers = c.colr_layers([eyes, c.paint("solid", 0), eyes])
    c.bases.append((order.index("smile"), c.paint("glyph", layers, order.index("smile.body"))))
    return c


def heavy(order):
    """The smile: 3 layers, each of 165 layers filling the body (994 paint
    operations: within the operation budget, but too much drawing work)."""
    c = RawColr()
    item = c.paint("glyph", c.paint("solid", 0), order.index("smile.body"))
    mid = c.colr_layers([item] * 165)
    c.bases.append((order.index("smile"), c.colr_layers([mid] * 3)))
    return c


def heavy_composite(order):
    """The smile: 70 layers, each a composite (multiply) of the body over the
    body. A composite counts 10 operations, so this is 1 + 70 * (10 + 2 + 2) =
    981 operations: within the operation budget, but too much drawing work."""
    c = RawColr()
    body = c.paint("glyph", c.paint("solid", 0), order.index("smile.body"))
    item = c.paint("composite", body, body, 24)
    c.bases.append((order.index("smile"), c.colr_layers([item] * 70)))
    return c


def many_stops(stops, fills):
    """The smile: `fills` layers each filling the body with a radial gradient
    of `stops` color stops."""

    def make(order):
        c = RawColr()
        item = c.paint("glyph", c.paint("stops", stops), order.index("smile.body"))
        c.bases.append((order.index("smile"), c.colr_layers([item] * fills)))
        return c

    return make


def zigzag(n, x0, y0, x1, y1):
    """An outline of `n` points going back and forth between x0 and x1 at
    scattered heights, so that most of its edges cross each other."""

    def draw_zigzag(pen):
        pts = [(x0 if i % 2 == 0 else x1, y0 + (y1 - y0) * ((i * 7919) % n) // n) for i in range(n)]
        pen.moveTo(pts[0])
        for p in pts[1:]:
            pen.lineTo(p)
        pen.closePath()

    return draw_zigzag


def star(n, cx=500, cy=300, r=420):
    """A star polygon of `n` points joining nearly opposite points of a circle:
    every edge crosses most others."""
    k = n // 2 - 1 if (n // 2 - 1) % 2 == 1 else n // 2 - 2

    def draw_star(pen):
        pts = []
        for i in range(n):
            a = 2 * math.pi * ((i * k) % n) / n
            pts.append((round(cx + r * math.cos(a)), round(cy + r * math.sin(a))))
        pen.moveTo(pts[0])
        for p in pts[1:]:
            pen.lineTo(p)
        pen.closePath()

    return draw_star


def square(x0, y0, x1, y1):
    return lambda pen: rect(pen, x0, y0, x1, y1)


def remask(order):
    """The smile: a 2,000-point zigzag clips 100 blocks; each block is a small
    square clip around a square fill and a paint without a glyph of its own,
    so every block builds a new mask of both clips, zigzag included."""
    c = RawColr()
    blocks = []
    for _ in range(100):
        fill = c.paint("glyph", c.paint("solid", 0), order.index("sq.inner"))
        layers = c.colr_layers([fill, c.paint("solid", 1)])
        blocks.append(c.paint("glyph", layers, order.index("sq.outer")))
    outer = c.paint("glyph", c.colr_layers(blocks), order.index("zigzag"))
    c.bases.append((order.index("smile"), outer))
    return c


def tangled(order):
    """The smile: three fills of a 3,000-point star; its edges cross so often
    that it is too complex to draw at any size."""
    c = RawColr()
    fill = c.paint("glyph", c.paint("solid", 0), order.index("star"))
    c.bases.append((order.index("smile"), c.colr_layers([fill] * 3)))
    return c


# Code points of the glyphs of the `gradients` fixture.
GRADIENT_GLYPHS = [0x1F900 + i for i in range(12)]


def gradients(order):
    """Twelve glyphs (U+1F900 to U+1F90B) of 110 radial gradient fills of the
    body each: fine at small sizes, too much for one node at large ones."""
    c = RawColr()
    fill = c.paint("glyph", c.paint("radial"), order.index("smile.body"))
    layers = c.colr_layers([fill] * 110)
    for i in range(len(GRADIENT_GLYPHS)):
        c.bases.append((order.index("g%d" % i), layers))
    return c


def nested_layers(order):
    """The smile: 16 composites (multiply) nested in one another, each over
    the body, so 16 offscreen layers are open at once."""
    c = RawColr()
    node = c.paint("glyph", c.paint("solid", 0), order.index("smile.body"))
    for _ in range(16):
        body = c.paint("glyph", c.paint("solid", 1), order.index("smile.body"))
        node = c.paint("composite", node, body, 24)
    c.bases.append((order.index("smile"), node))
    return c


def build_cbdt_patched(src, path, patch):
    """A copy of the CBDT font with every embedded PNG changed by `patch`, which
    gets the PNG bytes and returns new bytes of the same length."""

    f = TTFont(src, recalcTimestamp=False, lazy=True)
    data = bytearray(f.reader["CBDT"])
    signature = b"\x89PNG\r\n\x1a\n"
    i = data.find(signature)
    while i >= 0:
        end = data.find(b"IEND", i) + 8
        png = bytes(data[i:end])
        new = patch(png)
        assert len(new) == len(png)
        data[i:end] = new
        i = data.find(signature, end)
    cbdt = DefaultTable("CBDT")
    cbdt.data = bytes(data)
    cblc = DefaultTable("CBLC")
    cblc.data = f.reader["CBLC"]
    f["CBDT"] = cbdt
    f["CBLC"] = cblc
    f.save(path)


def png_chunk(png, kind, change):
    """`png` with the data of its first `kind` chunk replaced by `change(data)`
    (same length) and the chunk's CRC recomputed."""
    i = png.find(kind) - 4
    (length,) = struct.unpack(">I", png[i:i + 4])
    data = change(png[i + 8:i + 8 + length])
    crc = struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    return png[:i + 8] + data + crc + png[i + 12 + length:]


def huge(png):
    """Declares 20000 x 20000 pixels."""
    return png_chunk(png, b"IHDR", lambda d: struct.pack(">II", 20000, 20000) + d[8:])


def corrupt(png):
    """Keeps a valid header but garbles the compressed pixels."""
    return png_chunk(png, b"IDAT", lambda d: d[:2] + bytes(b ^ 0x5A for b in d[2:]))


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    build_colr0(os.path.join(here, "FFTestEmoji-COLRv0.ttf"))
    build_colr1(os.path.join(here, "FFTestEmoji-COLRv1.ttf"))
    build_sbix(os.path.join(here, "FFTestEmoji-sbix.ttf"))
    build_sbix_large(os.path.join(here, "FFTestEmoji-sbixLarge.ttf"))
    build_sbix_strikes(os.path.join(here, "FFTestEmoji-sbixStrikes.ttf"), 64)
    build_sbix_strikes(os.path.join(here, "FFTestEmoji-sbixStrikesLarge.ttf"), 1024)
    build_cbdt(os.path.join(here, "FFTestEmoji-CBDT.ttf"))
    build_empty(os.path.join(here, "FFTestEmoji-Empty.ttf"))
    build_colr1_sweep(os.path.join(here, "FFTestEmoji-COLRv1Sweep.ttf"))
    build_flags(os.path.join(here, "FFTestEmoji-Flags.ttf"))
    # Hostile fonts: color data that must be refused rather than drawn.
    build_colr_fanout(
        os.path.join(here, "FFTestEmoji-COLRv1.ttf"),
        os.path.join(here, "FFTestEmoji-COLRv1Fanout.ttf"),
    )
    colr1 = os.path.join(here, "FFTestEmoji-COLRv1.ttf")
    build_raw_colr(colr1, os.path.join(here, "FFTestEmoji-COLRv1NestedClip.ttf"), nested_clip)
    build_raw_colr(colr1, os.path.join(here, "FFTestEmoji-COLRv1Heavy.ttf"), heavy)
    build_raw_colr(
        colr1, os.path.join(here, "FFTestEmoji-COLRv1HeavyComposite.ttf"), heavy_composite
    )
    build_raw_colr(
        colr1,
        os.path.join(here, "FFTestEmoji-COLRv1Remask.ttf"),
        remask,
        {
            "zigzag": zigzag(2000, 80, -120, 920, 720),
            "sq.outer": square(440, 240, 560, 360),
            "sq.inner": square(470, 270, 530, 330),
        },
    )
    build_raw_colr(
        colr1, os.path.join(here, "FFTestEmoji-COLRv1Tangled.ttf"), tangled, {"star": star(3000)}
    )
    build_raw_colr(
        colr1,
        os.path.join(here, "FFTestEmoji-COLRv1Gradients.ttf"),
        gradients,
        {"g%d" % i: (lambda pen: None) for i in range(len(GRADIENT_GLYPHS))},
        {cp: "g%d" % i for i, cp in enumerate(GRADIENT_GLYPHS)},
    )
    build_raw_colr(colr1, os.path.join(here, "FFTestEmoji-COLRv1Nested.ttf"), nested_layers)
    build_raw_colr(
        colr1, os.path.join(here, "FFTestEmoji-COLRv1ManyStops.ttf"), many_stops(257, 4)
    )
    cbdt = os.path.join(here, "FFTestEmoji-CBDT.ttf")
    build_cbdt_patched(cbdt, os.path.join(here, "FFTestEmoji-CBDTHuge.ttf"), huge)
    build_cbdt_patched(cbdt, os.path.join(here, "FFTestEmoji-CBDTCorrupt.ttf"), corrupt)


if __name__ == "__main__":
    main()
