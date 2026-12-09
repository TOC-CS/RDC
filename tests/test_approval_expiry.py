import tempfile,time,unittest
from pathlib import Path
from rdc.config import Settings
from rdc.engine import Engine

class ApprovalExpiryTests(unittest.TestCase):
 def setUp(self):
  self.tmp=tempfile.TemporaryDirectory();self.root=Path(self.tmp.name);(self.root/'work').mkdir()
  self.engine=Engine(Settings(state_dir=self.root/'state',roots=[self.root/'work'],approval_mode='review',allow_exec=True))
 def tearDown(self):
  self.engine.close();self.tmp.cleanup()
 def queued(self,key='same'):
  return self.engine._queue('rdc_job_run',{'argv':['/bin/echo','fixture'],'cwd':str(self.root/'work'),'idempotency_key':key})
 def expire(self,identifier,status='pending'):
  with self.engine.store.connection() as db:
   db.execute('UPDATE approvals SET expires_at=?,status=? WHERE id=?',(time.time()-1,status,identifier))
 def test_direct_status_expires_pending_without_execution(self):
  q=self.queued();self.expire(q['request_id'])
  r=self.engine.call('rdc_request_status',{'request_id':q['request_id']})
  self.assertTrue(r['ok']);self.assertEqual(r['request']['status'],'expired')
  self.assertIsNone(r['request']['result'])
  with self.engine.store.connection() as db:
   self.assertEqual(db.execute('SELECT status FROM approvals WHERE id=?',(q['request_id'],)).fetchone()['status'],'expired')
   self.assertEqual(db.execute('SELECT COUNT(*) FROM jobs').fetchone()[0],0)
 def test_idempotent_queue_returns_expired_original_without_requeue(self):
  q=self.queued();self.expire(q['request_id']);r=self.queued()
  self.assertEqual(r['request_id'],q['request_id']);self.assertEqual(r['status'],'expired')
  with self.engine.store.connection() as db:self.assertEqual(db.execute('SELECT COUNT(*) FROM approvals').fetchone()[0],1)
 def test_nonpending_states_are_never_rewritten_by_status(self):
  for status in ('executing','completed','failed','rejected'):
   q=self.queued(status);self.expire(q['request_id'],status)
   r=self.engine.call('rdc_request_status',{'request_id':q['request_id']})
   self.assertEqual(r['request']['status'],status)
 def test_fresh_request_stays_pending(self):
  q=self.queued();r=self.engine.call('rdc_request_status',{'request_id':q['request_id']})
  self.assertEqual(r['request']['status'],'pending')
