"""Opt-in real-runtime shared-reference and failed-staging qualification.

Extends the exact reviewed ARM64 rehearsal from the offline bundle checkpoint
(source SHA256 d42cc237d91f7200c8700e9f0c837f2fe4b8ab3014b96f124259c6034ba761e5).
Only disposable fixtures are used. No production installation or removal.
Run through the documented prepared checkpoint driver.
"""
import asyncio,hashlib,json,os,shutil,subprocess,sys,zipfile
from pathlib import Path
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client
from shared_lifecycle_fixture import FixtureRegistry
from stage_offline_runtime import stage

p,repo=map(Path,sys.argv[1:])
if not (p.is_absolute() and p.name=="installer-shared-runtime-retention-20261206"):
 raise ValueError("exact prepared retention checkpoint required")
root=p/"rdc-runtime-fixture-arm64"
def load(x):return json.loads(x.read_text())
def sha(x):return hashlib.sha256(x.read_bytes()).hexdigest()
def write(x,d):
 with x.open("x",encoding="utf-8") as f:
  json.dump(d,f,indent=2);f.write("\n");f.flush();os.fsync(f.fileno())
def require(v,msg):
 if not v:raise RuntimeError(msg)
manifest=load(p/"bundle/manifest.json")
pin=(p/"trusted-manifest.sha256").read_text().strip()
assert sha(p/"bundle/manifest.json")==pin
binary=repo/"native/platform-selector/target/release/rdc-platform-selector"
selector_pin=(p/"selector-binary.sha256").read_text().strip()
assert sha(binary)==selector_pin
versions={}
def runtime_inventory(name):
 receipt=versions[name]["receipt"];site=Path(receipt["site"]);wheel=root/name/"verified-files"/receipt["release"]["wheel"]
 with zipfile.ZipFile(wheel) as z:
  expected={n:hashlib.sha256(z.read(n)).hexdigest() for n in z.namelist() if n.startswith("rdc/") and not n.endswith("/")}
 actual={str(f.relative_to(site)):sha(f) for f in (site/"rdc").rglob("*") if f.is_file() and "__pycache__" not in f.parts}
 require(actual==expected,"installed runtime inventory differs")
 return actual

for rel in manifest["releases"]:
 name=rel["id"];r=load(root/name/"stage-receipt.json")
 assert r["release"]==rel and r["manifest_sha256"]==pin and r["pip_check"] and r["exact_versions"] and not r["service_activated"]
 assert r["native_default_disabled"]
 site=Path(r["site"]);python=Path(r["python"])
 assert site.is_relative_to(root/name/"venv") and python==root/name/"venv/bin/python"
 wheel=root/name/"verified-files"/rel["wheel"]
 spec=next(x for x in manifest["files"] if x["name"]==rel["wheel"])
 assert sha(wheel)==spec["sha256"]
 with zipfile.ZipFile(wheel) as z:
  for member in ("rdc/native_terminal.py","rdc/gateway_standalone.py","rdc/worker.py"):
   assert (site/member).read_bytes()==z.read(member)
  native=site/"rdc/native/rdc-terminal-bridge"
  if name=="native":
   assert sha(native)=="a4580e43b684a719f30e5954f3b8b714ec66486e5864ae7b294602ef5bf4d279"
  else:assert not native.exists()
 versions[name]={"receipt":r,"release":{"revision":rel["revision"],"artifact_sha256":spec["sha256"],"target_id":"macos-aarch64-standard","protocol_major":2},"module_sha256":sha(site/"rdc/native_terminal.py")}
runtime_before={name:runtime_inventory(name) for name in versions}
session_root=root/"lifecycle-test"
session_root.mkdir(mode=0o700)
home=session_root/"home";home.mkdir(mode=0o700)
env={"HOME":str(home),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LC_ALL":"C","LANG":"C","PYTHONNOUSERSITE":"1","PYTHONDONTWRITEBYTECODE":"1"}
def init_state(name,where):
 workspace=where/"work";workspace.mkdir(parents=True,mode=0o700)
 state=where/"state"
 code="from pathlib import Path;import sys;from rdc.config import Settings;s=Path(sys.argv[1]);w=Path(sys.argv[2]);Settings(s,[w],allow_exec=True,approval_mode='trusted',browser_backend='disabled',desktop_mode='disabled',warm_terminal_workers=0).save(s/'config.json')"
 subprocess.run([versions[name]["receipt"]["python"],"-I","-B","-c",code,str(state),str(workspace)],env=env,cwd=workspace,check=True,capture_output=True)
 return state,workspace
async def execute(name,state,workspace,tag,originals=(),native=False):
 receipt=versions[name]["receipt"]
 e=dict(env,RDC_NATIVE_TERMINAL="1" if native else "0")
 python=receipt["python"]
 observed=json.loads(subprocess.check_output([python,"-I","-B","-c",
  "import json,rdc.native_terminal as n;print(json.dumps({'module':n.__file__,'helper':str(n.validated_helper()) if n.validated_helper() else None}))"],env=e,cwd=workspace,text=True))
 assert Path(observed["module"]).resolve()==Path(receipt["site"])/"rdc/native_terminal.py"
 if native:assert observed["helper"]==str(Path(receipt["site"])/"rdc/native/rdc-terminal-bridge")
 else:assert observed["helper"] is None
 params=StdioServerParameters(command=python,args=["-I","-B","-m","rdc","stdio","--state-dir",str(state)],cwd=str(workspace),env=e)
 async with stdio_client(params) as streams:
  async with ClientSession(*streams) as session:
   initialized=await session.initialize()
   listed=await session.list_tools()
   require(not listed.next_cursor,"unexpected tool pagination")
   names=sorted(t.name for t in listed.tools)
   require(len(names)==len(set(names))==70,"runtime tool catalogue differs")
   schemas={t.name:t.input_schema for t in listed.tools if t.name in ("rdc_system_status","rdc_job_run","rdc_job_status","rdc_job_output","rdc_job_list")}
   require(len(schemas)==5,"missing exercised tool schema")
   contract={"names":names,"schemas_sha256":hashlib.sha256(json.dumps(schemas,sort_keys=True,separators=(",",":")).encode()).hexdigest(),"protocol_version":initialized.protocol_version}

   async def call(tool,args):
    r=await session.call_tool(tool,args);d=r.structured_content
    require(not r.is_error and isinstance(d,dict) and d.get("ok"),"local MCP failed: "+tool)
    return d
   async def job_ids():
    rows=(await call("rdc_job_list",{"limit":100}))["jobs"]
    ids=[row["id"] for row in rows]
    require(len(ids)==len(set(ids)),"duplicate runtime job IDs")
    return set(ids)
   expected_prior={old["job_id"] for old in originals}
   require(await job_ids()==expected_prior,"unexpected runtime job inventory before command")
   status=await call("rdc_system_status",{})
   device=status["device_id"]
   recovered=[]
   for old in originals:
    require(device==old["device_id"],"fixture worker identity changed")
    j=(await call("rdc_job_status",{"job_id":old["job_id"]}))["job"]
    o=await call("rdc_job_output",{"job_id":old["job_id"],"limit":4096});o=o.get("output",o)
    assert j["id"]==old["job_id"] and j["exit_code"]==0 and j["status"]=="completed"
    require({k:j[k] for k in old["job_identity"]}==old["job_identity"],"original job identity changed")
    require(contract==old["contract"],"runtime protocol/tool contract changed")
    assert o["job_id"]==old["job_id"] and o["device_id"]==device and o["text"]==old["text"]
    recovered.append(old["job_id"])
   marker="RDC-INSTALLER-REHEARSAL-"+tag
   effect=workspace/("effect-"+tag+".txt")
   command=[python,"-I","-B","-c","from pathlib import Path;import sys;p=Path(sys.argv[1]);f=p.open('x');f.write(sys.argv[2]);f.close();print(sys.argv[2])",str(effect),marker]
   job_args={"argv":command,"cwd":str(workspace),"idempotency_key":"fixture-install-"+tag,"wait_ms":3000,"timeout":10,"output_limit":4096}
   r=await call("rdc_job_run",job_args)
   assert r["complete"] and not r["reused"]
   j=r["job"];o=r["output"]
   assert j["status"]=="completed" and j["exit_code"]==0 and j["device_id"]==device
   assert bool(j["stdin_closed"])==native
   assert o["text"]==marker+"\n" and o["job_id"]==j["id"] and not o["truncated"]
   saved=await call("rdc_job_output",{"job_id":j["id"],"limit":4096});saved=saved.get("output",saved)
   assert saved["job_id"]==j["id"] and saved["text"]==o["text"]
   identity={k:j[k] for k in ("id","device_id","status","created_at","started_at","finished_at","pid","worker_pid","exit_code","argv","cwd")}
   expected_jobs=expected_prior|{j["id"]}
   require(await job_ids()==expected_jobs,"unexpected runtime job admission")
   replay=await call("rdc_job_run",job_args)
   require(replay["reused"] and replay["complete"] and {k:replay["job"][k] for k in identity}==identity,"same-key runtime replay differed")
   require(replay["output"]["text"]==o["text"] and effect.read_text()==marker,"exclusive effect/replay differed")
   require(await job_ids()==expected_jobs,"same-key replay changed runtime job inventory")
   return {"release":name,"tag":tag,"revision":versions[name]["release"]["revision"],"module_sha256":versions[name]["module_sha256"],
           "job_id":j["id"],"device_id":device,"text":o["text"],"native_observed":native,"prior_original_ids_recovered":recovered,
           "job_identity":identity,"contract":contract,"runtime_replay_verified":True,"durable_job_ids":sorted(expected_jobs),"effect_file":str(effect),"verified":True}
async def main():
 registry=FixtureRegistry.create(session_root/"rdc-lifecycle-fixture-runtime",binary,selector_pin,"fixture-runtime-upgrade")
 operations=[]
 def apply(action):
  before=registry.state()
  op="op-runtime-"+str(len(operations)+1)
  request={"instance_id":before["instance_id"],"expected_generation":before["generation"],"action":action}
  r=registry.apply(op,request)
  require(all(r["result"][k] is False for k in ("install_authorized","pairing_authorized","operation_authorized")),"fixture authority changed")
  operations.append((op,request,r));return r
 def active_name():
  a=registry.state()["active"]
  names=[n for n,v in versions.items() if v["release"]==a]
  assert len(names)==1
  return names[0]
 baseline=versions["baseline"]["release"];candidate=versions["native"]["release"]
 apply({"kind":"stage","stage_id":"baseline","candidate":baseline,"consumer":"standalone"})
 s,w=init_state("baseline",session_root/"baseline-health")
 health=await execute("baseline",s,w,"baseline-health")
 hp=session_root/"baseline-health.json";write(hp,health)
 apply({"kind":"record_health","stage_id":"baseline","candidate":baseline,"receipt_sha256":sha(hp)})
 apply({"kind":"activate","stage_id":"baseline","candidate":baseline,"receipt_sha256":sha(hp)})
 state,workspace=init_state("baseline",session_root/"persistent")
 config_hash=sha(state/"config.json")
 sentinel=workspace/"owner-fixture.txt";sentinel.write_text("Preserve this isolated user-state fixture.\n")
 sentinel_hash=sha(sentinel)
 first=await execute(active_name(),state,workspace,"before-upgrade")
 apply({"kind":"adopt","consumer":"equip-production","release":baseline})
 apply({"kind":"stage","stage_id":"native","candidate":candidate,"consumer":"standalone"})
 assert active_name()=="baseline"
 s,w=init_state("native",session_root/"native-health")
 health=await execute("native",s,w,"native-health",native=True)
 hp=session_root/"native-health.json";write(hp,health)
 apply({"kind":"record_health","stage_id":"native","candidate":candidate,"receipt_sha256":sha(hp)})
 apply({"kind":"activate","stage_id":"native","candidate":candidate,"receipt_sha256":sha(hp)})
 second=await execute(active_name(),state,workspace,"after-upgrade",[first],native=True)
 apply({"kind":"rollback","expected_active":candidate,"expected_previous":baseline})
 third=await execute(active_name(),state,workspace,"after-rollback",[first,second])
 assert active_name()=="baseline" and registry.state()["owners"]==["equip-production","standalone"]
 assert first["device_id"]==second["device_id"]==third["device_id"]
 assert sha(state/"config.json")==config_hash and sha(sentinel)==sentinel_hash
 assert len({first["job_id"],second["job_id"],third["job_id"]})==3
 # New retention/failed-stage gates reuse the original adapter and real runtimes.
 retention_results=[];negative_cases=[]
 def preserved():
  require(active_name()=="baseline","failed operation changed active runtime")
  require(sha(state/"config.json")==config_hash and sha(sentinel)==sentinel_hash,"owner state changed")
  require({name:runtime_inventory(name) for name in versions}==runtime_before,"runtime bytes changed")
 def reject(label,fn,match):
  before_state=registry.state();before_count=registry.operation_count()
  try:fn()
  except ValueError as error:
   require(match in str(error),"unexpected rejection: "+str(error))
   negative_cases.append({"case":label,"rejected":True,"reason":str(error)})
  else:raise RuntimeError("invalid case accepted: "+label)
  require(registry.state()==before_state and registry.operation_count()==before_count,"rejected operation changed registry")
  preserved()
 apply({"kind":"adopt","consumer":"equip-media","release":baseline})
 owners_peak=list(registry.state()["owners"]);before_duplicate=registry.state()
 dup=apply({"kind":"adopt","consumer":"equip-media","release":baseline})
 require(dup["result"]["effect"]=="already_owned" and registry.state()==before_duplicate,"duplicate adoption changed ownership")
 preserved()
 bad_root=p/"rdc-runtime-fixture-bad-pin";bad_root.mkdir(mode=0o700)
 reject("bad_manifest_pin",lambda:stage(p/"bundle","0"*64,"baseline",bad_root/"baseline"),"invalid bundle")
 require(not (bad_root/"baseline").exists(),"bad pin created release directory")
 reject("existing_destination_repair",lambda:stage(p/"bundle",pin,"baseline",root/"baseline"),"new release directory required")
 corrupt=p/"corrupt-bundle";shutil.copytree(p/"bundle",corrupt)
 baseline_wheel=versions["baseline"]["receipt"]["release"]["wheel"]
 original_wheel=p/"bundle/files"/baseline_wheel;original_wheel_sha=sha(original_wheel)
 with (corrupt/"files"/baseline_wheel).open("ab") as f:f.write(b"fixture-corruption")
 failed_root=p/"rdc-runtime-fixture-corrupt-copy";failed_root.mkdir(mode=0o700)
 reject("tampered_artifact_staging",lambda:stage(corrupt,pin,"baseline",failed_root/"baseline"),"invalid file")
 require(not (failed_root/"baseline/stage-receipt.json").exists(),"invalid stage produced success receipt")
 require(sha(original_wheel)==original_wheel_sha,"original bundle was modified")
 apply({"kind":"stage","stage_id":"unhealthy-native","candidate":candidate,"consumer":"equip-media"})
 before_bad=registry.state()
 bad_request={"instance_id":before_bad["instance_id"],"expected_generation":before_bad["generation"],"action":{"kind":"activate","stage_id":"unhealthy-native","candidate":candidate,"receipt_sha256":"0"*64}}
 reject("activation_without_bound_health",lambda:registry.apply("op-unhealthy-activation",bad_request),"fixture transition rejected")
 apply({"kind":"discard","stage_id":"unhealthy-native","candidate":candidate})
 require(registry.recover("op-unhealthy-activation") is None,"rejected activation journaled as success")
 retained=[first,second,third]
 after_fault=await execute(active_name(),state,workspace,"after-rejected-stages",retained)
 retention_results.append(after_fault);retained.append(after_fault);preserved()
 detach_evidence=[]
 for owner in ("equip-media","equip-production","standalone"):
  result=apply({"kind":"detach","consumer":owner})
  owners=list(registry.state()["owners"])
  expected="reference_removed" if owners else "explicit_removal_review_required"
  require(result["result"]["effect"]==expected,"incorrect detach effect")
  require(registry.state()["active"]==baseline and registry.state()["previous"]==candidate,"detach removed a release")
  observed=await execute(active_name(),state,workspace,"after-detach-"+owner,retained)
  retention_results.append(observed);retained.append(observed);preserved()
  detach_evidence.append({"detached":owner,"remaining_owners":owners,"effect":expected,"runtime_retained":True,"job_id":observed["job_id"]})
 require(registry.state()["owners"]==[] and registry.state()["pending"] is None,"final reference state differs")
 require(len(list(workspace.glob("effect-*.txt")))==len(retained),"duplicate or missing persistent runtime effect")
 all_results=[first,second,third]+retention_results
 reopened=FixtureRegistry(registry.root,binary,selector_pin)
 before=reopened.state()
 for op,request,original in operations:
  assert reopened.recover(op)==original and reopened.apply(op,request)==original
 assert reopened.state()==before and reopened.operation_count()==len(operations)
 summary={ "scope":"actual isolated ARM64 runtime staging, metadata-selected version switch, shared reference retention and failed-stage recovery; no production installation or removal",
          "staged_runtimes":2,"health_commands":2,"persistent_runtime_commands":len(all_results),
          "runtime_sequence":[x["release"] for x in all_results],"persistent_worker_identity_preserved":True,
          "prior_job_recoveries":sum(len(x["prior_original_ids_recovered"]) for x in all_results),
          "configuration_and_owner_fixture_preserved":True,"owner_references":before["owners"],
          "registry_operations":len(operations),"registry_exact_recoveries":len(operations),"registry_duplicate_effects":0,
          "persistent_results":all_results,"negative_cases":negative_cases,"detach_evidence":detach_evidence,
          "peak_owner_references":owners_peak,"last_reference_runtime_retained":True,
          "runtime_inventory_counts":{n:len(v) for n,v in runtime_before.items()},
          "runtime_effect_count":len(retained),"runtime_same_key_replays":2+len(all_results),
          "runtime_replay_scope":"same-session exact retries; cross-session status/output original recovery separately",
          "persistent_durable_job_ids":retention_results[-1]["durable_job_ids"],"manifest_sha256":pin,"verified":True,"production_release_qualified":False}
 write(p/"runtime-retention-result.json",summary)
 print(json.dumps(summary,indent=2))
asyncio.run(main())
