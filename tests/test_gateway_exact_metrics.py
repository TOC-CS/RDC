"""Regression contracts for exact gateway diagnostics (synthetic state only)."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import AsyncMock
from starlette.testclient import TestClient
from rdc.gateway_standalone import StandaloneGateway, DeviceSocket, create_app, initialize, MAX_QUEUE


class ExactMetricsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)/"state"
        initialize(root)
        self.state = StandaloneGateway(root)
        self.addCleanup(self.state.db.close)
        self.state.clock = lambda: 200_000_000
        self.device = DeviceSocket(AsyncMock(), pending=True)
        self.device.last_seen_ms = self.state.clock()
        self.device.registered_catalog = self.state.catalog
        self.state.sockets.add(self.device)
        self.client = TestClient(create_app(self.state))
        # No background lifespan task: these fixtures measure exact explicit
        # journal calls, independently of periodic retirement.
        self.addCleanup(self.client.close)

    def rpc(self, name, args, auth=True):
        headers = {"Authorization": "Bearer "+self.state.client_token} if auth else {}
        return self.client.post("/v2/mcp", headers=headers, json={
            "jsonrpc":"2.0","id":"fixture","method":"tools/call",
            "params":{"name":name,"arguments":args}})

    def sample(self, ident, key, state="completed", **kwargs):
        data = dict(created_ms=100, claimed_ms=110, completed_ms=130,
                    unknown_since_ms=None, payload_retired_ms=None)
        data.update(kwargs)
        self.state.db.execute("""INSERT INTO operations
            (id,request_key,request_digest,request_json,tool,mutating,state,
             created_ms,expires_ms,claimed_ms,completed_ms,unknown_since_ms,payload_retired_ms)
            VALUES(?,?,'synthetic-digest','PRIVATE-FIXTURE-ARG','rdc_file_read',1,?,
                   ?,999999999,?,?,?,?)""",
            (ident,key,state,data["created_ms"],data["claimed_ms"],
             data["completed_ms"],data["unknown_since_ms"],data["payload_retired_ms"]))

    def metric(self,args):
        response=self.rpc("rdc_recent_operation_metrics",args)
        self.assertEqual(response.status_code,200,response.text)
        return response.json()["result"]["structuredContent"]

    def test_exact_original_key_correlation_and_privacy(self):
        self.sample("op-1","fixture-original-secret")
        self.sample("op-2","other")
        self.state.phase_ns["op-1"]=[1000000,11000000,31000000]
        self.state.gateway_sends["op-1"]=0.42
        by_key=self.metric({"original_request_id":"fixture-original-secret"})
        by_id=self.metric({"operation_id":"op-1"})
        self.assertTrue(by_key["matchFound"])
        self.assertEqual(by_key["sampleCount"],1)
        self.assertEqual(by_key["samples"],by_id["samples"])
        sample=by_key["samples"][0]
        self.assertEqual(sample["operationId"],"op-1")
        self.assertEqual(sample["operationState"],"completed")
        self.assertEqual(sample["monotonicQueuePickupMs"],10.0)
        self.assertEqual(sample["monotonicClaimToResultMs"],20.0)
        self.assertNotIn("PRIVATE-FIXTURE-ARG",str(by_key))
        self.assertNotIn("fixture-original-secret",str(by_key))
        self.assertNotIn("synthetic-digest",str(by_key))
        self.assertEqual(self.state.row("SELECT COUNT(*) AS n FROM operations")["n"],2)

    def test_exact_metrics_does_not_require_writer_lock(self):
        import sqlite3
        self.sample("original", "fixture-lock-key")
        state = self.state
        state.db.execute("PRAGMA busy_timeout=0")
        other = sqlite3.connect(state.root/"journal.sqlite3", isolation_level=None)
        try:
            other.execute("BEGIN IMMEDIATE")
            value = self.metric({"original_request_id":"fixture-lock-key"})
            self.assertTrue(value["matchFound"])
            self.assertEqual(value["samples"][0]["operationId"], "original")
            missing = self.metric({"original_request_id":"unsubmitted"})
            self.assertFalse(missing["matchFound"])
            self.assertFalse(state.db.in_transaction)
            self.assertEqual(state.row("SELECT COUNT(*) AS n FROM operations")["n"], 1)
        finally:
            other.rollback()
            other.close()

    def test_exact_metrics_correlates_committed_result_and_duplicate_identity(self):
        import hashlib
        state = self.state
        original, fresh = state.enqueue("fixture-exact-commit", "{}", "rdc_file_read", False)
        self.assertTrue(fresh)
        claim = state.claim()
        self.assertEqual(claim["id"], original)
        raw = '{"content":[{"type":"text","text":"synthetic"}]}'
        completed = state.complete({
            "id": original, "claimId": claim["claimId"],
            "requestDigest": claim["requestDigest"], "resultJson": raw,
            "resultDigest": hashlib.sha256(raw.encode()).hexdigest(),
        })
        self.assertEqual(completed["state"], "completed")
        first = self.metric({"original_request_id":"fixture-exact-commit"})
        by_id = self.metric({"operation_id":original})
        self.assertEqual(first["samples"], by_id["samples"])
        row = first["samples"][0]
        self.assertEqual(row["operationState"], "completed")
        self.assertEqual(row["timingStatus"], "valid")
        self.assertIsNotNone(row["monotonicQueuePickupMs"])
        self.assertIsNotNone(row["monotonicClaimToResultMs"])
        self.assertEqual(state.enqueue("fixture-exact-commit", "{}", "rdc_file_read", False),
                         (original, False))
        self.assertEqual(state.recover(original)["resultJson"], raw)
        self.assertEqual(self.metric({"original_request_id":"fixture-exact-commit"})["samples"], first["samples"])
        self.assertEqual(state.row("SELECT COUNT(*) AS n FROM operations")["n"], 1)

    def test_missing_identity_does_not_enqueue(self):
        result=self.metric({"original_request_id":"never-admitted"})
        self.assertFalse(result["matchFound"])
        self.assertEqual(result["sampleCount"],0)
        self.assertEqual(result["samples"],[])
        self.assertEqual(self.state.row("SELECT COUNT(*) AS n FROM operations")["n"],0)

    def test_noncompleted_unknown_and_retired_remain_distinct(self):
        self.sample("queued","q","queued",claimed_ms=None,completed_ms=None)
        self.sample("unknown","u","claimed",completed_ms=None,unknown_since_ms=1)
        self.sample("retired","r",payload_retired_ms=180)
        for key,status in (("q","queued"),("u","unknown"),("r","result_expired")):
            row=self.metric({"original_request_id":key})["samples"][0]
            self.assertEqual(row["operationState"],status)
            if key!="r":
                self.assertIsNone(row["claimToResultMs"])
                self.assertEqual(row["timingStatus"],"incomplete")
            self.assertIsNone(row["monotonicClaimToResultMs"])
        self.assertEqual(self.state.row("SELECT state FROM operations WHERE id='unknown'")["state"],"claimed")

    def test_schema_invalid_and_unauthenticated(self):
        for args in ({"operation_id":"x","original_request_id":"x"},
                     {"limit":True},{"operation_id":None},{"original_request_id":""},
                     {"operation_id":"x"*101},{"limit":101},{"unknown":1}):
            reply=self.rpc("rdc_recent_operation_metrics",args)
            self.assertEqual(reply.status_code,400,reply.text)
            self.assertEqual(reply.json()["error"]["data"]["code"],"invalid_arguments")
        self.assertEqual(self.rpc("rdc_recent_operation_metrics",{},auth=False).status_code,401)

    def test_online_is_not_admission_readiness(self):
        state=self.state
        view=state.status()
        self.assertTrue(view["admission_ready"])
        self.assertEqual(view["queue_capacity"],MAX_QUEUE)
        self.device.registered_catalog=None
        view=state.status()
        self.assertTrue(view["online"])
        self.assertFalse(view["catalog_ready"])
        self.assertFalse(view["admission_ready"])
        self.assertEqual(view["admission_reason"],"catalog_not_ready")
        self.device.registered_catalog=state.catalog
        for n in range(MAX_QUEUE):
            self.sample(f"q{n}",f"key{n}","queued",claimed_ms=None,completed_ms=None)
        view=state.status()
        self.assertTrue(view["online"])
        self.assertTrue(view["catalog_ready"])
        self.assertFalse(view["admission_ready"])
        self.assertEqual(view["admission_reason"],"queue_full")
        self.assertEqual(view["queue_available"],0)
        self.assertEqual(state._pending_count(),MAX_QUEUE)
        # Existing identity lookups remain available under queue pressure.
        self.assertEqual(self.metric({"original_request_id":"key0"})["samples"][0]["operationId"],"q0")

    def test_indexed_exact_lookup_cost_is_bounded(self):
        state=self.state
        state.db.execute("BEGIN")
        try:
            state.db.executemany("""INSERT INTO operations
                (id,request_key,request_digest,tool,mutating,state,created_ms,
                 expires_ms,claimed_ms,completed_ms)
                VALUES(?,?,'digest','rdc_file_read',1,'completed',10,999999,20,30)""",
                ((f"op-{n}",f"key-{n}") for n in range(12000)))
            state.db.execute("COMMIT")
        except Exception:
            state.db.execute("ROLLBACK")
            raise
        ticks=[]
        state.db.set_progress_handler(lambda: ticks.append(1) or 0,100)
        try:
            data=self.metric({"original_request_id":"key-6999"})
        finally:
            state.db.set_progress_handler(None,0)
        self.assertEqual(data["samples"][0]["operationId"],"op-6999")
        self.assertLess(len(ticks),30)


if __name__ == "__main__":
    unittest.main()
