import io,unittest,struct
from package_stream_contract import encode_request,read_request,encode_response,read_response
from test_isolated_package_transport import fixture

class StreamTests(unittest.TestCase):
 def setUp(self):
  _,self.s,self.r=fixture();self.ask=self.r.request("fixture.ipk",3)
 def test_multiple_frames_on_one_stream(self):
  req=encode_request(self.ask)
  stream=io.BytesIO(req+req)
  self.assertEqual(read_request(stream),self.ask)
  self.assertEqual(read_request(stream),self.ask)
  data=self.s.range(self.ask);raw=encode_response(self.ask,data)
  stream=io.BytesIO(raw+raw)
  self.assertEqual(read_response(stream,self.ask),data)
  self.assertEqual(read_response(stream,self.ask),data)
 def test_truncated_or_oversize_requests(self):
  good=encode_request(self.ask)
  for raw in (good[:-1],b"RDP1"+struct.pack(">I",4097),b"BAD!"+good[4:],good[:3]):
   with self.subTest(raw=raw[:12]),self.assertRaises(ValueError):read_request(io.BytesIO(raw))
 def test_noncanonical_and_duplicate_request(self):
  for raw in (b'{"name":"a","name":"b"}',b' { } '):
   with self.assertRaises(ValueError):read_request(io.BytesIO(b"RDP1"+struct.pack(">I",len(raw))+raw))
 def test_response_request_binding_and_length(self):
  data=self.s.range(self.ask);raw=encode_response(self.ask,data)
  for bad,ask in ((raw[:-1],self.ask),(raw,self.ask|{"offset":1}),(raw[:36]+struct.pack(">I",4)+raw[40:],self.ask)):
   with self.subTest(bad=bad[:12]),self.assertRaises(ValueError):read_response(io.BytesIO(bad),ask)
 def test_invalid_response_bytes(self):
  with self.assertRaises(ValueError):encode_response(self.ask,b"too long")
