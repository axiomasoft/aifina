//! Persistent SQLite implementations of master-data directory and custom catalog ports.

use std::collections::BTreeMap;

use aifina_sdk_domain::ids::{AccountId, CatalogEntryId, ContractId, ItemSkuId, WarehouseId};
use aifina_sdk_domain::{
    AccountKind, AccountPlanPort, AccountRecord, CatalogEntry, CatalogQuery, ContractRecord,
    CurrencyRatePort, CurrencyRateRecord, CustomCatalogPort, DirectionRecord, OrgBankAccount,
    OrgDirectoryPort, OrgRecord, OrgSigner, PartyDirectoryPort, PartyKind, PartyRecord,
    StockBalanceRow, StockCatalogPort, StockItemRecord, WarehouseRecord,
};
use erp_sdk_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PageRequest, PageResponse, PartyId, ProblemDetails,
    QtyMicro, RationalRate, TenantCtx,
};
use erp_sdk_ports::BoxFuture;
use rusqlite::{OptionalExtension, params};

use super::{SqliteSdkStore, json_err, paginate, sql_err};

fn parse_org_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OrgRecord> {
    let org_id_s: String = r.get(0)?;
    let name: String = r.get(1)?;
    let cur_s: String = r.get(2)?;
    let parent_s: Option<String> = r.get(3)?;
    let active: i64 = r.get(4)?;
    let tax_code: Option<String> = r.get(5)?;
    let legal_address: Option<String> = r.get(6)?;
    let tax_regime_code: Option<String> = r.get(7)?;
    let policy_s: String = r.get(8)?;
    let banks_s: String = r.get(9)?;
    let signers_s: String = r.get(10)?;
    let version: i64 = r.get(11)?;
    let is_demo: i64 = r.get(12)?;

    let to_sql = |e: String| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(std::io::Error::other(e)));
    let org_id = OrgId::parse(&org_id_s).map_err(|e| to_sql(e.to_string()))?;
    let base_currency = CurrencyCode::parse(&cur_s).map_err(|e| to_sql(e.to_string()))?;
    let parent_org_id = match parent_s {
        Some(s) => Some(OrgId::parse(&s).map_err(|e| to_sql(e.to_string()))?),
        None => None,
    };
    let accounting_policy: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(&policy_s).map_err(|e| to_sql(e.to_string()))?;
    let bank_accounts: Vec<OrgBankAccount> =
        serde_json::from_str(&banks_s).map_err(|e| to_sql(e.to_string()))?;
    let signers: Vec<OrgSigner> =
        serde_json::from_str(&signers_s).map_err(|e| to_sql(e.to_string()))?;

    Ok(OrgRecord {
        org_id,
        name,
        base_currency,
        parent_org_id,
        active: active != 0,
        tax_code,
        legal_address,
        tax_regime_code,
        accounting_policy,
        bank_accounts,
        signers,
        version: u64::try_from(version).unwrap_or(0),
        is_demo: is_demo != 0,
    })
}

impl OrgDirectoryPort for SqliteSdkStore {
    fn get_org<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Option<OrgRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT org_id, name, base_currency, parent_org_id, active, tax_code,
                        legal_address, tax_regime_code, accounting_policy_json,
                        bank_accounts_json, signers_json, version, is_demo
                 FROM sdk_orgs WHERE tenant_id = ?1 AND org_id = ?2",
                params![ctx.tenant_id.as_str(), org_id.as_str()],
                parse_org_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn list_orgs<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<OrgRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT org_id, name, base_currency, parent_org_id, active, tax_code,
                            legal_address, tax_regime_code, accounting_policy_json,
                            bank_accounts_json, signers_json, version, is_demo
                     FROM sdk_orgs WHERE tenant_id = ?1 ORDER BY org_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.tenant_id.as_str()], parse_org_row)
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn list_directions<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<DirectionRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT direction_id, title, active FROM sdk_directions
                     WHERE org_id = ?1 ORDER BY direction_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], |r| {
                    Ok(DirectionRecord {
                        direction_id: r.get(0)?,
                        title: r.get(1)?,
                        active: r.get::<_, i64>(2)? != 0,
                    })
                })
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn upsert_org<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        mut org: OrgRecord,
    ) -> BoxFuture<'a, Result<OrgRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let prev_version: Option<i64> = conn
                .query_row(
                    "SELECT version FROM sdk_orgs WHERE tenant_id = ?1 AND org_id = ?2",
                    params![ctx.tenant_id.as_str(), org.org_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let next_version = prev_version
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.org.version_overflow", "org version overflow")
                })?;
            org.version = next_version;
            let version_i64 = i64::try_from(next_version).map_err(|_| {
                ProblemDetails::from_code("aifina.org.version_overflow", "org version exceeds i64")
            })?;
            conn.execute(
                "INSERT INTO sdk_orgs (
                    tenant_id, org_id, name, base_currency, parent_org_id, active,
                    tax_code, legal_address, tax_regime_code, accounting_policy_json,
                    bank_accounts_json, signers_json, version, is_demo
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(tenant_id, org_id) DO UPDATE SET
                    name = excluded.name,
                    base_currency = excluded.base_currency,
                    parent_org_id = excluded.parent_org_id,
                    active = excluded.active,
                    tax_code = excluded.tax_code,
                    legal_address = excluded.legal_address,
                    tax_regime_code = excluded.tax_regime_code,
                    accounting_policy_json = excluded.accounting_policy_json,
                    bank_accounts_json = excluded.bank_accounts_json,
                    signers_json = excluded.signers_json,
                    version = excluded.version,
                    is_demo = excluded.is_demo",
                params![
                    ctx.tenant_id.as_str(),
                    org.org_id.as_str(),
                    org.name,
                    org.base_currency.as_str(),
                    org.parent_org_id.as_ref().map(OrgId::as_str),
                    i64::from(org.active),
                    org.tax_code,
                    org.legal_address,
                    org.tax_regime_code,
                    serde_json::to_string(&org.accounting_policy).map_err(json_err)?,
                    serde_json::to_string(&org.bank_accounts).map_err(json_err)?,
                    serde_json::to_string(&org.signers).map_err(json_err)?,
                    version_i64,
                    i64::from(org.is_demo),
                ],
            )
            .map_err(sql_err)?;
            Ok(org)
        })
    }

    fn upsert_direction<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        direction: DirectionRecord,
    ) -> BoxFuture<'a, Result<DirectionRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_directions (org_id, direction_id, title, active)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(org_id, direction_id) DO UPDATE SET
                    title = excluded.title,
                    active = excluded.active",
                params![
                    ctx.org_id.as_str(),
                    direction.direction_id,
                    direction.title,
                    i64::from(direction.active),
                ],
            )
            .map_err(sql_err)?;
            Ok(direction)
        })
    }
}

fn to_sql_conv(e: impl ToString) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(e.to_string())),
    )
}

fn parse_party_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PartyRecord> {
    let id_s: String = r.get(0)?;
    let kind_s: String = r.get(1)?;
    let name: String = r.get(2)?;
    let tax_code: Option<String> = r.get(3)?;
    let cur_s: String = r.get(4)?;
    let active: i64 = r.get(5)?;
    let kind: PartyKind = serde_json::from_str(&kind_s).map_err(to_sql_conv)?;
    Ok(PartyRecord {
        party_id: PartyId::parse(&id_s).map_err(to_sql_conv)?,
        kind,
        name,
        tax_code,
        default_currency: CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?,
        active: active != 0,
    })
}

fn parse_contract_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContractRecord> {
    let cid_s: String = r.get(0)?;
    let pid_s: String = r.get(1)?;
    let number: String = r.get(2)?;
    let title: String = r.get(3)?;
    let cur_s: String = r.get(4)?;
    let valid_s: String = r.get(5)?;
    let cl_minor: Option<i64> = r.get(6)?;
    let cl_cur: Option<String> = r.get(7)?;
    let version: i64 = r.get(8)?;
    let credit_limit = match (cl_minor, cl_cur) {
        (Some(minor), Some(cs)) => {
            let cur = CurrencyCode::parse(&cs).map_err(to_sql_conv)?;
            Some(Money::new(minor, cur).map_err(to_sql_conv)?)
        }
        _ => None,
    };
    Ok(ContractRecord {
        contract_id: ContractId::parse(&cid_s).map_err(to_sql_conv)?,
        party_id: PartyId::parse(&pid_s).map_err(to_sql_conv)?,
        number,
        title,
        currency: CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?,
        valid_from: BusinessDate::parse(&valid_s).map_err(to_sql_conv)?,
        credit_limit,
        version: u32::try_from(version).unwrap_or(1),
    })
}

impl PartyDirectoryPort for SqliteSdkStore {
    fn get_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Option<PartyRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT party_id, kind_json, name, tax_code, default_currency, active
                 FROM sdk_parties WHERE org_id = ?1 AND party_id = ?2",
                params![ctx.org_id.as_str(), party_id.as_str()],
                parse_party_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn search_parties<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<PartyRecord>, ProblemDetails>> {
        Box::pin(async move {
            let needle = query.to_lowercase();
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT party_id, kind_json, name, tax_code, default_currency, active
                     FROM sdk_parties WHERE org_id = ?1 ORDER BY party_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], parse_party_row)
                .map_err(sql_err)?;
            let mut hits = Vec::new();
            for row in rows {
                let p = row.map_err(sql_err)?;
                if needle.is_empty()
                    || p.name.to_lowercase().contains(&needle)
                    || p.tax_code
                        .as_deref()
                        .is_some_and(|t| t.to_lowercase().contains(&needle))
                {
                    hits.push(p);
                }
            }
            Ok(paginate(hits, page.limit))
        })
    }

    fn get_contract<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        contract_id: &'a ContractId,
    ) -> BoxFuture<'a, Result<Option<ContractRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT contract_id, party_id, number, title, currency, valid_from,
                        credit_limit_minor, credit_limit_currency, version
                 FROM sdk_contracts WHERE org_id = ?1 AND contract_id = ?2",
                params![ctx.org_id.as_str(), contract_id.as_str()],
                parse_contract_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn list_contracts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Vec<ContractRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT contract_id, party_id, number, title, currency, valid_from,
                            credit_limit_minor, credit_limit_currency, version
                     FROM sdk_contracts WHERE org_id = ?1 AND party_id = ?2 ORDER BY contract_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(
                    params![ctx.org_id.as_str(), party_id.as_str()],
                    parse_contract_row,
                )
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn upsert_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party: PartyRecord,
    ) -> BoxFuture<'a, Result<PartyRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_parties (org_id, party_id, kind_json, name, tax_code, default_currency, active)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(org_id, party_id) DO UPDATE SET
                    kind_json = excluded.kind_json,
                    name = excluded.name,
                    tax_code = excluded.tax_code,
                    default_currency = excluded.default_currency,
                    active = excluded.active",
                params![
                    ctx.org_id.as_str(),
                    party.party_id.as_str(),
                    serde_json::to_string(&party.kind).map_err(json_err)?,
                    party.name,
                    party.tax_code,
                    party.default_currency.as_str(),
                    i64::from(party.active),
                ],
            )
            .map_err(sql_err)?;
            Ok(party)
        })
    }

    fn upsert_contract<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        contract: ContractRecord,
    ) -> BoxFuture<'a, Result<ContractRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_contracts (
                    org_id, contract_id, party_id, number, title, currency, valid_from,
                    credit_limit_minor, credit_limit_currency, version
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(org_id, contract_id) DO UPDATE SET
                    party_id = excluded.party_id,
                    number = excluded.number,
                    title = excluded.title,
                    currency = excluded.currency,
                    valid_from = excluded.valid_from,
                    credit_limit_minor = excluded.credit_limit_minor,
                    credit_limit_currency = excluded.credit_limit_currency,
                    version = excluded.version",
                params![
                    ctx.org_id.as_str(),
                    contract.contract_id.as_str(),
                    contract.party_id.as_str(),
                    contract.number,
                    contract.title,
                    contract.currency.as_str(),
                    contract.valid_from.to_string(),
                    contract.credit_limit.map(|m| m.minor),
                    contract.credit_limit.map(|m| m.currency.as_str().to_owned()),
                    i64::from(contract.version),
                ],
            )
            .map_err(sql_err)?;
            Ok(contract)
        })
    }

    fn archive_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let changed = conn
                .execute(
                    "UPDATE sdk_parties SET active = 0 WHERE org_id = ?1 AND party_id = ?2",
                    params![ctx.org_id.as_str(), party_id.as_str()],
                )
                .map_err(sql_err)?;
            if changed == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.party.not_found",
                    "party not found",
                )
                .with_status(404));
            }
            Ok(())
        })
    }
}

fn parse_item_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StockItemRecord> {
    let id_s: String = r.get(0)?;
    Ok(StockItemRecord {
        item_id: ItemSkuId::parse(&id_s).map_err(to_sql_conv)?,
        sku: r.get(1)?,
        title: r.get(2)?,
        uom: r.get(3)?,
        is_stocked: r.get::<_, i64>(4)? != 0,
        default_account_code: r.get(5)?,
    })
}

fn parse_warehouse_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WarehouseRecord> {
    let id_s: String = r.get(0)?;
    Ok(WarehouseRecord {
        warehouse_id: WarehouseId::parse(&id_s).map_err(to_sql_conv)?,
        code: r.get(1)?,
        title: r.get(2)?,
        active: r.get::<_, i64>(3)? != 0,
    })
}

impl StockCatalogPort for SqliteSdkStore {
    fn get_item<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        item_id: &'a ItemSkuId,
    ) -> BoxFuture<'a, Result<Option<StockItemRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT item_id, sku, title, uom, is_stocked, default_account_code
                 FROM sdk_stock_items WHERE org_id = ?1 AND item_id = ?2",
                params![ctx.org_id.as_str(), item_id.as_str()],
                parse_item_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn search_items<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<StockItemRecord>, ProblemDetails>> {
        Box::pin(async move {
            let needle = query.to_lowercase();
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT item_id, sku, title, uom, is_stocked, default_account_code
                     FROM sdk_stock_items WHERE org_id = ?1 ORDER BY sku ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], parse_item_row)
                .map_err(sql_err)?;
            let mut hits = Vec::new();
            for row in rows {
                let it = row.map_err(sql_err)?;
                if needle.is_empty()
                    || it.sku.to_lowercase().contains(&needle)
                    || it.title.to_lowercase().contains(&needle)
                {
                    hits.push(it);
                }
            }
            Ok(paginate(hits, page.limit))
        })
    }

    fn get_warehouse<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
    ) -> BoxFuture<'a, Result<Option<WarehouseRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT warehouse_id, code, title, active
                 FROM sdk_warehouses WHERE org_id = ?1 AND warehouse_id = ?2",
                params![ctx.org_id.as_str(), warehouse_id.as_str()],
                parse_warehouse_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn list_warehouses<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<WarehouseRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT warehouse_id, code, title, active
                     FROM sdk_warehouses WHERE org_id = ?1 ORDER BY code ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], parse_warehouse_row)
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn get_stock_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
        item_id: &'a ItemSkuId,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<StockBalanceRow, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let bal_map = super::accounting::compute_balances_conn(
                &conn,
                ctx.org_id.as_str(),
                "core.stock",
                Some(as_of),
            )?;
            let mut qty = QtyMicro(0);
            let mut cost = Money::zero(CurrencyCode::RUB);
            for row in bal_map.into_values() {
                let wh_match = row
                    .dimensions
                    .get("warehouse")
                    .is_none_or(|w| w == warehouse_id.as_str());
                let item_match = row
                    .dimensions
                    .get("item")
                    .is_some_and(|i| i == item_id.as_str());
                if wh_match && item_match {
                    if let Some(q) = row.qty_balances.get("qty") {
                        qty = super::checked_qty_add(qty, *q)?;
                    }
                    if let Some(c) = row.money_balances.get("cost") {
                        if cost.minor == 0 {
                            cost = *c;
                        } else {
                            cost = super::checked_money_add(cost, *c)?;
                        }
                    }
                }
            }
            Ok(StockBalanceRow {
                warehouse_id: warehouse_id.clone(),
                item_id: item_id.clone(),
                qty,
                cost,
            })
        })
    }

    fn upsert_item<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        item: StockItemRecord,
    ) -> BoxFuture<'a, Result<StockItemRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_stock_items (org_id, item_id, sku, title, uom, is_stocked, default_account_code)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(org_id, item_id) DO UPDATE SET
                    sku = excluded.sku,
                    title = excluded.title,
                    uom = excluded.uom,
                    is_stocked = excluded.is_stocked,
                    default_account_code = excluded.default_account_code",
                params![
                    ctx.org_id.as_str(),
                    item.item_id.as_str(),
                    item.sku,
                    item.title,
                    item.uom,
                    i64::from(item.is_stocked),
                    item.default_account_code,
                ],
            )
            .map_err(sql_err)?;
            Ok(item)
        })
    }

    fn upsert_warehouse<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse: WarehouseRecord,
    ) -> BoxFuture<'a, Result<WarehouseRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_warehouses (org_id, warehouse_id, code, title, active)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(org_id, warehouse_id) DO UPDATE SET
                    code = excluded.code,
                    title = excluded.title,
                    active = excluded.active",
                params![
                    ctx.org_id.as_str(),
                    warehouse.warehouse_id.as_str(),
                    warehouse.code,
                    warehouse.title,
                    i64::from(warehouse.active),
                ],
            )
            .map_err(sql_err)?;
            Ok(warehouse)
        })
    }
}

fn parse_account_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRecord> {
    let id_s: String = r.get(0)?;
    let kind_s: String = r.get(3)?;
    let dims_s: String = r.get(4)?;
    let kind: AccountKind = serde_json::from_str(&kind_s).map_err(to_sql_conv)?;
    let dimension_keys: Vec<String> = serde_json::from_str(&dims_s).map_err(to_sql_conv)?;
    Ok(AccountRecord {
        account_id: AccountId::parse(&id_s).map_err(to_sql_conv)?,
        code: r.get(1)?,
        title: r.get(2)?,
        kind,
        dimension_keys,
        postable: r.get::<_, i64>(5)? != 0,
    })
}

pub(crate) fn list_accounts_conn(
    conn: &rusqlite::Connection,
    org_id: &str,
) -> Result<Vec<AccountRecord>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT account_id, code, title, kind_json, dimension_keys_json, postable
             FROM sdk_accounts WHERE org_id = ?1 ORDER BY code ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![org_id], parse_account_row)
        .map_err(sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(sql_err)?);
    }
    Ok(out)
}

impl AccountPlanPort for SqliteSdkStore {
    fn get_account<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account_id: &'a AccountId,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT account_id, code, title, kind_json, dimension_keys_json, postable
                 FROM sdk_accounts WHERE org_id = ?1 AND account_id = ?2",
                params![ctx.org_id.as_str(), account_id.as_str()],
                parse_account_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn find_by_code<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT account_id, code, title, kind_json, dimension_keys_json, postable
                 FROM sdk_accounts WHERE org_id = ?1 AND code = ?2",
                params![ctx.org_id.as_str(), code],
                parse_account_row,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn list_accounts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            list_accounts_conn(&conn, ctx.org_id.as_str())
        })
    }

    fn upsert_account<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account: AccountRecord,
    ) -> BoxFuture<'a, Result<AccountRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_accounts (org_id, account_id, code, title, kind_json, dimension_keys_json, postable)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(org_id, code) DO UPDATE SET
                    account_id = excluded.account_id,
                    title = excluded.title,
                    kind_json = excluded.kind_json,
                    dimension_keys_json = excluded.dimension_keys_json,
                    postable = excluded.postable",
                params![
                    ctx.org_id.as_str(),
                    account.account_id.as_str(),
                    account.code,
                    account.title,
                    serde_json::to_string(&account.kind).map_err(json_err)?,
                    serde_json::to_string(&account.dimension_keys).map_err(json_err)?,
                    i64::from(account.postable),
                ],
            )
            .map_err(sql_err)?;
            Ok(account)
        })
    }
}

impl CurrencyRatePort for SqliteSdkStore {
    fn get_rate_on<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        base: CurrencyCode,
        quote: CurrencyCode,
        date: BusinessDate,
    ) -> BoxFuture<'a, Result<Option<CurrencyRateRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT effective_date, rate_num, rate_den FROM sdk_currency_rates
                 WHERE org_id = ?1 AND base_currency = ?2 AND quote_currency = ?3
                   AND effective_date <= ?4
                 ORDER BY effective_date DESC LIMIT 1",
                params![
                    ctx.org_id.as_str(),
                    base.as_str(),
                    quote.as_str(),
                    date.to_string(),
                ],
                |r| {
                    let ds: String = r.get(0)?;
                    let num: i64 = r.get(1)?;
                    let den: i64 = r.get(2)?;
                    Ok(CurrencyRateRecord {
                        base_currency: base,
                        quote_currency: quote,
                        effective_date: BusinessDate::parse(&ds).map_err(to_sql_conv)?,
                        rate: RationalRate::new(num, den)
                            .map_err(to_sql_conv)?,
                    })
                },
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn set_rate<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        rate: CurrencyRateRecord,
    ) -> BoxFuture<'a, Result<CurrencyRateRecord, ProblemDetails>> {
        Box::pin(async move {
            let num = rate.rate.num();
            let den = rate.rate.den();
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_currency_rates (
                    org_id, base_currency, quote_currency, effective_date, rate_num, rate_den
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(org_id, base_currency, quote_currency, effective_date) DO UPDATE SET
                    rate_num = excluded.rate_num,
                    rate_den = excluded.rate_den",
                params![
                    ctx.org_id.as_str(),
                    rate.base_currency.as_str(),
                    rate.quote_currency.as_str(),
                    rate.effective_date.to_string(),
                    num,
                    den,
                ],
            )
            .map_err(sql_err)?;
            Ok(rate)
        })
    }
}

fn parse_catalog_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogEntry> {
    let id_s: String = r.get(0)?;
    let parent_s: Option<String> = r.get(4)?;
    let owner_s: Option<String> = r.get(5)?;
    let fields_s: String = r.get(7)?;
    let parent_id = match parent_s {
        Some(s) => Some(CatalogEntryId::parse(&s).map_err(to_sql_conv)?),
        None => None,
    };
    let owner_id = match owner_s {
        Some(s) => Some(CatalogEntryId::parse(&s).map_err(to_sql_conv)?),
        None => None,
    };
    Ok(CatalogEntry {
        id: CatalogEntryId::parse(&id_s).map_err(to_sql_conv)?,
        catalog_key: r.get(1)?,
        code: r.get(2)?,
        title: r.get(3)?,
        parent_id,
        owner_id,
        is_folder: r.get::<_, i64>(6)? != 0,
        fields: serde_json::from_str(&fields_s).map_err(to_sql_conv)?,
        active: r.get::<_, i64>(8)? != 0,
    })
}

pub(crate) fn query_catalog_entries_conn(
    conn: &rusqlite::Connection,
    org_id: &str,
    catalog_key: &str,
) -> Result<Vec<CatalogEntry>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT entry_id, catalog_key, code, title, parent_id, owner_id,
                    is_folder, fields_json, active
             FROM sdk_custom_catalog_entries
             WHERE org_id = ?1 AND catalog_key = ?2
             ORDER BY code ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![org_id, catalog_key], parse_catalog_entry)
        .map_err(sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(sql_err)?);
    }
    Ok(out)
}

impl CustomCatalogPort for SqliteSdkStore {
    fn get_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Option<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT entry_id, catalog_key, code, title, parent_id, owner_id,
                        is_folder, fields_json, active
                 FROM sdk_custom_catalog_entries
                 WHERE org_id = ?1 AND catalog_key = ?2 AND entry_id = ?3",
                params![ctx.org_id.as_str(), catalog_key, id.as_str()],
                parse_catalog_entry,
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn upsert_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        entry: CatalogEntry,
    ) -> BoxFuture<'a, Result<CatalogEntry, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_custom_catalog_entries (
                    org_id, catalog_key, entry_id, code, title, parent_id, owner_id,
                    is_folder, fields_json, active
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(org_id, catalog_key, entry_id) DO UPDATE SET
                    code = excluded.code,
                    title = excluded.title,
                    parent_id = excluded.parent_id,
                    owner_id = excluded.owner_id,
                    is_folder = excluded.is_folder,
                    fields_json = excluded.fields_json,
                    active = excluded.active",
                params![
                    ctx.org_id.as_str(),
                    entry.catalog_key,
                    entry.id.as_str(),
                    entry.code,
                    entry.title,
                    entry.parent_id.as_ref().map(CatalogEntryId::as_str),
                    entry.owner_id.as_ref().map(CatalogEntryId::as_str),
                    i64::from(entry.is_folder),
                    serde_json::to_string(&entry.fields).map_err(json_err)?,
                    i64::from(entry.active),
                ],
            )
            .map_err(sql_err)?;
            Ok(entry)
        })
    }

    fn query_entries<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: CatalogQuery,
    ) -> BoxFuture<'a, Result<PageResponse<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let needle = query.search.unwrap_or_default().to_lowercase();
            let conn = self.lock_conn()?;
            let all = query_catalog_entries_conn(&conn, ctx.org_id.as_str(), &query.catalog_key)?;
            let hits = all
                .into_iter()
                .filter(|e| {
                    (query.include_inactive || e.active)
                        && (query.parent_id.is_none() || e.parent_id == query.parent_id)
                        && (query.owner_id.is_none() || e.owner_id == query.owner_id)
                        && (needle.is_empty()
                            || e.title.to_lowercase().contains(&needle)
                            || e.code.to_lowercase().contains(&needle))
                })
                .collect();
            Ok(paginate(hits, query.page.limit))
        })
    }

    fn children_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        parent_id: Option<&'a CatalogEntryId>,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let all = query_catalog_entries_conn(&conn, ctx.org_id.as_str(), catalog_key)?;
            Ok(all
                .into_iter()
                .filter(|e| e.parent_id.as_ref() == parent_id)
                .collect())
        })
    }

    fn ancestors_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let map: BTreeMap<String, CatalogEntry> =
                query_catalog_entries_conn(&conn, ctx.org_id.as_str(), catalog_key)?
                    .into_iter()
                    .map(|e| (e.id.to_string(), e))
                    .collect();
            let mut chain = Vec::new();
            let mut cur = map.get(id.as_str()).and_then(|e| e.parent_id.clone());
            let mut guard = 0usize;
            while let Some(pid) = cur {
                if guard > 64 {
                    break;
                }
                guard += 1;
                if let Some(parent) = map.get(pid.as_str()) {
                    cur = parent.parent_id.clone();
                    chain.push(parent.clone());
                } else {
                    break;
                }
            }
            chain.reverse();
            Ok(chain)
        })
    }

    fn by_owner<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        owner_id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let all = query_catalog_entries_conn(&conn, ctx.org_id.as_str(), catalog_key)?;
            Ok(all
                .into_iter()
                .filter(|e| e.owner_id.as_ref() == Some(owner_id))
                .collect())
        })
    }
}
