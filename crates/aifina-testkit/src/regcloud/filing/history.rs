//! Independent filed bytes and correction provenance, including superseded installations.
use super::*;
use crate::tax_bundle::signing::sha;
use aifina_core::{CommandReceiptId, jcs_sha256_hex};

impl Scenario {
    pub(super) fn check_archive(
        &self,
        file: &Filed,
        before: &Audit,
        batch: &Value,
    ) -> Result<(), String> {
        let prefix = format!(
            "{}/READY_FOR_SIGN/FILED_LOCKED/{}/{}/",
            file.snapshot, self.first.digest, file.original_rule
        );
        let snapshot = before
            .archive
            .iter()
            .find_map(|r| r.strip_prefix(&prefix))
            .ok_or("filed snapshot")?;
        let [input, content, cutoff, payload]: [&str; 4] = snapshot
            .split('/')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "snapshot fields")?;
        let raw = canonicalize_jcs_string(batch).map_err(|e| e.to_string())?;
        assert!(before.archive.contains(&raw));
        assert_eq!(input, sha(raw.as_bytes()));
        assert!(cutoff.parse::<i64>().map_err(|e| e.to_string())? > 0);
        assert!(!payload.is_empty());
        assert_eq!(
            content,
            sha(&hex::decode(payload).map_err(|e| e.to_string())?)
        );
        let (id, result) = before
            .archive
            .iter()
            .find(|r| r.starts_with("cmd_"))
            .and_then(|r| r.split_once('/'))
            .ok_or("filing receipt")?;
        CommandReceiptId::parse(id).map_err(|e| e.to_string())?;
        let receipt =
            json!({"aggregateId":file.snapshot,"outcome":"ReadyForSign","contentSha256":content});
        assert_eq!(
            result,
            canonicalize_jcs_string(&receipt).map_err(|e| e.to_string())?
        );
        Ok(())
    }

    pub(crate) fn check_draft<'a>(
        &self,
        file: &Filed,
        after: &'a Audit,
        delta: &str,
    ) -> Result<(&'a str, &'a str), String> {
        let [row] = after.drafts.as_slice() else {
            return Err("expected one linked draft".into());
        };
        let [id, rule, draft, pack, digest, raw]: [&str; 6] = row
            .splitn(6, '/')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "draft fields")?;
        for key in [id, draft] {
            TaxId::parse(key).map_err(|e| e.to_string())?;
        }
        assert_ne!(draft, file.snapshot);
        assert_eq!(pack, self.next.digest);
        assert_eq!(rule == file.original_rule, delta == "0");
        let base = jcs_sha256_hex(&after.batch()?).map_err(|e| e.to_string())?;
        let adjustment = json!({"eventId":file.event,"proposalId":id,"ruleSnapshotHash":rule,
            "liabilityDelta":{"minor":delta,"currency":"USD"}});
        let expected = json!({"baseSnapshotId":file.snapshot,"baseSnapshotSha256":base,"adjustments":[adjustment]});
        assert_eq!(
            raw,
            canonicalize_jcs_string(&expected).map_err(|e| e.to_string())?
        );
        assert_eq!(digest, sha(raw.as_bytes()));
        Ok((id, rule))
    }

    pub(super) fn check_installs(&self, after: &Audit, credit: bool) -> Result<(), String> {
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
        Ok(())
    }
}
