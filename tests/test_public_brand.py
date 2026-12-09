"""Protect the supplied RDC artwork and ministry credit in every listing slot."""
import hashlib
import json
from pathlib import Path
import unittest
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scripts.rdc_brand_review import package_issues, review_issues

ROOT = Path(__file__).resolve().parents[1]
APPROVED = 'c7913982b486196ed9f7e4f824f267ef69f1a1cd4e855da53d242874d0a03ac0'


class PublicBrand(unittest.TestCase):
    def test_credit(self):
        manifest = json.loads((ROOT/'plugin.json').read_text())
        ui = manifest['extensions']['com.openai']['interface']
        self.assertEqual(manifest['author']['name'], 'TOC Ministries')
        self.assertEqual(ui['developerName'], 'TOC Ministries')
        self.assertEqual(ui['displayName'], 'RDC')
        self.assertEqual(ui['shortDescription'], 'Remote Desktop Commander')

    def test_exact_artwork(self):
        ui = json.loads((ROOT/'plugin.json').read_text())['extensions']['com.openai']['interface']
        for field in ('logo', 'logoDark', 'composerIcon', 'composerIconDark'):
            with self.subTest(field=field):
                path = (ROOT/ui[field]).resolve()
                self.assertIn(ROOT, path.parents)
                self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), APPROVED)

    def test_gateway_uses_rdc_artwork(self):
        import base64
        import xml.etree.ElementTree as ET
        public = ROOT / 'cloud-gateway/public'
        compact = (ROOT / 'rdc/assets/rdc-icon-192.png').read_bytes()
        self.assertEqual(hashlib.sha256(compact).hexdigest(),
                         '9091e1f6d0fd0ab8854af3d39383ca1767811e4919b59b37fd48ec24df5066ad')
        self.assertEqual((public / 'rdc-mcp-icon.png').read_bytes(), compact)
        self.assertEqual(hashlib.sha256((public / 'rdc-logo.png').read_bytes()).hexdigest(), APPROVED)
        svg = ET.parse(public / 'favicon.svg').getroot()
        self.assertEqual([node.tag for node in svg], ['{http://www.w3.org/2000/svg}image'])
        self.assertEqual(svg[0].get('href'), 'data:image/png;base64,' + base64.b64encode(compact).decode())

    def test_no_private_route(self):
        for path in (ROOT/'plugin.json', ROOT/'mcp.json'):
            self.assertNotIn('tunnel_',path.read_text())
            self.assertNotIn('chatgpt.site',path.read_text())


class ReleaseReview(unittest.TestCase):
    def setUp(self):
        self.files = {'plugin.json':(ROOT/'plugin.json').read_bytes(),
                      'rdc/assets/rdc-logo.png':(ROOT/'rdc/assets/rdc-logo.png').read_bytes()}

    def test_current_source(self):
        self.assertEqual(package_issues(self.files), [])

    def test_reject_alternate_credit(self):
        m=json.loads(self.files['plugin.json'])
        m['author']={'name':'Another publisher'}
        self.files['.codex-plugin/plugin.json']=json.dumps(dict(
            author=m['author'],interface=m['extensions']['com.openai']['interface'])).encode()
        self.assertTrue(package_issues(self.files))

    def test_reject_substitute_logo(self):
        self.files['rdc/assets/rdc-logo.png']=b'other image'
        self.assertTrue(package_issues(self.files))

    def test_missing_or_stale_review_blocks_release(self):
        self.assertTrue(review_issues({},'one',ROOT))
        self.assertTrue(review_issues({'archive_sha256':'old'},'new',ROOT))


if __name__ == '__main__':
    unittest.main()
