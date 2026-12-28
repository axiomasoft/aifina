//! Deterministic account lookup and a closed, metadata-only AI proposal boundary.
use std::collections::BTreeMap;

use aifina_core::{ActorId, OrgId, PrefixedUlid, canonicalize_jcs_string};
use serde::Serialize;
use thiserror::Error;

/// FSBU statement classification of the donor and destination account.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, serde::Deserialize)]
pub enum EconomicClass {
    /// Current asset.
    CurrentAsset,
    /// Non-current asset.
    NoncurrentAsset,
    /// Current liability.
    CurrentLiability,
    /// Long-term liability.
    NoncurrentLiability,
    /// Equity.
    Equity,
    /// Income.
    Income,
    /// Expense.
    Expense,
    /// Memorandum accounts outside the balance sheet.
    OffBalance,
    /// Mixed asset/liability presentation.
    ActivePassive,
}

/// Mapping reviewed for a particular migration run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountMapping {
    /// Owner of the run and its installed account pack.
    pub org: OrgId,
    /// Migration run identity.
    pub run: PrefixedUlid,
    /// Original code.
    pub source: String,
    /// Postable account from the installed chart.
    pub target: String,
    /// Donor economic classification.
    pub from_class: EconomicClass,
    /// Target economic classification.
    pub to_class: EconomicClass,
}

/// Evidence of a specific, human-approved mapping supplied by the confirmation boundary.
pub struct ConfirmationPackage {
    /// Authenticated reviewer of this decision.
    pub reviewer: ActorId,
    /// Exact mapping the reviewer approved, including both classes and run scope.
    pub approved: AccountMapping,
}

/// Review status. Only a scoped decision can release an AI proposal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MappingStatus {
    /// Exact match in the organization's verified chart.
    Deterministic,
    /// AI suggestion awaiting review.
    ProposedDraft,
    /// Mapping and class transition explicitly confirmed.
    Confirmed,
}

/// Project only a recognized dimension type. Donor values cannot enter this type.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubcontoType {
    /// Counterparty reference.
    Party,
    /// Contract reference.
    Contract,
    /// Goods or materials reference.
    Item,
    /// Warehouse reference.
    Warehouse,
    /// Fixed asset reference.
    Asset,
    /// Other donor-defined dimension.
    Other,
}

/// Mapper rejects unknown targets, excessive AI tiers and invalid account codes.
#[derive(Debug, Error)]
#[error("invalid migration account mapping")]
pub struct MappingError;

/// Account codes allowed to leave the migration boundary. No free-form suffixes or long identifiers.
pub(crate) fn prompt_code(code: &str) -> bool {
    let mut parts = code.split('.');
    let main = parts.next().unwrap_or_default();
    (2..=3).contains(&main.len())
        && main.bytes().all(|c| c.is_ascii_digit())
        && code.len() <= 10
        && parts.all(|s| {
            (1..=2).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit())
                || matches!(s, "АВ" | "ВА" | "НА" | "Т" | "О")
        })
}

/// 94n and installed .atcp role bindings. Inputs are supplied by the verified pack loader.
pub struct AiCoaMapper<'a> {
    aliases: BTreeMap<String, String>,
    chart: &'a BTreeMap<String, EconomicClass>,
}

/// A candidate and its origin are inseparable when deciding whether it may post.
pub struct MappingDecision {
    mapping: AccountMapping,
    status: MappingStatus,
}

impl MappingDecision {
    /// Read the metadata which a confirmation package must match exactly.
    pub fn mapping(&self) -> &AccountMapping {
        &self.mapping
    }
    /// Current review state.
    pub fn status(&self) -> MappingStatus {
        self.status
    }
    /// Bind an authenticated approval to this exact decision.
    pub fn confirm(mut self, approval: &ConfirmationPackage) -> Result<Self, MappingError> {
        if self.mapping != approval.approved {
            return Err(MappingError);
        }
        self.status = MappingStatus::Confirmed;
        Ok(self)
    }
    /// Enforce FSBU classification before releasing either deterministic or suggested mappings.
    pub fn class_approved(&self) -> bool {
        // The broad current-asset group includes both stock and cash. Moving between
        // these statement lines requires explicit review even within that group.
        let source = self.mapping.source.split('.').next();
        let target = self.mapping.target.split('.').next();
        let stock_to_cash = matches!(source, Some("10" | "41" | "43" | "45"))
            && matches!(target, Some("50" | "51" | "52"));
        self.status == MappingStatus::Confirmed
            || (self.mapping.from_class == self.mapping.to_class && !stock_to_cash)
    }
    /// Unconfirmed proposals and class changes are quarantined at opening.
    pub fn posting_code(&self) -> Option<&str> {
        (self.status != MappingStatus::ProposedDraft && self.class_approved())
            .then_some(self.mapping.target.as_str())
    }
}

impl<'a> AiCoaMapper<'a> {
    /// Join the 94n and installed .atcp role-to-code profiles. Ambiguous source codes require review.
    pub fn from_profiles(
        donor: &BTreeMap<String, String>,
        installed: &BTreeMap<String, String>,
        chart: &'a BTreeMap<String, EconomicClass>,
    ) -> Result<Self, MappingError> {
        let mut aliases = BTreeMap::new();
        for (role, source) in donor {
            if let Some(target) = installed.get(role) {
                if !chart.contains_key(target) {
                    return Err(MappingError);
                }
                if aliases
                    .insert(source.clone(), target.clone())
                    .is_some_and(|prior| prior != *target)
                {
                    return Err(MappingError);
                }
            }
        }
        Ok(Self { aliases, chart })
    }
    /// Prefer a verified role binding, then an exact postable chart code, then an AI suggestion.
    pub fn map(
        &self,
        org: &OrgId,
        run: &PrefixedUlid,
        source: &str,
        from_class: EconomicClass,
        suggested_code: Option<&str>,
    ) -> Result<MappingDecision, MappingError> {
        let (target, status) = if let Some(target) = self.aliases.get(source) {
            (target.as_str(), MappingStatus::Deterministic)
        } else if self.chart.contains_key(source) {
            (source, MappingStatus::Deterministic)
        } else {
            (
                suggested_code.ok_or(MappingError)?,
                MappingStatus::ProposedDraft,
            )
        };
        let to_class = *self.chart.get(target).ok_or(MappingError)?;
        Ok(MappingDecision {
            mapping: AccountMapping {
                org: org.clone(),
                run: run.clone(),
                source: source.into(),
                target: target.into(),
                from_class,
                to_class,
            },
            status,
        })
    }

    /// Build JCS using a constrained code, a recognized accounting name and dimension *types*.
    /// Custom names (including private donor labels) are omitted.
    pub fn prompt(
        tier: u8,
        code: &str,
        name: &str,
        subconto_types: &[SubcontoType],
    ) -> Result<String, MappingError> {
        if tier > 1 || !prompt_code(code) {
            return Err(MappingError);
        }
        #[derive(Serialize)]
        struct Prompt<'a> {
            code: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            subconto_types: &'a [SubcontoType],
        }
        let name = match name {
            "Материалы"
            | "Товары"
            | "Касса"
            | "Основные средства"
            | "Расчетные счета"
            | "Расчеты с покупателями и заказчиками"
            | "Расчеты с поставщиками и подрядчиками" => {
                Some(name)
            }
            _ => None,
        };
        canonicalize_jcs_string(&Prompt {
            code,
            name,
            subconto_types,
        })
        .map_err(|_| MappingError)
    }
}
