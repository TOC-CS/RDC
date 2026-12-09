import unittest,io,tarfile,gzip,json
from webos_ipk_admission import review_ipk
from mobile_package_transport import sha
APP="org.example.fixture"
VERSION="1.0.1"
BASE="usr/palm/applications/"+APP+"/"
META="usr/palm/packages/"+APP+"/packageinfo.json"
CONTROL={"Package":APP,"Version":VERSION,"Architecture":"all","webOS-Package-Format-Version":"2"}
def ar(rows):
 out=bytearray(b"!<arch>\n")
 for n,p in rows:
  out.extend(f"{n:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(p):<10}".encode()+b"`\n"+p)
  if len(p)%2:out.extend(b"\n")
 return bytes(out)
def tar(rows):
 f=io.BytesIO()
 with tarfile.open(fileobj=f,mode="w",format=tarfile.USTAR_FORMAT) as t:
  for n,p in rows:
   i=tarfile.TarInfo(n);i.mode=0o644;i.size=len(p);t.addfile(i,io.BytesIO(p))
 return gzip.compress(f.getvalue(),mtime=0)
def sample(acg=None,extra=(),control_extra=()):
 rows={BASE+"appinfo.json":json.dumps({"id":APP,"version":VERSION,"type":"web","main":"index.html","icon":"icon.png","largeIcon":"largeIcon.png","requiredACG":acg if acg is not None else []}).encode(),BASE+"index.html":b"html",BASE+"app.js":b"js",BASE+"style.css":b"css",BASE+"icon.png":b"icon",BASE+"largeIcon.png":b"large",META:json.dumps({"id":APP,"version":VERSION,"app":APP}).encode()}
 control="".join(f"{k}: {v}\n" for k,v in CONTROL.items()).encode()
 raw=ar([("debian-binary",b"2.0\n"),("control.tar.gz",tar([("control",control),*control_extra])),("data.tar.gz",tar([*rows.items(),*extra]))])
 pins={n:{"bytes":len(p),"sha256":sha(p)} for n,p in rows.items()}
 return raw,pins
class IpkTests(unittest.TestCase):
 def test_exact_fixture(self):
  raw,pins=sample();r=review_ipk(raw,sha(raw),pins,APP,VERSION)
  self.assertEqual(r["file_count"],7);self.assertFalse(r["install_authorized"]);self.assertEqual(r["required_acg"],[])
 def test_wrong_pin_or_inner_pin(self):
  raw,pins=sample()
  for pin,rows in (("0"*64,pins),(sha(raw),pins|{META:{"bytes":1,"sha256":"0"*64}})):
   with self.assertRaises(ValueError):review_ipk(raw,pin,rows,APP,VERSION)
 def test_no_permission_or_extra_entries(self):
  for raw,pins in (sample(["private"]),sample(extra=[("../escape",b"x")]),sample(extra=[(BASE+"app.js",b"duplicate")]),sample(control_extra=[("postinst",b"script")])):
   with self.assertRaises(ValueError):review_ipk(raw,sha(raw),pins,APP,VERSION)
 def test_ar_truncated_and_extra(self):
  raw,pins=sample()
  for bad in (raw[:-1],raw+b"x",b"BAD"+raw[3:]):
   with self.assertRaises(ValueError):review_ipk(bad,sha(bad),pins,APP,VERSION)
 def test_wrong_identity(self):
  raw,pins=sample()
  with self.assertRaises(ValueError):review_ipk(raw,sha(raw),pins,APP,"1.0.2")
