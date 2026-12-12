//! Exercises real signed installations, postings, filing, staging and receipt replay.
use crate::{
    document_scenario::Call,
    tax_bundle::{self, BILL_DOCUMENT, DOCUMENT, Release},
};
use aifina_core::{OrgId, TaxId, canonicalize_jcs_string, jcs_sha256_hex};
use serde_json::{Value, json};

/// Management command, distinct from initial publisher provisioning.
pub(super) const APPLY: &str = "tax.regcontent.apply_bundle";
const EARLY: &str = "doc_01J00000000000000000000002";
const LEFT: &str = "doc_01J00000000000000000000006";

/// Signed fixture and independent expected outcomes.
pub struct Scenario {
    pub(crate) first: Release,
    future: Option<Release>,
    pub(crate) next: Release,
    conflict: Release,
}

/// A posted event and the original return identity.
pub struct Filed {
    pub(crate) unit: String,
    pub(crate) event: String,
    pub(crate) snapshot: String,
    reversed: String,
    pub(crate) original_rule: String,
}

/// Ordered SQL projections, compared before failure, after retry and across restart.
#[derive(Debug, PartialEq, Eq)]
pub struct Audit {
    /// Canonical archived snapshot, file digest, ledger evidence and filing receipt.
    pub archive: Vec<String>,
    /// Full signed trust state per version, with installation status.
    pub installs: Vec<String>,
    /// Draft, proposal and referenced rule hash.
    pub drafts: Vec<String>,
    /// Committed receipt id and canonical result, ordered by idempotency key.
    pub receipts: Vec<String>,
    /// Accounted totals, including rows that fail a provenance join.
    pub counts: String,
    /// Effective rule slices and knowledge cutoffs.
    pub rules: Vec<String>,
}

impl Scenario {
    /// A retroactive output revision or a one-day increase in input credit.
    pub fn new(at: i64, credit: bool) -> Result<Self, String> {
        let (first, future, next) = if credit {
            (
                tax_bundle::scoped_release(at, 1, 101, "2020-01-01", 1, None, Some(1))?,
                Some(tax_bundle::dated_release(at, 2, 201, "2026-04-01", 2)?),
                tax_bundle::scoped_release(
                    at,
                    3,
                    201,
                    "2026-03-07",
                    2,
                    Some("2026-03-08"),
                    Some(2),
                )?,
            )
        } else {
            (
                tax_bundle::release(at, 1, 101)?,
                None,
                tax_bundle::dated_release(at, 2, 201, "2026-03-01", 2)?,
            )
        };
        Ok(Self {
            first,
            future,
            next,
            conflict: tax_bundle::release(at, if credit { 3 } else { 2 }, 101)?,
        })
    }

    /// Seed a document immediately before the one-day change.
    pub fn catalog(&self, org: &OrgId) -> Result<String, String> {
        let mut releases = vec![&self.first, &self.next];
        releases.extend(&self.future);
        let mut sql = tax_bundle::catalog_sql(org, &releases)?;
        sql.push_str(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) VALUES ('{LEFT}','{org}',1000,'invoice','6',1000,'2026-03-06','POSTED','USD',1005,101,'manual','{{}}',1000,'operator',1);"));
        Ok(sql)
    }

    /// Submit the same bytes with a chosen key.
    pub fn apply(&self, tag: &str) -> Call {
        Call::new(APPLY, tag, self.next.request.clone())
    }

    /// Same version as the applied archive but different signed bytes.
    pub fn conflict(&self) -> Call {
        Call::new(APPLY, "conflict", self.conflict.request.clone())
    }

    /// Corrupt just one targets signature.
    pub fn invalid(&self) -> Result<Call, String> {
        let mut call = self.apply("invalid");
        let body = if call.body.get("bundle").is_some() {
            &mut call.body["bundle"]
        } else {
            &mut call.body
        };
        let raw = &mut body["metadata"]["targets"];
        let mut signed: Value =
            serde_json::from_str(raw.as_str().ok_or("targets")?).map_err(|e| e.to_string())?;
        signed["signatures"][0]["sig"] = json!("00".repeat(64));
        *raw = json!(canonicalize_jcs_string(&signed).map_err(|e| e.to_string())?);
        Ok(call)
    }

    /// Post two documents, reversing one before the filing cutoff and one after it.
    pub async fn file(
        &self,
        write: impl AsyncFn(Call) -> Result<(String, bool), String>,
        read: impl AsyncFn(&str, Value) -> Result<Value, String>,
    ) -> Result<Filed, String> {
        write(Call::new(
            "tax.install_pack",
            "original",
            self.first.request.clone(),
        ))
        .await?;
        let period = json!({
            "packCode":"general","preset":"general","period":"2026-03",
            "start":"2026-03-01","end":"2026-03-31"
        });
        let (unit, _) = write(Call::new("tax.provision_filing_unit", "unit", period)).await?;
        let refs = |doc: &str| json!({"filingUnitId":unit,"sourceDocId":doc});
        let (reversed, _) = write(Call::new("tax.commit", "before", refs(EARLY))).await?;
        write(Call::new(
            "tax.reverse",
            "cancel",
            json!({"eventId":reversed}),
        ))
        .await?;
        let source = if self.future.is_some() {
            BILL_DOCUMENT
        } else {
            DOCUMENT
        };
        let quote = read("tax.quote", refs(source)).await?;
        let original_rule = quote["rule_snapshot_hash"]
            .as_str()
            .ok_or("original rule")?
            .to_owned();
        let (event, _) = write(Call::new("tax.commit", "post", refs(source))).await?;
        let (snapshot, _) = write(Call::new(
            "tax.compile_return",
            "file",
            json!({"filingUnitId":unit,"period":"2026-03","formCode":"general"}),
        ))
        .await?;
        write(Call::new("tax.reverse", "after", json!({"eventId":event}))).await?;
        Ok(Filed {
            unit,
            event,
            snapshot,
            reversed,
            original_rule,
        })
    }

    /// The April-only package must leave the March filing uncorrected.
    pub async fn future(
        &self,
        write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    ) -> Result<(), String> {
        if let Some(r) = &self.future {
            write(Call::new("tax.install_pack", "future", r.request.clone())).await?;
        }
        Ok(())
    }
}

impl Audit {
    fn batch(&self) -> Result<Value, String> {
        let raw = self
            .archive
            .iter()
            .find(|r| r.starts_with('{'))
            .ok_or("batch")?;
        serde_json::from_str(raw).map_err(|e| e.to_string())
    }

    /// Require exactly one count row and all six result sets.
    pub fn from_rows(rows: Vec<Vec<String>>) -> Result<Self, String> {
        let [archive, installs, drafts, receipts, mut counts, rules]: [Vec<String>; 6] =
            rows.try_into().map_err(|_| "projection count")?;
        assert_eq!(counts.len(), 1);
        Ok(Self {
            archive,
            installs,
            drafts,
            receipts,
            counts: counts.remove(0),
            rules,
        })
    }

    /// The signed release always has one durable winner.
    pub fn winner(&self) -> Result<(&str, &str, &str), String> {
        let mut winners = Vec::new();
        for row in &self.receipts {
            let (key, rest) = row.split_once('/').ok_or("command key")?;
            let (receipt, raw) = rest.split_once('/').ok_or("receipt id")?;
            aifina_core::CommandReceiptId::parse(receipt).map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let outcome = v["outcome"].as_str().ok_or("outcome")?;
            match outcome {
                "Activated" => {
                    winners.push((key.trim_start_matches("metadata-contract-"), receipt, raw))
                }
                "NoopAlreadyInstalled" => (),
                _ => return Err(format!("unexpected outcome {outcome}")),
            }
        }
        assert_eq!(winners.len(), 1);
        Ok(winners[0])
    }
}

impl Scenario {
    /// Check the filed batch and both storno pairs independently of the replay.
    pub fn baseline(&self, file: &Filed, before: &Audit) -> Result<(), String> {
        let credit = self.future.is_some();
        assert_eq!(before.counts, if credit { "2/2/0/1" } else { "1/1/0/1" });
        assert!(before.receipts.is_empty() && before.drafts.is_empty());
        assert_eq!(before.archive.len(), 7);
        let (source, kind, account, minor) = if credit {
            (BILL_DOCUMENT, "TAX_INPUT", "1400", "51")
        } else {
            (DOCUMENT, "TAX_OUTPUT", "2100", "101")
        };
        for (doc, kind, account, amount, id) in [
            (EARLY, "TAX_OUTPUT", "2100", "101", &file.reversed),
            (source, kind, account, minor, &file.event),
        ] {
            for (status, sign) in [("COMMITTED", "1"), ("REVERSED", "-1")] {
                let prefix = format!("{doc}/{status}/{kind}/{account}/{sign}/{amount}/USD/");
                let row = before
                    .archive
                    .iter()
                    .find_map(|r| r.strip_prefix(&prefix))
                    .ok_or_else(|| format!("missing {prefix}"))?;
                if status == "COMMITTED" {
                    assert_eq!(row.split('/').next(), Some(id.as_str()));
                }
                assert!(row.contains(&format!("/{}/{}/", self.first.digest, file.original_rule)));
            }
        }
        let batch = before.batch()?;
        assert_eq!(
            batch["boxes"],
            json!({"net":{"minor":minor,"currency":"USD"}})
        );
        assert_eq!(batch["rows"].as_array().map(Vec::len), Some(3));
        let prefix = format!(
            "{}/READY_FOR_SIGN/FILED_LOCKED/{}/",
            file.snapshot, self.first.digest
        );
        let snapshot = before
            .archive
            .iter()
            .find_map(|r| r.strip_prefix(&prefix))
            .ok_or("filed snapshot")?;
        let digest = jcs_sha256_hex(&batch).map_err(|e| e.to_string())?;
        assert_eq!(snapshot.split('/').nth(1), Some(digest.as_str()));
        assert!(
            before
                .archive
                .iter()
                .any(|r| r.starts_with("cmd_") && r.contains(&file.snapshot))
        );
        Ok(())
    }

    /// Recompute using pinned input, then inspect fresh and historical rule selection.
    pub async fn verify(
        &self,
        file: &Filed,
        after: &Audit,
        write: impl AsyncFn(Call) -> Result<(String, bool), String>,
        read: impl AsyncFn(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let credit = self.future.is_some();
        assert_eq!(after.counts, if credit { "3/3/1/2" } else { "2/2/1/2" });
        assert_eq!(after.drafts.len(), 1);
        assert!(after.installs[0].starts_with(&format!("1.0.0/SUPERSEDED/{}/", self.first.digest)));
        let active = after.installs.last().ok_or("active")?;
        let trust = active
            .strip_prefix(&format!(
                "{}/ACTIVE/{}/",
                self.next.version, self.next.digest
            ))
            .ok_or("wrong active release")?;
        let (installed, trust) = trust.split_once('/').ok_or("install id")?;
        TaxId::parse(installed).map_err(|e| e.to_string())?;
        let (winner, _, _) = after.winner()?;
        if credit {
            assert!(matches!(winner, "retry" | "other"));
            let future = self.future.as_ref().ok_or("future pack")?;
            assert!(after.installs[1].starts_with(&format!("2.0.0/SUPERSEDED/{}/", future.digest)));
        } else {
            assert_eq!(winner, "retry");
        }
        for row in &after.receipts {
            let raw = row.splitn(3, '/').nth(2).ok_or("receipt result")?;
            let outcome = if row.starts_with(&format!("metadata-contract-{winner}/")) {
                "Activated"
            } else {
                "NoopAlreadyInstalled"
            };
            assert_eq!(
                raw,
                format!(r#"{{"aggregateId":"{installed}","outcome":"{outcome}"}}"#)
            );
        }
        let trust: Value = serde_json::from_str(trust).map_err(|e| e.to_string())?;
        assert_eq!(trust["versions"]["targets"][0], if credit { 3 } else { 2 });
        let pinned = json!({"filingUnitId":file.unit,"formCode":"general","period":"2026-03","baseSnapshotId":file.snapshot});
        assert_eq!(
            write(Call::new("tax.compile_return", "pinned", pinned))
                .await?
                .0,
            file.snapshot
        );
        let proposals = |id: &str| json!({"eventId":id});
        assert_eq!(
            read("tax.amendment_proposals", proposals(&file.reversed)).await?,
            json!([])
        );
        let p = read("tax.amendment_proposals", proposals(&file.event)).await?;
        let mut parts = after.drafts[0].splitn(3, '/');
        let id = parts.next().ok_or("proposal")?;
        TaxId::parse(id).map_err(|e| e.to_string())?;
        let rule = parts.next().ok_or("rule")?;
        assert_ne!(rule, file.original_rule);
        assert_eq!(
            p,
            json!([{"id":id,"pack_sha256":self.first.digest,"rule_snapshot_hash":file.original_rule,"proposed_snapshot_hash":rule}])
        );
        let digest = jcs_sha256_hex(&after.batch()?).map_err(|e| e.to_string())?;
        let adjustment = json!({"eventId":file.event,"proposalId":id,"ruleSnapshotHash":rule,
            "liabilityDelta":{"minor":if credit{"-50"}else{"100"},"currency":"USD"}});
        let expected = json!({"baseSnapshotId":file.snapshot,"baseSnapshotSha256":digest,"adjustments":[adjustment]});
        assert_eq!(
            parts.next().ok_or("draft")?,
            canonicalize_jcs_string(&expected).map_err(|e| e.to_string())?
        );
        let cut = after
            .rules
            .iter()
            .filter_map(|s| s.rsplit('/').next()?.parse::<i64>().ok())
            .max()
            .ok_or("supersession")?;
        let source = if credit { BILL_DOCUMENT } else { DOCUMENT };
        let (old, new) = if credit {
            ("51", "101")
        } else {
            ("101", "201")
        };
        for (doc, at, minor) in [
            (source, cut - 1, old),
            (source, cut, new),
            (source, cut + 1, new),
            (LEFT, cut, if credit { "101" } else { "201" }),
            (EARLY, cut, if credit { "101" } else { "201" }),
        ] {
            let quote = read(
                "tax.quote",
                json!({"filingUnitId":file.unit,"sourceDocId":doc,"knowledgeCutoffAt":at}),
            )
            .await?;
            assert_eq!(
                quote["legs"][0]["tax"],
                json!({"minor":minor,"currency":"USD"})
            );
            if doc == source {
                assert_eq!(
                    quote["rule_snapshot_hash"],
                    if at >= cut { rule } else { &file.original_rule }
                );
            }
        }
        if credit {
            let current: Vec<_> = after
                .rules
                .iter()
                .filter(|s| s.ends_with(&format!("/{cut}/-")))
                .map(|s| s.split('/').take(3).collect::<Vec<_>>())
                .collect();
            assert_eq!(
                current,
                [
                    ["2020-01-01", "2026-03-07", "1"],
                    ["2026-03-07", "2026-03-08", "2"],
                    ["2026-03-08", "2026-04-01", "1"]
                ]
            );
        }
        Ok(())
    }
}

/// Compete for a fresh activation under one key or two, then race two fresh
/// keys against identical bytes. Discard the responses before restart.
pub async fn race(
    s: &Scenario,
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
) -> Result<(), String> {
    let keys = if s.future.is_some() {
        vec![("retry", "other")]
    } else {
        vec![("retry", "retry"), ("copy-a", "copy-b")]
    };
    let mut install = None;
    for (a, b) in keys {
        let (one, two) = futures_util::future::join(write(s.apply(a)), write(s.apply(b))).await;
        let ((id, first), (other, second)) = (one?, two?);
        TaxId::parse(&id).map_err(|e| e.to_string())?;
        assert_eq!(id, other);
        assert_eq!(u8::from(first) + u8::from(second), u8::from(a == b));
        if let Some(previous) = &install {
            assert_eq!(previous, &id);
        }
        install = Some(id);
    }
    Ok(())
}
