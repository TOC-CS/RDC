import tempfile
import unittest
from pathlib import Path
from contextlib import ExitStack
from rdc.relay import RelayConfig, RelayPermanentError, _relay_lock
from rdc.relay_v2 import owner_directory

class OwnerPair(unittest.TestCase):
    def config(self, tools):
        return RelayConfig(gateway_url='http://127.0.0.1:18881/v2/mcp',
            transport='standalone-local',device_id='11111111-1111-4111-8111-111111111111',
            device_key='x'*48,allowed_tools=tools)

    def test_rejects_broad_or_empty_read_profile(self):
        for names in [None,[],['rdc_job_run'],['rdc_file_read','rdc_file_write']]:
            with self.subTest(names=names),ExitStack() as stack,tempfile.TemporaryDirectory() as tmp:
                with self.assertRaises(RelayPermanentError):
                    owner_directory(Path(tmp),self.config(names),stack,False)

    def test_read_pair_coexists_and_full_requires_exclusive_ownership(self):
        with tempfile.TemporaryDirectory() as tmp:
            base=Path(tmp)
            config=self.config(['rdc_file_read','rdc_file_read_many'])
            with _relay_lock(base/'relay'):
                with ExitStack() as s:
                    path=owner_directory(base,config,s,False)
                    with ExitStack() as other,self.assertRaises(RelayPermanentError):
                        owner_directory(base,config,other,False)
                with ExitStack() as s,self.assertRaises(RelayPermanentError):
                    owner_directory(base,self.config(None),s,True)
            with ExitStack() as s:
                self.assertEqual(path,owner_directory(base,self.config(None),s,True))
                with self.assertRaises(RelayPermanentError),_relay_lock(base/'relay'):
                    self.fail('second writer')
