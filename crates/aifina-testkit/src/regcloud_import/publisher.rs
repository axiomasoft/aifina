//! Serve recorded acts on a pinned loopback TLS endpoint, then run both CLI passes.
use super::*;
use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::{CustodyBlobRef, CustodyPutReceipt, FileCustodyPort};
use ed25519_dalek::Signer;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
};

const FEED: &str = r#"
import http.server,ssl,sys,subprocess,hashlib,threading
def run(*args, data=None):
    return subprocess.check_output(['openssl',*args],input=data,stderr=subprocess.DEVNULL)
run('req','-x509','-newkey','ec','-pkeyopt','ec_paramgen_curve:prime256v1','-nodes','-keyout','tls.key','-out','ca.pem','-days','1','-subj','/CN=localhost','-addext','subjectAltName=IP:127.0.0.1')
pin=hashlib.sha256(run('pkey','-in','tls.key','-pubout','-outform','DER')).hexdigest()
class Acts(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(open('act','rb').read()+self.path.encode())
srv=http.server.HTTPServer(('127.0.0.1',0),Acts)
ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain('ca.pem','tls.key')
srv.socket=ctx.wrap_socket(srv.socket,server_side=True)
threading.Thread(target=srv.serve_forever,daemon=True).start()
print(f'127.0.0.1:{srv.server_port} {pin}',flush=True)
sys.stdin.read()
"#;

const POLYGON: &str = r#"
p=json.load(sys.stdin)
d=list(bytes.fromhex(p['candidateSha256']))
assert len(p['profiles'])==500
print(json.dumps([dict(profile=i,region='A',candidate_digest=d,applied=True,baseline=[0]*32,revised=[int(i==0)]*32) for i in p['profiles']]))
"#;
const ACT: &str = "Standard rate 2/10 applies";
fn tool(dir: &Path, name: &str, body: &str) -> Res<Value> {
    let program = format!("#!/usr/bin/python3\nimport json,sys\n{body}\n");
    let path = dir.join(name);
    fs::write(&path, &program)?;
    Ok(
        json!({"provider":name,"executable":path,"sha256":hex::encode(Sha256::digest(program.as_bytes()))}),
    )
}

pub(super) fn approvals(s: &Value) -> Res<Value> {
    let sign = |n, msg: &Value| -> Res<String> {
        Ok(hex::encode(
            key(n).sign(&canonicalize_jcs_bytes(msg)?).to_bytes(),
        ))
    };
    let mut sigs = json!({});
    for n in 21..=if s["targetsVersion"] == 2 { 21 } else { 22 } {
        sigs[public(n)] = json!(sign(n, &json!(["release", s]))?);
    }
    Ok(json!({"signatures":sigs,"reviewers":{REVIEWER:sign(31,&json!(["approve",REVIEWER,s]))?}}))
}

pub(super) async fn publish(
    org: &OrgId,
    dir: &Path,
    cas: &impl FileCustodyPort,
    releases: &[Release],
) -> Res<Vec<Value>> {
    let mut srv = Command::new("python3")
        .args(["-c", FEED])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(srv.stdout.take().ok_or("feed readiness")?).read_line(&mut line)?;
    let (host, pin) = line.trim().split_once(' ').ok_or("pinned feed")?;
    let feeds = CHANNELS
        .iter()
        .map(|ch| json!({"channel":ch,"url":format!("https://{host}/{ch}"),"spki_sha256":pin}))
        .collect::<Vec<_>>();
    fs::write(dir.join("key"), hex::encode([42; 32]))?;
    fs::write(
        dir.join("profiles"),
        canonicalize_jcs_bytes(&(0..500).collect::<Vec<_>>())?,
    )?;
    let reader = |parse: &str| {
        format!(
            r#"
p=json.load(sys.stdin)
assert p['text']=='{ACT}' and p['host']=='{host}'
print(json.dumps(dict(rule_code='standard',replacement={parse},verbatim_quote=p['text'],effective_on='2026-07-01',worsens_position=False,require_exclusion_pair_test=False,region=None)))"#
        )
    };
    let mut policy = json!({
        "org":org,"allowlisted_hosts":[host],"sources":feeds,"vault":dir.join("vault"),"key_file":dir.join("key"),
        "trusted_root":dir.join("root"),"reference_population":dir.join("profiles"),
        "source_parser":tool(dir,"parser","print(json.dumps(dict(text=sys.stdin.read().split('|')[0],published_on='2026-06-30')))")?,
        "extractor":tool(dir,"reader",&reader("p['text'].split()[2]"))?,
        "verifier":tool(dir,"checker",&reader("p['text'].split('rate ')[1].split(' applies')[0]"))?,
        "polygon":tool(dir,"polygon",POLYGON)?,
        "reviewers":{REVIEWER:public(31)},"quorum_a":1,"quorum_b":1,"material_change_limit":2,
        "trip_after":2,"recent_decisions":[],"previous_version":1,
    });
    let worker = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .ok_or("target profile")?
        .join("content_watch_worker");
    if !worker.is_file() {
        assert!(
            Command::new(env!("CARGO"))
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "axioma-content-watch-worker",
                    "--bin",
                    "content_watch_worker"
                ])
                .status()?
                .success()
        );
    }
    let run = |signed: bool| {
        let mut cmd = Command::new(&worker);
        cmd.env("CURL_CA_BUNDLE", dir.join("ca.pem"))
            .arg(dir.join("policy"))
            .arg(dir.join("job"));
        if signed {
            cmd.arg(dir.join("votes"));
        }
        cmd.output()
    };
    let load = async |reference: CustodyBlobRef| -> Res<Vec<u8>> {
        let bytes = cas.get_blob_stream(org, &reference, None, None).await?;
        assert_eq!(
            reference.0,
            format!("vault://sha256/{}", hex::encode(Sha256::digest(&bytes)))
        );
        Ok(bytes)
    };
    let mut inputs = Vec::new();
    for (i, r) in releases.iter().enumerate() {
        let channel = CHANNELS[i % 6];
        let mut rules = policy_for(i);
        policy["release_keys"] = rules["releaseKeys"].take();
        policy["threshold"] = rules["threshold"].take();
        policy["previous_version"] = json!(i + 1);
        fs::write(dir.join("root"), &r.root)?;
        fs::write(dir.join("policy"), canonicalize_jcs_bytes(&policy)?)?;
        fs::write(
            dir.join("job"),
            canonicalize_jcs_bytes(&json!({"channel":channel,"bundle":r.request}))?,
        )?;
        let source = format!("{ACT}|");
        fs::write(dir.join("act"), &source)?;
        let first = run(false)?;
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        let s: Value = serde_json::from_slice(&first.stdout)?;
        assert_eq!(s["queue"], "B");
        assert_eq!(s["channel"], channel);
        let votes = approvals(&s)?;
        fs::write(dir.join("votes"), canonicalize_jcs_bytes(&votes)?)?;
        if i == 0 {
            fs::write(dir.join("act"), format!("{source}changed"))?;
            let denied = run(true)?;
            assert!(!denied.status.success() && denied.stdout.is_empty());
            fs::write(dir.join("act"), source)?;
        }
        let issued = run(true)?;
        assert!(
            issued.status.success(),
            "{}",
            String::from_utf8_lossy(&issued.stderr)
        );
        let receipt: Value = serde_json::from_slice(&issued.stdout)?;
        let read = async |name: &str| -> Res<Vec<u8>> {
            let r: CustodyPutReceipt = serde_json::from_value(receipt[name].clone())?;
            load(r.blob_ref).await
        };
        let e: Value = serde_json::from_slice(&read("evidence").await?)?;
        let bundle: Value = serde_json::from_slice(&read("bundle").await?)?;
        assert_eq!(
            read("ceremony").await?,
            canonicalize_jcs_bytes(&(&s, &votes))?
        );
        for (digest, expected) in [
            ("sourceSha256", format!("{ACT}|/{channel}")),
            (
                "candidateSha256",
                e["candidateJcs"].as_str().ok_or("candidate")?.into(),
            ),
            (
                "shadowSha256",
                e["reportJcs"].as_str().ok_or("report")?.into(),
            ),
        ] {
            let reference = CustodyBlobRef(format!(
                "vault://sha256/{}",
                s[digest].as_str().ok_or("hash")?
            ));
            assert_eq!(load(reference).await?, expected.as_bytes());
        }
        inputs.push(json!({"bundle":bundle,"evidence":e}));
    }
    drop(srv.stdin.take());
    assert!(srv.wait()?.success());
    Ok(inputs)
}
