"""Draws the Install Juno app icon: the coral character on a plum tile."""
import sys
from PIL import Image, ImageDraw

S = 1024
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img, "RGBA")
d.rounded_rectangle((60, 60, S - 60, S - 60), radius=210, fill=(0x2f, 0x23, 0x3a, 255), outline=(255, 255, 255, 60), width=6)
# glass track with a coral fill and a white handle
d.rounded_rectangle((170, 700, S - 170, 830), radius=65, fill=(255, 255, 255, 26), outline=(255, 255, 255, 70), width=4)
d.rounded_rectangle((178, 708, 600, 822), radius=57, fill=(255, 122, 89, 255))
d.ellipse((540, 708, 654, 822), fill=(244, 240, 247, 255))
d.polygon([(582, 740), (620, 765), (582, 790)], fill=(192, 64, 38, 255))
# the character
d.ellipse((250, 600, 340, 650), fill=(0, 0, 0, 60))
d.rounded_rectangle((240, 330, 520, 610), radius=120, fill=(255, 122, 89, 255), outline=(255, 255, 255, 90), width=5)
d.ellipse((290, 420, 360, 500), fill="white"); d.ellipse((400, 420, 470, 500), fill="white")
d.ellipse((312, 440, 346, 484), fill=(0x2b, 0x16, 0x38, 255)); d.ellipse((422, 440, 456, 484), fill=(0x2b, 0x16, 0x38, 255))
d.rounded_rectangle((355, 535, 405, 555), radius=10, fill=(0x2b, 0x16, 0x38, 255))
d.rounded_rectangle((505, 455, 585, 505), radius=25, fill=(255, 122, 89, 255), outline=(255, 255, 255, 90), width=4)
d.rounded_rectangle((300, 596, 370, 640), radius=22, fill=(192, 64, 38, 255)); d.rounded_rectangle((390, 596, 460, 640), radius=22, fill=(192, 64, 38, 255))
# the Juno icon being pushed
icon = Image.open(sys.argv[1]).convert("RGBA").resize((250, 250))
mask = Image.new("L", (250, 250), 0); ImageDraw.Draw(mask).rounded_rectangle((0, 0, 249, 249), radius=56, fill=255)
img.paste(icon, (600, 360), mask)
img.save(sys.argv[2])
