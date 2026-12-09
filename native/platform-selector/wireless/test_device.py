import unittest,asyncio
from unittest.mock import patch,AsyncMock
from types import SimpleNamespace as NS
import device as d

def row(name='iPhone 11',key='a',via='network',driver='apple'):
    return dict(name=name,id=key*24,platform='apple',via=via,driver=driver,private='private-id')

class Direct(unittest.TestCase):
    def query(self,rows,name='iPhone 11',usb=False):
        with patch.object(d,'inventory',return_value=rows):
            return d.lookup(name,usb)
    def test_known_is_not_live(self):
        with patch.object(d,'measure') as m:
            self.assertEqual(self.query([row(via='unknown')])['status'],'no_storage_route')
            m.assert_not_called()
    def test_no_substitution(self):
        with patch.object(d,'measure') as m:
            rows=[row(via='unknown'),row('iPhone 17 Pro Max','b')]
            self.assertEqual(self.query(rows,'phone')['status'],'ambiguous')
            self.assertEqual(self.query(rows,'iPad')['status'],'no_match')
            m.assert_not_called()
    def test_wireless_default(self):
        with patch.object(d,'measure') as m:
            self.assertEqual(self.query([row(via='usb')])['status'],'no_storage_route')
            m.assert_not_called()
    def test_explicit_existing_usb(self):
        with patch.object(d,'measure',return_value={'free_bytes':0}):
            r=self.query([row(via='usb')],usb=True)
            self.assertEqual(r['status'],'partial')
            self.assertEqual(r['transport'],'usb')
            self.assertNotIn('private-id',str(r))
    def test_same_device_second_route(self):
        with patch.object(d,'measure',side_effect=[OSError(),{'total_bytes':99,'data_capacity_bytes':80,'free_bytes':3,'data_used_bytes':77}]) as m:
            r=self.query([row(),row(via='gateway',driver='provider')])
            self.assertEqual(r['status'],'measured')
            self.assertEqual(r['transport'],'gateway')
            self.assertEqual(m.call_count,2)
    def test_failed_read_is_unknown(self):
        with patch.object(d,'measure',side_effect=TimeoutError()):
            self.assertEqual(self.query([row()])['status'],'read_unavailable')
    def test_mismatch_before_metrics(self):
        for uid,via in [('wrong','Network'),('right','USB')]:
            c=NS(udid=uid,service=NS(mux_device=NS(connection_type=via)),get_value=AsyncMock())
            with self.assertRaises(ValueError):asyncio.run(d.apple_values(c,'right','Network'))
            c.get_value.assert_not_called()
    def test_uses_existing_pair_only(self):
        c=NS(udid='right',service=NS(mux_device=NS(connection_type='Network')),paired=False,session_id=None,validate_pairing=AsyncMock(return_value=False),get_value=AsyncMock())
        with self.assertRaises(ValueError):asyncio.run(d.apple_values(c,'right','Network'))
        c.get_value.assert_not_called()
    def test_provider_must_confirm_same_target_and_fresh_request(self):
        with patch.object(d,'provider',return_value=dict(connected=True,target='another',request='old',total_bytes=123)):
            with self.assertRaises(ValueError):d.provider_values(dict(private=('exact','route')))
    def test_android_data_only(self):
        self.assertEqual(d.android_values('Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/x 100 70 30 70% /data\n'),[None,102400,30720])
        with self.assertRaises(ValueError):d.android_values('/dev/x 100 70 30 70% /system')

class ProfileResolution(unittest.TestCase):
    def test_explicit_identity_only(self):
        profiles={'iphone':{'platformName':'iOS','capabilities':{'appium:udid':'personal','extra':'hidden'}},
                  'other':{'platformName':'iOS','capabilities':{'appium:udid':'different'}}}
        rows=[dict(row(),private='personal'),dict(row(),private='other')]
        result=d.describe(rows,profiles)
        self.assertEqual(result[0]['native_profiles'],['iphone'])
        self.assertEqual(result[1]['native_profiles'],[])
        self.assertNotIn('personal',str(result))
        self.assertNotIn('hidden',str(result))
    def test_offline_profile_is_not_a_live_session(self):
        r=d.describe([row(via='unknown')],{})[0]
        self.assertEqual(r['storage_transport'],'unknown')
        self.assertNotIn('connected',r)
