"""Where two screenshots of a stage differ, for both stages' shot.py."""

from PIL import Image, ImageChops


def changed_box(before, after, top=0, bottom=None):
    """The box, in device pixels, where two screenshots differ between rows
    TOP and BOTTOM: where a popup opened. Printed as "x y width height".
    Faint changes (a blinking cursor, dithering) do not count."""
    with Image.open(before) as old, Image.open(after) as new:
        bottom = new.height if bottom is None else bottom
        area = (0, top, new.width, bottom)
        difference = ImageChops.difference(old.convert("RGB").crop(area), new.convert("RGB").crop(area))
        box = difference.convert("L").point(lambda value: 255 if value > 24 else 0).getbbox()
    if box is None:
        raise SystemExit("shot.py: the screenshots are the same")
    left, upper, right, lower = box
    print(left, upper + top, right - left, lower - upper)
