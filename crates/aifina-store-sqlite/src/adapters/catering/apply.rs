//! Economic replay and all report, stock, journal and receipt effects share the caller's transaction.
use super::*;
use crate::engines::catering::posting::{Allocation, Books, Inventory};
use aifina_bridges::shift_close;
use aifina_core::{CurrencyCode, Money, OrgTimeZone};
use aifina_ports::DualDbSqlTx;
use journal::CateringTransaction;
use serde::{Deserialize, Serialize};

// Cash and detailed receipt IDs need not occur in slips_jcs, and inventory
// fairValue/grouping inputs are bound to the verified original outside the HTTP reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InventoryOrigin {
    pub(super) fair_value: Money,
    pub(super) period: String,
    pub(super) custodian: String,
    pub(super) comparison_group: String,
}

impl InventoryOrigin {
    pub(super) fn parse(v: &Value) -> Result<Self> {
        let fair_value: Money = serde_json::from_value(v["fairValue"].clone()).map_err(invalid)?;
        if fair_value.minor < 0 {
            return Err(invalid("negative fairValue"));
        }
        Ok(Self {
            fair_value,
            period: field(v, "period")?.to_owned(),
            custodian: field(v, "custodian")?.to_owned(),
            comparison_group: field(v, "comparisonGroup")?.to_owned(),
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct StoredReceipt {
    #[serde(flatten)]
    pub(super) receipt: CommandReceipt,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fiscal_receipts: Vec<ExtensionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) inventory_origin: Option<InventoryOrigin>,
}

pub(super) fn conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.idempotency.fingerprint_mismatch",
        "source or HTTP key already bound",
    )
    .with_status(409)
}
/// Apply a single verified source on the admitted metadata repository.
pub async fn write(
    tx: &mut impl CateringTransaction,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    a: &Admission,
    now: i64,
) -> Result<CommandReceipt> {
    a.check(ctx, cmd)?;
    if a.key == VALUATE {
        return valuate::apply_valuation(tx, ctx, cmd, a, now).await;
    }
    let v = &cmd.payload;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let source = field(
        v,
        if a.key == SHIFT {
            "shiftUlid"
        } else {
            "externalDocRef"
        },
    )?;
    let mut db = tx.data();
    let owner=evidence::one(db.rows("SELECT functional_currency FROM core_organization WHERE id=$1 AND tenant_account_id=$2 AND deleted_at IS NULL AND write_fence_state='ACTIVE'",bind![org,tenant]).await?).map_err(|_|denied())?;
    let lock_key = if a.key == SHIFT {
        format!("{}.{source}", a.key)
    } else {
        format!("catering.doc.{source}")
    };
    db.lock(org, &lock_key).await?;
    db.lock(org, &format!("catering.receipt.{}", cmd.idempotency_key))
        .await?;
    let (sql, args) = if a.key == SHIFT {
        (
            "SELECT source_digest FROM resto_shift_report WHERE org_id=$1 AND tenant_id=$2 AND external_shift_ulid=$3 ORDER BY shift_part_seq",
            bind![org, tenant, source],
        )
    } else {
        (
            "SELECT source_digest FROM resto_kitchen_consumption_doc WHERE org_id=$1 AND tenant_id=$2 AND external_doc_ref=$3 AND event_kind=$4",
            bind![org, tenant, source, field(v, "schema")?],
        )
    };
    let prior = db.rows(sql, args).await?;
    if prior.iter().any(|r| r["source_digest"] != a.digest) {
        return Err(conflict());
    }
    let receipts=db.rows("SELECT r.result_json,r.command_type,r.payload_sha256 FROM cmd_receipt r JOIN core_organization g ON g.id=r.org_id WHERE r.org_id=$1 AND g.tenant_account_id=$2 AND (r.idempotency_key=$3 OR (r.command_type=$4 AND r.payload_sha256=$5))",bind![org,tenant,cmd.idempotency_key.as_str(),a.key,a.digest.as_str()]).await?;
    if !receipts.is_empty() {
        if receipts
            .iter()
            .any(|r| r["command_type"] != a.key || r["payload_sha256"] != a.digest)
        {
            return Err(conflict());
        }
        let StoredReceipt { receipt: mut r, .. } =
            serde_json::from_str(&receipts[0]["result_json"]).map_err(invalid)?;
        if prior.is_empty() || r.data["installation"] != a.external_system {
            return Err(denied());
        }
        r.idempotency_replayed = true;
        return Ok(r);
    }
    if !prior.is_empty() {
        return Err(invalid("missing source receipt"));
    }
    drop(db);
    let date = field(v, "economicDate")?.parse().map_err(invalid)?;
    let config = evidence::settings(&mut tx.data(), ctx, date, now).await?;
    let currency = serde_json::from_value(json!(owner["functional_currency"])).map_err(invalid)?;
    let (status, mut data, fiscal_receipts, inventory_origin) = if a.key == SHIFT {
        let (data, ids) = shifts(tx, a, v, &config, currency, now).await?;
        (200, data, ids, None)
    } else {
        let (status, data, origin) = stock(tx, a, v, &config, date, now).await?;
        (status, data, Vec::new(), origin)
    };
    data["installation"] = json!(a.external_system);
    let receipt = CommandReceipt {
        cmd_receipt_id: ctx.correlation_id.clone(),
        status_code: status,
        data,
        idempotency_replayed: false,
    };
    let stored = StoredReceipt {
        receipt,
        fiscal_receipts,
        inventory_origin,
    };
    tx.data().execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',$6,$7,$8,$8)",bind![org,ctx.correlation_id.as_str(),a.key,cmd.idempotency_key.as_str(),a.digest.as_str(),i64::from(status),canonicalize_jcs_string(&stored).map_err(invalid)?,now]).await?;
    Ok(stored.receipt)
}

async fn validate_history<T: CateringTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    shift: &shift_close::Shift,
) -> Result<()> {
    let rows = shift.parts.values().flatten();
    let slips: Vec<_> = rows.clone().flat_map(|r| &r.slips).collect();
    let refunds: Vec<_> = rows.flat_map(|r| &r.refunds).collect();
    if slips.is_empty() && refunds.is_empty() {
        return Ok(());
    }
    let elements = |source: &str| {
        if T::POSTGRES {
            format!("json_array_elements(CAST({source} AS json))")
        } else {
            format!("json_each({source})")
        }
    };
    let ids = if T::POSTGRES {
        "json_array_elements_text(CAST(c.result_json AS json)->'fiscal_receipts')"
    } else {
        "json_each(c.result_json, '$.fiscal_receipts')"
    };
    let sql = include_str!("shift_history.sql")
        .replace("OLD_SLIPS", &elements("h.slips_jcs"))
        .replace("OLD_REFUNDS", &elements("h.refunds_jcs"))
        .replace("NEW_SLIPS", &elements("$3"))
        .replace("NEW_REFUNDS", &elements("$4"))
        .replace("RECEIPT_IDS", ids);
    let org = ctx.org_id.as_str();
    let args = bind![
        org,
        ctx.tenant_id.as_str(),
        canonicalize_jcs_string(&slips).map_err(invalid)?,
        canonicalize_jcs_string(&refunds).map_err(invalid)?
    ];
    // Different source and idempotency keys can compete for the same payment.
    let mut db = tx.data();
    db.lock(org, "catering.fiscal_evidence").await?;
    if let Some(row) = db.rows(&sql, args).await?.first() {
        return Err(invalid(&row["reason"]));
    }
    Ok(())
}
async fn shifts<T: CateringTransaction>(
    tx: &mut T,
    a: &Admission,
    v: &Value,
    config: &Value,
    currency: CurrencyCode,
    now: i64,
) -> Result<(Value, Vec<ExtensionId>)> {
    let ctx = &a.ctx;
    let zone = OrgTimeZone::parse(field(config, "timeZone")?).map_err(invalid)?;
    let register = &config["registers"][field(v, "kktRegNumber")?];
    if register["fnNumber"] != v["fnNumber"] {
        return Err(invalid("unbound fiscal register"));
    }
    let shift = shift_close::project(
        &canonicalize_jcs_bytes(v).map_err(invalid)?,
        field(v, "openedAt")?.parse().map_err(invalid)?,
        &zone,
        currency,
    )?;
    validate_history(tx, ctx, &shift).await?;
    let links = if shift.parts.values().flatten().any(|r| !r.slips.is_empty()) {
        crate::engines::catering::bank::links(
            &mut tx.data(),
            ctx,
            &shift,
            field(register, "bankAccountId")?,
        )
        .await?
    } else {
        Vec::new()
    };
    let mut ids = Vec::new();

    for (seq, (date, rows)) in shift.parts.iter().enumerate() {
        let config = evidence::settings(&mut tx.data(), ctx, *date, now).await?;
        let (policy, data) =
            evidence::pack(&mut tx.data(), ctx, *date, field(&config, "region")?).await?;
        let eligible = evidence::assess(&mut tx.data(), ctx, *date, &config, &policy, now).await?;

        let books =
            Books::from_pack(&data, *date).ok_or_else(|| invalid("missing posting roles"))?;

        let mut legs = Vec::new();

        for r in rows {
            let alloc =
                &config["allocations"][r.id.as_ref().map_or(shift.id.as_str(), |id| id.as_str())];
            let evidence = |n, k: &str| {
                if n == 0 {
                    Ok(Money::zero(currency))
                } else {
                    serde_json::from_value(alloc[k].clone()).map_err(invalid)
                }
            };
            let allocation = Allocation {
                gift_cash: evidence(r.sales[2], "giftCash")?,
                previously_recognized: evidence(r.settlements[0], "previouslyRecognized")?,
                taxable_advance: !eligible,
            };
            legs.extend(books.shift(r, currency, allocation)?);
        }
        let refunds: Vec<_> = rows.iter().flat_map(|r| &r.refunds).collect();
        let slips: Vec<_> = rows.iter().flat_map(|r| &r.slips).collect();
        let journal = journal::seal(tx, ctx, *date, &legs, now).await?;
        let id = ExtensionId::generate();
        let source = if T::POSTGRES {
            "json_array_elements(CAST($1 AS json)) AS source(value)"
        } else {
            "json_each($1)"
        };
        let refund_rows = if T::POSTGRES {
            "json_array_elements(r->'refunds') AS f(value)"
        } else {
            "json_each(r->'refunds') AS f"
        };
        let sql = include_str!("shift.sql")
            .replace("SOURCE_ROWS", source)
            .replace("REFUND_ROWS AS f", refund_rows);
        let args = bind![
            canonicalize_jcs_string(rows).map_err(invalid)?,
            ctx.org_id.as_str(),
            ctx.tenant_id.as_str(),
            id.as_str(),
            shift.id.as_str(),
            i64::try_from(seq).map_err(invalid)?,
            a.digest.as_str(),
            shift.register.0.as_str(),
            shift.register.1.as_str(),
            i64::try_from(shift.register.2).map_err(invalid)?,
            date.to_string(),
            currency.as_str(),
            canonicalize_jcs_string(&refunds).map_err(invalid)?,
            canonicalize_jcs_string(&slips).map_err(invalid)?,
            field(v, "originalDocRef")?,
            journal.as_str()
        ];
        tx.data().execute(&sql, args).await?;
        ids.push(json!({"reportId":id,"journalId":journal}));
    }
    let receipts = shift
        .parts
        .into_values()
        .flatten()
        .filter_map(|r| r.id)
        .collect();
    Ok((json!({"parts":ids,"slipLinks":links}), receipts))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Valuation {
    shortage: Money,
    norm_basis: Money,
    norm: String,
    employee_liable: bool,
    shortage_group: (String, String, String),
}
pub(super) fn prepare_stock_valuation<'a>(
    data: &'a aifina_tax::domain::pack::PackData,
    date: BusinessDate,
    event_kind: &str,
    valuation: &Value,
    inventory_origin: Option<&InventoryOrigin>,
) -> Result<(
    Vec<crate::engines::catering::posting::Entry<'a>>,
    Money,
    String,
)> {
    let books = Books::from_pack(data, date).ok_or_else(|| invalid("missing posting policy"))?;
    let (legs, cost) = if event_kind == KITCHEN_SCHEMA {
        let cost: Money = serde_json::from_value(valuation["cost"].clone()).map_err(invalid)?;
        if cost.minor < 0 {
            return Err(invalid("negative valuation cost"));
        }
        let purchased = valuation["purchased"]
            .as_bool()
            .ok_or_else(|| invalid("missing stock category"))?;
        let crate::engines::catering::posting::Valuation::Confirmed { cost, entries } =
            books.kitchen(Some(cost), purchased)?
        else {
            return Err(invalid("missing valuation"));
        };
        (entries, cost)
    } else {
        let origin = inventory_origin.ok_or_else(|| invalid("missing original inventory"))?;
        let cost: Valuation = serde_json::from_value(valuation.clone()).map_err(invalid)?;
        if cost.shortage.minor < 0 {
            return Err(invalid("negative shortage"));
        }
        let group = &cost.shortage_group;
        let sheet = Inventory {
            surplus: origin.fair_value,
            shortage: cost.shortage,
            surplus_group: Some((
                origin.period.as_str(),
                origin.custodian.as_str(),
                origin.comparison_group.as_str(),
            )),
            shortage_group: Some((&group.0, &group.1, &group.2)),
            norm: &cost.norm,
            norm_basis: cost.norm_basis,
            employee_liable: cost.employee_liable,
        };
        (
            books
                .inventory(Some(&sheet))?
                .ok_or_else(|| invalid("missing inventory postings"))?,
            cost.shortage,
        )
    };
    let valuation_ref = field(valuation, "valuationRef")?.to_owned();
    Ok((legs, cost, valuation_ref))
}

async fn stock(
    tx: &mut impl CateringTransaction,
    a: &Admission,
    v: &Value,
    config: &Value,
    date: BusinessDate,
    now: i64,
) -> Result<(u16, Value, Option<InventoryOrigin>)> {
    let ctx = &a.ctx;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let shift = field(v, "shiftPartId")?;
    let warehouse = field(v, "warehouseId")?;
    let lines: Vec<shift_close::Line> =
        serde_json::from_value(v["lines"].clone()).map_err(invalid)?;
    if lines.is_empty()
        || lines.iter().any(|line| {
            let q = line.qty_micro.raw();
            if a.key == KITCHEN { q <= 0 } else { q < 0 }
        })
    {
        return Err(invalid(if a.key == KITCHEN {
            "missing positive quantities"
        } else {
            "negative inventory quantity"
        }));
    }
    for id in lines
        .iter()
        .map(|line| line.item_id.as_str())
        .chain([warehouse])
    {
        evidence::one(tx.data().rows("SELECT c.id FROM cst_record c JOIN core_organization g ON g.id=c.org_id WHERE c.org_id=$1 AND g.tenant_account_id=$2 AND c.id=$3 AND NOT c.is_sandbox",bind![org,tenant,id]).await?)?;
    }
    evidence::one(tx.data().rows("SELECT id FROM resto_shift_report WHERE org_id=$1 AND tenant_id=$2 AND id=$3 AND economic_date=$4",bind![org,tenant,shift,date.to_string()]).await?)?;
    let inventory_origin = if a.key == KITCHEN {
        shift_close::parse_consumption(&canonicalize_jcs_bytes(v).map_err(invalid)?)?;
        None
    } else {
        Some(InventoryOrigin::parse(v)?)
    };
    let costs = if a.key == KITCHEN {
        "kitchenValuations"
    } else {
        "inventoryValuations"
    };
    let mut sealed = None;
    if let Some(valuation) = config[costs].get(field(v, "originalDocRef")?) {
        let (_, data) = evidence::pack(&mut tx.data(), ctx, date, field(config, "region")?).await?;
        let event_kind = if a.key == KITCHEN {
            KITCHEN_SCHEMA
        } else {
            INVENTORY_SCHEMA
        };
        let (legs, cost, proof) = prepare_stock_valuation(
            &data,
            date,
            event_kind,
            valuation,
            inventory_origin.as_ref(),
        )?;
        sealed = Some((journal::seal(tx, ctx, date, &legs, now).await?, cost, proof));
    }
    let id = ExtensionId::generate();
    let status = if sealed.is_some() {
        "POSTED"
    } else {
        "PENDING_VALUATION"
    };
    let (journal, cost, ccy, proof) =
        sealed
            .as_ref()
            .map_or(("", String::new(), "", ""), |(j, c, p)| {
                (
                    j.as_str(),
                    c.minor.to_string(),
                    c.currency.as_str(),
                    p.as_str(),
                )
            });
    tx.data()
        .execute(
            include_str!("stock.sql"),
            bind![
                org,
                tenant,
                id.as_str(),
                field(v, "schema")?,
                field(v, "externalDocRef")?,
                shift,
                warehouse,
                date.to_string(),
                field(v, "originalDocRef")?,
                a.digest.as_str(),
                canonicalize_jcs_string(&v["lines"]).map_err(invalid)?,
                status,
                cost,
                ccy,
                proof,
                journal
            ],
        )
        .await?;
    Ok((
        if sealed.is_some() { 200 } else { 202 },
        json!({"documentId":id,"status":status,"journalId":sealed.map(|s|s.0)}),
        inventory_origin,
    ))
}
