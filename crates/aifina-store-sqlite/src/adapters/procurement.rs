//! Procurement ingress on a single authorized financial writer.
use super::{
    ru_vat::SqliteVatDriver, settlement::SqliteSettlementRepository, tax::transaction::Transaction,
};
use crate::standalone_db_opener::verify_foreign_keys_barrier;
use aifina_bridges::{
    procurement::{Fact, Profile},
    sibling::{deal::invalid, denied, unavailable},
};
use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use aifina_ledger::ports::settlement::SettlementRepository;
use aifina_pack_ru_connector::{
    procurement::{self, ProcurementTransaction},
    vat::{dispatch_dto::RuVatDispatchPort, sql_repo::SqlRuVatRepo},
};
use aifina_ports::{CommandEnvelope, FileCustodyPort, XsdValidator};
use aifina_tax::ports::TaxStorePort;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
type Result<T> = std::result::Result<T, ProblemDetails>;
/// Command exclusive to the signed procurement endpoint.
pub const COMMAND: &str = "procurement.contract.apply";
/// Contract-specific settings supplied by the signing-key authority.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contract {
    contract: PrefixedUlid,
    article: PrefixedUlid,
    direction: PrefixedUlid,
    filing_unit: TaxId,
    profile: Profile,
}
/// Request-bound principal, digest, contract and production evidence services.
#[derive(Clone)]
pub struct Admission {
    ctx: TenantCtx,
    system: String,
    digest: String,
    contract: Contract,
    /// Org-scoped evidence vault.
    pub custody: Arc<dyn FileCustodyPort>,
    /// Offline schema validator.
    pub validator: Arc<dyn XsdValidator>,
}
impl Admission {
    /// Bind the already verified request to the exact accounting configuration.
    pub fn signed(
        ctx: &TenantCtx,
        system: &str,
        body: &[u8],
        contract: Contract,
        custody: Arc<dyn FileCustodyPort>,
        validator: Arc<dyn XsdValidator>,
    ) -> Result<Self> {
        if !ctx
            .visible_direction_ids
            .split(',')
            .any(|d| d == "*" || d == contract.direction.as_str())
        {
            return Err(denied());
        }
        let body: serde_json::Value = serde_json::from_slice(body).map_err(invalid)?;
        Ok(Self {
            ctx: ctx.clone(),
            system: system.into(),
            digest: jcs_sha256_hex(&body).map_err(invalid)?,
            contract,
            custody,
            validator,
        })
    }
    /// Fingerprint used by the borrowed settlement writer.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}
/// Authorize the current contract and atomically post or replay its signed event.
pub async fn prepare(
    repo: &mut impl ProcurementTransaction,
    a: &Admission,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<(procurement::Coordinates, procurement::Milestone)> {
    let ctx = repo.tenant_ctx().clone();
    if ctx != a.ctx
        || ctx.actor_kind != ActorKind::Service
        || cmd.command_key != COMMAND
        || jcs_sha256_hex(&cmd.payload).map_err(invalid)? != a.digest
    {
        return Err(denied());
    }
    let f = Fact::parse(&canonicalize_jcs_bytes(&cmd.payload).map_err(invalid)?)?;
    let (org, c) = (ctx.org_id.as_str(), &a.contract);
    let mut db = repo.data();
    db.lock(org, &f.contract_uuid).await?;
    let rows=db.rows("SELECT l.id,c.party_id FROM core_organization o JOIN ext_identity_link l ON l.org_id=o.id JOIN cat_contract c ON c.org_id=l.org_id AND c.id=l.internal_id
        WHERE o.id=$1 AND o.tenant_account_id=$2 AND o.deleted_at IS NULL AND o.write_fence_state='ACTIVE' AND l.external_system=$3 AND l.external_id=$4 AND l.entity_kind='contract' AND c.id=$5 AND c.is_active AND c.currency='RUB' AND COALESCE(l.valid_from,l.created_at)<=$6 AND (l.valid_to IS NULL OR l.valid_to>$6)",
        vec![org.into(),ctx.tenant_id.as_str().into(),a.system.as_str().into(),f.contract_uuid.as_str().into(),c.contract.as_str().into(),now.into()]).await?;
    let [link] = rows.as_slice() else {
        return Err(denied());
    };
    let coordinates=serde_json::from_value(json!({"externalUuid":f.contract_uuid,"identity":link["id"],"contract":c.contract,"party":link["party_id"],"date":f.effective_on,"article":c.article,"direction":c.direction,"filingUnit":c.filing_unit})).map_err(invalid)?;
    let account = if let (Some(n), Some(b)) = (&f.special_account_number, &f.bank_bic) {
        let rows=db.rows("SELECT id FROM bnk_account WHERE org_id=$1 AND account_20=$2 AND bik_9=$3 AND currency_code='RUB'",[org,n,b].map(Into::into).into()).await?;
        let [account] = rows.as_slice() else {
            return Err(invalid("unresolved special bank account"));
        };
        Some(account["id"].clone())
    } else {
        None
    };
    let event = f.normalize(&c.profile, account.as_deref())?;
    Ok((coordinates, event))
}
impl ProcurementTransaction for SqliteSettlementRepository<'_> {
    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }
    fn settlement_for_account(&mut self, cash_code: &str) -> impl SettlementRepository {
        let mut repo = Self::new(
            self.conn,
            self.ctx,
            self.now_ms,
            self.request_hash.clone(),
            self.idempotency_key,
        );
        repo.statutory_cash_override = Some(cash_code.to_owned());
        repo
    }
    fn vat_books(&mut self) -> impl RuVatDispatchPort {
        SqlRuVatRepo(SqliteVatDriver::with_ctx(
            self.conn,
            self.ctx,
            self.idempotency_key,
        ))
    }
}
/// Borrow the fenced native settlement writer for the duration of this transaction.
pub fn local_repository<'a>(
    tx: &'a crate::standalone_db_opener::LocalImmediateTx,
    ctx: &'a TenantCtx,
    now: i64,
    digest: &str,
    key: &'a str,
) -> Result<impl ProcurementTransaction + 'a> {
    let conn = tx.conn().map_err(unavailable)?;
    verify_foreign_keys_barrier(conn).map_err(unavailable)?;
    Ok(SqliteSettlementRepository::new(
        conn,
        ctx,
        now,
        digest.into(),
        key,
    ))
}
