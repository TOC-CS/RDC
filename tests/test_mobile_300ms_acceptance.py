"""Physical mobile latency gate: never qualify means, refusals, or synthetic runs."""
import copy
import unittest
from benchmarks.rdc_mobile_speed_acceptance import evaluate, REQUIRED_METRICS

class MobileSpeedGateTests(unittest.TestCase):
    def campaign(self):
        return {'schema':1,'scope':'physical_device',
                'route':'local_physical','source_revision':'a'*40,
                'artifact_sha256':'b'*64,'cleanup_verified':True,
                'samples':{key:[{'id':f'{key}-{i}','elapsed_ms':300,
                            'success':True,'verified':True}
                           for i in range(30)] for key in REQUIRED_METRICS}}
    def check(self,doc,route='local_physical'):
        return evaluate(doc,expected_route=route)
    def test_exact_boundary_passes(self):
        self.assertTrue(self.check(self.campaign())['qualified'])
    def test_one_over_budget_cannot_be_hidden_by_fast_average(self):
        d=self.campaign()
        rows=d['samples']['input_acknowledgement']
        for row in rows:row['elapsed_ms']=1
        rows[-1]['elapsed_ms']=300.001
        r=self.check(d)
        self.assertFalse(r['qualified'])
        self.assertEqual(r['metrics']['input_acknowledgement']['over_budget'],1)
    def test_slow_or_missing_full_caller_cycle_blocks_fast_native_results(self):
        for key in ('intent_to_first_verified_feedback','feedback_to_next_dispatch','closed_loop_cycle'):
            with self.subTest(metric=key):
                d=self.campaign()
                for row in d['samples']['input_acknowledgement']:
                    row['elapsed_ms']=100
                for row in d['samples']['action_to_frame']:
                    row['elapsed_ms']=180
                d['samples'][key][0]['elapsed_ms']=60000
                r=self.check(d)
                self.assertTrue(r['metrics']['input_acknowledgement']['qualified'])
                self.assertTrue(r['metrics']['action_to_frame']['qualified'])
                self.assertFalse(r['qualified'])
                self.assertEqual(r['metrics'][key]['over_budget'],1)
                del d['samples'][key]
                self.assertFalse(self.check(d)['qualified'])
    def test_refused_and_unverified_samples_fail_even_when_fast(self):
        for key in ('success','verified'):
            with self.subTest(key=key):
                d=self.campaign()
                d['samples']['action_to_frame'][0].update({key:False,'elapsed_ms':1})
                self.assertFalse(self.check(d)['qualified'])
    def test_missing_and_insufficient_measurements_fail(self):
        d=self.campaign()
        del d['samples']['simultaneous_action_to_frame']
        d['samples']['app_launch'].pop()
        r=self.check(d)
        self.assertFalse(r['qualified'])
        self.assertEqual(r['metrics']['simultaneous_action_to_frame']['count'],0)
        self.assertEqual(r['metrics']['app_launch']['count'],29)
    def test_invalid_duration_and_duplicate_samples_fail(self):
        for value in (True,False,float('nan'),float('inf'),-1,'1',None):
            with self.subTest(value=value):
                d=self.campaign()
                d['samples']['verified_frame'][0]['elapsed_ms']=value
                self.assertFalse(self.check(d)['qualified'])
        d=self.campaign();rows=d['samples']['verified_frame']
        rows[1]['id']=rows[0]['id']
        self.assertFalse(self.check(d)['qualified'])
    def test_no_synthetic_or_wrong_route_qualification(self):
        d=self.campaign();d['scope']='synthetic'
        self.assertFalse(self.check(d)['qualified'])
        self.assertFalse(self.check(self.campaign(),'chatgpt_physical')['qualified'])
    def test_identity_cleanup_and_unknown_fields_are_strict(self):
        for key,value in (('source_revision','unknown'),('artifact_sha256','unknown'),
                          ('cleanup_verified',False),('schema',True)):
            d=self.campaign();d[key]=value
            self.assertFalse(self.check(d)['qualified'])
        d=self.campaign();d['samples']['unreviewed_metric']=[]
        self.assertFalse(self.check(d)['qualified'])
    def test_bad_campaign_is_a_failure_not_a_pass(self):
        for doc in (None,[],{'samples':None},{'samples':[]}):
            self.assertFalse(self.check(doc)['qualified'])

if __name__=='__main__':unittest.main()
