import sys
from PIL import Image, ImageDraw
res, out, night = sys.argv[1], sys.argv[2], sys.argv[3] == 'night'
S = 4 * 256
# Tile: the adaptive icon's background layer (ic_launcher_tile.xml), a vertical gradient from y=18 to y=90 of 108.
top, bot = ((0x3A,0x3C,0x42),(0x23,0x24,0x28)) if night else ((0xFA,0xFB,0xFC),(0xE2,0xE5,0xEA))
full = 108
vis0, vis = 18, 72  # the visible 72dp of the 108dp layers
tile = Image.new('RGBA', (S, S))
px = tile.load()
d = ImageDraw.Draw(tile)
for y in range(S):
    yy = vis0 + vis * (y + 0.5) / S
    f = min(1, max(0, (yy - 18) / 72))
    c = tuple(round(top[i] + (bot[i] - top[i]) * f) for i in range(3)) + (255,)
    d.line([(0, y), (S, y)], fill=c)
obj = Image.open(res + ('mipmap-night-xxxhdpi' if night else 'mipmap-xxxhdpi') + '/ic_launcher_object.webp').convert('RGBA')
k = obj.width / full
obj = obj.crop((round(vis0 * k), round(vis0 * k), round((vis0 + vis) * k), round((vis0 + vis) * k))).resize((S, S), Image.LANCZOS)
tile.alpha_composite(obj)
mask = Image.new('L', (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle([0, 0, S - 1, S - 1], radius=58 * 4, fill=255)
tile.putalpha(mask)
tile.resize((256, 256), Image.LANCZOS).save(out)
