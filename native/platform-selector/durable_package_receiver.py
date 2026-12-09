"""Owner-private POSIX QA download journal. No install or peer authority.

One exclusive writer. Data is fsynced before atomic checkpoint replacement.
On reopen, verify all committed prefixes before removing uncommitted tails.
Parent directory is trusted and same-owner concurrent modification is outside
the threat model. No power-loss or Windows ACL qualification is implied.
"""
import os
import stat
import fcntl
import hashlib
from pathlib import Path
from isolated_package_transport import records,check_range
from mobile_tv_selected_handoff import canonical,load,sha,require,HEX
import unified_selected_handoff as unified

STATE="checkpoint.json"
TEMP="checkpoint.next"
LOCK="writer.lock"
MAX_STATE=65536

class DurableReceiver:
    def __init__(self,root,request,manifest,pin,*,create=False):
        self._root=-1;self._lock=-1;self._closed=False;self._poisoned=False
        self._request=dict(request);self._manifest=manifest;self._pin=pin
        self._files=records(request,manifest,pin)
        self._parts={n:f"part-{i:03d}" for i,n in enumerate(sorted(self._files))}
        root=Path(root)
        require(root.is_absolute() and root.name.startswith("rdc-resume-fixture-") and ".." not in root.parts,"explicit private fixture required")
        try:
            self._root=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
            st=os.fstat(self._root)
            require(st.st_uid==os.getuid() and stat.S_IMODE(st.st_mode)==0o700,"owner-private fixture required")
            if create:require(not os.listdir(self._root),"new empty fixture required")
            self._lock=self._open(LOCK,os.O_RDWR|(os.O_CREAT|os.O_EXCL if create else 0))
            try:fcntl.flock(self._lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
            except BlockingIOError as exc:raise ValueError("fixture already has a writer") from exc
            if create:
                self._state={"schema":1,"manifest_sha256":pin,"request_sha256":unified.request_key(request),
                             "files":{n:{"offset":0,"prefix_sha256":sha(b"")} for n in self._files}}
                for part in self._parts.values():
                    fd=self._open(part,os.O_RDWR|os.O_CREAT|os.O_EXCL)
                    os.fsync(fd);os.close(fd)
                self._publish(self._state)
            else:self._recover()
        except BaseException as exc:
            self.close()
            if isinstance(exc,OSError):raise ValueError("private fixture access failed") from exc
            raise

    def _open(self,name,flags):
        fd=os.open(name,flags|os.O_NOFOLLOW|os.O_NONBLOCK,0o600,dir_fd=self._root)
        st=os.fstat(fd)
        if not(stat.S_ISREG(st.st_mode) and st.st_uid==os.getuid() and st.st_nlink==1 and stat.S_IMODE(st.st_mode)==0o600):
            os.close(fd);raise ValueError("invalid private fixture member")
        return fd

    def _live(self):
        require(not self._closed and not self._poisoned,"receiver closed or requires recovery")

    def _publish(self,state):
        raw=canonical(state);require(0<len(raw)<=MAX_STATE,"checkpoint bound")
        fd=self._open(TEMP,os.O_WRONLY|os.O_CREAT|os.O_EXCL)
        try:
            self._write(fd,raw);os.fsync(fd)
        finally:os.close(fd)
        os.replace(TEMP,STATE,src_dir_fd=self._root,dst_dir_fd=self._root)
        os.fsync(self._root)

    @staticmethod
    def _write(fd,data):
        view=memoryview(data)
        while view:
            n=os.write(fd,view);require(n>0,"short private write");view=view[n:]

    @staticmethod
    def _prefix(fd,length):
        os.lseek(fd,0,os.SEEK_SET);dig=hashlib.sha256()
        remain=length
        while remain:
            chunk=os.read(fd,min(remain,65536));require(bool(chunk),"committed prefix truncated")
            dig.update(chunk);remain-=len(chunk)
        return dig

    def _recover(self):
        expected={LOCK,STATE,*self._parts.values()}
        observed=set(os.listdir(self._root))
        require(observed==expected or observed==expected|{TEMP},"unexpected fixture inventory")
        fd=self._open(STATE,os.O_RDONLY)
        try:
            require(0<os.fstat(fd).st_size<=MAX_STATE,"checkpoint size")
            raw=os.read(fd,MAX_STATE+1)
        finally:os.close(fd)
        q=load(raw,sha(raw))
        require(set(q)=={"schema","manifest_sha256","request_sha256","files"} and type(q["schema"]) is int and q["schema"]==1 and q["manifest_sha256"]==self._pin and q["request_sha256"]==unified.request_key(self._request),"checkpoint identity differs")
        require(type(q["files"]) is dict and set(q["files"])==set(self._files),"checkpoint closure differs")
        # Validate every member before mutating any file.
        for name,entry in q["files"].items():
            require(type(entry) is dict and set(entry)=={"offset","prefix_sha256"} and type(entry["offset"]) is int and 0<=entry["offset"]<=self._files[name]["bytes"] and type(entry["prefix_sha256"]) is str and HEX.fullmatch(entry["prefix_sha256"]),"invalid checkpoint range")
            fd=self._open(self._parts[name],os.O_RDONLY)
            try:
                require(entry["offset"]<=os.fstat(fd).st_size<=self._files[name]["bytes"],"invalid partial length")
                require(self._prefix(fd,entry["offset"]).hexdigest()==entry["prefix_sha256"],"committed prefix digest differs")
                if entry["offset"]==self._files[name]["bytes"]:require(entry["prefix_sha256"]==self._files[name]["sha256"],"completed file digest differs")
            finally:os.close(fd)
        if TEMP in observed:
            fd=self._open(TEMP,os.O_RDONLY)
            try:require(os.fstat(fd).st_size<=MAX_STATE,"invalid stale checkpoint")
            finally:os.close(fd)
        for name,entry in q["files"].items():
            fd=self._open(self._parts[name],os.O_RDWR)
            try:
                if os.fstat(fd).st_size!=entry["offset"]:
                    os.ftruncate(fd,entry["offset"]);os.fsync(fd)
            finally:os.close(fd)
        if TEMP in observed:os.unlink(TEMP,dir_fd=self._root)
        os.fsync(self._root)
        self._state=q

    def offset(self,name):
        self._live();require(type(name) is str and name in self._files,"unexpected filename")
        return self._state["files"][name]["offset"]

    def request(self,name,length):
        o=self.offset(name)
        ask={"manifest_sha256":self._pin,"name":name,"offset":o,"length":length,
             "prefix_sha256":self._state["files"][name]["prefix_sha256"]}
        check_range(ask,self._pin,self._files);return ask

    def accept(self,ask,data):
        self._live();n,o,l=check_range(ask,self._pin,self._files)
        require(ask==self.request(n,l) and type(data) is bytes and len(data)==l,"unexpected range response")
        fd=self._open(self._parts[n],os.O_RDWR)
        try:
            require(os.fstat(fd).st_size==o,"partial length differs")
            dig=self._prefix(fd,o);require(dig.hexdigest()==ask["prefix_sha256"],"committed prefix differs")
            dig.update(data);new=dig.hexdigest()
            if o+l==self._files[n]["bytes"]:require(new==self._files[n]["sha256"],"completed file digest differs")
            q={**self._state,"files":{**self._state["files"],n:{"offset":o+l,"prefix_sha256":new}}}
            # If a write or checkpoint fails, require reopening before any retry.
            self._poisoned=True
            self._write(fd,data);os.fsync(fd)
            self._publish(q);self._state=q;self._poisoned=False
        finally:os.close(fd)

    def finish(self):
        self._live();payloads={}
        for name,row in self._files.items():
            require(self.offset(name)==row["bytes"],"incomplete selected file")
            fd=self._open(self._parts[name],os.O_RDONLY)
            try:
                require(os.fstat(fd).st_size==row["bytes"],"completed file length differs")
                with os.fdopen(os.dup(fd),"rb") as f:payloads[name]=f.read(row["bytes"]+1)
            finally:os.close(fd)
        return unified.verify(self._request,self._manifest,self._pin,payloads)

    def close(self):
        if not self._closed:
            self._closed=True
            for fd in (self._lock,self._root):
                if fd>=0:os.close(fd)
    def __enter__(self):self._live();return self
    def __exit__(self,*args):self.close()
