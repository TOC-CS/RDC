import hashlib,json,unittest
from pathlib import Path
from tv_install_delivery import plan_delivery

def pin(r):
 return hashlib.sha256(json.dumps(r,sort_keys=True,separators=(",",":"),ensure_ascii=True).encode()).hexdigest()

def release(profile="fire-os-companion"):
 return {"approved":True,"https_url":"https://downloads.example.org/rdc/fireos/1.2.3/arm64.apk","sha256":"a"*64,"bytes":123456,"signer_sha256":"b"*64,"package_id":"org.example.rdc","version":"1.2.3","target":profile,"model":"fixture-tv","os":"fixture-os","abi":"arm64-v8a"}

def direct(profile="fire-os-companion",r=None,**overrides):
 r=release(profile) if r is None else r
 return plan_delivery(profile,**({"direct_release":r,"release_pin":pin(r),"observed_platform_permission":True,"owner_approved":True,"target_model":"fixture-tv","target_os":"fixture-os","target_abi":"arm64-v8a"}|overrides))

class DeliveryTests(unittest.TestCase):
 def test_all_existing_profiles(self):
  rows=json.loads((Path(__file__).parent/"plans/unified-device-packaging-v1/installer-coverage-inventory.json").read_text())["device_profiles"]
  tv=[r for r in rows if r["family_id"]=="DEV-03"]
  self.assertEqual(len(tv),19)
  for row in tv:
   p=row["profile_id"];q=plan_delivery(p)
   expected={"adapter_only":"controller_or_bridge_package_only","restricted":"restricted_pending_platform_review","dev_test_only":"developer_review_only"}.get(row["disposition"],"approved_direct_apk_pending" if p=="android-tv-legacy-companion" else "official_store")
   self.assertEqual(q["route"],expected,p)
   self.assertFalse(q["direct_download_enabled"],p)
   self.assertFalse(q["install_authorized"],p)
   self.assertFalse(q["production_download_available"],p)
 def test_only_two_direct_profiles(self):
  for p in ("fire-os-companion","android-tv-legacy-companion"):
   q=direct(p);self.assertEqual(q["route"],"direct_https_downloader")
   self.assertEqual(q["artifact"]["bytes"],123456)
   self.assertFalse(q["install_authorized"])
   self.assertFalse(q["production_download_available"])
  for p in ("android-tv-play-companion","vega-tv-companion","roku-app-research","fire-os-adb-dev-test","samsung-tizen-companion","fire-os-adapter"):
   with self.subTest(p=p),self.assertRaises(ValueError):direct(p)
 def test_external_approval_and_device_match_required(self):
  for kw in ({"release_pin":"0"*64},{"observed_platform_permission":False},{"owner_approved":False},{"target_model":"other"},{"target_os":"other"},{"target_abi":"armeabi-v7a"},{"release_pin":None}):
   with self.subTest(kw=kw),self.assertRaises(ValueError):direct(**kw)
  with self.assertRaises(ValueError):plan_delivery("fire-os-companion",direct_release=release())
 def test_url_and_fields_fail_closed(self):
  for patch in ({"https_url":"http://downloads.example.org/a.apk"},{"https_url":"https://user:pass@downloads.example.org/a.apk"},{"https_url":"https://downloads.example.org/a.apk?redirect=http://bad"},{"https_url":"https://downloads.example.org/%2e%2e/a.apk"},{"https_url":"https://downloads.example.org/a\n.apk"},{"https_url":"https://downloads.example.org:bad/a.apk"},{"https_url":"https://127.0.0.1/a.apk"},{"sha256":None},{"bytes":True},{"target":"android-tv-play-companion"},{"approved":False}):
   with self.subTest(patch=patch),self.assertRaises(ValueError):direct(r=release()|patch)
 def test_development_only_profiles(self):
  for p in ("fire-os-adb-dev-test","vega-vda-dev-test","vega-virtual-dev-test","lg-webos-dev-test"):
   self.assertEqual(plan_delivery(p,developer_test=True)["route"],"developer_review_only")
  for p in ("apple-tv-companion","samsung-tizen-companion","lg-webos-companion","roku-app-research"):
   with self.assertRaises(ValueError):plan_delivery(p,developer_test=True)
 def test_unknown_aliases_refused(self):
  for p in ("unknown-tv","roku-restricted","vega-fire-tv"):
   with self.assertRaises(ValueError):plan_delivery(p)
