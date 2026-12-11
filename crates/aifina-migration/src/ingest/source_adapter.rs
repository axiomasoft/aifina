//! Common tenant-scoped staging projection. Custody bytes stay with the caller.
use aifina_core::{CurrencyCode, Money, PrefixedUlid, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_xml_xsd::{XmlXsdError, enterprise_data_stream::EnterpriseRecord};
use serde::{Deserialize, Serialize};

use crate::OsvBalanceRow;

/// Donor infobase arrangement attested in the extraction manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DonorTopology {
    /// Accounting and operational data share a single donor.
    AccountingSingle,
    /// Data originates from multiple linked donors.
    CompositeMultiBase,
    /// Only operational registers are available.
    OperationalOnly,
}

/// Verified archive member to deliver directly from custody to the PII vault.
#[derive(Debug, PartialEq, Eq)]
pub struct PiiArchiveRoute {
    /// Exact member path in the verified source archive.
    pub path: String,
    /// Expected digest for the byte handoff.
    pub sha256: String,
    /// Verified number of private records.
    pub rows: u64,
}

/// One privacy-safe staging row.
#[derive(Debug, PartialEq, Eq)]
pub struct ImpRow {
    /// RFC 8785 bytes with source coordinates and optional normalized amount.
    pub raw: Vec<u8>,
    /// Canonical source fingerprint, independent of input and batch order.
    pub dedup_hash: String,
}

/// Trial balance amounts projected onto the wire in functional currency.
#[derive(Clone, Copy, Serialize)]
pub(super) struct BalanceAmounts {
    opening: [Money; 2],
    turnover: [Money; 2],
    closing: [Money; 2],
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum StagedAmounts {
    Document {
        amount: Money,
    },
    Balance {
        account: Option<String>,
        analytical: bool,
        balances: BalanceAmounts,
    },
    Empty {},
}

/// Contiguous staging chunk in donor order.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct ImpBatch {
    rows: Vec<ImpRow>,
}

impl ImpBatch {
    /// At most 500 staging rows.
    pub fn rows(&self) -> &[ImpRow] {
        &self.rows
    }
}

/// Complete import projection for the caller's tenant.
#[derive(Debug)]
pub struct NormalizedImport {
    /// Validated organization PK for all staging rows.
    pub org_id: PrefixedUlid,
    /// Declared donor topology.
    pub topology: DonorTopology,
    /// Persistence-ready chunks.
    pub batches: Vec<ImpBatch>,
    /// Exact trial balance for reconciliation.
    pub osv: Vec<OsvBalanceRow>,
    /// Catalogs and documents for downstream application mapping.
    pub objects: Vec<EnterpriseRecord>,
    /// Private sources routed outside staging.
    pub pii: Vec<PiiArchiveRoute>,
    /// Manifest status for each declared AFmig role.
    pub adapter_status: std::collections::BTreeMap<String, String>,
}

pub(super) fn invalid(message: &str) -> XmlXsdError {
    XmlXsdError::AfmigContainerInvalid(message.into())
}

impl NormalizedImport {
    pub(super) fn new(org: &PrefixedUlid, topology: DonorTopology) -> Result<Self, XmlXsdError> {
        if org.prefix() != "org" {
            return Err(invalid("expected organization id"));
        }
        Ok(Self {
            org_id: org.clone(),
            topology,
            batches: vec![],
            osv: vec![],
            objects: vec![],
            pii: vec![],
            adapter_status: Default::default(),
        })
    }

    pub(super) fn stage_osv(
        &mut self,
        location: (&str, usize),
        row: OsvBalanceRow,
        source_detail: &impl Serialize,
    ) -> Result<(), XmlXsdError> {
        let money =
            |v| Money::new(v, CurrencyCode::RUB).map_err(|_| invalid("OSV balance out of range"));
        let balances = BalanceAmounts {
            opening: [
                money(row.opening_debit_minor)?,
                money(row.opening_credit_minor)?,
            ],
            turnover: [
                money(row.turnover_debit_minor)?,
                money(row.turnover_credit_minor)?,
            ],
            closing: [
                money(row.closing_debit_minor)?,
                money(row.closing_credit_minor)?,
            ],
        };
        let identity = (&row.account, &row.subconto, &balances, source_detail);
        self.stage(
            "CONTROL_OSV",
            location,
            &identity,
            &StagedAmounts::Balance {
                account: crate::mapper::ai_coa_mapper::prompt_code(&row.account)
                    .then(|| row.account.clone()),
                analytical: !row.subconto.is_empty(),
                balances,
            },
        )?;
        self.osv.push(row);
        Ok(())
    }

    pub(super) fn stage(
        &mut self,
        role: &str,
        location: (&str, usize),
        content: &impl Serialize,
        amounts: &StagedAmounts,
    ) -> Result<(), XmlXsdError> {
        #[derive(Serialize)]
        struct Projection<'a> {
            role: &'a str,
            source: &'a str,
            ordinal: usize,
            fingerprint: &'a str,
            #[serde(flatten)]
            amounts: &'a StagedAmounts,
        }
        let dedup_hash = jcs_sha256_hex(&(self.org_id.as_str(), role, content))
            .map_err(|_| invalid("invalid canonical source record"))?;
        let raw = canonicalize_jcs_bytes(&Projection {
            role,
            source: location.0,
            ordinal: location.1,
            fingerprint: &dedup_hash,
            amounts,
        })
        .map_err(|_| invalid("invalid staging row"))?;
        let batch = match self.batches.last_mut() {
            Some(batch) if batch.rows.len() < 500 => batch,
            _ => self.batches.push_mut(ImpBatch::default()),
        };
        batch.rows.push(ImpRow { raw, dedup_hash });
        Ok(())
    }
}

/// Pure channel adapter. No database or vault writes occur during normalization.
pub trait MigrationSourceAdapter {
    /// Verify the source and build a tenant-scoped projection atomically.
    fn normalize(&self, org: &PrefixedUlid) -> Result<NormalizedImport, XmlXsdError>;
}
