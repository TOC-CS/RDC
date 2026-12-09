"""Compact endpoint contracts. Synthetic payloads are never installation authority."""
import io
import unittest
from unittest.mock import patch
import zipfile
import project_windows_compact as c
import review_windows_compact_endpoint as endpoint

def wheel(name,version):
    buf=io.BytesIO()
    with zipfile.ZipFile(buf,"w") as z:
        z.writestr(name.replace("-","_")+"-"+version+".dist-info/METADATA",
                   "Metadata-Version: 2.1\nName: "+name+"\nVersion: "+version+"\n")
    return buf.getvalue()

class EndpointTests(unittest.TestCase):
    def setUp(self):
        self.pip=wheel("pip","26.2.2")
        self.runtime={n:(self.pip if n==c.EMBEDDED_PIP else b"required") for n in c.REQUIRED_RUNTIME}
        self.runtime.update({"Lib/fixture%04d.py"%i:b"x" for i in range(1579-len(self.runtime))})
        self.original={**self.runtime,**{"Doc/html/fixture%04d.html"%i:b"doc" for i in range(629)}}
        self.payload={c.RUNTIME_NAME:c.encode_zip(self.runtime,fast=False),c.v1.PROBE:b"probe","README.txt":c.README}
        specs=[("rdc-agent-workspace","0.1.0a8"),("pip","26.2.2")]+[("fixture%02d"%i,"1.0") for i in range(30)]
        lines=[]
        for name,version in specs:
            data=self.pip if name=="pip" else wheel(name,version)
            if name!="pip":
                self.payload["payload/files/"+name.replace("-","_")+"-"+version+"-py3-none-any.whl"]=data
            lines.append(name+("[v2]" if name=="rdc-agent-workspace" else "")+"=="+version+" --hash=sha256:"+c.sha(data))
        self.payload[c.qa.LOCK_NAME]=("\n".join(lines)+"\n").encode()
        self.probe=patch.object(c.qa,"PROBE_SHA",c.sha(b"probe"));self.probe.start();self.addCleanup(self.probe.stop)

    def archive(self,payload=None,mutate=None):
        payload=self.payload if payload is None else payload
        manifest=c.manifest_for(self.payload,self.original,self.runtime,self.pip)
        if mutate:mutate(manifest)
        raw_manifest=c.canonical(manifest)
        raw=c.encode_zip({**payload,"manifest.json":raw_manifest},fast=True)
        return raw,c.canonical(c.descriptor_for(raw,raw_manifest))

    def test_source_free_exact_closure_and_deduplicated_bootstrap(self):
        raw,desc=self.archive()
        report,runtime,wheelhouse=endpoint.review_content(raw,desc)
        self.assertEqual(report["runtime_members"],1579)
        self.assertEqual(report["locked_distributions"],32)
        self.assertEqual(wheelhouse[c.PIP_NAME.removeprefix("payload/files/")],self.pip)
        self.assertEqual(runtime,self.runtime)
        self.assertFalse(report["signed_archive_verified"])
        self.assertFalse(report["install_authorized"])

    def test_wrong_outer_bytes_or_member_manifest_refused(self):
        raw,desc=self.archive()
        with self.assertRaises(ValueError):endpoint.review_content(raw+b"x",desc)
        name=next(n for n in self.payload if n.endswith(".whl"))
        changed={**self.payload,name:b"not the pinned wheel"}
        raw,desc=self.archive(changed)
        with self.assertRaises(ValueError):endpoint.review_content(raw,desc)

    def test_repinning_cannot_admit_wrong_bootstrap_or_authority(self):
        for mutate in (lambda m:m["bootstrap_pip"].update(sha256="0"*64),
                       lambda m:m.update(install_authorized=True),
                       lambda m:m.update(source_runtime_members=2207),
                       lambda m:m.update(extra_catalogue=True)):
            raw,desc=self.archive(mutate=mutate)
            with self.assertRaises(ValueError):endpoint.review_content(raw,desc)

    def test_unsafe_or_extra_members_refused(self):
        payload={**self.payload}
        payload.pop("README.txt");payload["catalog.json"]=b"{}"
        raw,desc=self.archive(payload)
        with self.assertRaises(ValueError):endpoint.review_content(raw,desc)

if __name__=="__main__":unittest.main()
