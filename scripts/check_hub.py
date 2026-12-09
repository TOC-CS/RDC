"""Exercise two independent retained reads through the installed CLI."""
from check_installed_export import event
from qualify_connect_sessions import BIN, generate, require, stop_owned
from pathlib import Path
from contextlib import ExitStack
import hashlib,json,secrets,subprocess as sp,tempfile

def run(*args,success=True):
    r=sp.run([BIN,*args],capture_output=True,timeout=40)
    require((r.returncode==0)==success,repr((r.returncode,r.stderr[:180])))
    return r.stdout

def listener(stack,b,own,peer,op,digest,mode):
    proc=sp.Popen([BIN,'export','listen',mode,b,addr,addr,own,peer,server,'loopback',op,digest],stdout=sp.PIPE,stderr=sp.PIPE)
    stack.callback(proc.stderr.close)
    stack.callback(proc.stdout.close)
    stack.callback(stop_owned,proc)
    ready=event(proc)
    require(ready['event']=='ready','listener')
    return proc,ready['local_addr']

addr='127.0.0.1:0'
server='rdc-fixture.invalid'
with tempfile.TemporaryDirectory() as tmp,ExitStack() as stack:
    root=Path(tmp).resolve()
    saved=[]
    for i in range(2):
        a,b=root/f'a{i}',root/f'b{i}'
        own,ca=generate(a)
        peer,cb=generate(b)
        (a/'peer-ca.der').write_bytes(cb)
        (b/'peer-ca.der').write_bytes(ca)
        data=f'cue-{i}'.encode()
        op=secrets.token_hex(16)
        digest=hashlib.sha256(data).hexdigest()
        run('export-init',b,peer)
        source=b/'export/shared.bin'
        source.write_bytes(data)
        proc,remote=listener(stack,b,peer,own,op,digest,'read')
        args=[a,addr,remote,own,peer,server,'loopback',op,digest]
        require(json.loads(run('export','dial','read',*args))['event']=='complete','original')
        require(proc.wait(timeout=15)==0,'original commit')
        source.unlink()
        journal=b/'export/history/fixture-receipts'
        saved.append((args,b,data,journal,journal.read_bytes()))
    require(not run('hub-recover',*saved[0][0],*saved[0][0],success=False),'duplicate peer')
    for partial in (False,True):
        calls=[];live=[]
        for i,(args,b,data,journal,old) in enumerate(saved):
            if not (partial and i==0):
                proc,args[2]=listener(stack,b,args[4],args[3],args[7],args[8],'recover')
                live.append(proc)
            calls.extend(args)
        rows=[json.loads(x) for x in run('hub-recover',*calls,success=not partial).splitlines()]
        require(len(rows)==2,'one outcome per original')
        for i,(args,b,data,journal,old) in enumerate(saved):
            row=rows[i]
            require(row['peer_id']==args[4] and row['operation']==args[7],'binding')
            require(journal.read_bytes()==old,'recovery changed receipt history')
            if partial and i==0:
                require(row['event']=='unresolved' and 'data_hex' not in row,'unknown')
            else:
                require(row['event']=='complete' and row['mode']=='recover' and row['sha256']==args[8] and bytes.fromhex(row['data_hex'])==data,'exact original')
        require(all(p.wait(timeout=15)==0 for p in live),'remote reads finished')
        require(all(journal.read_bytes()==old for _,_,_,journal,old in saved),'final receipt history')
        print('PASS', 'partial' if partial else 'both',flush=True)
