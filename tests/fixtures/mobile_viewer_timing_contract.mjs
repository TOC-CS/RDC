import fs from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';
const source=fs.readFileSync(new URL('../../rdc/embedded/src/app.js',import.meta.url),'utf8');
const body=source.slice(source.indexOf('function renderFrame(result, data'),source.indexOf('function updateCursor()'));
const receipt={preview_frame_source:'idle_display_only',capture_time_source:'host_receive',captured_at:100,delivered_at:100.1,action_correlated_feedback:false};
const cases=[
 ['idle',receipt,'Display only'],
 ['owned',{...receipt,preview_frame_source:'local_control_verified'},'Display only'],
 ['rollback',{...receipt,capture_time_source:'unknown',captured_at:null},'Display timing unknown'],
 ['delayed',{...receipt,delivered_at:101},'Display delayed'],
 ['negative',{...receipt,delivered_at:99},'Display timing unknown'],
 ['malformed',{...receipt,captured_at:'100'},'Display timing unknown'],
 ['unknown-source',{...receipt,preview_frame_source:'unknown'},'Display timing unknown'],
 ['paused',{...receipt,paused:true,captured_at:null},'Input paused'],
 ['late-rpc',receipt,'Display delayed',301],
 ['invalid-rpc',receipt,'Display timing unknown',NaN],
 ['late-host-unknown-viewer',{...receipt,delivered_at:101},'Display delayed (partial timing)',null],
 ['late-viewer-unknown-host',{...receipt,capture_time_source:'unknown',captured_at:null},'Display delayed (partial timing)',1000],
 ['late-viewer-invalid-host',{...receipt,delivered_at:99},'Display delayed (partial timing)',301],
 ['late-host-invalid-viewer',{...receipt,delivered_at:101},'Display delayed (partial timing)',NaN],
 ['unknown-both',{...receipt,capture_time_source:'unknown',captured_at:null},'Display timing unknown',null],
 ['fast-host-unknown-viewer',receipt,'Display timing unknown',null],
 ['fast-viewer-unknown-host',{...receipt,capture_time_source:'unknown',captured_at:null},'Display timing unknown',10],
 ['paused-mixed-delay',{...receipt,delivered_at:101,paused:true},'Input paused',null],

 ['host-exact-small',{...receipt,captured_at:1,delivered_at:1.3},'Display only'],
 ['host-next-small',{...receipt,captured_at:1,delivered_at:1.3000000000000003},'Display delayed'],
 ['host-exact-epoch',{...receipt,captured_at:1796061456,delivered_at:1796061456+0.3},'Display only'],
 ['host-next-epoch',{...receipt,captured_at:1796061456,delivered_at:1796061456+0.3+2**-22},'Display delayed'],
 ['host-previous-epoch',{...receipt,captured_at:1796061456,delivered_at:1796061456+0.3-2**-22},'Display only'],
 ['host-exact-partial',{...receipt,captured_at:1,delivered_at:1.3},'Display timing unknown',null],
 ['viewer-exact',receipt,'Display only',300],
 ['viewer-next',receipt,'Display delayed',300.00000000000006],
 ['waiting',{preview_waiting:true,preview_status:'mobile_control_busy'},'Waiting for frame'],
 ['window',receipt,'Live',undefined,'window-synthetic'],
];
let failed=0;
for(const [name,data,expected,elapsed=10,sessionId='mobile-synthetic'] of cases){
 const calls=[],elements=new Map();
 const el=id=>{if(!elements.has(id))elements.set(id,{style:{},classList:{toggle(){}},hidden:true});return elements.get(id);};
 const ctx={state:{sessionId,resizeEnabled:false},el,status:(...x)=>calls.push(x),empty(){},updateCursor(){},imageBlock:()=>({mimeType:'image/png',data:'AAAA'})};
 vm.createContext(ctx);vm.runInContext(body,ctx);
 ctx.renderFrame({content:[]},data,elapsed);
 try {assert.equal(calls.at(-1)[0],expected);assert.equal(calls.at(-1)[1]==='live',name==='window');assert.equal(Boolean(el('frame').src),name!=='waiting');}
 catch(e){failed++;console.log(name+': FAIL '+e.message);continue;}
 console.log(name+': PASS');
}
if(failed)process.exitCode=1;
