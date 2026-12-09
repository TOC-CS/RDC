"""Synthetic caller regressions: no physical driver or device access."""
import unittest
from unittest.mock import patch
from rdc.errors import RDCError
from tests.test_mobile_action_observe import FixtureDriver


class CleanupOutcomeTests(unittest.TestCase):
    def setUp(self):
        self.mobile=FixtureDriver()
        self.sid=self.mobile.call('rdc_mobile_start',{'profile':'fixture'})['session_id']
        self.session=self.mobile._sessions[self.sid]
        self.observation=self.mobile.call('rdc_mobile_observe',{'session_id':self.sid})
        self.args={'session_id':self.sid,'observation_id':self.observation['observation_id'],
                   'handle':next(c['handle'] for c in self.observation['controls'] if c['name']=='Save')}
        self.fault=RuntimeError('synthetic cleanup fault')

    def tearDown(self):
        self.mobile.close()

    def assert_authority_cleared(self):
        self.assertIsNone(self.session['observation_id'])
        self.assertEqual({},self.session['handles'])
        for key in ('app_ticket','terminal_observation','visual_frame'):
            self.assertNotIn(key,self.session)

    def test_native_primary_error_survives_revoke_fault(self):
        primary=RDCError('mobile_session_gone','synthetic original')
        with patch.object(self.mobile,'_wd',side_effect=primary), \
             patch.object(self.mobile._local_preview_feed,'revoke',side_effect=self.fault):
            with self.assertRaises(RDCError) as caught:
                self.mobile._native(self.session)
        self.assertIs(caught.exception,primary)
        self.assert_authority_cleared()
        self.assertEqual('cleanup_required',self.session.get('setup_status'))
        self.assertIsNone(self.session.get('active_profile'))

    def test_post_observation_preserves_ack_and_reports_cleanup(self):
        self.exercise_post_failure('post_observation',True,'observation')

    def test_post_frame_preserves_ack_and_reports_cleanup(self):
        self.exercise_post_failure('post_frame_max_edge',640,'frame')

    def exercise_post_failure(self,arg,value,kind):
        # _act is a fake acknowledged result, not a real or simulated
        # physical input. This isolates the caller's result handling.
        ack={'performed':'fixture','session_id':self.sid}
        read='_observe' if kind=='observation' else '_snapshot'
        # _call validates the public schema before the isolated dispatch.
        name='rdc_mobile_tap' if kind=='observation' else 'rdc_mobile_gesture'
        args={**self.args,arg:value} if kind=='observation' else {
            'session_id':self.sid,'observation_id':self.observation['observation_id'],
            'anchor_handle':self.args['handle'],
            'touches':[{'start_x':1,'start_y':1,'end_x':2,'end_y':2}],arg:value}
        with patch.object(self.mobile,'_act',return_value=ack) as act, \
             patch.object(self.mobile,read,side_effect=RDCError('mobile_session_gone','fixture')), \
             patch.object(self.mobile._local_preview_feed,'revoke',side_effect=self.fault):
            result=self.mobile.call(name,args)
        self.assertEqual('fixture',result['performed'])
        self.assertEqual('unavailable',result[kind+'_status'])
        self.assertEqual('mobile_session_gone',result[kind+'_error'])
        self.assertEqual('cleanup_required',result['setup_status'])
        self.assert_authority_cleared()
        self.assertEqual(1,act.call_count)
        with self.assertRaises(RDCError):
            self.mobile.call('rdc_mobile_observe',{'session_id':self.sid})

    def test_final_status_fault_preserves_acknowledged_result(self):
        original=self.mobile._publish_status
        def publish(busy=False):
            if busy:return original(busy=True)
            raise self.fault
        with patch.object(self.mobile,'_act',return_value={'performed':'fixture'}) as act, \
             patch.object(self.mobile,'_publish_status',side_effect=publish):
            r=self.mobile.call('rdc_mobile_tap',self.args)
        self.assertEqual('fixture',r['performed'])
        self.assertEqual('unavailable',r['status_publication'])
        self.assertTrue(self.mobile.status()['status_stale'])
        self.assertEqual(1,act.call_count)

    def test_final_status_fault_does_not_mask_original_error(self):
        original=self.mobile._publish_status
        def publish(busy=False):
            if busy:return original(busy=True)
            raise self.fault
        with patch.object(self.mobile,'_act',side_effect=RDCError('mobile_session_gone','fixture')) as act, \
             patch.object(self.mobile,'_publish_status',side_effect=publish):
            with self.assertRaises(RDCError) as caught:
                self.mobile.call('rdc_mobile_tap',self.args)
        self.assertEqual('mobile_session_gone',caught.exception.code)
        self.assertEqual(1,act.call_count)

    def test_combined_read_revoke_and_status_fault_preserves_ack(self):
        original=self.mobile._publish_status
        def publish(busy=False):
            if busy:return original(busy=True)
            raise self.fault
        with patch.object(self.mobile,'_act',return_value={'performed':'fixture'}) as act, \
             patch.object(self.mobile,'_observe',side_effect=RDCError('mobile_session_gone','fixture')), \
             patch.object(self.mobile._local_preview_feed,'revoke',side_effect=self.fault), \
             patch.object(self.mobile,'_publish_status',side_effect=publish):
            r=self.mobile.call('rdc_mobile_tap',{**self.args,'post_observation':True})
        self.assertEqual('fixture',r['performed'])
        self.assertEqual('unavailable',r['observation_status'])
        self.assertEqual('mobile_session_gone',r['observation_error'])
        self.assertEqual('cleanup_required',r['setup_status'])
        self.assertEqual('unavailable',r['status_publication'])
        self.assert_authority_cleared()
        self.assertEqual(1,act.call_count)
        self.assertTrue(self.mobile.status()['status_stale'])

    def test_revoke_fault_during_preaction_invalidation_blocks_submission(self):
        before=self.mobile.calls[:]
        with patch.object(self.mobile._local_preview_feed,'revoke',side_effect=self.fault):
            with self.assertRaises(RDCError):
                self.mobile.call('rdc_mobile_tap',self.args)
        new=self.mobile.calls[len(before):]
        self.assertFalse(any(path.endswith('/click') for method,path,body in new))
        self.assertEqual('cleanup_required',self.session.get('setup_status'))
        self.assert_authority_cleared()

    def test_preview_read_fenced_after_uncertain_revocation(self):
        with patch.object(self.mobile._local_preview_feed,'revoke',side_effect=self.fault):
            with self.assertRaises(RuntimeError):
                self.mobile._invalidate(self.session)
        with patch.object(self.mobile._local_preview_feed,'read',return_value={'data':'fixture'}) as read:
            with self.assertRaises(RDCError):
                self.mobile.local_preview_snapshot(self.sid)
            read.assert_not_called()
