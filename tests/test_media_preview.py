"""Media previews must be inspectable through the real MCP response contract."""
import base64
import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import anyio
from mcp import Client
try:
    from PIL import Image
except ImportError:
    raise unittest.SkipTest("optional Pillow absent")
from rdc.config import Settings
from rdc.engine import Engine
from rdc.server import create_mcp_server


class MediaTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.engine = Engine(Settings(self.root/'state', [self.root], allow_exec=False,
                                      desktop_mode='disabled', browser_backend='disabled'))
        self.addCleanup(self.engine.close)
        self.png = self.root/'alpha.png'
        Image.new('RGBA', (128,64), (255,0,0,0)).save(self.png)

    def call(self, path, **kw):
        return self.engine.call('rdc_media_preview', dict(file_path=str(path), **kw))

    def pixels(self, result):
        self.assertTrue(result['ok'], result.get('error'))
        return Image.open(io.BytesIO(base64.b64decode(result['data'], validate=True))).convert('RGB')

    def test_detail_crop_and_transparency(self):
        result = self.call(self.png, crop=[8,4,64,32], background='black')
        im = self.pixels(result)
        self.assertEqual(im.size, (64,32))
        self.assertEqual(im.getpixel((0,0)), (0,0,0))
        self.assertEqual(result['sha256'], hashlib.sha256(self.png.read_bytes()).hexdigest())
        self.assertFalse(self.call(self.png, crop=[126,0,8,8])['ok'])

    def test_orientation_before_crop(self):
        photo = self.root/'turned.jpg'
        exif = Image.Exif()
        exif[274] = 6
        exif[315] = 'omit metadata'
        Image.new('RGB',(80,40),'blue').save(photo,exif=exif)
        im = self.pixels(self.call(photo, crop=[0,40,40,40]))
        self.assertEqual(im.size,(40,40))
        self.assertFalse(im.getexif())

    def test_reject_private_state_and_inconsistent_options(self):
        self.assertFalse(self.call(self.root/'state/rdc.sqlite3')['ok'])
        self.assertFalse(self.call(self.png, times_seconds=[1])['ok'])
        self.assertFalse(self.call(self.png, crop=[0,0,-1,3])['ok'])
        self.assertFalse(self.call(self.png, times_seconds=list(range(13)))['ok'])

    def test_heic(self):
        try:
            import pillow_heif
        except ImportError:
            self.skipTest('optional HEIF decoder absent')
        pillow_heif.register_heif_opener()
        path = self.root/'photo.heic'
        Image.new('RGB',(96,64),'green').save(path,format='HEIF')
        result = self.call(path)
        self.assertEqual(self.pixels(result).size,(96,64))
        self.assertEqual(result['source_format'],'HEIF')

    def test_mcp_image_block_without_duplicate_payload(self):
        async def exchange():
            async with Client(create_mcp_server(self.engine)) as client:
                return await client.call_tool('rdc_media_preview', {'file_path':str(self.png)})
        r=anyio.run(exchange)
        self.assertFalse(r.is_error)
        self.assertEqual([b.type for b in r.content],['text','image'])
        self.assertNotIn('data',r.structured_content)
        self.assertNotIn(r.content[1].data,r.content[0].text)


    def test_compare_images_and_grants(self):
        other = self.root/'other.png'
        Image.new('RGB', (60,120),'blue').save(other)
        paths = [str(self.png),str(other)]
        def call(items):
            return self.engine.call('rdc_media_compare',dict(file_paths=items,max_edge=480))
        result = call(paths)
        self.assertLessEqual(max(self.pixels(result).size),480)
        self.assertEqual([t['file_path'] for t in result['tiles']],paths)
        self.assertEqual(result['tiles'][1]['sha256'],hashlib.sha256(other.read_bytes()).hexdigest())
        self.assertFalse(call(paths[:1])['ok'])
        self.assertFalse(call(paths+[str(self.root/'state/rdc.sqlite3')])['ok'])
        async def exchange():
            async with Client(create_mcp_server(self.engine)) as client:
                return await client.call_tool('rdc_media_compare',dict(file_paths=paths))
        response = anyio.run(exchange)
        self.assertEqual([b.type for b in response.content], ['text','image'])
        self.assertNotIn('data',response.structured_content)

@unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'requires FFmpeg')
class VideoTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp=tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root=Path(tmp.name).resolve()
        cls.clip=cls.root/'two colors.mp4'
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=red:s=320x180:r=12:d=1',
            '-f','lavfi','-i','color=blue:s=320x180:r=12:d=1',
            '-f','lavfi','-i','sine=frequency=440:duration=2',
            '-filter_complex','[0:v][1:v]concat=n=2:v=1:a=0[v]','-map','[v]','-map','2:a',
            '-c:v','mpeg4','-c:a','aac',str(cls.clip)],check=True,timeout=20)
        cls.engine=Engine(Settings(cls.root/'state',[cls.root],allow_exec=False,
                                  desktop_mode='disabled',browser_backend='disabled'))
        cls.addClassCleanup(cls.engine.close)

    def call(self, **kw):
        return self.engine.call('rdc_media_preview', dict(file_path=str(self.clip),**kw))

    def image(self,r):
        self.assertTrue(r['ok'],r.get('error'))
        return Image.open(io.BytesIO(base64.b64decode(r['data'],validate=True))).convert('RGB')

    def test_selected_frames_and_source_preservation(self):
        before=self.clip.read_bytes()
        for t,channel in ((.25,0),(1.25,2)):
            result=self.call(times_seconds=[t])
            im=self.image(result)
            self.assertEqual(im.size,(320,180))
            self.assertGreater(im.getpixel((80,80))[channel],225)
            self.assertEqual(result['requested_seconds'],[t])
        self.assertEqual(self.clip.read_bytes(),before)

    def test_sheet_and_metadata(self):
        report=self.call(view='info')
        self.assertTrue(report['ok'],report)
        self.assertAlmostEqual(report['duration_seconds'],2,places=1)
        self.assertEqual(report['audio_codec'],'aac')
        self.assertNotIn('data',report)
        r=self.call(samples=4,max_edge=640)
        self.assertLessEqual(max(self.image(r).size),640)
        self.assertEqual(len(r['requested_seconds']),4)
        self.assertEqual(r['kind'],'contact_sheet')

    def test_waveform_and_bounds(self):
        r=self.call(view='waveform',start_seconds=.25,duration_seconds=1)
        self.assertGreater(len(self.image(r).getcolors(100000)),1)
        self.assertFalse(self.call(times_seconds=[100])['ok'])
        self.assertFalse(self.call(times_seconds=[.2],samples=2)['ok'])

    def test_bad_video_and_external_playlist_rejected(self):
        p=self.root/'invalid.mp4'
        p.write_text('#EXTM3U\nmissing.ts\n')
        r=self.engine.call('rdc_media_preview',dict(file_path=str(p)))
        self.assertFalse(r['ok'])

    def test_final_display_interval(self):
        result = self.call(times_seconds=[1.999])
        self.assertGreater(self.image(result).getpixel((80,80))[2],225)
        self.assertEqual(result['requested_seconds'], [1.999])
        self.assertLessEqual(result['seek_seconds'][0], 1.999)
