"""Makes the same made-up test files every time, and the questions that the right files should answer.

    python tests/make_testfiles.py FOLDER

needs: python-docx python-pptx openpyxl reportlab pillow (and imageio-ffmpeg for the video).
Writes FOLDER/files/... and FOLDER/questions.json: [{"query", "expect" (a file name), "kind"}]. "meaning" questions
share no words with the file that answers them, so only search by meaning can pass them.
"""
import json
import os
import struct
import sys
import zipfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont


def font(size):
    for name in ('/System/Library/Fonts/Helvetica.ttc', '/System/Library/Fonts/Supplemental/Arial.ttf', 'DejaVuSans.ttf'):
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            continue
    return ImageFont.load_default()


def text_image(path, lines, size=(900, 300), fmt=None):
    img = Image.new('RGB', size, 'white')
    draw = ImageDraw.Draw(img)
    for i, line in enumerate(lines):
        draw.text((30, 30 + i * 60), line, fill='black', font=font(44))
    img.save(path, fmt)


def photo(path, colour):
    img = Image.new('RGB', (640, 480), colour)
    draw = ImageDraw.Draw(img)
    draw.ellipse((200, 120, 440, 360), fill=(250, 200, 50))
    img.save(path)


def main(folder):
    root = Path(folder)
    files = root / 'files'
    for sub in ('docs', 'pictures', 'code', 'odd', 'video'):
        (files / sub).mkdir(parents=True, exist_ok=True)
    questions = []

    def ask(query, expect, kind):
        questions.append({'query': query, 'expect': expect, 'kind': kind})

    # Word
    import docx
    d = docx.Document()
    d.add_heading('Quarterly budget review', 1)
    d.add_paragraph('The marketing department exceeded its allocation by nine percent because of the harvest campaign.')
    d.save(files / 'docs' / 'budget-review.docx')
    ask('harvest campaign allocation', 'budget-review.docx', 'keyword')
    ask('spending went over what was planned for advertising', 'budget-review.docx', 'meaning')

    # PowerPoint
    import pptx
    p = pptx.Presentation()
    slide = p.slides.add_slide(p.slide_layouts[1])
    slide.shapes.title.text = 'Lighthouse maintenance plan'
    slide.placeholders[1].text = 'Repaint the tower every fifth summer and replace the rotating lamp.'
    p.save(files / 'docs' / 'lighthouse-plan.pptx')
    ask('rotating lamp', 'lighthouse-plan.pptx', 'keyword')
    ask('keeping the coastal beacon in good repair', 'lighthouse-plan.pptx', 'meaning')

    # Excel
    import openpyxl
    wb = openpyxl.Workbook()
    ws = wb.active
    ws.append(['item', 'quantity', 'supplier'])
    ws.append(['copper pipes', 120, 'Northwind Metals'])
    ws.append(['ceramic tiles', 800, 'Valle Cerámica'])
    wb.save(files / 'docs' / 'inventory.xlsx')
    ask('Northwind Metals', 'inventory.xlsx', 'keyword')

    # PDF with text and a scanned PDF (text only as a picture)
    from reportlab.lib.utils import ImageReader
    from reportlab.pdfgen import canvas
    c = canvas.Canvas(str(files / 'docs' / 'contract.pdf'))
    c.drawString(72, 720, 'The tenant shall return the keys of the apartment before the thirtieth of June.')
    c.save()
    ask('tenant return keys apartment', 'contract.pdf', 'keyword')
    ask('what must the person renting the flat hand back', 'contract.pdf', 'meaning')
    scan = files / 'pictures' / '_scan.png'
    text_image(scan, ['Warranty certificate', 'valid for the espresso machine'], (1200, 300))
    c = canvas.Canvas(str(files / 'docs' / 'scanned-warranty.pdf'))
    c.drawImage(ImageReader(str(scan)), 40, 500, width=500, height=125)
    c.save()
    scan.unlink()
    ask('espresso machine warranty certificate', 'scanned-warranty.pdf', 'ocr')

    # Markdown, CSV, HTML, source code
    (files / 'docs' / 'notes.md').write_text('# Sourdough notes\n\nFeed the starter twice a day and keep it warm.\n', encoding='utf-8')
    ask('sourdough starter', 'notes.md', 'keyword')
    ask('how to look after a bread culture', 'notes.md', 'meaning')
    (files / 'docs' / 'cities.csv').write_text('city,population\nReykjavik,139875\nValparaíso,296655\n', encoding='utf-8')
    ask('Reykjavik', 'cities.csv', 'keyword')
    (files / 'docs' / 'page.html').write_text('<html><body><h1>Tide tables</h1><p>High tide at the harbour is at six.</p></body></html>', encoding='utf-8')
    ask('harbour high tide', 'page.html', 'keyword')
    (files / 'code' / 'billing.py').write_text('def compute_invoice_total(items, tax_rate):\n    """Adds tax to the sum of the invoice lines."""\n    return sum(items) * (1 + tax_rate)\n\n\ndef send_reminder(customer):\n    return compute_invoice_total(customer.items, 0.2)\n', encoding='utf-8')
    ask('compute_invoice_total', 'billing.py', 'code')

    # pictures: text in a picture, photo without text
    text_image(files / 'pictures' / 'whiteboard.png', ['Launch party Friday', 'bring the banners'])
    ask('launch party banners', 'whiteboard.png', 'ocr')
    photo(files / 'pictures' / 'sun-photo.jpg', (60, 120, 200))

    # names: accents, emoji, other scripts, very long
    for name in ('café-menü.txt', 'ハイキング計画.txt', 'плов-рецепт.txt', '🚀 rocket plans.txt', 'ñandú.txt'):
        (files / 'odd' / name).write_text(f'Unique marker for {name}: the zeppelin hangar key.', encoding='utf-8')
    (files / 'odd' / ('long-' + 'x' * 200 + '.txt')).write_text('Quiet words about the very long file name.', encoding='utf-8')
    ask('zeppelin hangar', 'café-menü.txt', 'keyword')

    # awkward files
    (files / 'odd' / 'empty.txt').write_bytes(b'')
    (files / 'odd' / 'damaged.pdf').write_bytes(b'%PDF-1.4\nnot really a pdf')
    (files / 'odd' / 'damaged.docx').write_bytes(b'PK\x03\x04broken')
    with zipfile.ZipFile(files / 'odd' / 'locked.docx', 'w') as z:
        z.writestr('EncryptedPackage', b'\x00' * 64)
    (files / 'odd' / 'password.txt').write_text('my password is correct-horse-battery-staple\n', encoding='utf-8')
    (files / 'odd' / 'id_rsa').write_text('-----BEGIN OPENSSH PRIVATE KEY-----\nfake\n', encoding='utf-8')
    (files / 'odd' / 'link-to-notes.md').unlink(missing_ok=True)
    os.symlink('../docs/notes.md', files / 'odd' / 'link-to-notes.md')
    with open(files / 'odd' / 'huge.txt', 'wb') as f:
        f.truncate(200 * 1024 * 1024)  # sparse: big on paper, nothing on disk

    # a short video with text on screen
    try:
        import imageio_ffmpeg
        import subprocess
        frames = root / '_frames'
        frames.mkdir(exist_ok=True)
        for i in range(6):
            text_image(frames / f'f{i}.png', ['Conference keynote', 'rocket propulsion talk'], (640, 360))
        out = files / 'video' / 'talk.mp4'
        subprocess.run([imageio_ffmpeg.get_ffmpeg_exe(), '-y', '-loglevel', 'error', '-framerate', '1', '-i', str(frames / 'f%d.png'),
                        '-vf', 'format=yuv420p', str(out)], check=True)
        ask('rocket propulsion talk', 'talk.mp4', 'video')
    except Exception as error:  # the video is optional
        print('no video:', error)

    (root / 'questions.json').write_text(json.dumps(questions, ensure_ascii=False, indent=2), encoding='utf-8')
    print(f'{sum(1 for _ in files.rglob("*"))} items in {files}; {len(questions)} questions')


if __name__ == '__main__':
    main(sys.argv[1])
