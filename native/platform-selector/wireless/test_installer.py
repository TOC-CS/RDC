import argparse,os,pathlib,shutil,sys,tempfile,unittest,uuid
from unittest.mock import patch
import installer as i
P=pathlib.Path
class Wireless(unittest.TestCase):
    def setUp(self):
        t=tempfile.TemporaryDirectory();self.addCleanup(t.cleanup)
        self.root=P(t.name)
        self.calls=[];self.build='3';self.online=True
        self.d=dict(id='a'*24,platform='provider',name='display',family='future-display',via='network',
                    private=('display','enrolled'),paired=True,package='example.rdc',version='2',build='4',digest='1'*64)
        self.a=argparse.Namespace(action='install',device=self.d['id'],usb=False,operation=str(uuid.uuid4()))
        self.rows=[self.d]
        def provider(action,**fields):
            if action=='install':
                self.calls.append(fields);self.build='4'
                raise TimeoutError('lost acknowledgement')
            if not self.online:raise TimeoutError()
            return dict(connected=True,installed=True,target='display',package='example.rdc',
                        version='2',build=self.build,digest='1'*64)
        for p in (patch.object(i,'ROOT',self.root),patch.object(i,'HERE',P(os.environ['RDC_BIN'])),
                  patch.object(i,'targets',lambda:iter(self.rows)),patch.object(i,'provider',provider)):
            p.start();self.addCleanup(p.stop)
    def test_lost_reply_recovery_and_no_replay(self):
        self.assertTrue(i.execute(self.a)['management_reconnected'])
        self.assertTrue(i.execute(self.a)['installed'])
        self.a.action='recover'
        self.assertEqual(i.execute(self.a)['rdc_app_session'],'unverified')
        self.assertEqual(len(self.calls),1)
        self.assertEqual(self.calls[0]['digest'],'1'*64)
    def test_usb_explicit_only(self):
        self.d['via']='usb'
        with self.assertRaises(ValueError):i.execute(self.a)
        self.assertFalse(self.calls)
        self.a.usb=True
        self.assertTrue(i.execute(self.a)['installed'])
    def test_bluetooth_and_gateway_use_same_operation(self):
        for via in ('bluetooth','gateway'):
            self.d['via']=via;self.a.operation=str(uuid.uuid4());self.build='3'
            self.assertEqual(i.execute(self.a)['transport'],via)
    def test_no_pairing_no_action(self):
        self.d['paired']=False
        with self.assertRaises(ValueError):i.execute(self.a)
        self.assertFalse(self.calls)
    def test_reject_changed_digest(self):
        i.execute(self.a);self.d['digest']='2'*64;self.a.action='recover'
        with self.assertRaises(ValueError):i.execute(self.a)
        self.assertEqual(len(self.calls),1)
    def test_cannot_redirect_original(self):
        i.execute(self.a);self.a.device='b'*24
        with self.assertRaises(ValueError):i.execute(self.a)
    def test_already_installed(self):
        self.build='4';self.assertTrue(i.execute(self.a)['installed']);self.assertFalse(self.calls)
    def test_unknown_never_becomes_verified(self):
        i.execute(self.a);self.online=False;self.a.action='recover'
        with self.assertRaises(ValueError):i.execute(self.a)
        self.assertEqual(len(self.calls),1)
if __name__=='__main__':unittest.main()
