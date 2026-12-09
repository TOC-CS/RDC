import json
from pathlib import Path
import unittest
from rdc.mobile import _catalog


class MobileCatalogSync(unittest.TestCase):
    def test_public_descriptors_match_worker_before_gateway_decoration(self):
        source = Path(__file__).resolve().parents[1] / 'cloud-gateway/lib/rdc-assets.json'
        tools = [t for t in json.loads(source.read_text(encoding="utf-8"))['catalog']
                 if t['name'].startswith('rdc_mobile_')]
        self.assertEqual(sorted(tools, key=lambda t: t['name']),
                         sorted(_catalog(), key=lambda t: t['name']))
        gesture = next(t for t in tools if t['name'] == 'rdc_mobile_gesture')
        self.assertTrue(gesture['x-rdc-mutating'])
        self.assertFalse(gesture['annotations']['idempotentHint'])
