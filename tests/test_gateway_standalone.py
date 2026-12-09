"""Standalone RDC2 self-hosted gateway integration and persistence contracts."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from starlette.testclient import TestClient
from rdc.gateway_standalone import StandaloneGateway, DeviceSocket, create_app, initialize

def hash_result(raw):
    return hashlib.sha256(raw.encode()).hexdigest()

class StandaloneGatewayContracts(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix="rdc2-standalone-")
        # LIFO cleanup closes reopened SQLite handles before Windows removes the directory.
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name)/"state"
        initialize(self.root)
        self.state=StandaloneGateway(self.root)
        self.client_token=self.state.client_token
        self.device_token=self.state.device_token
        import threading
        first_sweep=threading.Event()
        original_maintenance=self.state.maintain_results
        def initial_sweep():
            try:
                return original_maintenance()
            finally:
                first_sweep.set()
        self.state.maintain_results=initial_sweep
        self.client=TestClient(create_app(self.state))
        self.client.__enter__()
        self.assertTrue(first_sweep.wait(5), 'Initial empty fixture sweep did not complete')

    def tearDown(self):
        self.client.__exit__(None,None,None)
        self.state.db.close()

    def auth(self):
        return {"Authorization":"Bearer "+self.client_token}

    def call(self,name,args=None,key=None):
        data={"jsonrpc":"2.0","id":"synthetic-call",
              "method":"tools/call","params":{"name":name,"arguments":args or {}}}
        return self.client.post("/v2/mcp",headers=self.auth(),json=data)


    def test_metrics_cost_is_bounded_and_ties_are_deterministic(self):
        db = self.state.db
        db.execute("BEGIN")
        try:
            db.executemany("""INSERT INTO operations
                (id,request_key,request_digest,tool,mutating,state,created_ms,
                 expires_ms,claimed_ms,completed_ms)
                VALUES(?,?,'digest','read',0,'completed',0,999999,1,?)""",
                ((str(i),str(i),2+i//2) for i in range(12000)))
            ticks = []
            db.set_progress_handler(lambda: ticks.append(1) or 0, 100)
            try:
                samples = self.state.phase_metrics(30)['samples']
            finally:
                db.set_progress_handler(None, 0)
            self.assertEqual([s['operationId'] for s in samples],
                             [str(i) for i in range(11999,11969,-1)])
            self.assertLess(len(ticks), 50)
        finally:
            db.execute("ROLLBACK")

    def test_pending_wait_reads_original_only_at_entry_and_wakeup(self):
        import asyncio
        from unittest.mock import patch
        state = self.state
        state.db.execute("""INSERT INTO operations
            (id,request_key,request_digest,tool,mutating,state,created_ms,expires_ms)
            VALUES('pending','pending','digest','read',0,'queued',0,?)""",
            (state.clock()+30000,))
        with patch.object(state,'recover',wraps=state.recover) as recover:
            outcome = asyncio.run(state.wait_for('pending',ms=1))
            self.assertEqual(outcome['state'],'queued')
            self.assertEqual(recover.call_count,2)
            self.assertFalse(state.waiters)

    def test_protected_history_never_consumes_live_admission_or_scans_old_claims(self):
        from unittest.mock import AsyncMock
        state = self.state
        now = state.clock()
        device = DeviceSocket(AsyncMock(),pending=True)
        device.last_seen_ms = now
        device.registered_catalog = state.catalog
        state.sockets.add(device)
        db = state.db
        db.execute("BEGIN")
        db.executemany("""INSERT INTO operations
            (id,request_key,request_digest,tool,mutating,state,created_ms,
             expires_ms,claimed_ms,claim_id,unknown_since_ms)
            VALUES(?,?,'digest','write',1,?,0,1,1,'claim',?)""",
            ((str(i),str(i),'claimed' if i%2 else 'completed',2 if i%2 else None)
             for i in range(20000)))
        db.execute("COMMIT")
        ticks = []
        db.set_progress_handler(lambda: ticks.append(1) or 0,100)
        try:
            oid, fresh = state.enqueue('fresh','{}','rdc_file_read',False)
            self.assertTrue(fresh)
            self.assertEqual(state.claim()['id'],oid)
            self.assertEqual(state._pending_count(),1)
        finally:
            db.set_progress_handler(None,0)
        self.assertEqual(state.recover('1')['state'],'unknown')
        self.assertEqual(state.enqueue('fresh','{}','rdc_file_read',False),(oid,False))
        self.assertEqual(db.execute("SELECT COUNT(*) FROM operations").fetchone()[0],20001)
        self.assertLess(len(ticks),100)

    def retained_read(self, ident, *, age=86400000, tool='rdc_file_read', path=None):
        raw='{"content":[]}'
        digest=hash_result(raw)
        self.state.db.execute("""INSERT INTO operations
            (id,request_key,request_digest,tool,mutating,state,created_ms,expires_ms,
             claimed_ms,claim_id,completed_ms,result_json,result_file,result_digest)
            VALUES(?,?,?,?,1,'completed',0,1,1,'claim',?,?,?,?)""",
            (ident,ident,hash_result('{}'),tool,self.state.clock()-age,
             None if path else raw,path,digest))
        return dict(id=ident,claimId='claim',requestDigest=hash_result('{}'),
                    resultJson=raw,resultDigest=digest)

    def test_cleanup_exact_age_bounded_and_no_replay(self):
        s=self.state
        s.clock=lambda: 200000000
        receipt=self.retained_read('old')
        self.retained_read('fresh',age=86399999)
        for tool in ('rdc_job_run','rdc_mobile_gesture','rdc_preview_frame','other'):
            self.retained_read(tool,tool=tool)
        for i in range(34):
            self.retained_read(str(i),tool='rdc_file_read_many')
        self.assertEqual(s.sweep_results(),32)
        self.assertEqual(s.sweep_results(),3)
        self.assertEqual(s.sweep_results(),0)
        for ident in ('fresh','rdc_job_run','rdc_mobile_gesture','rdc_preview_frame','other'):
            self.assertIn('resultJson',s.recover(ident))
        self.assertEqual(s.recover('old')['state'],'result_expired')
        self.assertTrue(s.complete(receipt)['duplicate'])
        self.assertEqual(s.enqueue('old','{}','rdc_file_read',True),('old',False))
        with self.assertRaisesRegex(ValueError,'request_id_conflict'):
            s.enqueue('old','{"changed":true}','rdc_file_read',True)
        self.assertIsNone(s.claim())
        for arg in ({'operation_id':'old'},{'original_request_id':'old'}):
            value=self.call('rdc_operation_status',arg).json()['result']
            self.assertTrue(value['isError'])
            self.assertEqual(value['structuredContent']['error']['code'],'result_expired')
            self.assertFalse(value['structuredContent'].get('pending',False))

    def test_cleanup_file_deletion_retries_across_reopen(self):
        from uuid import uuid4
        ident=str(uuid4())
        name=ident+'-'+hash_result('{"content":[]}')+'.json'
        path=self.root/'results'/name
        path.write_text('{"content":[]}')
        self.retained_read(ident,path=name)
        with patch.object(Path,'unlink',side_effect=OSError('busy')):
            self.state.sweep_results()
        self.assertTrue(path.exists())
        other=StandaloneGateway(self.root)
        try:
            self.assertEqual(other.recover(ident)['state'],'result_expired')
            other.sweep_results()
            self.assertFalse(path.exists())
            self.assertEqual(other.recover(ident)['state'],'result_expired')
        finally:
            other.db.close()

    def test_cleanup_failure_rolls_back_and_preserves_unknown_and_foreign_files(self):
        import sqlite3
        s=self.state
        for ident in ('valid','blocked','unknown'):
            self.retained_read(ident)
        s.db.execute("UPDATE operations SET state='claimed',unknown_since_ms=3 WHERE id='unknown'")
        self.retained_read('unexpected',path='../do-not-touch')
        s.db.execute("""CREATE TRIGGER stop_cleanup BEFORE UPDATE ON operations
            WHEN OLD.id='blocked' BEGIN SELECT RAISE(ABORT,'fixture'); END""")
        with self.assertRaises(sqlite3.DatabaseError):
            s.sweep_results()
        self.assertIn('resultJson',s.recover('valid'))
        s.db.execute('DROP TRIGGER stop_cleanup')
        s.sweep_results()
        self.assertEqual(s.recover('unknown')['state'],'unknown')
        self.assertEqual(s.row("SELECT result_file FROM operations WHERE id='unexpected'")['result_file'],'../do-not-touch')

    def test_retirement_racing_a_file_read_reports_expiry(self):
        from uuid import uuid4
        ident=str(uuid4())
        name=ident+'-'+hash_result('{"content":[]}')+'.json'
        (self.root/'results'/name).write_text('{"content":[]}')
        self.retained_read(ident,path=name)
        original=Path.read_text
        def racing(path,*args,**kwargs):
            self.state.sweep_results()
            return original(path,*args,**kwargs)
        with patch.object(Path,'read_text',racing):
            self.assertEqual(self.state.recover(ident)['state'],'result_expired')

    def test_missing_live_file_still_reports_unavailable(self):
        self.retained_read('lost',path='missing.json',age=1)
        with self.assertRaisesRegex(ValueError,'result_unavailable'):
            self.state.recover('lost')

    def test_automatic_sweep_runs_without_device_or_new_work(self):
        import asyncio
        self.retained_read('automatic')
        async def run():
            async with create_app(self.state).router.lifespan_context(None):
                for _ in range(200):
                    if self.state.recover('automatic')['state']=='result_expired':
                        break
                    await asyncio.sleep(.01)
                self.assertEqual(self.state.recover('automatic')['state'],'result_expired')
        asyncio.run(run())

    def test_fresh_socket_does_not_revive_expired_waiter(self):
        import asyncio
        from unittest.mock import AsyncMock
        stale = DeviceSocket(AsyncMock(),pending=True)
        fresh = DeviceSocket(AsyncMock())
        now = self.state.clock()
        stale.last_seen_ms = now-60000
        fresh.last_seen_ms = now
        fresh.registered_catalog = self.state.catalog
        self.state.sockets.update([stale,fresh])
        oid,_ = self.state.enqueue('stale-waiter','{}','rdc_file_read',True)
        asyncio.run(self.state.deliver())
        self.assertEqual(self.state.recover(oid)['state'],'queued')
        stale.ws.send_json.assert_not_awaited()
        self.assertTrue(self.state.status()['catalog_ready'])
        fresh.pending=True
        asyncio.run(self.state.deliver())
        self.assertEqual(fresh.active,oid)
        self.state.sockets.remove(fresh)
        self.assertFalse(self.state.online())

    def test_renewed_wait_rescans_queue_after_missed_notification(self):
        with self.client.websocket_connect('/v2/device/socket',
                headers={'X-RDC-Device-Key':self.device_token}) as ws:
            ws.send_json({'version':2,'type':'claim_wait'})
            ws.send_json({'version':2,'type':'heartbeat'})
            self.assertEqual(ws.receive_json()['type'],'heartbeat_ack')
            oid,_=self.state.enqueue('missed','{}','rdc_file_read',True)
            ws.send_json({'version':2,'type':'claim_wait'})
            ws.send_json({'version':2,'type':'heartbeat'})
            answer=ws.receive_json()
            self.assertEqual(answer['type'],'claimed')
            self.assertEqual(answer['operation']['id'],oid)
            self.assertEqual(ws.receive_json()['type'],'heartbeat_ack')
            self.assertFalse(next(iter(self.state.sockets)).pending)

    def test_live_catalog_requires_registration_on_each_current_connection(self):
        headers = {"X-RDC-Device-Key": self.device_token}
        def status():
            result = self.call("rdc_connection_status").json()["result"]
            return json.loads(result["content"][0]["text"])
        def register(ws, name):
            ws.send_json({"version":2, "type":"register_catalog", "tools":[
                {"name":name, "description":"Fixture", "inputSchema":{
                    "type":"object", "properties":{}}}]})
            return ws.receive_json()["type"]
        self.assertFalse(status()["catalog_ready"])
        with self.client.websocket_connect("/v2/device/socket", headers=headers) as first:
            self.assertTrue(status()["online"])
            self.assertFalse(status()["catalog_ready"])
            self.assertEqual(register(first, "rdc_connection_status"), "operation_error")
            self.assertFalse(status()["catalog_ready"])
            self.assertEqual(register(first, "rdc_code_context"), "catalog_ack")
            self.assertTrue(status()["catalog_ready"])
            with self.client.websocket_connect("/v2/device/socket", headers=headers) as second:
                self.assertFalse(status()["catalog_ready"])
                self.assertEqual(register(second, "rdc_file_search"), "catalog_ack")
                self.assertFalse(status()["catalog_ready"])
                self.assertEqual(register(first, "rdc_file_search"), "catalog_ack")
                self.assertTrue(status()["catalog_ready"])
                with patch.object(self.state, 'clock', return_value=self.state.clock()+999999):
                    self.assertFalse(status()["catalog_ready"])
        with self.client.websocket_connect("/v2/device/socket", headers=headers):
            self.assertFalse(status()["catalog_ready"])

    def test_authenticated_worker_registers_real_tool_catalog(self):
        with self.client.websocket_connect("/v2/device/socket",
                    headers={"X-RDC-Device-Key":self.device_token}) as ws:
            tools=[
              {"name":"rdc_code_context","description":"Owner-scoped combined coding read.",
               "inputSchema":{"type":"object","properties":{
                   "path":{"type":"string"}},"required":["path"]}},
              {"name":"rdc_system_status","description":"Worker status.",
               "inputSchema":{"type":"object","properties":{}}}]
            ws.send_json({"version":2,"type":"register_catalog","tools":tools})
            ack=ws.receive_json()
            self.assertEqual(ack,{"version":2,"type":"catalog_ack","toolCount":2})
            reply=self.client.post("/v2/mcp",headers=self.auth(),json={
                "jsonrpc":"2.0","id":"tool-list","method":"tools/list"})
            self.assertEqual(reply.status_code,200)
            names={t["name"] for t in reply.json()["result"]["tools"]}
            self.assertIn("rdc_code_context",names)
            self.assertIn("rdc_connection_status",names)
            self.assertEqual(len(names),5)
            ws.send_json({"version":2,"type":"register_catalog","tools":[{
                "name":"rdc_connection_status","description":"collision",
                "inputSchema":{"type":"object","properties":{}}}]})
            refusal=ws.receive_json()
            self.assertEqual(refusal["type"],"operation_error")
            self.assertEqual(refusal["code"],"invalid_catalog")
            self.assertIn("rdc_code_context",{t["name"] for t in self.client.post(
                 "/v2/mcp",headers=self.auth(),json={
                   "jsonrpc":"2.0","id":"same","method":"tools/list"}).json()["result"]["tools"]})

    def test_complete_generated_worker_catalog_preserves_gateway_operations(self):
        # Exercise the packaged catalog over the authenticated registration and
        # discovery boundaries, rather than assuming every descriptor fits.
        asset = Path(__file__).resolve().parents[1] / "cloud-gateway/lib/rdc-assets.json"
        tools = json.loads(asset.read_text())["catalog"]
        worker_names = {tool["name"] for tool in tools}
        reserved = {"rdc_connection_status", "rdc_operation_status",
                    "rdc_recent_operation_metrics"}
        self.assertEqual(len(worker_names), len(tools))
        self.assertFalse(worker_names & reserved)
        with self.client.websocket_connect("/v2/device/socket",
                    headers={"X-RDC-Device-Key": self.device_token}) as ws:
            ws.send_json({"version": 2, "type": "register_catalog", "tools": tools})
            self.assertEqual(ws.receive_json(), {"version": 2, "type": "catalog_ack",
                                                "toolCount": len(tools)})
            reply = self.client.post("/v2/mcp", headers=self.auth(), json={
                "jsonrpc": "2.0", "id": "full-catalog", "method": "tools/list"})
            self.assertEqual(reply.status_code, 200)
            discovered = reply.json()["result"]["tools"]
            self.assertEqual(len(discovered), len(tools) + len(reserved))
            by_name = {tool["name"]: tool for tool in discovered}
            self.assertEqual(set(by_name), worker_names | reserved)
            for tool in tools:
                self.assertEqual(by_name[tool["name"]]["inputSchema"], tool["inputSchema"])

    def test_device_pairing_at_init_requires_valid_device_uuid(self):
        other=Path(self.tmp.name)/"paired"
        wanted="aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        initialize(other,device_id=wanted)
        self.assertEqual((other/"device-id").read_text().strip(),wanted)
        self.assertEqual((other/"device-id").stat().st_mode & 0o777,0o600)
        with self.assertRaises(ValueError):
            initialize(Path(self.tmp.name)/"bad-device",device_id="../my-other-device")

    def test_private_install_survives_restart_and_refuses_overwrite(self):
        self.assertNotEqual(self.client_token,self.device_token)
        for name in ("client-token","device-token","device-id"):
            self.assertEqual((self.root/name).stat().st_mode & 0o777,0o600)
        with self.assertRaises(ValueError):
            initialize(self.root)
        reopened=StandaloneGateway(self.root)
        try:
            self.assertEqual(reopened.client_token,self.client_token)
            self.assertEqual(reopened.device_id,self.state.device_id)
        finally:
            reopened.db.close()

    def test_official_mcp_modern_discovery_falls_back_to_legacy_initialize(self):
        response=self.client.post("/v2/mcp",headers=self.auth(),json={
            "jsonrpc":"2.0","id":"discover-1",
            "method":"server/discover","params":{"protocolVersion":"2026-11-25"}})
        self.assertEqual(response.status_code,200)
        self.assertEqual(response.json()["error"]["code"],-32601)
        self.assertEqual(response.json()["id"],"discover-1")
        initialized=self.client.post("/v2/mcp",headers=self.auth(),json={
            "jsonrpc":"2.0","id":"initialize-1","method":"initialize","params":{}})
        self.assertEqual(initialized.status_code,200)
        self.assertEqual(initialized.json()["result"]["serverInfo"]["name"],"rdc-standalone")

    def test_portable_gateway_cli_uses_explicit_private_client_token_file(self):
        from rdc.cli import parser, read_secret
        tokenfile=self.root/"client-token"
        args=parser().parse_args(["gateway-connect","--url",
              "https://rdc.example.test/v2/mcp","--token-file",str(tokenfile)])
        self.assertEqual(args.command,"gateway-connect")
        self.assertEqual(args.url,"https://rdc.example.test/v2/mcp")
        self.assertEqual(read_secret(args.token_file),self.client_token)
        with self.assertRaises(SystemExit):
            parser().parse_args(["gateway-connect","--url",
                                 "https://rdc.example.test/v2/mcp"])

    def test_standalone_relay_configuration_needs_no_sites_credentials(self):
        from rdc.relay import RelayConfig, RelayPermanentError
        base={"gateway_url":"https://standalone.example.test/v2/mcp",
              "device_id":self.state.device_id,"device_key":self.device_token}
        config=RelayConfig(**base,transport="standalone")
        self.assertEqual(config.sites_service_token,"")
        with self.assertRaises(RelayPermanentError):
            RelayConfig(**base)
        with self.assertRaises(RelayPermanentError):
            RelayConfig(**base,transport="standalone",
                        sites_service_token="unnecessary-sites-credential-"+"x"*40)
        with self.assertRaises(RelayPermanentError):
            RelayConfig(**base,transport="unknown")
        malformed=self.client.post("/v2/mcp",content=b"{bad json",
              headers={**self.auth(),"Content-Type":"application/json"})
        self.assertEqual(malformed.status_code,400)
        self.assertEqual(malformed.json()["error"]["data"]["code"],"invalid_request")
        oversized=self.client.post("/v2/mcp",content=b"x"*(1_048_576+1),
              headers={**self.auth(),"Content-Type":"application/json"})
        self.assertEqual(oversized.status_code,413,
            "unauthenticated or oversized message must not be buffered or parsed")

    def test_owner_authentication_and_offline_admission(self):
        reply=self.client.post("/v2/mcp",json={"jsonrpc":"2.0","id":1,
            "method":"tools/list"},headers={"Authorization":"Bearer incorrect"})
        self.assertEqual(reply.status_code,401)
        self.assertEqual(self.call("rdc_connection_status").json()["result"]["structuredContent"]["online"],False)
        offline=self.call("rdc_job_run",{"argv":["/bin/echo","fix"],"cwd":"/tmp",
                       "_rdc_request_id":"offline"})
        self.assertEqual(offline.status_code,503)
        self.assertEqual(offline.json()["error"]["data"]["code"],"device_offline")
        self.assertEqual(self.state.row("SELECT count(*) AS n FROM operations")["n"],0)

    def test_exact_claim_result_and_duplicate_never_reexecutes(self):
        self._check_socket_recovery("original-result")

    def test_negotiated_large_socket_result_recovers_exact_file_backed_bytes(self):
        self._check_socket_recovery("image" * 80000)
        row = self.state.row("SELECT result_file, result_json FROM operations")
        self.assertTrue(row["result_file"])
        self.assertIsNone(row["result_json"])

    def _check_socket_recovery(self, payload):
        with self.client.websocket_connect("/v2/device/socket",
                    headers={"X-RDC-Device-Key":self.device_token}) as ws:
            ws.send_json({"version":2,"type":"heartbeat"})
            heartbeat=ws.receive_json()
            self.assertTrue(heartbeat["claimWaitSupported"])
            self.assertEqual(heartbeat["maxInlineResultBytes"], 1_048_576)
            ws.send_json({"version":2,"type":"claim_wait"})
            args={"argv":["/bin/echo","safe-synthetic"],"cwd":"/tmp",
                  "_rdc_request_id":"original-key"}
            with ThreadPoolExecutor(max_workers=1) as pool:
                answer=pool.submit(self.call,"rdc_job_run",args)
                claimed=ws.receive_json()
                self.assertEqual(claimed["type"],"claimed")
                op=claimed["operation"]
                self.assertEqual(op["requestJson"].count("safe-synthetic"),1)
                content=json.dumps({"content":[{"type":"text","text":"original-result"}],
                                    "structuredContent":{"ok":True,"output":payload}})
                ws.send_json({"version":2,"type":"complete","id":op["id"],
                              "claimId":op["claimId"],"requestDigest":op["requestDigest"],
                              "resultJson":content,"resultDigest":hash_result(content)})
                receipt=ws.receive_json()
                self.assertEqual(receipt["type"],"result_ack")
                result=answer.result(timeout=8)
            self.assertEqual(result.status_code,200)
            self.assertTrue(result.json()["result"]["structuredContent"]["output"] == payload)
            duplicate=self.call("rdc_job_run",args)
            self.assertTrue(duplicate.json()["result"]["structuredContent"]["output"] == payload)
            self.assertEqual(self.state.row("SELECT count(*) AS n FROM operations")["n"],1)
            conflict=self.call("rdc_job_run",{**args,"argv":["/bin/echo","changed"]})
            self.assertEqual(conflict.status_code,409)
            metrics=self.call("rdc_recent_operation_metrics",{"limit":30})
            self.assertEqual(metrics.status_code,200)
            view=metrics.json()["result"]["structuredContent"]
            self.assertEqual(view["sampleCount"],1)
            self.assertEqual(view["validSampleCount"],1)
            self.assertEqual(view["invalidSampleCount"],0)
            self.assertEqual(view["samples"][0]["operationId"],op["id"])
            self.assertGreaterEqual(view["samples"][0]["queuePickupMs"],0)
            self.assertGreaterEqual(view["samples"][0]["claimToResultMs"],0)
            self.assertIn("gatewaySendMs",view["samples"][0])
            self.assertGreaterEqual(view["samples"][0]["gatewaySendMs"],0)
            self.assertNotIn("original-result",metrics.text)

    def test_lost_connection_preserves_original_claim_on_restart(self):
        with self.client.websocket_connect("/v2/device/socket",
                    headers={"X-RDC-Device-Key":self.device_token}) as ws:
            ws.send_json({"version":2,"type":"heartbeat"})
            ws.receive_json()
            ws.send_json({"version":2,"type":"claim"})
            self.assertIsNone(ws.receive_json()["operation"])
            self.state.enqueue("durable-id",json.dumps({"name":"rdc_job_run",
                "arguments":{"argv":["/bin/echo","once"],"cwd":"/tmp"}}),
                "rdc_job_run",True)
            ws.send_json({"version":2,"type":"claim"})
            original=ws.receive_json()["operation"]
            self.assertEqual(self.state.recover(original["id"])["state"],"claimed")
        restarted=StandaloneGateway(self.root)
        try:
            self.assertEqual(restarted.recover(original["id"])["state"],"claimed")
            self.assertIsNone(restarted.claim(),"unknown original must never be claimed again")
        finally:
            restarted.db.close()

    def test_large_result_private_file_and_original_recovery(self):
        with self.client.websocket_connect("/v2/device/socket",
                    headers={"X-RDC-Device-Key":self.device_token}) as ws:
            ws.send_json({"version":2,"type":"heartbeat"})
            ws.receive_json()
            raw=json.dumps({"name":"rdc_job_run","arguments":{"cwd":"/tmp","argv":["/bin/echo","bulktest"]}})
            opid,_=self.state.enqueue("bulk-1",raw,"rdc_job_run",True)
            ws.send_json({"version":2,"type":"claim"})
            op=ws.receive_json()["operation"]
            self.assertEqual(op["id"],opid)
            result=json.dumps({"content":[{"type":"text","text":"K"*300_000}]})
            data={"id":op["id"],"claimId":op["claimId"],"requestDigest":op["requestDigest"],
                  "resultJson":result,"resultDigest":hash_result(result)}
            bad=self.client.post("/v2/device/result",json=data,
                                 headers={"X-RDC-Device-Key":"wrong"})
            self.assertEqual(bad.status_code,401)
            saved=self.client.post("/v2/device/result",json=data,
                                   headers={"X-RDC-Device-Key":self.device_token})
            self.assertEqual(saved.status_code,200)
            self.assertFalse(saved.json()["duplicate"])
            self.assertIsNone(next(iter(self.state.sockets)).active,
                "HTTP bulk completion must free the exact claimant for its next job")
            self.assertEqual(self.state.recover(opid)["resultJson"],result)
            again=self.client.post("/v2/device/result",json=data,
                                   headers={"X-RDC-Device-Key":self.device_token})
            self.assertTrue(again.json()["duplicate"])
            self.assertEqual(len(list((self.root/"results").glob("*.json"))),1)


    def test_orphaned_pending_bulk_file_does_not_block_original_result(self):
        from rdc.gateway_standalone import sha256
        socket=DeviceSocket(None)
        self.state.sockets.add(socket)
        socket.last_seen_ms=self.state.clock()
        request=json.dumps({"name":"rdc_job_run","arguments":{"argv":["echo","one"],"cwd":"/tmp"}})
        original,_=self.state.enqueue("bulk-orphan-key",request,"rdc_job_run",True)
        claim=self.state.claim()
        raw=json.dumps({"content":[{"type":"text","text":"A"*300_000}]})
        digest=sha256(raw)
        result_file=original+"-"+digest+".json"
        stale=self.root/"results"/(result_file+".pending")
        stale.write_text("previous incomplete write")
        frame={"id":original,"claimId":claim["claimId"],
               "requestDigest":claim["requestDigest"],"resultJson":raw,
               "resultDigest":digest}
        self.assertFalse(self.state.complete(frame)["duplicate"])
        self.assertEqual(self.state.recover(original)["resultJson"],raw)
        self.assertTrue(stale.exists(),"never silently delete a preexisting uncertain artifact")
        self.assertEqual(len(list((self.root/"results").glob("*.json"))),1)

    def test_lookup_by_request_recovers_original_after_restart_without_dispatch(self):
        oid, frame = self._completed_trace()
        self.state.sockets.clear()
        reopened = StandaloneGateway(self.root)
        self.addCleanup(reopened.db.close)
        with TestClient(create_app(reopened)) as client, patch.object(
                reopened, "enqueue", side_effect=AssertionError("unexpected dispatch")):
            body = {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"rdc_operation_status","arguments":{"original_request_id":"trace-original-key"}}}
            self.assertEqual(client.post("/v2/mcp",json=body).status_code,401)
            recovered = client.post("/v2/mcp",headers=self.auth(),json=body).json()
            self.assertEqual(recovered["result"],json.loads(frame["resultJson"]))
            self.assertEqual(recovered["result"],self.call("rdc_operation_status",{"operation_id":oid}).json()["result"])
            schema = client.post("/v2/mcp",headers=self.auth(),json={
                "jsonrpc":"2.0","id":2,"method":"tools/list"}).json()["result"]["tools"]
            status = next(t for t in schema if t["name"]=="rdc_operation_status")
            self.assertIn("original_request_id",status["inputSchema"]["properties"])

    def test_missing_operation_matches_request_without_dispatch(self):
        expected = {"ok": False, "error": {"code": "operation_not_found"}, "outcome": "unknown"}
        for selector in ("operation_id", "original_request_id"):
            with self.subTest(selector=selector):
                reply = self.call("rdc_operation_status", {selector: "missing"})
                self.assertEqual(reply.status_code, 200)
                body = reply.json()
                self.assertEqual(body["id"], "synthetic-call")
                self.assertTrue(body["result"]["isError"])
                self.assertEqual(body["result"]["structuredContent"], expected)
                self.assertEqual(json.loads(body["result"]["content"][0]["text"]), expected)
        self.assertEqual(self.state.row("SELECT count(*) AS n FROM operations")["n"], 0)

    def test_request_lookup_miss_does_not_enqueue_or_assert_safe_retry(self):
        name = "rdc_operation_status"
        result = self.call(name,{"original_request_id":"missing"}).json()["result"]
        self.assertTrue(result["isError"])
        self.assertEqual(result["structuredContent"],{
            "ok":False,"error":{"code":"operation_not_found"},"outcome":"unknown"})
        for args in ({}, {"original_request_id":""}, {"original_request_id":True},
                     {"original_request_id":"x"*201},
                     {"operation_id":"a","original_request_id":"b"}):
            self.assertEqual(self.call(name,args).json()["error"]["data"]["code"],"invalid_arguments")
        self.assertEqual(self.state.row("SELECT count(*) AS n FROM operations")["n"],0)

    def test_request_lookup_preserves_pending_operation_identity(self):
        self.state.sockets.add(DeviceSocket(None,last_seen_ms=self.state.clock()))
        key = "k"*200
        oid,_ = self.state.enqueue(key,'{"name":"rdc_job_run","arguments":{}}',"rdc_job_run",True)
        for expected in ("queued","claimed"):
            result = self.call("rdc_operation_status",{"original_request_id":key}).json()["result"]
            self.assertEqual(result["structuredContent"],{"ok":True,"operation_id":oid,"status":expected})
            if expected=="queued":
                self.assertEqual(self.state.claim()["id"],oid)
        self.assertIsNone(self.state.claim())

    def test_native_mobile_status_is_optional_and_scoped(self):
        path = self.root / "mobile-status-token"
        auth = {"Authorization":"Bearer " + "s"*48}
        def status(headers):
            return self.client.post("/mobile/status",headers=headers,content=b"")
        self.assertEqual(status(auth).status_code,401)
        path.write_text("s"*48)
        path.chmod(0o600)
        for bad in ({},self.auth(),{"Authorization":"Bearer "+self.device_token}):
            self.assertEqual(status(bad).status_code,401)
        self.assertEqual(self.client.post("/v2/mcp",headers=auth,json={}).status_code,401)
        self.assertEqual(self.client.get("/mobile/status",headers=auth).status_code,405)
        self.assertEqual(status(auth).json(),{"ok":True,"online":False,"pending_operations":0})
        self.state.sockets.add(DeviceSocket(None,last_seen_ms=self.state.clock()))
        self.state.enqueue("mobile-pending",'{"name":"rdc_job_run","arguments":{}}',"rdc_job_run",True)
        response = status(auth)
        self.assertEqual(response.headers["cache-control"],"no-store")
        self.assertEqual(response.json(),{"ok":True,"online":True,"pending_operations":1})
        path.unlink()
        self.assertEqual(status(auth).status_code,401)

    def test_mobile_status_refuses_shared_role_credentials(self):
        path = self.root / "mobile-status-token"
        for value in (self.state.client_token,self.state.device_token):
            path.write_text(value)
            path.chmod(0o600)
            response = self.client.post("/mobile/status",headers={"Authorization":"Bearer "+value})
            self.assertEqual(response.status_code,401)

    def _completed_trace(self, *, backward_clock=False):
        socket=DeviceSocket(None)
        self.state.sockets.add(socket)
        base=self.state.clock()
        socket.last_seen_ms=base
        data=json.dumps({"name":"rdc_job_run",
                         "arguments":{"argv":["/bin/echo","trace-secret-never-reveal"],
                                      "cwd":"/tmp"}})
        op_id,fresh=self.state.enqueue("trace-original-key",data,"rdc_job_run",True)
        self.assertTrue(fresh)
        if backward_clock:
            self.state.clock=lambda:base-1
        claimed=self.state.claim()
        self.assertEqual(claimed["id"],op_id)
        if backward_clock:
            self.state.clock=lambda:base-2
        raw=json.dumps({"content":[{"type":"text","text":"private trace output"}],
                        "structuredContent":{"ok":True}})
        args={"id":op_id,"claimId":claimed["claimId"],
              "requestDigest":claimed["requestDigest"],"resultJson":raw,
              "resultDigest":hash_result(raw)}
        complete=self.state.complete(args)
        self.assertFalse(complete["duplicate"])
        return op_id,args

    def test_monotonic_gateway_phases_are_precise_and_duplicate_safe(self):
        op_id,args=self._completed_trace()
        metric=self.state.phase_metrics()["samples"][0]
        self.assertEqual(metric["operationId"],op_id)
        self.assertIsInstance(metric["monotonicQueuePickupMs"],float)
        self.assertIsInstance(metric["monotonicClaimToResultMs"],float)
        self.assertGreaterEqual(metric["monotonicQueuePickupMs"],0.0)
        self.assertGreaterEqual(metric["monotonicClaimToResultMs"],0.0)
        self.assertTrue(self.state.complete(args)["duplicate"])
        again=self.state.phase_metrics()["samples"][0]
        self.assertEqual(again["monotonicClaimToResultMs"],
                         metric["monotonicClaimToResultMs"],
                         "same original operation cannot have its first timing overwritten")
        self.assertNotIn("private trace output",str(metric))
        self.assertNotIn("trace-secret-never-reveal",str(metric))

    def test_monotonic_phases_stay_valid_when_wall_clock_regresses_and_restart_nulls(self):
        original,_=self._completed_trace(backward_clock=True)
        before=self.state.phase_metrics()["samples"][0]
        self.assertEqual(before["operationId"],original)
        self.assertEqual(before["timingStatus"],"invalid_clock_order")
        self.assertGreaterEqual(before["monotonicQueuePickupMs"],0)
        self.assertGreaterEqual(before["monotonicClaimToResultMs"],0)
        rebooted=StandaloneGateway(self.root)
        try:
            after=rebooted.phase_metrics()["samples"][0]
            self.assertEqual(after["operationId"],original)
            self.assertIsNone(after["monotonicQueuePickupMs"])
            self.assertIsNone(after["monotonicClaimToResultMs"])
        finally:
            rebooted.db.close()

    def test_monotonic_phase_ring_eviction_is_bounded_without_replaying_work(self):
        for i in range(512):
            self.state.phase_ns["historical-"+str(i)]=[i,i,i]
        socket=DeviceSocket(None)
        self.state.sockets.add(socket)
        socket.last_seen_ms=self.state.clock()
        operation,_=self.state.enqueue(
            "new-original",json.dumps({"name":"rdc_job_run",
                "arguments":{"cwd":"/tmp","argv":["/bin/echo","one"]}}),
            "rdc_job_run",True)
        self.assertEqual(len(self.state.phase_ns),512)
        self.assertNotIn("historical-0",self.state.phase_ns)
        self.assertIn(operation,self.state.phase_ns)


    def test_standalone_requires_websocket_backend_before_serving(self):
        from rdc import gateway_standalone as gateway
        with patch('rdc.gateway_standalone.importlib.import_module',
                   return_value=object()) as load:
            self.assertTrue(gateway.require_websocket_backend())
        load.assert_called_once_with('websockets.asyncio.server')

    def test_missing_websocket_backend_fails_closed_with_install_hint(self):
        from rdc import gateway_standalone as gateway
        with patch('rdc.gateway_standalone.importlib.import_module',
                   side_effect=ModuleNotFoundError('websockets missing')):
            with self.assertRaisesRegex(RuntimeError,'rdc\\[v2\\]'):
                gateway.require_websocket_backend()

    def test_cli_server_refuses_to_become_healthy_without_websocket(self):
        import sys
        from rdc import gateway_standalone as gateway
        args=['rdc-standalone-gateway','serve','--state-dir',str(self.root),
              '--port','18795']
        with (patch.object(sys,'argv',args),
              patch('rdc.gateway_standalone.require_websocket_backend',
                    side_effect=RuntimeError('missing WebSocket transport')),
              patch('uvicorn.run') as serve):
            with self.assertRaisesRegex(RuntimeError,'missing WebSocket'):
                gateway.main()
        serve.assert_not_called()


    def test_authenticated_status_reports_actual_gateway_source_fingerprint(self):
        from rdc import gateway_standalone as module
        expected=hashlib.sha256(Path(module.__file__).resolve().read_bytes()).hexdigest()
        response=self.call("rdc_connection_status")
        self.assertEqual(response.status_code,200)
        view=response.json()["result"]["structuredContent"]
        self.assertEqual(view["gatewaySourceSha256"],expected)
        self.assertEqual(len(view["gatewaySourceSha256"]),64)
        self.assertEqual(view["protocol_version"],2)
        self.assertNotIn("device-token",response.text)
        self.assertNotIn(self.device_token,response.text)
        restarted=StandaloneGateway(self.root)
        try:
            self.assertEqual(restarted.status()["gatewaySourceSha256"],expected)
        finally:
            restarted.db.close()

    def test_unpaired_client_cannot_read_gateway_source_fingerprint(self):
        denied=self.client.post("/v2/mcp",headers={"Authorization":"Bearer bad"},
            json={"jsonrpc":"2.0","id":"unpaired-status","method":"tools/call",
                  "params":{"name":"rdc_connection_status","arguments":{}}})
        self.assertEqual(denied.status_code,401)
        self.assertNotIn("gatewaySourceSha256",denied.text)
        self.assertNotIn(self.client_token,denied.text)

if __name__=="__main__":
    unittest.main()
