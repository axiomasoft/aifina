//! Signed July-only changes and a March revocation with two independent signing quorums.
use crate::tax_bundle::signing::{key, public, roots, signed};
use crate::{
    document_scenario::Call,
    regcloud::filing::{Audit, Filed, Scenario},
    tax_bundle::{self, Release, envelope, link},
};
use aifina_core::{OrgId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ports::FileCustodyPort;
use serde_json::{Value, json};
use std::path::Path;
mod publisher;

type Res<T> = Result<T, Box<dyn std::error::Error>>;
const CHANNELS: [&str; 6] = [
    "PRV_GOV",
    "SOZD_DUMA",
    "REGULATION_ORV",
    "FNS_SFND",
    "SFR_ROSSTAT_AF",
    "FIAS_GAR_KBK",
];
const REVIEWER: &str = "usr_01J00000000000000000000001";

fn policy_for(i: usize) -> Value {
    let count = if i == 0 { 2 } else { 3 };
    json!({"channel":CHANNELS[i%6],"releaseKeys":(21..21+count).map(public).collect::<Vec<_>>(),
        "threshold":count-1,"reviewers":{REVIEWER:public(31)},"quorumA":1,"quorumB":1,"materialChangeLimit":2})
}
fn bind(r: &mut Release, i: usize, old: &str, new: &str, revoked: &str) -> Res<()> {
    r.root = if i < 2 { old } else { new }.into();
    let m = &mut r.request["metadata"];
    if i == 1 {
        m["roots"] = json!([new]);
    }
    let mut t = signed(&m["targets"])?;
    let custom = &mut t["targets"]["general.atcp"]["custom"];
    *custom = json!({"publisherPolicy":policy_for(i)});
    if i < 2 {
        custom["revocationAdvisory"] = json!({"revokedPackSha256":revoked});
    }
    let (a, b) = (key(11), key(12));
    let signers = [("a", &a), ("b", &b)];
    let targets = &signers[..if i == 0 { 1 } else { 2 }];
    m["export"] = json!(envelope(signed(&m["export"])?, targets)?);
    let version = u32::try_from(i)? + 2;
    let target = envelope(t, targets)?;
    let mut snapshot = signed(&m["snapshot"])?;
    snapshot["meta"]["targets.json"] = link(&target, version);
    let snap = envelope(snapshot, &signers[..1])?;
    let mut ts = signed(&m["timestamp"])?;
    ts["meta"]["snapshot.json"] = link(&snap, version);
    m["targets"] = json!(target);
    m["snapshot"] = json!(snap);
    m["timestamp"] = json!(envelope(ts, &signers[..1])?);
    Ok(())
}

/// One publication per channel, a cursor advancement and a refused golden vector.
pub struct Series {
    /// File the original March snapshot through the normal production commands.
    pub scenario: Scenario,
    /// External catalog registrations for this organization.
    pub catalog: String,
    inputs: Vec<Value>,
    releases: Vec<Release>,
}

impl Series {
    /// Run in a private temporary directory with an encrypted custody reader.
    pub async fn issue(org: &OrgId, dir: &Path, cas: &impl FileCustodyPort) -> Res<Self> {
        // A joint gate can hand the same public air-gap artifacts to the second
        // transport. Standalone runs always produce their own complete ceremony.
        let exchange = std::env::var_os("AIFINA_REGCLOUD_EXCHANGE").map(std::path::PathBuf::from);
        let shared: Option<(i64, Vec<Value>)> = exchange
            .as_ref()
            .filter(|p| p.is_file())
            .map(|p| -> Res<_> { Ok(serde_json::from_slice(&std::fs::read(p)?)?) })
            .transpose()?;
        let at = shared
            .as_ref()
            .map_or_else(|| jiff::Timestamp::now().as_second(), |s| s.0);
        let mut scenario = Scenario::new(at, false)?;
        let (old, new) = roots(&scenario.first.root)?;
        scenario.first.root = old.clone();
        let mut releases = Vec::new();
        for i in 0..8 {
            let expected = if i == 7 { 202 } else { 201 };
            let mut r =
                tax_bundle::dated_release(at, u32::try_from(i)? + 2, expected, "2026-07-01", 2)?;
            let previous = if i == 1 {
                &releases[0]
            } else {
                &scenario.first
            };
            bind(&mut r, i, &old, &new, &previous.digest)?;
            releases.push(r);
        }
        let mut all = vec![&scenario.first];
        all.extend(&releases);
        let catalog = tax_bundle::catalog_sql(org, &all)?;
        let inputs = if let Some((_, inputs)) = shared {
            assert_eq!(inputs.len(), 8);
            inputs
        } else {
            let inputs = publisher::publish(org, dir, cas, &releases).await?;
            if let Some(path) = exchange {
                use std::io::Write;
                std::fs::File::create_new(path)?
                    .write_all(&aifina_core::canonicalize_jcs_bytes(&(at, &inputs))?)?;
            }
            inputs
        };
        scenario.next.request = inputs[0].clone();
        scenario.next.digest.clone_from(&releases[0].digest);
        Ok(Self {
            scenario,
            inputs,
            catalog,
            releases,
        })
    }

    /// Keep a stable body across deliveries and fresh-key retries.
    pub fn call(&self, i: usize, tag: &str) -> Call {
        Call::new("tax.regcontent.apply_bundle", tag, self.inputs[i].clone())
    }

    /// Authenticated bad provider, missing proof, tampered proof, scope and payload.
    pub fn invalid(&self) -> Res<Vec<Call>> {
        let mut missing = self.call(0, "absent");
        missing.body = missing.body["bundle"].take();
        let mut bypass = missing.clone();
        bypass.key = "tax.install_pack";
        let mut out = vec![missing, bypass];
        for (tag, path, value) in [
            ("provider", "/statement/verifierProvider", json!("reader")),
            ("case", "/statement/extractorProvider", json!("READER")),
            ("channel", "/statement/channel", json!(CHANNELS[1])),
            ("expiry", "/statement/expiresAtMs", json!(1)),
            ("queue", "/statement/queue", json!("A")),
            ("scope", "/statement/org", json!(OrgId::generate())),
            ("release", "/approvals/signatures", json!({})),
            (
                "signature",
                "/approvals/reviewers",
                json!({REVIEWER:"00".repeat(64)}),
            ),
            ("candidate", "/candidateJcs", json!("[]")),
            ("raw", "/sourceBase64", json!("YWJj")),
            ("report", "/reportJcs", json!("[]")),
            ("bundle", "/statement/bundleSha256", json!("00".repeat(32))),
        ] {
            let mut call = self.call(0, tag);
            let e = &mut call.body["evidence"];
            *e.pointer_mut(path).ok_or("invalid path")? = value;
            if path.starts_with("/statement") {
                e["approvals"] = publisher::approvals(&e["statement"])?;
            }
            out.push(call);
        }
        Ok(out)
    }

    /// One otherwise valid signature no longer suffices after the root transition.
    pub fn short_quorum(&self) -> Res<Call> {
        let mut call = self.call(1, "short-quorum");
        call.body["evidence"]["approvals"]["signatures"]
            .as_object_mut()
            .ok_or("signatures")?
            .remove(&public(22))
            .ok_or("second release key")?;
        Ok(call)
    }

    /// Keep the active archive and semver fixed to reach the durable metadata watermark.
    pub fn regressions(&self) -> Res<Vec<Call>> {
        let mut calls = vec![self.call(0, "stale")];
        for version in [7, 8] {
            let mut call = self.call(6, &format!("clock-{version}"));
            let timestamp = &mut call.body["bundle"]["metadata"]["timestamp"];
            let mut ts = signed(timestamp)?;
            ts["version"] = json!(version);
            ts["extra"] = json!("altered");
            *timestamp = json!(envelope(ts, &[("a", &key(11))])?);
            calls.push(call);
        }
        Ok(calls)
    }

    /// Check that the signed advisory alone selected a March return, with no change to March's liability.
    pub fn correction(&self, file: &Filed, before: &Audit, after: &Audit) -> Res<Call> {
        assert_eq!(before.archive, after.archive);
        self.scenario.check_draft(file, after, "0")?;
        self.trust_history(
            after,
            match after.counts.as_str() {
                "2/2/1/2" => 1,
                "8/8/1/2" => 7,
                _ => return Err("unexpected advisory counts".into()),
            },
        )?;
        Ok(Call::new(
            "tax.compile_return",
            "file",
            json!({"filingUnitId":file.unit,"period":"2026-03","formCode":"general"}),
        ))
    }

    fn trust_history(&self, after: &Audit, n: usize) -> Res<()> {
        assert_eq!(after.installs.len(), n + 1);
        let mut revoked = Vec::new();
        for (i, row) in after.installs.iter().enumerate() {
            let release = if i == 0 {
                &self.scenario.first
            } else {
                &self.releases[i - 1]
            };
            let status = if i == n { "ACTIVE" } else { "SUPERSEDED" };
            let prefix = format!("{}.0.0/{status}/{}/", i + 1, release.digest);
            let (_, raw) = row
                .strip_prefix(&prefix)
                .and_then(|s| s.split_once('/'))
                .ok_or("installed release")?;
            let trust: Value = serde_json::from_str(raw)?;
            let targets = signed(&release.request["metadata"]["targets"])?;
            assert_eq!(
                trust["versions"]["targets"],
                json!([i + 1, jcs_sha256_hex(&targets)?])
            );
            let root = if i < 2 {
                &self.scenario.first.root
            } else {
                &self.releases[2].root
            };
            assert_eq!(trust["root"], *root);
            assert_eq!(trust["versions"]["root"][0], if i < 2 { 1 } else { 2 });
            if i == 0 {
                assert!(trust.get("revoked").is_none());
            } else {
                if i <= 2 {
                    let original = if i == 1 {
                        &self.scenario.first
                    } else {
                        &self.releases[0]
                    };
                    revoked.push(&original.digest);
                    revoked.sort_unstable();
                }
                assert_eq!(trust["revoked"], json!(revoked));
            }
        }
        Ok(())
    }

    /// Check every chain against explicit fields and the separately retrieved immutable records.
    pub fn check(&self, rows: Vec<Vec<String>>, n: usize) -> Res<()> {
        if n == 7 {
            assert_eq!(rows[2], [self.releases[7].digest.as_str()]);
            eprintln!("publication projection sha256={}", jcs_sha256_hex(&rows)?);
        } else {
            assert!(rows[2].is_empty());
        }
        assert_eq!(rows[0], [n.min(6), n, n, n, n, n, n].map(|v| v.to_string()));
        assert_eq!(rows[1].len(), n);
        for (i, line) in rows[1].iter().enumerate() {
            let e = &self.inputs[i]["evidence"];
            let s = &e["statement"];
            let a = &e["approvals"];
            let token = if i == 0 && n == 7 { 8 } else { i + 2 };
            let prefix = format!(
                "{}|{token}|2026-06-30|2026-07-01|Standard rate 2/10 applies|reader|checker|500|0|QUEUE_B|APPROVED|{}|{}|",
                CHANNELS[i % 6],
                i + 2,
                self.releases[i].digest
            );
            let tail = line.strip_prefix(&prefix).ok_or("publication projection")?;
            let proof = canonicalize_jcs_string(&(s, a))?;
            let votes = canonicalize_jcs_string(&a["reviewers"])?;
            assert_eq!(
                tail,
                format!(
                    "{}|{}|{}|{}|{}|{}|{}|{votes}|{proof}",
                    s["sourceUri"].as_str().ok_or("uri")?,
                    s["blobRef"].as_str().ok_or("blob")?,
                    s["candidateSha256"].as_str().ok_or("digest")?,
                    e["candidateJcs"].as_str().ok_or("patch")?,
                    s["verificationJcs"].as_str().ok_or("verification")?,
                    e["reportJcs"].as_str().ok_or("report")?,
                    s["expiresAtMs"]
                )
            );
        }
        Ok(())
    }
}

/// Projection follows all composite references including installation content.
pub fn evidence_sql(org: &OrgId, pg: bool) -> [String; 3] {
    let hex = |col: &str| {
        if pg {
            format!("encode({col},'hex')")
        } else {
            format!("lower(hex({col}))")
        }
    };
    let digest = hex("t.target_sha256");
    let counts = crate::regcloud::TABLES[..7]
        .iter()
        .enumerate()
        .map(|(i, table)| {
            format!(
                "SELECT {i} AS ord,CAST(count(*) AS TEXT) AS n FROM {table} WHERE org_id='{org}'"
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    [format!("SELECT n FROM ({counts}) AS counts ORDER BY ord"),format!("SELECT c.source_code||'|'||c.cursor_token||'|'||r.published_on||'|'||d.effective_on||'|'||d.verbatim_quote||'|'||
        p.extractor_provider||'|'||p.verifier_provider||'|'||s.profiles_total||'|'||s.foreign_region_leak_count||'|'||h.queue||'|'||h.decision||'|'||
        t.targets_version||'|'||{digest}||'|'||r.source_uri||'|'||r.blob_ref||'|'||{}||'|'||p.patch_jcs||'|'||p.verification_jcs||'|'||
        s.report_jcs||'|'||t.expires_at_ms||'|'||h.votes_jcs||'|'||t.signatures_jcs
        FROM regcloud_source_cursor c JOIN regcloud_raw_act r ON (r.org_id,r.source_cursor_id)=(c.org_id,c.id)
        JOIN regcloud_norm_diff d ON (d.org_id,d.raw_act_id)=(r.org_id,r.id)
        JOIN regcloud_candidate_patch p ON (p.org_id,p.norm_diff_id)=(d.org_id,d.id)
        JOIN regcloud_shadow_run s ON (s.org_id,s.candidate_patch_id)=(p.org_id,p.id)
        JOIN regcloud_hitl_review h ON (h.org_id,h.shadow_run_id)=(s.org_id,s.id)
        JOIN regcloud_tuf_ceremony t ON (t.org_id,t.hitl_review_id)=(h.org_id,h.id)
        JOIN tax_pack_install i ON (i.org_id,i.content_sha256)=(t.org_id,{digest})
        WHERE c.org_id='{org}' AND d.diff_jcs=p.verification_jcs ORDER BY t.targets_version",hex("p.candidate_sha256")),
        format!("SELECT content_sha256 FROM tax_pack_apply_log WHERE org_id='{org}' AND NOT golden_passed")]
}
