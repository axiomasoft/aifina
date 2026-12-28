//! Structured statement facts resolved against the activated Russian pack.
use super::storage::{invalid, optional_row};
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::RawBankStatementEntry;
use aifina_tax::domain::pack::PackData;
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::categorizer::rule_engine::RuleFacts;

/// The KBK inventory from the activated archive's `catalogs/payroll_catalog.json`.
#[derive(serde::Deserialize)]
pub struct PayrollBudgetCodes {
    kbk: std::collections::BTreeMap<String, String>,
}

/// Resolve a KBK catalog row to its effective tax rule and chart role in the same pinned pack.
pub fn budget_account<'a>(
    pack: &'a PackData,
    payroll: &PayrollBudgetCodes,
    kbk: &str,
    day: BusinessDate,
) -> Option<&'a str> {
    if kbk.len() != 20 || !kbk.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if payroll.kbk.values().any(|code| code == kbk) {
        return Some(
            pack.accounts
                .get("pit_payable")
                .map_or("68.01", String::as_str),
        );
    }
    let code = pack.catalog_attrs.get("kbk")?.get(kbk)?.get("rule_code")?;
    let mut matching = pack.rules.iter().filter(|r| {
        &r.rule_code == code && r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)
    });
    let rule = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    pack.accounts.get(&rule.gl_role).map(String::as_str)
}

/// Resolve the pack's chart-specific transit role and retain confirmed budget classification.
pub fn statement_rules<'a>(
    pack: &'a PackData,
    payroll: &PayrollBudgetCodes,
    day: BusinessDate,
    kbk: Option<&str>,
    bank_account_code: &'a str,
) -> RuleFacts<'a> {
    RuleFacts {
        fx_transit_account: (bank_account_code
            == pack
                .accounts
                .get("fx_transit")
                .map_or("52.тр", String::as_str))
        .then_some(bank_account_code),
        budget_account: kbk.and_then(|k| budget_account(pack, payroll, k, day)),
        ..RuleFacts::default()
    }
}

// The release builder embeds the signed payroll inventory in the installed schedules.
impl PayrollBudgetCodes {
    fn installed(pack: &PackData) -> Result<Self, serde_json::Error> {
        #[derive(serde::Deserialize)]
        struct Bracket {
            kbk: String,
        }
        let mut kbk = std::collections::BTreeMap::new();
        for schedule in pack
            .catalog_attrs
            .get("payroll_pit_steps")
            .into_iter()
            .flat_map(|m| m.values())
        {
            if let Some(raw) = schedule.get("brackets") {
                for bracket in serde_json::from_str::<Vec<Bracket>>(raw)? {
                    kbk.insert(bracket.kbk.clone(), bracket.kbk);
                }
            }
        }
        Ok(Self { kbk })
    }
}

pub(super) async fn contract(
    db: &mut impl TaxStorePort,
    org: &str,
    entry: &RawBankStatementEntry,
    contract_id: Option<&PrefixedUlid>,
) -> Result<Option<String>, ProblemDetails> {
    let date = entry.booking_date.to_string();
    let currency = entry.amount.currency.as_str();
    Ok(
        if let Some(id) = contract_id
            && !entry.counterparty_inn.is_empty()
        {
            optional_row(db,"SELECT c.id FROM cat_contract c JOIN party_party p ON p.org_id=c.org_id AND p.id=c.party_id
                JOIN party_identifier i ON i.org_id=p.org_id AND i.party_id=p.id
                JOIN party_identifier_scheme s ON s.id=i.scheme_id AND s.scheme_key='ru.inn'
                WHERE c.org_id=$1 AND c.id=$2 AND c.is_active AND p.is_active AND NOT p.is_folder
                AND c.currency=$3 AND c.contract_date<=$4 AND i.value=$5 AND i.superseded_at IS NULL
                AND i.valid_from<=$6 AND (i.valid_to IS NULL OR i.valid_to>$6)",
                vec![org.into(),id.as_str().into(),currency.into(),date.as_str().into(),entry.counterparty_inn.as_str().into(),
                    entry.booking_date.to_utc_midnight_ms().map_err(invalid)?.into()]).await?.and_then(|mut r|r.remove("id"))
        } else {
            None
        },
    )
}

#[derive(Default)]
pub(super) struct Policy {
    pub(super) budget: Option<String>,
    pub(super) transit: Option<String>,
    pub(super) digest: Option<String>,
}

pub(super) async fn resolve(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    day: BusinessDate,
    kbk: Option<&str>,
    bank: Option<&str>,
) -> Result<Policy, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let date = day.to_string();
    let release = db
        .rows(
            "SELECT i.content_sha256,i.pack_data_jcs FROM tax_pack_install i
            JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id WHERE i.org_id=$1 AND i.tenant_id=$2
            AND i.status='ACTIVE' AND i.activated_at_ms IS NOT NULL AND j.iso_code='RU'
            AND i.pack_code=$3 AND j.valid_from<=$4 AND (j.valid_to IS NULL OR j.valid_to>$4)",
            vec![
                org.into(),
                ctx.tenant_id.as_str().into(),
                format!("pack.ru.vat.{}", day.inner().year()).into(),
                date.into(),
            ],
        )
        .await?;

    let [r] = release.as_slice() else {
        return Ok(Policy::default());
    };
    let pack: PackData = serde_json::from_str(&r["pack_data_jcs"]).map_err(invalid)?;
    let payroll = PayrollBudgetCodes::installed(&pack).map_err(invalid)?;
    let facts = statement_rules(&pack, &payroll, day, kbk, bank.unwrap_or_default());
    Ok(Policy {
        budget: facts.budget_account.map(str::to_owned),
        transit: facts
            .fx_transit_account
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        digest: Some(r["content_sha256"].to_owned()),
    })
}
