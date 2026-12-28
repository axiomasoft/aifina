//! `k >= 3` + `2 * max <= total` `i128` payroll anonymization with sticky fiscal-year routing
//! and fail-closed `AuditReadObligation` (`Δ1`) (`Access 02 §2.1–2.2`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorKind, OrgId, ProblemDetails, ulid::generate_id};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ability_catalog::SensitivityLevel;
use crate::pdp::SubjectSnapshot;
use crate::persona_registry::PersonaId;

/// Minimum distinct individuals required for non-rolled-up department payroll summary (`k >= 3`).
pub const MIN_K_ANONYMITY: usize = 3;

/// Individual payroll accrual row before `k >= 3` + `p%` disclosure aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayrollAccrualInput {
    /// Organization ID.
    pub org_id: OrgId,
    /// Fiscal year (sticky routing persists through Dec 31 of this year).
    pub fiscal_year: i32,
    /// Department / CFD (`dir_...`).
    pub direction_id: Option<String>,
    /// Cost account (`"20"`, `"25"`, `"26"`, `"44"`).
    pub cost_account: String,
    /// Distinct individual identifier (`pty_...` / `emp_...`).
    pub person_id: String,
    /// Gross accrual amount in minor units (`>= 0`).
    pub gross_minor: i64,
    /// Executive secret flag (always rolls up to `direction_id = None`).
    pub is_executive_secret: bool,
}

/// Aggregated payroll summary posting bucket (`SUMMARY`, zero PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayrollPostingBucket {
    /// Target direction (`None` when rolled up to company-wide overhead).
    pub direction_id: Option<String>,
    /// Target cost account (`"26"` when rolled up from a narrow department).
    pub cost_account: String,
    /// Distinct person count in this bucket.
    pub distinct_people: usize,
    /// Total gross minor units (`i128`, serialized strictly as decimal string on wire per L0 Law #1).
    #[serde(
        serialize_with = "serialize_i128_decimal",
        deserialize_with = "deserialize_i128_decimal"
    )]
    pub total_gross_minor: i128,
    /// Whether this bucket was rolled up by `k < 3`, `2*max > total`, executive secret, or sticky
    /// fiscal-year routing.
    pub rolled_up: bool,
}

fn serialize_i128_decimal<S: Serializer>(v: &i128, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

fn deserialize_i128_decimal<'de, D: Deserializer<'de>>(d: D) -> Result<i128, D::Error> {
    let raw = String::deserialize(d)?;
    raw.parse::<i128>().map_err(serde::de::Error::custom)
}

/// Sticky fiscal-year rollup state (`(org_id, fiscal_year, direction_id, cost_account)`).
#[derive(Debug, Default, Clone)]
pub struct StickyPayrollRouter {
    rolled_up_keys: BTreeSet<(String, i32, String, String)>,
}

fn disclosable(contributions: impl Iterator<Item = i128> + Clone) -> bool {
    let weights = contributions.filter(|v| *v != 0).map(i128::unsigned_abs);
    weights.clone().count() >= MIN_K_ANONYMITY
        && weights.clone().max().unwrap_or(0) <= weights.sum::<u128>() / 2
}

#[test]
fn assistant_metering_payroll_disclosure() {
    for (people, allowed) in [([1, 1, 0], false), ([6, 3, 1], false), ([5, 3, 2], true)] {
        assert_eq!(disclosable(people.into_iter()), allowed);
    }
}

impl StickyPayrollRouter {
    /// Aggregates payroll accruals per `(direction_id, cost_account)`, counting distinct people
    /// and aggregating gross per person using `i128` (`2 * max_gross > total_gross`).
    ///
    /// Once a `(direction_id, cost_account)` rolls up in `fiscal_year`, it stays sticky through
    /// year-end (`Dec 31` of `fiscal_year`) to defeat month-over-month subtraction attacks!
    pub fn aggregate_summary(&mut self, rows: &[PayrollAccrualInput]) -> Vec<PayrollPostingBucket> {
        self.summary_for_egress(rows).0
    }

    /// Return the routed buckets and whether every disclosed subtotal passes contributor protection.
    pub fn summary_for_egress(
        &mut self,
        rows: &[PayrollAccrualInput],
    ) -> (Vec<PayrollPostingBucket>, bool) {
        let mut allowed = true;
        type GroupKey = (String, i32, Option<String>, String);
        let mut grouped: BTreeMap<GroupKey, Vec<&PayrollAccrualInput>> = BTreeMap::new();
        for row in rows {
            grouped
                .entry((
                    row.org_id.as_str().to_owned(),
                    row.fiscal_year,
                    row.direction_id.clone(),
                    row.cost_account.clone(),
                ))
                .or_default()
                .push(row);
        }

        let mut company_buckets: BTreeMap<String, (BTreeMap<&str, i128>, i128, bool)> =
            BTreeMap::new();
        let mut dept_buckets: Vec<PayrollPostingBucket> = Vec::new();

        for ((org_str, year, dir_opt, cost_acc), items) in grouped {
            let mut per_person: BTreeMap<&str, i128> = BTreeMap::new();
            let mut has_exec_secret = false;
            for item in items {
                *per_person.entry(item.person_id.as_str()).or_insert(0) +=
                    i128::from(item.gross_minor);
                if item.is_executive_secret {
                    has_exec_secret = true;
                }
            }
            let distinct_people = per_person.len();
            let total_gross: i128 = per_person.values().copied().sum();
            let max_gross: i128 = per_person.values().copied().max().unwrap_or(0);

            let sticky_key = dir_opt
                .as_ref()
                .map(|d| (org_str.clone(), year, d.clone(), cost_acc.clone()));
            let already_sticky = sticky_key
                .as_ref()
                .is_some_and(|k| self.rolled_up_keys.contains(k));

            let violates_k = distinct_people < MIN_K_ANONYMITY;
            let violates_dominance = max_gross.saturating_mul(2) > total_gross;
            let must_rollup = dir_opt.is_none()
                || already_sticky
                || has_exec_secret
                || violates_k
                || violates_dominance;

            if must_rollup {
                if let Some(sk) = sticky_key {
                    self.rolled_up_keys.insert(sk);
                }
                let target_acc = if dir_opt.is_some() {
                    "26".to_owned()
                } else {
                    cost_acc
                };
                let entry = company_buckets.entry(target_acc).or_default();
                for (person, amount) in per_person {
                    *entry.0.entry(person).or_default() += amount;
                }
                entry.1 += total_gross;
                if dir_opt.is_some() {
                    entry.2 = true;
                }
            } else {
                allowed &= disclosable(per_person.values().copied());
                dept_buckets.push(PayrollPostingBucket {
                    direction_id: dir_opt,
                    cost_account: cost_acc,
                    distinct_people,
                    total_gross_minor: total_gross,
                    rolled_up: false,
                });
            }
        }

        for (acc, (people, total, rolled)) in company_buckets {
            allowed &= disclosable(people.values().copied());
            dept_buckets.push(PayrollPostingBucket {
                direction_id: None,
                cost_account: acc,
                distinct_people: people.len(),
                total_gross_minor: total,
                rolled_up: rolled,
            });
        }

        (dept_buckets, allowed)
    }
}

/// WORM audit entry inserted into `authz_read_audit` inside the same transaction as the read (`Δ1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadAuditEntry {
    /// Entry ULID.
    pub id: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// Authenticated user ID.
    pub user_id: String,
    /// Caller actor kind.
    pub actor_kind: ActorKind,
    /// Optional initiator user ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiator_user_id: Option<String>,
    /// Resource type.
    pub resource_type: String,
    /// Resource ID.
    pub resource_id: String,
    /// Sensitivity classification.
    pub sensitivity: SensitivityLevel,
    /// Timestamp (Unix epoch ms).
    pub occurred_at_ms: i64,
    /// Delivery channel (`flutter_ui`, `web_ui`, `rest_export`, `mcp_tool`).
    pub channel: String,
    /// Number of protected records/rows accessed.
    pub row_count: i64,
}

/// Transactional storage port for fail-closed `AuditReadObligation` (`Δ1`).
pub trait AuditReadTx {
    /// Inserts the WORM `authz_read_audit` row inside the open read/export transaction.
    fn insert_read_audit(&mut self, entry: &ReadAuditEntry) -> Result<(), ProblemDetails>;
    /// Commits the transaction BEFORE any protected byte is returned to caller.
    fn commit(self) -> Result<(), ProblemDetails>;
    /// Rolls back the transaction on failure.
    fn rollback(self);
}

/// Returns `true` iff `AuditReadObligation` (`Δ1`) is mandatory for this read/export.
#[must_use]
pub fn requires_audit_read(persona: PersonaId, sensitivity: SensitivityLevel) -> bool {
    sensitivity.requires_audit_read() || persona == PersonaId::ExternalAuditor
}

/// Executes a protected read or pre-committed export under `Δ1`:
/// inserts into `authz_read_audit` AND commits BEFORE releasing any protected result byte.
#[allow(clippy::too_many_arguments)]
pub fn execute_fail_closed_audited_read<Tx, T, F>(
    mut tx: Tx,
    snapshot: &SubjectSnapshot,
    initiator_user_id: Option<&str>,
    resource_type: &str,
    resource_id: &str,
    sensitivity: SensitivityLevel,
    channel: &str,
    occurred_at_ms: i64,
    read_fn: F,
) -> Result<T, ProblemDetails>
where
    Tx: AuditReadTx,
    F: FnOnce(&mut Tx) -> Result<(T, i64), ProblemDetails>,
{
    let (payload, row_count) = match read_fn(&mut tx) {
        Ok(res) => res,
        Err(err) => {
            tx.rollback();
            return Err(err);
        }
    };

    if requires_audit_read(snapshot.active_persona, sensitivity) {
        let entry = ReadAuditEntry {
            id: match generate_id("aud") {
                Ok(id) => id,
                Err(err) => {
                    tx.rollback();
                    return Err(err);
                }
            },
            org_id: snapshot.org_id.clone(),
            user_id: snapshot.user_id.clone(),
            actor_kind: snapshot.actor_kind,
            initiator_user_id: initiator_user_id.map(str::to_owned),
            resource_type: resource_type.to_owned(),
            resource_id: resource_id.to_owned(),
            sensitivity,
            occurred_at_ms,
            channel: channel.to_owned(),
            row_count,
        };
        if let Err(err) = tx.insert_read_audit(&entry) {
            tx.rollback();
            return Err(err);
        }
    }

    tx.commit()?;
    Ok(payload)
}
