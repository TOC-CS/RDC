import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createHash,randomUUID} from 'node:crypto';
import {mobileRdcNativeJPEGFeedback as call} from './build/lib/commands/rdc-native-jpeg-feedback.js';
const bytes=Buffer.from([255,216,3,7,255,217]);
const spec=()=>({schema:1,request_id:randomUUID(),expected_bundle_id:'org.example.fixture',expected_pid:11});
const fixture=()=>({
  opts:{bundleId:'org.example.fixture'},sessionId:'appium-fixture',wda:{jwproxy:{sessionId:'wda-fixture'}},
  context:'NATIVE_APP',calls:0,mutate:null,async getCurrentContext(){return this.context;},
  async proxyCommand(route,method,body,bound){
    this.calls++;
    assert.equal(route,'/rdc/nativeJPEGFeedback');assert.equal(method,'POST');assert.equal(bound,true);
    const result={schema:1,request_id:body.request_id,encoding:'jpeg',
      data:bytes.toString('base64'),sha256:createHash('sha256').update(bytes).digest('hex')};
    return this.mutate?this.mutate(result):result;
  }
});
test('exact scoped response accepted after a single dispatch',async()=>{
  const f=fixture();const s=spec();const result=await call.call(f,s);
  assert.equal(result.request_id,s.request_id);assert.equal(f.calls,1);
});
test('wrong application and web context fail before dispatch',async()=>{
  for(const change of [f=>f.opts.bundleId='org.example.other',f=>f.context='WEBVIEW_1']){
    const f=fixture();change(f);await assert.rejects(call.call(f,spec()),/Native JPEG feedback unavailable/);assert.equal(f.calls,0);
  }
});
test('malformed spec rejected before dispatch',async()=>{
  const f=fixture();await assert.rejects(call.call(f,{...spec(),expected_pid:0}));assert.equal(f.calls,0);
});
test('foreign receipt and tampered payload rejected without replay',async()=>{
  for(const change of [r=>({...r,request_id:randomUUID()}),r=>({...r,sha256:'0'.repeat(64)}),r=>({...r,data:r.data+'!'}),r=>({...r,secret:'unexpected'})]){
    const f=fixture();f.mutate=change;await assert.rejects(call.call(f,spec()),/Native JPEG feedback unavailable/);assert.equal(f.calls,1);
  }
});
test('native or Appium session change discards image',async()=>{
  const f=fixture();f.mutate=r=>{f.wda.jwproxy.sessionId='other';return r;};
  await assert.rejects(call.call(f,spec()));assert.equal(f.calls,1);
});
test('context change after capture discards image',async()=>{
  const f=fixture();f.mutate=r=>{f.context='WEBVIEW_1';return r;};
  await assert.rejects(call.call(f,spec()));assert.equal(f.calls,1);
});
test('lost response is not retried and never returns private driver text',async()=>{
  const f=fixture();f.mutate=()=>{throw Error('private driver contents');};
  await assert.rejects(call.call(f,spec()),e=>e.message==='Native JPEG feedback unavailable');assert.equal(f.calls,1);
});
test('concurrent capture refused before a second dispatch',async()=>{
  const f=fixture();let release;const wait=new Promise(r=>release=r);
  const original=f.proxyCommand.bind(f);
  f.proxyCommand=async(...args)=>{await wait;return original(...args)};
  const first=call.call(f,spec());
  await assert.rejects(call.call(f,spec()));
  release();await first;assert.equal(f.calls,1);
});
