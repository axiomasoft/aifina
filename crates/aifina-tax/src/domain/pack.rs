//! Typed data loaded from the signed manifest inventory.
use super::{
    cel::Predicate,
    quote::{Basis, Rule, quote, total},
};
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TaxId};
use semver::Version;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

/// Digest-checked untrusted content. Role verification is required before activation.
pub struct Archive {
    /// Exact ZIP bytes.
    pub bytes: Vec<u8>,
    /// Exact canonical manifest bytes.
    pub manifest: Vec<u8>,
    /// Detached signature.
    pub signature: Vec<u8>,
    /// Digest-checked inventory from the ZIP guard.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Optional separately delivered component.
    pub module: Option<Vec<u8>>,
}
/// Activation metadata signed by the manifest key.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// Jurisdiction-neutral package code.
    #[serde(alias = "pack_code")]
    pub pack_id: String,
    /// Semantic release.
    #[serde(alias = "semver")]
    pub version: Version,
    /// Minimum host version.
    #[serde(alias = "min_core_abi")]
    pub min_sdk_version: Version,
    /// Global jurisdiction code.
    pub jurisdiction: String,
    /// Entitlement channel.
    pub channel: String,
    /// Overlay or base.
    pub pack_kind: String,
    /// Slots opened by this release.
    #[serde(default)]
    pub extension_slots: BTreeSet<String>,
    /// Slots populated by an overlay.
    #[serde(default)]
    pub populated_slots: BTreeSet<String>,
    /// Required base release.
    pub parent_base_pack_id: Option<String>,
    /// Version range for the base.
    pub parent_base_version_range: Option<String>,
    /// Territory covered by a regional extension.
    pub target_region_code: Option<String>,
    /// Expected digest for an external component.
    #[serde(rename = "wasm_module_sha256")]
    pub wasm_module_sha256: Option<String>,
}

/// Signed onboarding and period definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    /// Natural key.
    pub code: String,
    /// Predicate over server turnover and jurisdiction.
    pub eligibility: String,
    /// Display name.
    pub name: String,
    /// Universal tax family.
    pub tax_family: String,
    /// Cash or accrual policy.
    pub accounting_basis: String,
    /// Credit treatment.
    pub deduction_mode: String,
    /// Filing frequency.
    pub filing_cadence: String,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Minor-unit scale.
    pub exponent: u8,
    /// CoA profile identifier.
    pub coa_profile: String,
    /// Threshold for the reporting window.
    pub threshold: Money,
    /// Rule whose threshold is tracked.
    pub threshold_rule: String,
}

/// One data-owned output form and its controls.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Form {
    /// Signed component procedure.
    pub procedure: String,
    /// Component format identifier.
    pub version: String,
    /// Signed XSD filename.
    pub schema: String,
    /// Section and line references to signed ledger tags.
    #[serde(default)]
    pub cells: BTreeMap<String, BTreeMap<String, String>>,
    /// Control codes and their boolean predicates.
    pub controls: BTreeMap<String, String>,
}
/// Normalized cache of the active pack's signed data.
#[derive(Serialize, Deserialize)]
pub struct PackData {
    /// Immutable base release used to resolve the overlay's component and catalogs.
    #[serde(default)]
    pub parent: Option<ParentPack>,
    /// Signed catalog attributes available to filing controls.
    #[serde(default)]
    pub catalog_attrs: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// Effective rule slices.
    pub rules: Vec<Rule>,
    /// Signed account role mapping.
    pub accounts: BTreeMap<String, String>,
    /// Eligibility templates.
    pub presets: Vec<Preset>,
    /// Return forms.
    pub forms: BTreeMap<String, Form>,
    /// Verified schema text by inventory name.
    pub schemas: BTreeMap<String, String>,
    /// Registry states used at provisioning.
    pub coverage: BTreeMap<String, Coverage>,
}
/// Pinned parent release of an activated regional extension.
#[derive(Serialize, Deserialize)]
pub struct ParentPack {
    /// Tenant-scoped immutable install row.
    pub install_id: TaxId,
    /// Digest of the signed base archive.
    pub digest: String,
    /// Digest of the base's optional companion.
    pub component_digest: Option<String>,
}
/// Signed coverage state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Coverage {
    /// No statutory introduction.
    VerifiedNotIntroduced,
    /// Signed active rate.
    VerifiedRateActive,
    /// Eligibility selects exemption.
    ConditionalExemption,
    /// Missing verified coverage.
    UnverifiedNoPackCoverage,
}
fn invalid(e: impl ToString) -> ProblemDetails {
    super::quote::invalid(e)
}
impl Archive {
    fn data<T: DeserializeOwned>(&self, name: &str) -> Result<T, ProblemDetails> {
        let mut files = self
            .files
            .iter()
            .filter(|(k, _)| k.rsplit('/').next() == Some(name));
        let (_, v) = files.next().ok_or_else(|| invalid(name))?;
        if files.next().is_some() {
            return Err(invalid("ambiguous data file"));
        }
        serde_json::from_slice(v).map_err(invalid)
    }
    fn optional_data<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, ProblemDetails> {
        if self
            .files
            .keys()
            .any(|k| k.rsplit('/').next() == Some(name))
        {
            self.data(name).map(Some)
        } else {
            Ok(None)
        }
    }
    /// Validate every signed program before opening a staging savepoint.
    pub fn parse(&self) -> Result<(Manifest, PackData), ProblemDetails> {
        let m: Manifest = serde_json::from_slice(&self.manifest).map_err(invalid)?;
        let mut data = PackData {
            catalog_attrs: self
                .optional_data("catalog_attributes.json")?
                .unwrap_or_default(),
            parent: None,
            rules: self.data("rules.json")?,
            accounts: self.data("coa_profile.json")?,
            presets: self.data("onboarding_presets.json")?,
            forms: self.data("report_mappings.json")?,
            coverage: self.data("coverage_registry.json")?,
            schemas: self
                .files
                .iter()
                .filter(|(k, _)| k.ends_with(".xsd"))
                .map(|(k, v)| {
                    Ok((
                        k.clone(),
                        std::str::from_utf8(v).map_err(invalid)?.to_owned(),
                    ))
                })
                .collect::<Result<_, ProblemDetails>>()?,
        };
        let controls: BTreeMap<String, BTreeMap<String, String>> = self
            .optional_data("control_ratios.json")?
            .unwrap_or_default();
        for (code, extra) in controls {
            let form = data
                .forms
                .get_mut(&code)
                .ok_or_else(|| invalid("unknown control form"))?;
            for (id, expr) in extra {
                if form.controls.insert(id, expr).is_some() {
                    return Err(invalid("duplicate control code"));
                }
            }
        }
        Self::validate_data(&data)?;
        Ok((m, data))
    }
    /// Merge a signed regional rule slice into the immutable parent catalogs.
    pub fn compose(
        &self,
        manifest: &Manifest,
        mut base: PackData,
        parent: ParentPack,
    ) -> Result<PackData, ProblemDetails> {
        let region = manifest
            .target_region_code
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("missing overlay territory"))?;
        let rules: Vec<Rule> = self.data("rules.json")?;
        let mut coverage: BTreeMap<String, Coverage> = self.data("coverage_registry.json")?;
        if !self.files.keys().all(|n| {
            n.starts_with("golden_tests/")
                || matches!(
                    n.rsplit('/').next(),
                    Some("rules.json" | "coverage_registry.json")
                )
        }) || coverage.len() != 1
            || !coverage.contains_key(region)
            || rules
                .iter()
                .any(|r| !manifest.populated_slots.contains(&r.rule_code))
        {
            return Err(ProblemDetails::from_code(
                "aifina.tax.overlay_slot_unauthorized",
                "overlay data exceeds its signed rule slots or territory",
            )
            .with_status(422));
        }
        let replaced = rules
            .iter()
            .map(|r| r.rule_code.as_str())
            .collect::<BTreeSet<_>>();
        base.rules
            .retain(|r| !replaced.contains(r.rule_code.as_str()));
        base.rules.extend(rules);
        base.coverage.append(&mut coverage);
        base.parent = Some(parent);
        Self::validate_data(&base)?;
        Ok(base)
    }
    fn validate_data(data: &PackData) -> Result<(), ProblemDetails> {
        for r in &data.rules {
            r.validate()?;
            if !data.accounts.contains_key(&r.gl_role) {
                return Err(invalid("missing CoA role"));
            }
        }
        for p in &data.presets {
            Predicate::compile(&p.eligibility).map_err(super::cel::RuleError::problem)?;
            if p.exponent > 6 || p.currency != p.threshold.currency || p.threshold.minor <= 0 {
                return Err(invalid("invalid threshold"));
            }
        }
        for f in data.forms.values() {
            if !data.schemas.contains_key(&f.schema) {
                return Err(invalid("missing return XSD"));
            }
            for expr in f.controls.values() {
                Predicate::compile(expr).map_err(super::cel::RuleError::problem)?;
            }
        }
        Ok(())
    }
    /// Exercise all embedded vectors against the same rule calculator and XSD worker as production.
    pub fn golden(
        &self,
        rules: &BTreeMap<TaxId, Rule>,
        validate: &impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
    ) -> Result<(), ProblemDetails> {
        #[derive(Deserialize)]
        struct Vector {
            basis: Basis,
            date: BusinessDate,
            expected: Money,
            doc_type: String,
            schema: Option<String>,
            xml: Option<String>,
        }
        let mut count = 0;
        for (_, bytes) in self
            .files
            .iter()
            .filter(|(k, _)| k.starts_with("golden_tests/"))
        {
            for v in serde_json::from_slice::<Vec<Vector>>(bytes).map_err(invalid)? {
                count += 1;
                let active = rules
                    .iter()
                    .filter(|(_, r)| {
                        r.valid_from <= v.date && r.valid_to.is_none_or(|d| v.date < d)
                    })
                    .map(|(k, r)| (k.clone(), r.clone()))
                    .collect();
                let facts = BTreeMap::from([
                    ("base_minor".into(), cel::Value::Int(v.basis.amount.minor)),
                    (
                        "currency".into(),
                        v.basis.amount.currency.to_string().into(),
                    ),
                    ("doc_type".into(), v.doc_type.into()),
                ]);
                let q = quote(v.basis, v.date, &active, &facts, || || false)?;
                if total(v.expected.currency, q.legs.iter().map(|l| l.tax))? != v.expected {
                    return Err(invalid("golden amount differs"));
                }
                match (v.schema, v.xml) {
                    (Some(s), Some(xml)) => validate(
                        &s,
                        std::str::from_utf8(
                            self.files
                                .get(&s)
                                .ok_or_else(|| invalid("missing golden schema"))?,
                        )
                        .map_err(invalid)?,
                        xml.as_bytes(),
                    )?,
                    (None, None) => (),
                    _ => return Err(invalid("golden XML and XSD must be paired")),
                }
            }
        }
        if count == 0 {
            return Err(invalid("no golden vectors"));
        }
        Ok(())
    }
}
