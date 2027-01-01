"""Draws the DMG window background (660x400 pt, plus a 2x copy) in Juno's plum and coral."""
import sys
from PIL import Image, ImageDraw, ImageFont

out = sys.argv[1]
W, H = 660, 400


def draw(scale):
    w, h = W * scale, H * scale
    img = Image.new("RGB", (w, h))
    px = img.load()
    top, bottom = (0x2f, 0x23, 0x3a), (0x22, 0x18, 0x28)
    for y in range(h):
        t = y / (h - 1)
        c = tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
        for x in range(w):
            px[x, y] = c
    d = ImageDraw.Draw(img, "RGBA")
    font = lambda size: ImageFont.truetype("/System/Library/Fonts/SFNS.ttf", size * scale)
    d.text((w / 2, 56 * scale), "Install Juno", font=font(26), fill=(255, 255, 255, 235), anchor="mm")
    d.text((w / 2, 86 * scale), "Double-click the icon to start the animated slide installer", font=font(13), fill=(235, 235, 245, 170), anchor="mm")
    return img


draw(1).save(out + "/bg.png")
draw(2).save(out + "/bg@2x.png")
