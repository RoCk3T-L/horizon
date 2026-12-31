"""Makes the interface's glyph atlas (atlas.r8: 1024 x H, one byte a texel) and its metrics
(metrics.rs), for every character the interface's words use.

Faces: 0 SemiBold (menu text), 1 ExtraBold Italic (titles and numbers, drawn larger so big
numbers stay sharp), 2 the speedometer's HUD digits and letters (Archivo Italic, a condensed
oblique cut; the 1 and 4 are taken from Noto Sans Italic, whose shapes sit closer to the game's
HUD), 3 the analogue assist badges (upright Archivo Bold, turned letter by letter along the
arc), 4 the digital panel's assist labels (Archivo Italic, bolder and more condensed). Faces 0-1
come from Fira Sans Condensed and Noto Sans SC; faces 2-4 come from Archivo and Noto Sans. All
are under the SIL Open Font License 1.1 (FONT-OFL.txt).

The characters are ASCII, plus every non-ASCII character in the Rust sources under src (so a
translation's or debug readout's new letters are picked up by re-running this); face 2 only
carries the HUD's own characters. Glyphs are drawn at EMS pixels with a PAD border; the shader
shrinks them.

    python3 make_atlas.py <dir with the Fira TTFs, Archivo upright and italic and Noto Sans Italic> <Noto Sans SC TTF> [src/lang.rs]
"""

import os
import sys
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
EMS = (56, 120, 220, 220, 220)
W = 1024
PAD = 3
FIRA = ("FiraSansCondensed-SemiBold.ttf", "FiraSansCondensed-ExtraBoldItalic.ttf")
# Noto Sans SC is a variable font: the weights nearest the faces.
CJK_WEIGHT = (600, 800)
HUD_FONT = "Archivo-Italic-VF.ttf"
# Archivo is variable: Weight 520, Width 68 (axis order Weight, Width) is the cut closest to
# the Forza Horizon HUD: condensed, medium-bold, about 10 degrees oblique.
HUD_AXES = (520, 68)
# The HUD's 1 and 4 are closer to Noto Sans Italic (Weight 580, Width 74) than to Archivo's.
HUD_ALT_FONT = "NotoSans-Italic-VF.ttf"
HUD_ALT_AXES = (580, 74)
HUD_ALT_CHARS = {"1", "4"}
HUD_CHARS = sorted(set("0123456789ABCLMNPRSTH?"))
# Face 3: the analogue assist badges (upright bold Archivo; only the per-letter arc rotation
# tilts them). Only the badge letters.
ASSIST_FONT = "Archivo-Upright-VF.ttf"
ASSIST_AXES = (800, 95)
# Face 4: the digital panel's assist labels (bolder, more condensed oblique).
ASSIST_ITALIC_FONT = "Archivo-Italic-VF.ttf"
ASSIST_ITALIC_AXES = (750, 92)
ASSIST_CHARS = sorted(set("ABCLKMHPRST/ "))


def lz4_compress(data):
    """An LZ4 block (the decoder in fui.rs reads it) for the atlas: mostly zeros, so it packs small."""
    n = len(data)
    out = bytearray()
    table = {}
    anchor = 0
    i = 0
    while i + 4 <= n:
        key = data[i:i + 4]
        cand = table.get(key, -1)
        table[key] = i
        if cand < 0 or i - cand > 65535:
            i += 1
            continue
        m = 4
        while i + m < n and data[cand + m] == data[i + m] and m < 65535 + 18:
            m += 1
        lit = i - anchor
        match = m - 4
        out.append((min(lit, 15) << 4) | min(match, 15))
        if lit >= 15:
            rem = lit - 15
            while rem >= 255:
                out.append(255)
                rem -= 255
            out.append(rem)
        out.extend(data[anchor:i])
        out.extend((i - cand).to_bytes(2, "little"))
        if match >= 15:
            rem = match - 15
            while rem >= 255:
                out.append(255)
                rem -= 255
            out.append(rem)
        i += m
        anchor = i
    lit = n - anchor
    out.append(min(lit, 15) << 4)
    if lit >= 15:
        rem = lit - 15
        while rem >= 255:
            out.append(255)
            rem -= 255
        out.append(rem)
    out.extend(data[anchor:])
    return bytes(out)


def charset(lang_rs):
    """ASCII, and every non-ASCII character in the Rust sources under src."""
    src = os.path.dirname(os.path.abspath(lang_rs))
    text = ""
    for root, _, names in os.walk(src):
        for name in names:
            if name.endswith(".rs"):
                with open(os.path.join(root, name), encoding="utf-8") as f:
                    text += f.read()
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
    for fi in range(len(FIRA)):
        em = EMS[fi]
        fira = ImageFont.truetype(os.path.join(fonts, FIRA[fi]), em)
        # A CJK font has no italic: both faces stand upright.
        cjk_font = ImageFont.truetype(noto, em)
        cjk_font.set_variation_by_axes([CJK_WEIGHT[fi]])
        faces.append((fira, cjk_font))
    hud = ImageFont.truetype(os.path.join(fonts, HUD_FONT), EMS[2])
    hud.set_variation_by_axes(list(HUD_AXES))
    hud_alt = ImageFont.truetype(os.path.join(fonts, HUD_ALT_FONT), EMS[2])
    hud_alt.set_variation_by_axes(list(HUD_ALT_AXES))
    assist = ImageFont.truetype(os.path.join(fonts, ASSIST_FONT), EMS[3])
    assist.set_variation_by_axes(list(ASSIST_AXES))
    assist_italic = ImageFont.truetype(os.path.join(fonts, ASSIST_ITALIC_FONT), EMS[4])
    assist_italic.set_variation_by_axes(list(ASSIST_ITALIC_AXES))
    x, y, row = 0, 0, 0
    glyphs = [[] for _ in EMS]
    for fi in range(len(EMS)):
        face_chars = HUD_CHARS if fi == 2 else ASSIST_CHARS if fi >= 3 else chars
        for ch in face_chars:
            if fi == 2:
                font = hud_alt if ch in HUD_ALT_CHARS else hud
            elif fi == 3:
                font = assist
            elif fi == 4:
                font = assist_italic
            else:
                fira, cjk_font = faces[fi]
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
            if w == 0:
                continue
            # `top` is from the baseline; PIL draws from the ascender line.
            draw.text((gx - left, gy - top - font.getmetrics()[0]), chr(code), font=font, fill=255)
    raw = img.tobytes()
    with open(os.path.join(HERE, "atlas.r8"), "wb") as f:
        f.write(raw)
    with open(os.path.join(HERE, "atlas.lz4"), "wb") as f:
        f.write(lz4_compress(raw))
    with open(os.path.join(HERE, "metrics.rs"), "w", encoding="utf-8", newline="\n") as m:
        m.write("// Made by make_atlas.py: the atlas's size, the em the glyphs were drawn at, and each\n")
        m.write("// face's glyphs by code point: (x, y, w, h) in the atlas, (left, top) from the pen at the\n")
        m.write("// baseline, advance; in atlas pixels.\n")
        m.write(f"pub(super) const ATLAS_W: u32 = {W};\npub(super) const ATLAS_H: u32 = {height};\n")
        m.write(f"pub(super) const EM: [f32; {len(EMS)}] = [{', '.join(f'{e}.0' for e in EMS)}];\n")
        m.write("#[derive(Clone, Copy)]\npub(super) struct Glyph {\n")
        m.write("    pub code: u32,\n    pub cell: [u16; 4],\n    pub offset: [f32; 2],\n    pub advance: f32,\n}\n")
        m.write(f"pub(super) const GLYPHS: [&[Glyph]; {len(EMS)}] = [\n")
        for fi in range(len(EMS)):
            m.write("    &[\n")
            for code, gx, gy, w, h, left, top, adv, _ in glyphs[fi]:
                m.write(
                    f"        Glyph {{ code: {code}, cell: [{gx}, {gy}, {w}, {h}], "
                    f"offset: [{float(left):.2f}, {float(top):.2f}], advance: {adv:.2f} }},\n"
                )
            m.write("    ],\n")
        m.write("];\n")
    print(f"atlas {W}x{height}, {len(chars)} characters a face")


if __name__ == "__main__":
    main()
