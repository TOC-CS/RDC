import unittest
from unittest.mock import patch
from rdc import connect_native as n

class ReplyContract(unittest.TestCase):
    def test_wrong_types_and_malformed(self):
        for body in ('{}','bad','{"protocol":true,"profile_schema":1,"metadata_valid":true}',
                     '{"protocol":1,"profile_schema":1,"metadata_valid":1}',
                     '{"protocol":1,"profile_schema":1,"metadata_valid":true,"extra":1}'):
            with self.subTest(body=body), patch.object(n,'executable',return_value='unused'), patch.object(n.subprocess,'run') as run:
                run.return_value.returncode=0
                run.return_value.stdout=body
                with self.assertRaises(RuntimeError):
                    n.profile('macos','14','arm64','desktop')
