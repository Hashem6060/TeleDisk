# Generates assets/icon.png (512), assets/icon.ico (16-256) and assets/logo.svg.
# The TeleDisk mark, black and white only: a "T" whose bar is a pill (the disk) and whose stem is
# broken into fading parts, like a large file being split and sent.
import os
from PIL import Image, ImageDraw

S = 1024            # drawing canvas
K = 4               # supersampling (antialias)
AQUI = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(AQUI, '..', 'assets')
os.makedirs(OUT, exist_ok=True)

PRETO, BORDA = (0, 0, 0, 255), (44, 44, 44, 255)
TILE, TILE_R = (40, 40, S - 40, S - 40), 224

# geometry (single source: used for the PNG/ICO and the SVG). Everything is centered at x = 512.
CX = S / 2
BAR = (CX - 290, 196, CX + 290, 328)                      # the T bar, a pill (radius = half the height)
STEM_W = 132                                               # width of each part of the stem
PARTS = [(368, 504, 255), (544, 680, 175), (720, 856, 96)]  # (top, bottom, gray tone)
PART_R = 34


def draw(tam):
    s = tam * K / S
    sc = lambda v: v * s
    box = lambda b: tuple(sc(x) for x in b)
    img = Image.new('RGBA', (tam * K, tam * K), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle(box(TILE), sc(TILE_R), fill=PRETO, outline=BORDA, width=max(1, round(sc(8))))
    d.rounded_rectangle(box(BAR), sc((BAR[3] - BAR[1]) / 2), fill=(255, 255, 255, 255))
    for topo, base, g in PARTS:
        d.rounded_rectangle(box((CX - STEM_W / 2, topo, CX + STEM_W / 2, base)), sc(PART_R), fill=(g, g, g, 255))
    return img.resize((tam, tam), Image.LANCZOS)


draw(1024).resize((512, 512), Image.LANCZOS).save(os.path.join(OUT, 'icon.png'))
sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [draw(t) for t in sizes]  # each size is drawn from scratch (sharper than scaling down)
imgs[-1].save(os.path.join(OUT, 'icon.ico'), sizes=[(t, t) for t in sizes], append_images=imgs[:-1])

parts_svg = '\n'.join(
    f'  <rect x="{CX - STEM_W / 2:.0f}" y="{t}" width="{STEM_W}" height="{b - t}" rx="{PART_R}" fill="#{g:02x}{g:02x}{g:02x}"/>'
    for t, b, g in PARTS)
svg = f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {S} {S}" width="512" height="512">
  <rect x="{TILE[0]}" y="{TILE[1]}" width="{TILE[2] - TILE[0]}" height="{TILE[3] - TILE[1]}" rx="{TILE_R}" fill="#000" stroke="#2c2c2c" stroke-width="8"/>
  <rect x="{BAR[0]:.0f}" y="{BAR[1]}" width="{BAR[2] - BAR[0]:.0f}" height="{BAR[3] - BAR[1]}" rx="{(BAR[3] - BAR[1]) / 2:.0f}" fill="#fff"/>
{parts_svg}
</svg>
'''
open(os.path.join(OUT, 'logo.svg'), 'w', encoding='utf-8').write(svg)
print('ok')
