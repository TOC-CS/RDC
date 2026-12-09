#!/usr/bin/env python3
"""Local-only native TLS qualification with fresh, temporary test certificates."""
import os, pathlib, shutil, subprocess, tempfile, sys
ROOT=pathlib.Path(__file__).resolve().parent
openssl=next((p for p in ("/opt/homebrew/opt/openssl@3/bin/openssl","/usr/local/opt/openssl@3/bin/openssl",shutil.which("openssl"),"/usr/bin/openssl") if p and os.path.isfile(p)),None)
if not openssl: raise SystemExit("OpenSSL test certificate generator unavailable")
cargo=pathlib.Path.home()/".cargo/bin/cargo"
if not cargo.is_file(): cargo=shutil.which("cargo")
if not cargo: raise SystemExit("Cargo unavailable")
os.umask(0o077)
with tempfile.TemporaryDirectory(prefix="rdc-tls-qualification-") as tmp:
    p=pathlib.Path(tmp)
    def run(*args):
        subprocess.run([openssl,*map(str,args)],cwd=p,check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=20)
    def root(name):
        run("genpkey","-algorithm","EC","-pkeyopt","ec_paramgen_curve:P-256","-out",name+".key.pem")
        run("req","-x509","-new","-key",name+".key.pem","-sha256","-days","2","-subj","/CN=RDC Disposable "+name,"-addext","basicConstraints=critical,CA:TRUE","-addext","keyUsage=critical,keyCertSign,cRLSign","-out",name+".pem")
        run("x509","-in",name+".pem","-outform","DER","-out",name+".der")
    root("ca");root("other-ca")
    (p/"leaf.ext").write_text("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:localhost\n")
    for serial, name in enumerate(("client","server","server2"),1):
        run("genpkey","-algorithm","EC","-pkeyopt","ec_paramgen_curve:P-256","-out",name+".key.pem")
        run("req","-new","-key",name+".key.pem","-subj","/CN=localhost","-out",name+".csr")
        run("x509","-req","-in",name+".csr","-CA","ca.pem","-CAkey","ca.key.pem","-set_serial",serial,"-days","1","-sha256","-extfile","leaf.ext","-out",name+".pem")
        run("x509","-in",name+".pem","-outform","DER","-out",name+".der")
        run("pkcs8","-topk8","-nocrypt","-in",name+".key.pem","-outform","DER","-out",name+".key.der")
    env=dict(os.environ,RDC_TLS_FIXTURE_DIR=tmp)
    result=subprocess.run([str(cargo),"test","--locked","--offline","--all-targets",*sys.argv[1:]],cwd=ROOT,env=env)
    sys.exit(result.returncode)
