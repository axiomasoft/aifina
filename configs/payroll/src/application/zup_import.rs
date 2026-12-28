//! Idempotent external 1C:ZUP 3.1 `ОтражениеЗарплатыВБухучете` importer (`payroll.zup.import_reflection`).

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};

use crate::application::gen_hr_id;
use crate::domain::payroll_err;
use crate::ports::{
    PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting,
};

/// One accrual/contribution/PIT line from external 1C:ZUP 3.1 (L0 `Money` wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ZupReflectionLine {
    /// Person ULID.
    pub person_id: PrefixedUlid,
    /// Employment ULID.
    pub employment_id: PrefixedUlid,
    /// Cost account (`20.01`, `25.01`, `26`, `44.01`).
    pub cost_account_code: String,
    /// Wage accrual (`cost -> 70.01`).
    pub wage: Money,
    /// Social contributions (`cost -> 69.09`).
    #[serde(default)]
    pub social_contrib: Option<Money>,
    /// Trauma contributions (`cost -> 69.11`).
    #[serde(default)]
    pub trauma_contrib: Option<Money>,
    /// Withheld PIT (`70.01 -> 68.01`).
    #[serde(default)]
    pub pit_withheld: Option<Money>,
    /// Optional direction ID.
    #[serde(default)]
    pub direction_id: Option<PrefixedUlid>,
    /// Optional article ID.
    #[serde(default)]
    pub article_id: Option<PrefixedUlid>,
}

/// Command `payroll.zup.import_reflection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportZupReflectionCommand {
    /// Source system (`1C_ZUP_31`).
    pub source_system: String,
    /// External document reference.
    pub document_ref: String,
    /// Document version (`>= 1`).
    pub document_version: i64,
    /// Posting month (`YYYY-MM`).
    pub period_month: String,
    /// Posting date.
    pub occurred_on: BusinessDate,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Structured lines (JSON mode).
    #[serde(default)]
    pub lines: Vec<ZupReflectionLine>,
    /// Optional XML payload.
    #[serde(default)]
    pub xml_payload: Option<String>,
}

/// Receipt returned by `payroll.zup.import_reflection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportZupReflectionReceipt {
    /// Canonical dedup key (`source:doc_ref:vN`).
    pub import_key: String,
    /// Canonical JCS SHA-256 digest.
    pub digest_sha256: String,
    /// True iff already imported with same digest.
    pub already_imported: bool,
    /// Sealed sensitive journal entry IDs.
    pub entry_ids: Vec<JournalEntryId>,
}

/// Parses `<Line .../>` / `<Строка .../>` reflection XML via `quick-xml`.
pub fn parse_zup_reflection_xml(
    xml: &str,
    currency: CurrencyCode,
) -> Result<Vec<ZupReflectionLine>, ProblemDetails> {
    use quick_xml::{Reader, events::Event};
    let (mut r, mut out) = (Reader::from_str(xml), Vec::new());
    let bad = |m: String| payroll_err("aifina.payroll.invalid_zup_xml", m, 422);
    loop {
        match r.read_event() {
            Ok(Event::Empty(e) | Event::Start(e)) => {
                let raw = e.name();
                let n = String::from_utf8_lossy(raw.as_ref());
                if n != "Line" && n != "Строка" {
                    continue;
                }
                let mut a = std::collections::BTreeMap::new();
                for at in e.attributes() {
                    let at = at.map_err(|e| bad(e.to_string()))?;
                    a.insert(
                        String::from_utf8_lossy(at.key.as_ref()).into_owned(),
                        String::from_utf8_lossy(at.value.as_ref()).into_owned(),
                    );
                }
                let req = |k: &str| {
                    a.get(k)
                        .cloned()
                        .ok_or_else(|| bad(format!("missing `{k}`")))
                };
                let num = |k: &str| {
                    a.get(k)
                        .map_or(Ok(0), |v| v.parse::<i64>().map_err(|e| bad(e.to_string())))
                };
                let uid = |k: &str| {
                    a.get(k)
                        .map(|s| PrefixedUlid::parse(s))
                        .transpose()
                        .map_err(|e| bad(e.to_string()))
                };
                let mk_m = |v: i64| Money::new(v, currency).map_err(|e| bad(e.to_string()));
                let opt_m = |k: &str| -> Result<Option<Money>, ProblemDetails> {
                    let v = num(k)?;
                    if v == 0 { Ok(None) } else { Ok(Some(mk_m(v)?)) }
                };
                out.push(ZupReflectionLine {
                    person_id: PrefixedUlid::parse(&req("personId")?)
                        .map_err(|e| bad(e.to_string()))?,
                    employment_id: PrefixedUlid::parse(&req("employmentId")?)
                        .map_err(|e| bad(e.to_string()))?,
                    cost_account_code: req("costAccountCode")?,
                    wage: mk_m(num("wageMinor")?)?,
                    social_contrib: opt_m("socialContribMinor")?,
                    trauma_contrib: opt_m("traumaContribMinor")?,
                    pit_withheld: opt_m("pitWithheldMinor")?,
                    direction_id: uid("directionId")?,
                    article_id: uid("articleId")?,
                });
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(bad(e.to_string())),
            _ => {}
        }
    }
    Ok(out)
}

/// Executes idempotent `payroll.zup.import_reflection`.
pub async fn import_zup_reflection<R: PayrollRepo>(
    repo: &mut R,
    cmd: ImportZupReflectionCommand,
    now: i64,
) -> Result<ImportZupReflectionReceipt, ProblemDetails> {
    if cmd.source_system.trim().is_empty()
        || cmd.document_ref.trim().is_empty()
        || cmd.document_version < 1
    {
        return Err(payroll_err(
            "aifina.payroll.invalid_zup_import",
            "invalid header",
            422,
        ));
    }
    let lines = match &cmd.xml_payload {
        Some(x) => parse_zup_reflection_xml(x, cmd.currency)?,
        None => cmd.lines.clone(),
    };
    if lines.is_empty() {
        return Err(payroll_err(
            "aifina.payroll.invalid_zup_import",
            "empty lines",
            422,
        ));
    }
    let key = format!(
        "{}:{}:v{}",
        cmd.source_system.trim(),
        cmd.document_ref.trim(),
        cmd.document_version
    );
    let dig = jcs_sha256_hex(&(&cmd.period_month, cmd.occurred_on, cmd.currency, &lines))
        .map_err(|e| payroll_err("aifina.payroll.zup_hash_failed", e.to_string(), 500))?;
    if let PayrollRepoAnswer::OptString(Some(prev)) = repo
        .query(PayrollRepoQuery::FindImportDigest(key.clone()))
        .await?
    {
        if prev == dig {
            return Ok(ImportZupReflectionReceipt {
                import_key: key,
                digest_sha256: dig,
                already_imported: true,
                entry_ids: Vec::new(),
            });
        }
        return Err(payroll_err(
            "aifina.payroll.zup_import_digest_conflict",
            "ERR_ZUP_IMPORT_CONFLICT",
            409,
        ));
    }
    let mut entry_ids = Vec::new();
    for (i, ln) in lines.iter().enumerate() {
        if !matches!(
            ln.cost_account_code.as_str(),
            "20.01" | "25.01" | "26" | "44.01"
        ) {
            return Err(payroll_err(
                "aifina.payroll.invalid_cost_account",
                "bad cost account",
                422,
            ));
        }
        let cq = PayrollRepoQuery::HasReflectionConflict {
            person_id: ln.person_id.clone(),
            month: cmd.period_month.clone(),
            is_zup: true,
        };
        if matches!(repo.query(cq).await?, PayrollRepoAnswer::Bool(true)) {
            return Err(payroll_err(
                "aifina.payroll.duplicate_reflection_source",
                "ERR_PAY_DOUBLE_REFLECTION",
                409,
            ));
        }
        let opt_minor = |m: Option<Money>| -> Result<i64, ProblemDetails> {
            let Some(v) = m else { return Ok(0) };
            if v.currency != cmd.currency {
                return Err(payroll_err(
                    "aifina.payroll.currency_mismatch",
                    "ZUP line currency mismatch",
                    422,
                ));
            }
            Ok(v.minor)
        };
        if ln.wage.currency != cmd.currency {
            return Err(payroll_err(
                "aifina.payroll.currency_mismatch",
                "ZUP wage currency mismatch",
                422,
            ));
        }
        let social_m = opt_minor(ln.social_contrib)?;
        let trauma_m = opt_minor(ln.trauma_contrib)?;
        let pit_m = opt_minor(ln.pit_withheld)?;
        let mut primary = None;
        for (dr, cr, amt, tag) in [
            (
                ln.cost_account_code.as_str(),
                "70.01",
                ln.wage.minor,
                "ZUP wage",
            ),
            (
                ln.cost_account_code.as_str(),
                "69.09",
                social_m,
                "ZUP social",
            ),
            (
                ln.cost_account_code.as_str(),
                "69.11",
                trauma_m,
                "ZUP trauma",
            ),
            ("70.01", "68.01", pit_m, "ZUP PIT"),
        ] {
            if amt <= 0 {
                continue;
            }
            let p = SensitivePayrollPosting {
                occurred_on: cmd.occurred_on,
                currency: cmd.currency,
                debit_account_code: dr.into(),
                credit_account_code: cr.into(),
                amount_minor: amt,
                direction_id: ln.direction_id.clone(),
                article_id: ln.article_id.clone(),
                party_id: None,
                contract_id: None,
                description: format!("{tag} {key}"),
            };
            if let PayrollRepoReceipt::Entry(id) = repo
                .mutate(PayrollRepoMutation::PostSensitiveEntry(p), now)
                .await?
            {
                primary.get_or_insert_with(|| id.clone());
                entry_ids.push(id);
            }
        }
        let row = PayCalcRegisterRecord {
            id: gen_hr_id("pcr")?,
            person_id: ln.person_id.clone(),
            employment_id: ln.employment_id.clone(),
            direction_id: ln.direction_id.clone(),
            in_period_month: cmd.period_month.clone(),
            for_period_month: cmd.period_month.clone(),
            for_start_date: cmd.occurred_on,
            for_end_date: cmd.occurred_on,
            component_class: "LUMP_SUM".into(),
            component_code: "ZUP_IMPORT".into(),
            priority_band: 60,
            pit_income_code: "2000".into(),
            pit_base_group: "RES_MAIN_5STEP".into(),
            is_retro_delta: false,
            retro_reason: None,
            is_superseded: false,
            displaces_entry_id: None,
            worked_days_milli: 0,
            amount_minor: ln.wage.minor,
            is_sensitive_entry: true,
            source_import_key: Some(if i == 0 {
                key.clone()
            } else {
                format!("{key}#{i}")
            }),
            source_import_digest: Some(dig.clone()),
            posted_entry_id: primary,
        };
        repo.mutate(PayrollRepoMutation::InsertPayRegisterRow(row), now)
            .await?;
    }
    Ok(ImportZupReflectionReceipt {
        import_key: key,
        digest_sha256: dig,
        already_imported: false,
        entry_ids,
    })
}
