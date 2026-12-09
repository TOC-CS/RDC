"""Fixture checks for the canonical relay trio; no runtime execution."""
import hashlib
import io
import stat
import unittest
import zipfile
import warnings
from relay_package_preflight import verify_relay_members, REQUIRED


def digest(data):
    return hashlib.sha256(data).hexdigest()


def wheel(entries):
    buf = io.BytesIO()
    with warnings.catch_warnings():
        warnings.simplefilter('ignore', UserWarning)
        with zipfile.ZipFile(buf, 'w') as z:
            for name, data in entries:
                z.writestr(name, data)
    return buf.getvalue()


class RelayMemberTests(unittest.TestCase):
    def setUp(self):
        self.entries = [(name, name.encode()) for name in sorted(REQUIRED)]
        self.expected = {name: digest(data) for name, data in self.entries}

    def test_coherent_trio_exact_hashes(self):
        self.assertEqual(verify_relay_members(wheel(self.entries), self.expected), self.expected)

    def test_missing_or_mismatched_module_rejected(self):
        for idx in range(3):
            with self.subTest(idx=idx):
                with self.assertRaises(ValueError):
                    verify_relay_members(wheel(self.entries[:idx]+self.entries[idx+1:]), self.expected)
                changed = list(self.entries)
                changed[idx] = (changed[idx][0], b'changed')
                with self.assertRaises(ValueError):
                    verify_relay_members(wheel(changed), self.expected)

    def test_incomplete_or_invalid_contract_rejected(self):
        for invalid in ({}, {**self.expected,'rdc/extra.py':'a'*64}, {**self.expected,'rdc/relay.py':'bad'}, {**self.expected,'rdc/relay.py':None}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                verify_relay_members(wheel(self.entries), invalid)

    def test_duplicate_and_case_alias_rejected(self):
        for alias in ('rdc/relay.py','RDC/relay.py','rdc/RELAY.py','rdc\\relay.py','rdc/./relay.py','rdc//relay.py'):
            with self.subTest(alias=alias), self.assertRaises(ValueError):
                verify_relay_members(wheel(self.entries+[(alias,b'alias')]), self.expected)

    def test_symlink_or_directory_rejected(self):
        link=zipfile.ZipInfo('rdc/relay.py');link.create_system=3;link.external_attr=(stat.S_IFLNK|0o777)<<16
        rest=[(n,d) for n,d in self.entries if n!='rdc/relay.py']
        for entry in [(link,b'target'),('rdc/relay.py/',b'')]:
            with self.subTest(entry=entry[0]), self.assertRaises(ValueError):
                verify_relay_members(wheel(rest+[entry]), self.expected)

    def test_bad_zip_and_oversized_member_rejected(self):
        with self.assertRaises(ValueError):verify_relay_members(b'bad',self.expected)
        entries=[(n,b'x'*(4*1024*1024+1) if n=='rdc/relay.py' else d) for n,d in self.entries]
        expected={n:digest(d) for n,d in entries}
        with self.assertRaises(ValueError):verify_relay_members(wheel(entries),expected)


    def test_independently_pinned_receipt_and_wheel(self):
        import json
        from relay_package_preflight import review_relay_package
        w=wheel(self.entries)
        receipt=json.dumps({'exit_code':0,'tests':18,'source_files':self.expected,'unchanged':True,'scope':'focused source checks only','log_sha256':'a'*64}).encode()
        result=review_relay_package(w,digest(w),receipt,digest(receipt))
        self.assertEqual(result['source_files'],self.expected)
        self.assertIs(result['complete_runtime_qualified'],False)
        self.assertIs(result['install_authorized'],False)
        self.assertIs(result['production_release_qualified'],False)
        for wp,rp in (('0'*64,digest(receipt)),(digest(w),'0'*64)):
            with self.assertRaises(ValueError):review_relay_package(w,wp,receipt,rp)
        for mutated in (receipt.replace(b'"exit_code": 0',b'"exit_code": 1'),receipt.replace(b'"unchanged": true',b'"unchanged": false'),receipt.replace(b'"tests": 18',b'"tests": true'),b'{"exit_code":0,"exit_code":0}'):
            with self.assertRaises(ValueError):review_relay_package(w,digest(w),mutated,digest(mutated))
