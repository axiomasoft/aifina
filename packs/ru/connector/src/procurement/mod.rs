//! Normalized procurement milestones applied on the admitted writer transaction.
mod posting;
pub use posting::receive_advance;
#[cfg(test)]
mod smoke;

use crate::{
    RuVatPackConfig,
    upd_503_ukd_502::{self as xml, SellerTitle, invalid},
    vat::{self, RuAdvanceVat76Coordinator, dispatch_dto::RuVatDispatchPort},
};
use ProcurementTransaction as Writer;
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid,
    ProblemDetails, RationalRate, RoundingMode, TaxId, canonicalize_jcs_string,
};
use aifina_docs::model::{BuyerAcceptCode, PrimaryDocument};
use aifina_ledger::application::settlement_allocation_engine::SettlementAllocationEngine;
use aifina_ledger::application::settlement_commands::SettlementConfig;
use aifina_ledger::domain::{dimensions::ExtraDimTypeCode, settlement::ContractLockKey};
use aifina_ledger::ports::settlement::SettlementRepository;
use aifina_ports::{CustodyBlobRef, DualDbSqlTx, FileCustodyPort, XsdValidator};
use aifina_tax::{domain::pack::PackData, ports::TaxStorePort};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

type ResultOf<T> = Result<T, ProblemDetails>;

/// Adapters borrow the same fenced writer. The account-specific settlement view overrides
/// only the cash role in its read projection for this receipt.
pub trait ProcurementTransaction: SettlementRepository {
    /// Query or update procurement records on the same connection.
    fn data(&mut self) -> impl TaxStorePort;
    /// Bind the statutory cash role for the verified bank account in this view.
    fn settlement_for_account(&mut self, cash_code: &str) -> impl SettlementRepository;
    /// Register invoices against the sealed settlement and tax evidence.
    fn vat_books(&mut self) -> impl RuVatDispatchPort;
}

use aifina_pack_ru_bank::treasury_shield::Terms;
#[derive(Deserialize)]
enum Security {
    Cash,
    Issued,
    Received,
}
/// Identity and server-resolved accounting dimensions of the normalized fact.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coordinates {
    external_uuid: String,
    identity: PrefixedUlid,
    contract: PrefixedUlid,
    party: PartyId,
    date: BusinessDate,
    article: PrefixedUlid,
    direction: PrefixedUlid,
    filing_unit: TaxId,
}
#[derive(Deserialize)]
/// Identifies the recorded settlement and the issued advance invoice.
pub struct Receipt {
    statement: PrefixedUlid,
    document: DocumentId,
    invoice_number: String,
}
#[derive(Deserialize)]
struct Acceptance {
    original: CustodyBlobRef,
    document: PrimaryDocument,
    title: SellerTitle,
}
/// The signature admission binds the supplied digest to the original event.
#[derive(Deserialize)]
pub struct Milestone(Event);
#[derive(Deserialize)]
enum Event {
    Bid(Terms, Security),
    Award(Terms, Option<Receipt>),
    Acceptance(Box<Acceptance>),
}
fn conflict() -> ProblemDetails {
    let code = "aifina.procurement.milestone_conflict";
    ProblemDetails::from_code(code, "Conflicting milestone").with_status(409)
}
struct Policy {
    vat: RuVatPackConfig,
    rate: RationalRate,
    digest: String,
}
fn advance_rate(pack: &PackData, day: BusinessDate, code: &str) -> ResultOf<RationalRate> {
    let rules = pack.rules.iter().filter(|r| {
        r.rule_code == code && r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)
    });
    let mut rules = rules.filter(|r| r.rounding_mode == RoundingMode::HalfUp);
    let (Some(r), None) = (rules.next(), rules.next()) else {
        return Err(invalid("expected one dated VAT rule"));
    };
    RationalRate::new(r.rate_num, r.rate_den).map_err(invalid)
}
impl Policy {
    async fn load(tx: &mut impl Writer, date: BusinessDate, now: i64) -> ResultOf<Self> {
        let org = tx.org_id();
        let tenant = tx.tenant_ctx().tenant_id.clone();
        let r=tx.data().rows("SELECT i.pack_data_jcs,i.manifest_jcs,i.content_sha256 FROM tax_pack_install i JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id WHERE i.org_id=$1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE' AND i.activated_at_ms<=$2 AND i.tenant_id=$3 ORDER BY i.installed_at_ms DESC,i.id DESC LIMIT 1",vec![org.as_str().into(),now.into(),tenant.as_str().into()]).await?.pop().ok_or_else(||invalid("missing active VAT release"))?;
        let data: PackData = serde_json::from_str(&r["pack_data_jcs"]).map_err(invalid)?;
        let attrs = data
            .catalog_attrs
            .get("procurement_year")
            .and_then(|a| a.get(&date.inner().year().to_string()))
            .ok_or_else(|| invalid("missing dated procurement policy"))?
            .clone();
        let rate = advance_rate(
            &data,
            date,
            attrs.get("advance_rule").map_or("", String::as_str),
        )?;
        let mut vat =
            RuVatPackConfig::from_installed_pack_data(&r["pack_data_jcs"], &r["manifest_jcs"])?;
        vat.coa_profile.extend(attrs);
        let digest = r["content_sha256"].clone();
        Ok(Self { vat, rate, digest })
    }
}
async fn terms(
    tx: &mut impl Writer,
    c: &Coordinates,
    t: &Terms,
    status: &str,
    p: &Policy,
    now: i64,
) -> ResultOf<()> {
    t.validate(p.vat.coa_code("articles")?)?;
    let ctx = tx.tenant_ctx().clone();
    if let Some(id) = &t.account_id {
        tx.data().lock(ctx.org_id.as_str(), id.as_str()).await?;
    }
    let changed=tx.data().execute("INSERT INTO procurement_contract(org_id,id,tenant_id,external_uuid,local_contract_id,regime,mode,role,registry_number,igk_code,account_id,currency_code,contract_total_minor,advance_target_minor,bid_security_minor,allowlist_jcs,effective_on,updated_at_ms,status)
        SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,''),'RUB',$12,$13,$14,$15,$16,$17,$18 FROM ext_identity_link l JOIN cat_contract c ON c.org_id=l.org_id AND c.id=l.internal_id
        WHERE l.org_id=$1 AND l.id=$2 AND l.external_id=$4 AND l.internal_id=$5 AND COALESCE(l.valid_from,l.created_at)<=$17 AND (l.valid_to IS NULL OR l.valid_to>$17) AND c.party_id=$19 AND c.is_active AND c.currency='RUB' AND (c.igk_code IS NULL OR c.igk_code=$10)
        ON CONFLICT(org_id,id) DO UPDATE SET account_id=excluded.account_id,allowlist_jcs=excluded.allowlist_jcs,status=excluded.status,updated_at_ms=excluded.updated_at_ms,effective_on=excluded.effective_on
        WHERE procurement_contract.status='BID_LOCKED' AND procurement_contract.igk_code=excluded.igk_code AND procurement_contract.local_contract_id=excluded.local_contract_id AND procurement_contract.contract_total_minor=excluded.contract_total_minor AND procurement_contract.external_uuid=excluded.external_uuid AND procurement_contract.registry_number=excluded.registry_number AND procurement_contract.advance_target_minor=excluded.advance_target_minor AND procurement_contract.bid_security_minor=excluded.bid_security_minor AND procurement_contract.mode=excluded.mode AND procurement_contract.role=excluded.role AND procurement_contract.regime=excluded.regime AND procurement_contract.effective_on<=excluded.effective_on",
        vec![ctx.org_id.as_str().into(),c.identity.as_str().into(),ctx.tenant_id.as_str().into(),c.external_uuid.as_str().into(),c.contract.as_str().into(),t.regime.as_str().into(),t.mode.as_str().into(),t.role.as_str().into(),t.registry_number.as_str().into(),t.igk.as_str().into(),t.account_id.as_ref().map_or("",|i|i.as_str()).into(),t.total.minor.into(),t.advance_target.minor.into(),t.bid_security.minor.into(),canonicalize_jcs_string(&t.grants).map_err(invalid)?.into(),c.date.to_string().into(),now.into(),status.into(),c.party.as_str().into()]).await?;
    if changed != 1 {
        return Err(conflict());
    }
    let keys = [ctx.org_id.as_str(), c.contract.as_str(), &t.igk];
    let sql = "UPDATE cat_contract SET igk_code=$3 WHERE org_id=$1 AND id=$2 AND igk_code IS NULL";
    tx.data().execute(sql, keys.map(Into::into).into()).await?;
    Ok(())
}

impl Coordinates {
    async fn lock(&self, tx: &mut impl Writer) -> ResultOf<()> {
        tx.verify_scope_ownership(&self.party, &self.contract, None)
            .await?;
        let key = ContractLockKey {
            org_id: tx.org_id(),
            party_id: self.party.clone(),
            contract_id: self.contract.clone(),
        };
        tx.lock_contracts(&[key.canonical_string()]).await
    }
}
/// Apply on the caller's transaction. Any failure rolls back the milestone and all ledger effects.
pub async fn apply(
    tx: &mut impl Writer,
    c: &Coordinates,
    event: Milestone,
    digest: &[u8; 32],
    custody: &dyn FileCustodyPort,
    xsd: &dyn XsdValidator,
    now: i64,
) -> ResultOf<String> {
    aifina_bridges::sibling::uuid_v7(&c.external_uuid)?;
    let digest = hex::encode(digest);
    let org = tx.org_id();
    c.lock(tx).await?;
    let kind = match &event.0 {
        Event::Bid(..) => "BID_SECURITY_LOCKED",
        Event::Award(..) => "CONTRACT_AWARDED",
        Event::Acceptance(_) => "EIS_ACCEPTANCE_SIGNED",
    };
    let log=tx.data().rows("SELECT l.digest,l.event_kind,l.result_jcs,p.id,p.external_uuid,p.local_contract_id FROM procurement_event_log l JOIN procurement_contract p ON p.org_id=l.org_id AND p.id=l.contract_id WHERE l.org_id=$1 AND (l.digest=$2 OR (l.contract_id=$3 AND l.event_kind=$4))",vec![org.as_str().into(),digest.as_str().into(),c.identity.as_str().into(),kind.into()]).await?;
    if let Some(r) = log.first() {
        if r["digest"] != digest
            || r["id"] != c.identity.as_str()
            || r["event_kind"] != kind
            || r["external_uuid"] != c.external_uuid
            || r["local_contract_id"] != c.contract.as_str()
        {
            return Err(conflict());
        }
        return Ok(r["result_jcs"].clone());
    }
    let policy = Policy::load(tx, c.date, now).await?;
    let mut title_ref = None;
    let entry = match event.0 {
        Event::Bid(t, kind) => {
            terms(tx, c, &t, "BID_LOCKED", &policy, now).await?;
            let purpose = posting::Purpose::Security(kind);
            Some(posting::commit(tx, c, &policy, purpose, t.bid_security, now).await?)
        }
        Event::Award(t, source) => {
            terms(tx, c, &t, "ACTIVE_EXECUTION", &policy, now).await?;
            if let Some(r) = source {
                Some(receive_advance(tx, c, &r, now).await?)
            } else {
                None
            }
        }
        Event::Acceptance(eis) => {
            let (entry, blob) = posting::accept(tx, c, &policy, *eis, (custody, xsd), now).await?;
            title_ref = Some(blob);
            Some(entry)
        }
    };
    let result=canonicalize_jcs_string(&json!({"contractId":c.identity,"eventKind":kind,"entryId":entry,"sellerTitle":title_ref,"packSha256":policy.digest})).map_err(invalid)?;
    tx.data().execute("INSERT INTO procurement_event_log(org_id,id,contract_id,event_kind,digest,recorded_at_ms,result_jcs,posting_entry_id) VALUES($1,$2,$3,$4,$5,$6,$7,NULLIF($8,''))",vec![org.as_str().into(),PrefixedUlid::generate("evt").map_err(invalid)?.as_str().into(),c.identity.as_str().into(),kind.into(),digest.as_str().into(),now.into(),result.as_str().into(),entry.as_ref().map_or("",|i|i.as_str()).into()]).await?;
    Ok(result)
}
