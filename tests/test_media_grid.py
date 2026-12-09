import unittest
try:
    from PIL import Image
except ImportError:
    raise unittest.SkipTest("optional Pillow absent")
from rdc.media_grid import compose


class MediaGridTests(unittest.TestCase):
    def test_mixed_colors(self):
        images = [
            Image.new("RGB", (400, 200), (255, 0, 0)),
            Image.new("RGB", (200, 400), (0, 255, 0)),
            Image.new("RGB", (300, 300), (0, 0, 255)),
        ]
        sheet = compose(images, 320)
        self.assertEqual(sheet.mode, "RGB")
        self.assertLessEqual(sheet.width, 320)
        self.assertLessEqual(sheet.height, 320)
        colors = {color for _, color in sheet.getcolors(320 * 320)}
        for color in ((255, 0, 0), (0, 255, 0), (0, 0, 255)):
            self.assertIn(color, colors)

    def test_dimensions(self):
        images = [Image.new("RGB", (80, 40), "white") for _ in range(4)]
        self.assertEqual(compose(images, 320).size, (320, 320))

    def test_bad_counts_and_nonmutation(self):
        one = Image.new("RGB", (20, 10), "red")
        with self.assertRaises(ValueError):
            compose([one], 320)
        with self.assertRaises(ValueError):
            compose([one] * 10, 320)
        images = [Image.new("RGB", (31, 17), "red"),
                  Image.new("RGB", (17, 31), "blue")]
        before = [(im.mode, im.size, im.tobytes()) for im in images]
        compose(images, 320)
        self.assertEqual(before, [(im.mode, im.size, im.tobytes()) for im in images])


if __name__ == "__main__":
    unittest.main()
