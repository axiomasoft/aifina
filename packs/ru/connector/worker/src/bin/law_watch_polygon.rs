//! Isolated stdin/stdout replay executable for law_watch_worker. The operator pins the
//! executable and supplies the reference population and its pre-change rule slices.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, TaxId, canonicalize_jcs_bytes};
use aifina_pack_ru_connector::law_watch::{NormChange, ProfileResult};
use aifina_parser_sandbox::atcp_archive::decode_archive;
use aifina_tax::{
    domain::{
        pack::Manifest,
        quote::{Basis, Leg, Rule, quote},
    },
    ports::contracts::InstallRequest,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Profile {
    profile: u16,
    region: String,
    date: BusinessDate,
    basis: Basis,
    doc_type: String,
    #[serde(default)]
    facts: BTreeMap<String, String>,
}
#[derive(Deserialize)]
struct Population {
    baseline_rules: Vec<Rule>,
    population: Vec<Profile>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    #[serde(borrow)]
    candidate: NormChange<'a>,
    candidate_sha256: String,
    bundle: InstallRequest,
    profiles: Population,
}

fn replay(p: &Profile, rules: &[Rule], code: &str) -> Result<([u8; 32], bool)> {
    let mut ids = BTreeMap::new();
    let mut names = BTreeMap::new();
    for r in rules
        .iter()
        .filter(|r| r.valid_from <= p.date && r.valid_to.is_none_or(|d| p.date < d))
    {
        let id = TaxId::from_parts(0, 0, u64::try_from(ids.len())?);
        names.insert(id.clone(), r.rule_code.as_str());
        ids.insert(id, r.clone());
    }
    let mut facts: BTreeMap<_, _> = p
        .facts
        .iter()
        .map(|(k, v)| (k.clone(), cel::Value::from(v.clone())))
        .collect();
    facts.extend([
        ("region".into(), p.region.clone().into()),
        ("doc_type".into(), p.doc_type.clone().into()),
        (
            "currency".into(),
            p.basis.amount.currency.to_string().into(),
        ),
        ("base_minor".into(), cel::Value::Int(p.basis.amount.minor)),
    ]);
    let q = quote(p.basis.clone(), p.date, &ids, &facts, || || false)?;
    let mut observed = BTreeMap::new();
    for Leg {
        rule_id,
        tag,
        gl_role,
        entry_kind,
        base,
        reporting_base,
        tax,
        reporting_tax,
    } in q.legs
    {
        let name = names.get(&rule_id).ok_or("unknown replay rule")?;
        if observed
            .insert(
                ((*name).to_owned(), tag),
                (
                    gl_role,
                    entry_kind,
                    base,
                    reporting_base,
                    tax,
                    reporting_tax,
                ),
            )
            .is_some()
        {
            return Err("duplicate observable".into());
        }
    }
    let applies = observed.keys().any(|(name, _)| name == code);
    let bytes = canonicalize_jcs_bytes(&observed.into_iter().collect::<Vec<_>>())?;
    Ok((Sha256::digest(bytes).into(), applies))
}

fn main() -> Result<()> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut buf)?;
    aifina_core::scan_json_strict(&buf)?;
    let value: serde_json::Value = serde_json::from_slice(&buf)?;
    let req = Request::deserialize(&value)?;
    let target = decode_archive(&req.bundle.archive, req.bundle.module.as_deref())?;
    let manifest: Manifest = serde_json::from_slice(&target.archive.manifest)?;
    if manifest.target_region_code.as_deref() != req.candidate.region {
        return Err("reviewed and signed territories differ".into());
    }
    let mut inventories = target
        .archive
        .files
        .iter()
        .filter(|(k, _)| k.rsplit('/').next() == Some("rules.json"));
    let (_, bytes) = inventories.next().ok_or("no signed rules")?;
    if inventories.next().is_some() {
        return Err("ambiguous rule inventory".into());
    }
    let changed: Vec<Rule> = serde_json::from_slice(bytes)?;
    if !changed.iter().any(|r| {
        r.rule_code == req.candidate.rule_code
            && r.valid_from == req.candidate.effective_on
            && req.candidate.replacement == format!("{}/{}", r.rate_num, r.rate_den)
    }) {
        return Err("signed rate differs from the independently reconstructed change".into());
    }
    let baseline = &req.profiles.baseline_rules;
    let revised = if manifest.pack_kind == "regional_overlay" {
        let mut combined: Vec<_> = baseline
            .iter()
            .filter(|r| !changed.iter().any(|c| c.rule_code == r.rule_code))
            .cloned()
            .collect();
        combined.extend(changed);
        combined
    } else if manifest.pack_kind == "federal_base" {
        changed
    } else {
        return Err("invalid signed pack kind".into());
    };
    let mut digest = [0; 32];
    hex::decode_to_slice(&req.candidate_sha256, &mut digest)?;
    if req.profiles.population.len() != 500 {
        return Err("reference population must have 500 profiles".into());
    }
    let mut report = Vec::new();
    for p in &req.profiles.population {
        let old = replay(p, baseline, req.candidate.rule_code)?.0;
        let (new, applied) = if manifest
            .target_region_code
            .as_ref()
            .is_none_or(|v| v == &p.region)
        {
            replay(p, &revised, req.candidate.rule_code)?
        } else {
            (old, false)
        };
        report.push(ProfileResult {
            profile: p.profile,
            region: &p.region,
            candidate_digest: digest,
            applied,
            baseline: old,
            revised: new,
        });
    }
    std::io::stdout().write_all(&canonicalize_jcs_bytes(&report)?)?;
    Ok(())
}
