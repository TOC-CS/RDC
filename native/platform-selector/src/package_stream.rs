//! Native private QA package range codec. The caller supplies a trusted
//! selected-manifest projection and an already authorized, deadline-bound
//! ordered stream. No sockets, peer authentication or install authority.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
};

const MAX_REQUEST: usize = 4096;
pub const MAX_RANGE: u32 = 4 * 1024 * 1024;
const MAX_CLOSURE: u64 = 256 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
pub fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    // Lexicographic field order is the Python canonical JSON wire order.
    pub length: u32,
    pub manifest_sha256: String,
    pub name: String,
    pub offset: u64,
    pub prefix_sha256: String,
}
fn request_bytes(r: &Request) -> io::Result<Vec<u8>> {
    if r.length == 0
        || r.length > MAX_RANGE
        || r.offset > MAX_CLOSURE
        || r.offset
            .checked_add(u64::from(r.length))
            .is_none_or(|end| end > MAX_CLOSURE)
        || !safe_name(&r.name)
        || !hex64(&r.manifest_sha256)
        || !hex64(&r.prefix_sha256)
    {
        return Err(invalid("invalid package range request"));
    }
    let raw = serde_json::to_vec(r).map_err(|_| invalid("request serialization"))?;
    if raw.len() > MAX_REQUEST {
        return Err(invalid("request frame bound"));
    }
    Ok(raw)
}
pub fn write_request<W: Write>(w: &mut W, r: &Request) -> io::Result<()> {
    let raw = request_bytes(r)?;
    w.write_all(b"RDP1")?;
    w.write_all(&(raw.len() as u32).to_be_bytes())?;
    w.write_all(&raw)
}
pub fn read_request<R: Read>(r: &mut R) -> io::Result<Request> {
    let mut head = [0; 8];
    r.read_exact(&mut head)?;
    let n = u32::from_be_bytes(head[4..].try_into().unwrap()) as usize;
    if &head[..4] != b"RDP1" || n == 0 || n > MAX_REQUEST {
        return Err(invalid("request frame bound or magic"));
    }
    let mut raw = vec![0; n];
    r.read_exact(&mut raw)?;
    let req: Request = serde_json::from_slice(&raw).map_err(|_| invalid("request schema"))?;
    if request_bytes(&req)? != raw {
        return Err(invalid("noncanonical request"));
    }
    Ok(req)
}
pub fn write_response<W: Write>(w: &mut W, r: &Request, data: &[u8]) -> io::Result<()> {
    let raw = request_bytes(r)?;
    if data.len() != r.length as usize {
        return Err(invalid("response length"));
    }
    w.write_all(b"RDR1")?;
    w.write_all(&Sha256::digest(raw))?;
    w.write_all(&r.length.to_be_bytes())?;
    w.write_all(data)
}
pub fn read_response<R: Read>(r: &mut R, req: &Request) -> io::Result<Vec<u8>> {
    let raw = request_bytes(req)?;
    let mut head = [0; 40];
    r.read_exact(&mut head)?;
    let n = u32::from_be_bytes(head[36..].try_into().unwrap());
    if &head[..4] != b"RDR1" || head[4..36] != Sha256::digest(raw)[..] || n != req.length {
        return Err(invalid("response request binding or length"));
    }
    let mut data = vec![0; n as usize];
    r.read_exact(&mut data)?;
    Ok(data)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSpec {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}
type Files = BTreeMap<String, FileSpec>;
type Payloads = BTreeMap<String, Vec<u8>>;

fn closure(pin: &str, files: Vec<FileSpec>) -> io::Result<Files> {
    if !hex64(pin) || files.is_empty() || files.len() > 16 {
        return Err(invalid("selected closure bound or pin"));
    }
    let mut out = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut total = 0_u64;
    for f in files {
        if !safe_name(&f.name)
            || !hex64(&f.sha256)
            || f.bytes == 0
            || !seen.insert(f.name.to_ascii_lowercase())
        {
            return Err(invalid("selected file specification"));
        }
        total = total
            .checked_add(f.bytes)
            .ok_or_else(|| invalid("closure overflow"))?;
        if total > MAX_CLOSURE {
            return Err(invalid("closure byte bound"));
        }
        out.insert(f.name.clone(), f);
    }
    Ok(out)
}
fn verify_files(files: &Files, data: &Payloads) -> io::Result<()> {
    if files.len() != data.len() {
        return Err(invalid("selected closure differs"));
    }
    for (name, f) in files {
        let p = data
            .get(name)
            .ok_or_else(|| invalid("selected file missing"))?;
        if p.len() as u64 != f.bytes || digest(p) != f.sha256 {
            return Err(invalid("selected file bytes differ"));
        }
    }
    Ok(())
}
fn range_bounds(pin: &str, files: &Files, r: &Request) -> io::Result<(usize, usize)> {
    request_bytes(r)?;
    let f = files
        .get(&r.name)
        .ok_or_else(|| invalid("unselected filename"))?;
    let end = r.offset + u64::from(r.length);
    if r.manifest_sha256 != pin || end > f.bytes {
        return Err(invalid("range outside selected file"));
    }
    Ok((r.offset as usize, end as usize))
}
pub struct Source {
    pin: String,
    files: Files,
    payloads: Payloads,
}
impl Source {
    pub fn new(pin: String, files: Vec<FileSpec>, payloads: Payloads) -> io::Result<Self> {
        let files = closure(&pin, files)?;
        verify_files(&files, &payloads)?;
        Ok(Self {
            pin,
            files,
            payloads,
        })
    }
    pub fn range(&self, r: &Request) -> io::Result<&[u8]> {
        let (start, end) = range_bounds(&self.pin, &self.files, r)?;
        let data = &self.payloads[&r.name];
        if digest(&data[..start]) != r.prefix_sha256 {
            return Err(invalid("resume prefix differs"));
        }
        Ok(&data[start..end])
    }
    /// Serve one frame on an externally authenticated authorized stream.
    pub fn serve_one<S: Read + Write>(&self, stream: &mut S) -> io::Result<()> {
        let req = read_request(stream)?;
        write_response(stream, &req, self.range(&req)?)?;
        stream.flush()
    }
}
pub struct Receiver {
    pin: String,
    files: Files,
    payloads: Payloads,
}
impl Receiver {
    pub fn new(pin: String, files: Vec<FileSpec>) -> io::Result<Self> {
        let files = closure(&pin, files)?;
        let payloads = files.keys().map(|n| (n.clone(), Vec::new())).collect();
        Ok(Self {
            pin,
            files,
            payloads,
        })
    }
    pub fn request(&self, name: &str, length: u32) -> io::Result<Request> {
        let p = self
            .payloads
            .get(name)
            .ok_or_else(|| invalid("unselected filename"))?;
        let r = Request {
            length,
            manifest_sha256: self.pin.clone(),
            name: name.into(),
            offset: p.len() as u64,
            prefix_sha256: digest(p),
        };
        range_bounds(&self.pin, &self.files, &r)?;
        Ok(r)
    }
    pub fn accept(&mut self, r: &Request, data: &[u8]) -> io::Result<()> {
        let (_, end) = range_bounds(&self.pin, &self.files, r)?;
        if *r != self.request(&r.name, r.length)? || data.len() != r.length as usize {
            return Err(invalid("unexpected range response"));
        }
        let p = self.payloads.get_mut(&r.name).unwrap();
        let f = &self.files[&r.name];
        if end as u64 == f.bytes {
            let mut hash = Sha256::new();
            hash.update(&*p);
            hash.update(data);
            let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if actual != f.sha256 {
                return Err(invalid("completed file digest differs"));
            }
        }
        p.extend_from_slice(data);
        Ok(())
    }
    pub fn receive_one<S: Read + Write>(
        &mut self,
        stream: &mut S,
        name: &str,
        length: u32,
    ) -> io::Result<()> {
        let r = self.request(name, length)?;
        write_request(stream, &r)?;
        stream.flush()?;
        let data = read_response(stream, &r)?;
        self.accept(&r, &data)
    }
    pub fn finish(&self) -> io::Result<&Payloads> {
        verify_files(&self.files, &self.payloads)?;
        Ok(&self.payloads)
    }
}
