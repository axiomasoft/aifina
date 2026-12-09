//! Evaluate the complete tax control group from a signed ATCP inventory.
use aifina_core::ProblemDetails;
use aifina_parser_sandbox::atcp_archive::read_pack;
use aifina_tax::domain::cel::{Aggregates, Predicate, RuleError};
use cel::Value;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const RULE_FILE: &str = "rules/month_close_mc16_mc26_cel.json";

/// Integer pack inputs grouped by the source record or period they describe.
pub type TaxControls = BTreeMap<String, BTreeMap<String, i64>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub transit_days: u16,
    pub acquiring_days: u32,
    pub supplier_days: u32,
    pub limitations_days: u32,
    pub capex_days: u32,
    pub flux_percent: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    currency_exponent: u8,
    policy: Policy,
    required_facts: BTreeSet<String>,
    rules: BTreeMap<String, String>,
}

/// Prepared once per installed pack. Each expression returns true when its control passes.
pub struct MonthCloseRules {
    currency_exponent: u8,
    pub(super) policy: Policy,
    required_facts: BTreeSet<String>,
    predicates: Vec<(String, Predicate)>,
}

fn invalid(reason: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.copilot.invalid_month_close_rules",
        reason.to_string(),
    )
    .with_status(422)
}

impl MonthCloseRules {
    /// Load the installed release using its publisher-authorized signing key.
    /// Pack selection, freshness and publisher key resolution belong to the installer.
    pub fn from_signed_pack(
        bytes: &[u8],
        publisher: &VerifyingKey,
    ) -> Result<Self, ProblemDetails> {
        let archive = read_pack(bytes)?;
        let signature = Signature::from_slice(&archive.signature).map_err(invalid)?;
        publisher
            .verify_strict(&archive.manifest, &signature)
            .map_err(invalid)?;
        let data = archive
            .files
            .get(RULE_FILE)
            .ok_or_else(|| invalid(RULE_FILE))?;
        let file: RuleFile = serde_json::from_slice(data).map_err(invalid)?;
        let mut programs = Vec::with_capacity(11);
        if file.rules.len() != 11 {
            return Err(invalid("expected MC-16 through MC-26"));
        }
        for number in 16..=26 {
            let code = format!("MC-{number}");
            let source = file.rules.get(&code).ok_or_else(|| invalid(&code))?;
            programs.push((
                code,
                Predicate::compile(source).map_err(RuleError::problem)?,
            ));
        }
        Ok(Self {
            policy: file.policy,
            required_facts: file.required_facts,
            currency_exponent: file.currency_exponent,
            predicates: programs,
        })
    }

    pub(super) fn failed<'a>(
        &'a self,
        inputs: &BTreeMap<String, i64>,
        unapplied_receivable: bool,
    ) -> Result<Vec<&'a str>, ProblemDetails> {
        if let Some(key) = self
            .required_facts
            .iter()
            .find(|k| !inputs.contains_key(*k))
        {
            return Err(invalid(format!("missing required month-close fact {key}")));
        }
        let mut facts: BTreeMap<_, _> = inputs
            .iter()
            .map(|(key, n)| (key.clone(), Value::Int(*n)))
            .collect();
        facts.insert(
            "has_unapplied_receivable".into(),
            Value::Int(i64::from(unapplied_receivable)),
        );
        let aggregates = Arc::new(Aggregates::default());
        let mut failed = Vec::new();
        for (code, predicate) in &self.predicates {
            if !predicate
                .evaluate(&facts, aggregates.clone(), self.currency_exponent, || {
                    || false
                })
                .map_err(RuleError::problem)?
            {
                failed.push(code.as_str());
            }
        }
        Ok(failed)
    }
}
