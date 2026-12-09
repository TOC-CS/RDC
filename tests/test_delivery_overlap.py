import tempfile
import unittest
from pathlib import Path
import anyio
from tests.test_relay import FakeGateway, FakeWorker, CATALOG, config, operation
from rdc.relay import Journal, RelayPump, RelayPermanentError, RelayTransientError, _poll_after_result


class Overlap(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.j=Journal(Path(temp.name)/'journal','test')
        self.addCleanup(self.j.close)
        self.worker=FakeWorker()

    def test_claim_is_durable_before_ack_and_worker_order_is_preserved(self):
        async def run():
            release=anyio.Event()
            journal=self.j
            class Gateway(FakeGateway):
                async def submit(inner,op,raw):
                    if op.operation_id == 'second':
                        return await super().submit(op,raw)
                    await release.wait()
                    self.assertEqual(journal.get('second')['state'],'received')
                    self.assertEqual(len(self.worker.calls),1)
                    await super().submit(op,raw)
                async def poll(inner):
                    release.set()
                    return operation('second'),.25
            pump=RelayPump(config(),self.j,Gateway(),self.worker,CATALOG)
            await pump.handle(operation('first'))
            with anyio.fail_after(2):
                op,delay,elapsed=await _poll_after_result(pump)
            self.assertEqual(op.operation_id,'second')
            self.assertEqual(self.j.get('first')['state'],'delivered')
            await pump.handle(op)
            await pump.flush()
            self.assertEqual(len(self.worker.calls),2)
        anyio.run(run)

    def test_failed_upload_preserves_new_claim_without_dispatch_or_replay(self):
        async def run():
            class Gateway(FakeGateway):
                async def poll(inner):
                    return operation('second'),.25
            peer=Gateway(failures=2)
            pump=RelayPump(config(),self.j,peer,self.worker,CATALOG)
            await pump.handle(operation('first'))
            raw=self.j.get('first')['result_json']
            with self.assertRaises(RelayTransientError):
                await _poll_after_result(pump)
            self.assertEqual(self.j.get('first')['state'],'ready')
            second=self.j.get('second')
            self.assertIn('interrupted_before_dispatch',second['result_json'])
            await pump.flush()
            self.assertEqual(raw,self.j.get('first')['result_json'])
            self.assertEqual(len(self.worker.calls),1)
        anyio.run(run)

    def test_poll_failure_does_not_cancel_original_upload(self):
        async def run():
            class Gateway(FakeGateway):
                async def poll(inner):
                    raise RelayTransientError('fixture')
            pump=RelayPump(config(),self.j,Gateway(),self.worker,CATALOG)
            await pump.handle(operation('first'))
            with self.assertRaises(RelayTransientError):
                await _poll_after_result(pump)
            self.assertEqual(self.j.get('first')['state'],'delivered')
            self.assertEqual(len(self.worker.calls),1)
        anyio.run(run)

    def test_duplicate_claim_waits_for_original_without_second_execution(self):
        async def run():
            first=operation('first')
            class Gateway(FakeGateway):
                async def poll(inner):
                    return first,.25
            pump=RelayPump(config(),self.j,Gateway(),self.worker,CATALOG)
            await pump.handle(first)
            op,_,_=await _poll_after_result(pump)
            await pump.handle(op)
            await pump.flush()
            self.assertEqual(len(self.worker.calls),1)
        anyio.run(run)

    def test_retry_only_sends_original_and_keeps_next_claim(self):
        async def run():
            class Gateway(FakeGateway):
                async def poll(inner):
                    return operation('second'),.25
            peer=Gateway(failures=1)
            pump=RelayPump(config(),self.j,peer,self.worker,CATALOG)
            await pump.handle(operation('first'))
            op,_,_=await _poll_after_result(pump)
            self.assertEqual(self.j.get('first')['state'],'delivered')
            self.assertEqual(self.j.get('second')['state'],'received')
            self.assertEqual(len(self.worker.calls),1)
            await pump.handle(op)
            await pump.flush()
            self.assertEqual(len(self.worker.calls),2)
        anyio.run(run)

    def test_expired_while_waiting_for_ack_never_dispatches(self):
        from unittest.mock import patch
        import time
        async def run():
            second = operation('second')
            class Gateway(FakeGateway):
                async def poll(inner):
                    return second, .25
            pump = RelayPump(config(), self.j, Gateway(), self.worker, CATALOG)
            await pump.handle(operation('first'))
            with patch('rdc.relay.time', wraps=time) as clock:
                clock.monotonic.return_value = second.deadline - 1
                op, _, _ = await _poll_after_result(pump)
                clock.monotonic.return_value = second.deadline
                await pump.handle(op)
            self.assertIn('operation_expired', self.j.get('second')['result_json'])
            self.assertEqual(len(self.worker.calls), 1)
        anyio.run(run)

    def test_claim_identity_conflict_stops_without_losing_prior_upload(self):
        async def run():
            class Gateway(FakeGateway):
                async def poll(inner):
                    return operation('first', {'text': 'different'}), .25
            pump = RelayPump(config(), self.j, Gateway(), self.worker, CATALOG)
            await pump.handle(operation('first'))
            with self.assertRaises(RelayPermanentError):
                await _poll_after_result(pump)
            self.assertEqual(self.j.get('first')['state'], 'delivered')
            self.assertEqual(len(self.worker.calls), 1)
        anyio.run(run)
