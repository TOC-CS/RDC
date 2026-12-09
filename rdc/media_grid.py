"""Fit authorized still previews in a numbered comparison sheet."""
from math import ceil
from PIL import Image, ImageDraw, ImageFont


def compose(images, max_edge):
    if (isinstance(max_edge, bool) or not isinstance(max_edge, int)
            or not 320 <= max_edge <= 1600):
        raise ValueError("max_edge must be an integer from 320 through 1600")
    try:
        ims = tuple(images)
    except TypeError:
        raise ValueError("images must be a collection") from None
    if not 2 <= len(ims) <= 9:
        raise ValueError("expected 2..9 images")
    if any(not isinstance(im, Image.Image) or im.mode != "RGB"
           or im.width < 1 or im.height < 1 for im in ims):
        raise ValueError("all images must be decoded RGB Pillow images")

    def fitted(im, box_w, box_h):
        scale = min(box_w / im.width, box_h / im.height)
        return (max(1, min(box_w, round(im.width * scale))),
                max(1, min(box_h, round(im.height * scale))))

    best = None
    for cols in range(1, len(ims) + 1):
        rows = ceil(len(ims) / cols)
        cell_w, cell_h = max_edge // cols, max_edge // rows
        sizes = [fitted(im, cell_w, cell_h - 22) for im in ims]
        area = sum(w * h for w, h in sizes)
        key = (area, -abs(rows - cols))
        if best is None or key > best[0]:
            best = (key, cols, rows, cell_w, cell_h, sizes)

    _, cols, rows, cell_w, cell_h, sizes = best
    sheet = Image.new("RGB", (cols * cell_w, rows * cell_h), (22, 24, 28))
    draw = ImageDraw.Draw(sheet)
    font = ImageFont.load_default(size=14)

    for index, (im, (fit_w, fit_h)) in enumerate(zip(ims, sizes)):
        row, col = divmod(index, cols)
        x, y = col * cell_w, row * cell_h
        strip_y = y + cell_h - 22
        draw.rectangle((x, strip_y, x + cell_w - 1, y + cell_h - 1),
                       fill=(43, 46, 52))
        tile = im if im.size == (fit_w, fit_h) else im.resize(
            (fit_w, fit_h), Image.Resampling.LANCZOS)
        sheet.paste(tile, (x + (cell_w - fit_w) // 2,
                           y + (cell_h - 22 - fit_h) // 2))
        label = str(index + 1)
        box = draw.textbbox((0, 0), label, font=font)
        tx = x + (cell_w - box[2] + box[0]) // 2 - box[0]
        ty = strip_y + (22 - box[3] + box[1]) // 2 - box[1]
        draw.text((tx, ty), label, font=font, fill=(245, 245, 245))
    return sheet
