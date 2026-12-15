//! Serve recorded acts on a pinned loopback TLS endpoint, then run both CLI passes.
use super::*;
use crate::tax_bundle::signing::sha;
use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::{CustodyBlobRef, CustodyPutReceipt, FileCustodyPort};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};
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
    # Content-Length lets curl finish without waiting for EOF: http.server closes the TLS
    # socket without close_notify, which curl on OpenSSL 3 reports as error 56.
    def do_GET(self):
        body=open('act','rb').read()+self.path.encode()
        self.send_response(200)
        self.send_header('Content-Length',str(len(body)))
        self.end_headers()
        self.wfile.write(body)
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
    Ok(json!({"provider":name,"executable":path,"sha256":sha(program.as_bytes())}))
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
raw=sys.stdin.buffer.read()
assert raw==b'{{"host":"{host}","published_on":"2026-06-30","text":"{ACT}"}}'
p=json.loads(raw)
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
        assert_eq!(reference.0, format!("vault://sha256/{}", sha(&bytes)));
        Ok(bytes)
    };
    let refuse = |reason: &str| -> Res<()> {
        let denied = run(true)?;
        assert_eq!(denied.status.code(), Some(1));
        assert!(denied.stdout.is_empty());
        let err = std::str::from_utf8(&denied.stderr)?;
        assert!(err.contains(reason), "expected {reason}, got {err}");
        Ok(())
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
        fs::write(dir.join("act"), format!("{ACT}|"))?;
        let first = run(false)?;
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        let s: Value = serde_json::from_slice(&first.stdout)?;
        let (expected, candidate, report, bundle_bytes) = expected_statement(org, host, i, r)?;
        let raw = format!("{ACT}|/{channel}");
        assert_eq!(first.stdout, canonicalize_jcs_bytes(&expected)?);
        let votes = approvals(&expected)?;
        challenge(dir, i, r, &votes, &policy, refuse)?;
        let proof = canonicalize_jcs_bytes(&(&expected, &votes))?;
        let evidence = canonicalize_jcs_bytes(&json!({"statement":expected,"approvals":votes,
            "sourceBase64":STANDARD.encode(raw.as_bytes()),"candidateJcs":candidate,"reportJcs":report}))?;
        for bytes in [&bundle_bytes, &proof, &evidence] {
            let reference = CustodyBlobRef(format!("vault://sha256/{}", sha(bytes)));
            let err = cas
                .get_blob_stream(org, &reference, None, None)
                .await
                .err()
                .ok_or("premature publication")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (404, "axioma.archive.blob_not_found")
            );
        }
        let publish = || -> Res<Value> {
            let issued = run(true)?;
            assert!(
                issued.status.success(),
                "{}",
                String::from_utf8_lossy(&issued.stderr)
            );
            Ok(serde_json::from_slice(&issued.stdout)?)
        };
        let receipt = publish()?;
        // A fresh worker must decrypt and deduplicate all three objects on redelivery.
        let retry = (i == 0).then(publish).transpose()?;
        let read = async |name: &str| -> Res<Vec<u8>> {
            let r: CustodyPutReceipt = serde_json::from_value(receipt[name].clone())?;
            assert!(!r.deduplicated);
            if let Some(second) = &retry {
                let repeated: CustodyPutReceipt = serde_json::from_value(second[name].clone())?;
                assert!(repeated.deduplicated);
                assert_eq!(repeated.blob_ref, r.blob_ref);
            }
            let bytes = load(r.blob_ref).await?;
            assert_eq!(r.sha256_hex, sha(&bytes));
            assert_eq!(r.size_bytes, u64::try_from(bytes.len())?);
            Ok(bytes)
        };
        let saved = read("evidence").await?;
        assert_eq!(saved, evidence);
        let e: Value = serde_json::from_slice(&saved)?;
        let installed = read("bundle").await?;
        assert_eq!(installed, bundle_bytes);
        let bundle: Value = serde_json::from_slice(&installed)?;
        assert_eq!(read("ceremony").await?, proof);
        for (field, bytes) in [
            ("sourceSha256", raw),
            ("candidateSha256", candidate),
            ("shadowSha256", report),
        ] {
            let reference = CustodyBlobRef(format!(
                "vault://sha256/{}",
                s[field].as_str().ok_or("digest")?
            ));
            assert_eq!(load(reference).await?, bytes.as_bytes());
        }
        inputs.push(json!({"bundle":bundle,"evidence":e}));
    }
    drop(srv.stdin.take());
    assert!(srv.wait()?.success());
    Ok(inputs)
}

// Build the signed statement without using output from the worker or the sidecar.
fn expected_statement(
    org: &OrgId,
    host: &str,
    i: usize,
    r: &Release,
) -> Res<(Value, String, String, Vec<u8>)> {
    let channel = CHANNELS[i % 6];
    let mut bundle = r.request.clone();
    bundle["metadata"]["delegated"] = Value::Null;
    let bundle_bytes = canonicalize_jcs_bytes(&bundle)?;
    let raw = format!("{ACT}|/{channel}");
    let act_digest = sha(raw.as_bytes());
    let edit = json!({"rule_code":"standard","replacement":"2/10","verbatim_quote":ACT,
            "effective_on":"2026-07-01","region":null,"worsens_position":false,"require_exclusion_pair_test":false});
    let passage = json!({"host":host,"published_on":"2026-06-30","text":ACT});
    let candidate = canonicalize_jcs_string(&json!([passage, edit, null]))?;
    let digest: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
    let report = canonicalize_jcs_string(
        &(0..500)
            .map(|id| {
                json!({
                    "profile":id,"region":"A","candidate_digest":digest,"applied":true,
                    "baseline":([0;32]),"revised":([u8::from(id==0);32])
                })
            })
            .collect::<Vec<_>>(),
    )?;
    let expires = signed(&bundle["metadata"]["targets"])?["expires"]
        .as_str()
        .ok_or("expires")?
        .parse::<jiff::Timestamp>()?
        .as_millisecond();
    let expected = json!({
        "org":org,"channel":channel,"sourceUri":format!("https://{host}/{channel}"),
        "sourceSha256":act_digest,"blobRef":format!("vault://sha256/{act_digest}"),
        "publishedOn":"2026-06-30","extractorProvider":"reader","verifierProvider":"checker",
        "verificationJcs":canonicalize_jcs_string(&edit)?,"candidateSha256":hex::encode(digest),
        "bundleSha256":sha(&bundle_bytes),"shadowSha256":sha(report.as_bytes()),
        "queue":"B","targetsVersion":i+2,"expiresAtMs":expires
    });

    Ok((expected, candidate, report, bundle_bytes))
}

// Each run changes a single input. Restore the valid ceremony before publication.
fn challenge(
    dir: &Path,
    i: usize,
    r: &Release,
    votes: &Value,
    policy: &Value,
    refuse: impl Fn(&str) -> Res<()>,
) -> Res<()> {
    let source = format!("{ACT}|");
    let channel = CHANNELS[i % 6];
    let save = |path: &str, value: &Value| -> Res<()> {
        Ok(fs::write(dir.join(path), canonicalize_jcs_bytes(value)?)?)
    };
    save("votes", votes)?;
    if i == 0 {
        fs::write(dir.join("act"), format!("{source}changed"))?;
        refuse("invalid reviewer signature")?;
        fs::write(dir.join("act"), source)?;
        let mut root = signed(&json!(r.root))?;
        root["roles"]["targets"] = json!({"keyids":["b","c"],"threshold":1});
        fs::write(
            dir.join("root"),
            envelope(root, &[("a", &key(11)), ("b", &key(12))])?,
        )?;
        refuse("role signature threshold")?;
        fs::write(dir.join("root"), &r.root)?;
        let mut changed = r.request.clone();
        changed["module"] = json!(STANDARD.encode(b"wrong component"));
        save("job", &json!({"channel":channel,"bundle":changed}))?;
        refuse("component digest mismatch")?;
        save("job", &json!({"channel":channel,"bundle":r.request}))?;
        for (path, value, reason) in [
            (
                "/sources/0/spki_sha256",
                json!("00".repeat(32)),
                "aifina.regcontent.fetch_failed",
            ),
            (
                "/source_parser/sha256",
                json!("ff".repeat(32)),
                "provider changed during staging",
            ),
            (
                "/verifier/sha256",
                policy["extractor"]["sha256"].clone(),
                "providers require independent implementations",
            ),
            (
                "/verifier/provider",
                json!("reader"),
                "content watch hold: Provider",
            ),
            (
                "/previous_version",
                json!(2),
                "content watch hold: Ceremony",
            ),
        ] {
            let mut bad = policy.clone();
            *bad.pointer_mut(path).ok_or("bad policy path")? = value;
            save("policy", &bad)?;
            refuse(reason)?;
        }
        save("policy", policy)?;
        let mut bad = votes.clone();
        bad["reviewers"] = json!({});
        save("votes", &bad)?;
        refuse("content watch hold: Review")?;
        bad = votes.clone();
        bad["signatures"][public(21)] = votes["reviewers"][REVIEWER].clone();
        save("votes", &bad)?;
        refuse("invalid release signature")?;
        save("votes", votes)?;
    }
    if i == 1 {
        let one = public(21);
        let vote = &votes["signatures"][&one];
        for sigs in [
            json!({}),
            json!({&one:vote}),
            json!({&one:vote,one.to_uppercase():vote}),
        ] {
            if sigs.get(one.to_uppercase()).is_some() {
                let mut alias = policy.clone();
                alias["release_keys"] = json!([one, one.to_uppercase(), public(22)]);
                save("policy", &alias)?;
            }
            save(
                "votes",
                &json!({"reviewers":votes["reviewers"],"signatures":sigs}),
            )?;
            refuse("content watch hold: Ceremony")?;
        }
        let mut removed = policy.clone();
        removed["release_keys"] = json!([public(22), public(23), public(24)]);
        save("policy", &removed)?;
        save("votes", votes)?;
        refuse("untrusted release signer")?;
        save("policy", policy)?;
    }
    Ok(())
}
