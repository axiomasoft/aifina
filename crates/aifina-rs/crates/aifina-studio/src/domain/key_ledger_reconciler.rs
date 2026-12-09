//! Reconcile persistent UUIDv7 IR identities against the submitted declaration tree.
use crate::domain::invalid;
use aifina_core::ProblemDetails;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum State {
    Active,
    DualWritePromoting,
    DeprecatedReadonly,
    RetiredTombstone,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    kind: String,
    symbol: String,
    parent_uid: Option<String>,
    state: State,
    promotion: Option<Promotion>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotion {
    physical_table_name: String,
}

/// Historical and live identities in axioma.ir.keys.v2, decoded after schema validation.
#[derive(Deserialize)]
pub struct IrKeyLedger {
    schema: String,
    entries: BTreeMap<String, Entry>,
}

/// Derive a bounded SQL name from the immutable module key and UUIDv7 suffix.
pub fn physical_name(module: &str, uid: &str) -> Result<String, ProblemDetails> {
    let bytes = uid.as_bytes();
    if bytes.len() != 36
        || bytes[14] != b'7'
        || !matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        || !bytes.iter().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(b)
            }
        })
    {
        return Err(invalid("Expected UUIDv7"));
    }
    if module.is_empty()
        || !module
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.'))
    {
        return Err(invalid("Invalid module key"));
    }
    Ok(format!(
        "plg_{}_{}",
        module[..module.len().min(46)].replace('.', "_"),
        &uid[28..]
    ))
}

const KINDS: &[(&str, &str)] = &[
    ("catalogs", "catalog"),
    ("documents", "document"),
    ("lineCollections", "line_collection"),
    ("fields", "field"),
    ("headerFields", "field"),
    ("postingRules", "posting_rule"),
    ("proCodeHooks", "hook"),
    ("accumulationRegisters", "accumulation_register"),
    ("infoRegisters", "info_register"),
    ("calculationRegisters", "calculation_register"),
    ("reports", "report"),
    ("roles", "role"),
    ("pages", "page"),
    ("scenarios", "scenario"),
];

impl IrKeyLedger {
    pub(crate) fn reconcile(
        &self,
        bundle: &Value,
        previous: Option<&Self>,
    ) -> Result<(), ProblemDetails> {
        if self.schema != "axioma.ir.keys.v2" {
            return Err(invalid("Invalid key ledger version"));
        }
        for (uid, old) in previous.into_iter().flat_map(|l| &l.entries) {
            let new = self
                .entries
                .get(uid)
                .ok_or_else(|| invalid("Historical identity removed"))?;
            if new.kind != old.kind {
                return Err(super::ir_problem("IR_KIND_CHANGE_REQUIRES_NEW_UID"));
            }
            if new.state < old.state
                && !(old.state == State::DualWritePromoting && new.state == State::Active)
            {
                return Err(invalid("Invalid IR lifecycle transition"));
            }
            if old.parent_uid != new.parent_uid {
                return Err(invalid("IR identity moved between parents"));
            }
        }
        let mut found = BTreeSet::new();
        let mut pending = vec![(bundle, None)];
        while let Some((parent, parent_uid)) = pending.pop() {
            for &(collection, kind) in KINDS {
                for node in parent[collection].as_array().into_iter().flatten() {
                    let uid = node[if kind == "hook" { "hookUid" } else { "irUid" }]
                        .as_str()
                        .ok_or_else(|| invalid("Missing IR uid"))?;
                    let entry = self
                        .entries
                        .get(uid)
                        .ok_or_else(|| invalid("Declaration absent from key ledger"))?;
                    if entry.kind != kind {
                        return Err(super::ir_problem("IR_KIND_CHANGE_REQUIRES_NEW_UID"));
                    }
                    if entry.state == State::RetiredTombstone
                        || !found.insert(uid)
                        || entry.parent_uid.as_deref() != parent_uid
                        || node["key"].as_str().is_some_and(|s| s != entry.symbol)
                    {
                        return Err(invalid("IR ledger declaration mismatch"));
                    }
                    pending.push((node, Some(uid)));
                }
            }
        }
        let mut symbols = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (uid, entry) in &self.entries {
            if entry
                .parent_uid
                .as_ref()
                .is_some_and(|p| !self.entries.contains_key(p))
                || (entry.state != State::RetiredTombstone
                    && (!found.contains(uid.as_str())
                        || !symbols.insert((&entry.parent_uid, &entry.kind, &entry.symbol))))
            {
                return Err(invalid("IR key ledger is not bijective"));
            }
            let name = physical_name(
                bundle["moduleKey"]
                    .as_str()
                    .ok_or_else(|| invalid("Missing moduleKey"))?,
                uid,
            )?;
            if entry
                .promotion
                .as_ref()
                .is_some_and(|p| p.physical_table_name != name)
                || (entry.promotion.is_some() && !names.insert(name))
            {
                return Err(invalid("Invalid or colliding physical table name"));
            }
        }
        Ok(())
    }
}
