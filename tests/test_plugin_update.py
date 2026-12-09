import unittest
from scripts.rdc_plugin_update import classify, blockers

class UpdateTests(unittest.TestCase):
    def test_changes(self):
        self.assertEqual(classify(['skills/rdc/SKILL.md']),['package'])
        self.assertEqual(classify(['rdc/assets/rdc-logo.png']),['package'])
        self.assertEqual(classify(['rdc/gateway_standalone.py']),['runtime'])
        self.assertEqual(classify(['plugin.json','rdc/worker.py']),['package','runtime'])
        self.assertEqual(classify(['docs/notes.md']),[])

    def test_private_tunnel(self):
        server={'type':'streamable-http','extensions':{'com.openai':{'tunnelId':'private'}}}
        reasons=blockers({}, {'mcpServers':{'rdc':server}})
        self.assertTrue(any('tunnel' in x for x in reasons))

    def test_missing_target(self):
        self.assertTrue(blockers({},{}))
        self.assertTrue(blockers({}, {'mcpServers':{'rdc':{'type':'stdio'}}}))

    def test_remote_with_incomplete_listing(self):
        reasons=blockers({}, {'mcpServers':{'rdc':{'type':'streamable-http','url':'https://example.org/mcp'}}})
        self.assertTrue(any('privacyPolicyURL' in x for x in reasons))
