"""Makes the interface's glyph atlas (atlas.r8: 1024 x H, one byte a texel) and its metrics
(metrics.rs), for every character the interface's words use.

Faces: 0 SemiBold (menu text), 1 ExtraBold Italic (titles, numbers, drawn larger so big numbers stay
sharp). Latin and Cyrillic come from Fira Sans Condensed (SIL Open Font License 1.1, FONT-OFL.txt);
CJK comes from Noto Sans SC (SIL Open Font License 1.1), upright in both faces.

The characters are ASCII, plus every non-ASCII character in src/lang.rs (so a translation's new letters
are picked up by re-running this). Glyphs are drawn at EMS pixels with a PAD border; the shader shrinks
them.

    python3 make_atlas.py <dir with the two Fira TTFs> <Noto Sans SC TTF> [src/lang.rs]
"""

import os
import sys
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
EMS = (56, 120)
W = 1024
PAD = 3
FIRA = ("FiraSansCondensed-SemiBold.ttf", "FiraSansCondensed-ExtraBoldItalic.ttf")
# Noto Sans SC is a variable font: the weights nearest the two faces.
CJK_WEIGHT = (600, 800)


def charset(lang_rs):
    """ASCII, and what the interface's words in `lang_rs` need beyond it."""
    with open(lang_rs, encoding="utf-8") as f:
        text = f.read()
    chars = {chr(c) for c in range(32, 127)}
    chars |= {ch for ch in text if ord(ch) >= 128}
    return sorted(chars)


def cjk(ch):
    return ord(ch) >= 0x2E80


def main():
    fonts = sys.argv[1]
    noto = sys.argv[2]
    lang_rs = sys.argv[3] if len(sys.argv) > 3 else os.path.join(HERE, "..", "lang.rs")
    chars = charset(lang_rs)
    faces = []
    for fi, em in enumerate(EMS):
        fira = ImageFont.truetype(os.path.join(fonts, FIRA[fi]), em)
        # A CJK font has no italic: both faces stand upright.
        cjk_font = ImageFont.truetype(noto, em)
        cjk_font.set_variation_by_axes([CJK_WEIGHT[fi]])
        faces.append((fira, cjk_font))
    x, y, row = 0, 0, 0
    glyphs = [[] for _ in EMS]
    for fi, (fira, cjk_font) in enumerate(faces):
        for ch in chars:
            font = cjk_font if cjk(ch) else fira
            asc = font.getmetrics()[0]
            b = font.getbbox(ch)
            adv = font.getlength(ch)
            w, h = (b[2] - b[0] + 2 * PAD, b[3] - b[1] + 2 * PAD) if ch != " " else (0, 0)
            if x + w > W:
                x, y, row = 0, y + row, 0
            glyphs[fi].append((ord(ch), x, y, w, h, b[0] - PAD, b[1] - PAD - asc, adv, font))
            x += w
            row = max(row, h)
    height = y + row
    img = Image.new("L", (W, height), 0)
    draw = ImageDraw.Draw(img)
    for face in glyphs:
        for code, gx, gy, w, h, left, top, adv, font in face:
            if w:
                # `top` is from the baseline; PIL draws from the ascender line.
                draw.text((gx - left, gy - top - font.getmetrics()[0]), chr(code), font=font, fill=255)
    with open(os.path.join(HERE, "atlas.r8"), "wb") as f:
        f.write(img.tobytes())
    with open(os.path.join(HERE, "metrics.rs"), "w", encoding="utf-8", newline="\n") as m:
        m.write("// Made by make_atlas.py: the atlas's size, the em the glyphs were drawn at, and each\n")
        m.write("// face's glyphs by code point: (x, y, w, h) in the atlas, (left, top) from the pen at the\n")
        m.write("// baseline, advance; in atlas pixels.\n")
        m.write(f"pub(super) const ATLAS_W: u32 = {W};\npub(super) const ATLAS_H: u32 = {height};\n")
        m.write(f"pub(super) const EM: [f32; 2] = [{EMS[0]}.0, {EMS[1]}.0];\n")
        m.write("#[derive(Clone, Copy)]\npub(super) struct Glyph {\n")
        m.write("    pub code: u32,\n    pub cell: [u16; 4],\n    pub offset: [i16; 2],\n    pub advance: f32,\n}\n")
        m.write(f"pub(super) const GLYPHS: [&[Glyph]; {len(EMS)}] = [\n")
        for fi in range(len(EMS)):
            m.write("    &[\n")
            for code, gx, gy, w, h, left, top, adv, _ in glyphs[fi]:
                m.write(
                    f"        Glyph {{ code: {code}, cell: [{gx}, {gy}, {w}, {h}], "
                    f"offset: [{left}, {top}], advance: {adv:.2f} }},\n"
                )
            m.write("    ],\n")
        m.write("];\n")
    print(f"atlas {W}x{height}, {len(chars)} characters a face")


if __name__ == "__main__":
    main()
