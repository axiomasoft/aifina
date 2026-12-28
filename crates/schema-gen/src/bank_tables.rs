//! Bank connections, accounts and dynamic QR tickets shared by both stores.

#[path = "acquiring_tables.rs"]
mod acquiring_tables;
#[path = "payment_order_table.rs"]
mod payment_order_table;

#[path = "procurement_tables.rs"]
mod procurement_tables;
#[path = "treasury_tables.rs"]
mod treasury_tables;

use crate::{
    LogicalType::{CanonicalText as Text, MoneyMinorI64, PrefixedUlid, UnixEpochMsI64 as Int},
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const CONNECTION: &str = "bnk_connection";
const ACCOUNT: &str = "bnk_account";
const QR: &str = "bnk_sbp_qr";

/// Replace the predecessor payment kind whitelist under the bank migration lock.
pub fn payment_pg_upgrade() -> String {
    payment_order_table::pg_upgrade()
}

/// Upgrade SQL for deployed PG acquiring tables before the idempotent install.
pub fn acquiring_pg_upgrade() -> String {
    acquiring_tables::pg_upgrade()
}

/// Additive changes shared by the two deployed connection schemas.
pub fn connection_upgrades() -> impl Iterator<Item = crate::ColumnSpec> {
    tables()
        .into_iter()
        .filter(|t| t.name == CONNECTION)
        .flat_map(|t| t.columns)
        .filter(|c| {
            matches!(
                c.name,
                "igk_contract_id"
                    | "expires_at_ms"
                    | "refresh_pending"
                    | "refresh_job_id"
                    | "refresh_lease_until_ms"
            )
        })
}

/// Existing dispatches start with an expired lease. Side effects require journal lookup.
pub fn job_upgrades() -> impl Iterator<Item = crate::ColumnSpec> {
    ["dispatch_fence", "dispatch_until_ms"]
        .into_iter()
        .map(|name| {
            req(name, Int)
                .with_check(if name == "dispatch_fence" {
                    "dispatch_fence >= 0"
                } else {
                    "dispatch_until_ms >= 0"
                })
                .with_default("0", "0")
        })
}

/// Bank tables in parent-first installation order.
pub fn tables() -> Vec<TableSpec> {
    let policy = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let currency = req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code");
    let mut tables = vec![
        tbl(
            CONNECTION,
            vec![
                opt("igk_contract_id", PrefixedUlid),
                req("provider_code", Text).with_check("length(trim(provider_code)) > 0"),
                req("proxyma_secret_ref", Text).with_check("length(trim(proxyma_secret_ref)) > 0"),
                req("expires_at_ms", Int).with_default("0", "0"),
                req("refresh_pending", Int)
                    .with_check("refresh_pending IN (0,1)")
                    .with_default("0", "0"),
                req("token_generation", Int)
                    .with_check("token_generation >= 0")
                    .with_default("0", "0"),
                req("fencing_token_seq", Int)
                    .with_check("fencing_token_seq >= 0")
                    .with_default("0", "0"),
                opt("refresh_job_id", PrefixedUlid),
                // A legacy pending generation has neither field and cannot be retried.
                opt("refresh_lease_until_ms", Int).with_check(
                    "(refresh_job_id IS NULL AND refresh_lease_until_ms IS NULL) OR \
                     (refresh_pending = 1 AND refresh_job_id IS NOT NULL AND \
                      refresh_lease_until_ms IS NOT NULL AND refresh_lease_until_ms > 0)",
                ),
            ],
            policy,
            vec![],
        ),
        tbl(
            ACCOUNT,
            vec![
                req("connection_id", PrefixedUlid),
                req("account_20", Text).with_check("length(account_20) = 20"),
                req("bik_9", Text).with_check("length(bik_9) = 9"),
                currency.clone(),
            ],
            policy,
            vec![uq(
                "bnk_account_number_uq",
                vec!["org_id", "account_20", "bik_9"],
            )],
        ),
        tbl(
            QR,
            vec![
                req("account_id", PrefixedUlid),
                req("qrc_id", Text).with_check("length(trim(qrc_id)) > 0"),
                req("payload_url", Text),
                req("amount_minor", MoneyMinorI64)
                    .with_check("amount_minor BETWEEN 1 AND 999999999999999"),
                currency,
                req("expires_at_ms", Int).with_check("expires_at_ms > 0"),
            ],
            policy,
            vec![uq("bnk_sbp_qr_qrc_uq", vec!["org_id", "qrc_id"])],
        ),
        tbl(
            "bnk_sync_job",
            vec![
                req("connection_id", PrefixedUlid),
                req("job_kind", Text).with_check("job_kind IN ('QR','STATEMENT','DRAFT')"),
                req("request_key", Text),
                req("request_jcs", Text),
                req("state", Text).with_check("state IN ('QUEUED','DISPATCHING','DONE')"),
            ]
            .into_iter()
            .chain(job_upgrades())
            .collect(),
            policy,
            vec![uq("bnk_sync_request_uq", vec!["org_id", "request_key"])],
        ),
        tbl(
            "bnk_provider_quota",
            vec![req("provider_code", Text), req("next_ms", Int)],
            policy,
            vec![uq("bnk_provider_quota_uq", vec!["org_id", "provider_code"])],
        ),
    ];
    tables.extend(crate::bank_statement_tables::tables());
    tables.push(payment_order_table::table());
    tables.extend(acquiring_tables::tables());
    tables
}

/// Tables installed by the treasury store migration, in foreign-key order.
pub fn store_tables() -> Vec<TableSpec> {
    let mut specs = tables();
    specs.extend(treasury_tables::tables());
    let mut scope = tbl(
        "trs_budget_scope",
        vec![
            req("direction_id", PrefixedUlid),
            req("article_id", PrefixedUlid),
            req("period_month", Text).with_check("length(period_month) = 7"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "trs_budget_scope_uq",
            vec!["org_id", "direction_id", "article_id", "period_month"],
        )],
    );
    scope.rls.direction_column = Some("direction_id");
    specs.push(scope);
    specs.push(tbl(
        "trs_payment_instruction",
        vec![req("form_jcs", crate::LogicalType::SignedJcsText)],
        MutabilityPolicy::AppendOnlyWorm,
        vec![],
    ));
    specs.extend(procurement_tables::tables());
    specs
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String, postgres: bool) {
    match name {
        CONNECTION | "bnk_provider_quota" => (),
        "bnk_sync_job" => ddl.push_str(",\n    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT"),
        ACCOUNT => {
            ddl.push_str(",\n    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(if postgres {
                ",\n    CHECK (account_20 ~ '^[0-9]{20}$' AND bik_9 ~ '^[0-9]{9}$')"
            } else {
                ",\n    CHECK (account_20 NOT GLOB '*[^0-9]*' AND length(CAST(account_20 AS BLOB)) = 20 AND bik_9 NOT GLOB '*[^0-9]*' AND length(CAST(bik_9 AS BLOB)) = 9)"
            });
        }
        QR => ddl.push_str(",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT"),
        "trs_budget_scope" => ddl.push_str(",\n    FOREIGN KEY (org_id,id) REFERENCES trs_bdds_limit(org_id,id),\n    FOREIGN KEY (org_id,direction_id) REFERENCES ref_direction(org_id,id),\n    FOREIGN KEY (org_id,article_id) REFERENCES ref_article(org_id,id)"),
        "trs_payment_instruction" => ddl.push_str(",\n    FOREIGN KEY (org_id,id) REFERENCES trs_payment_request(org_id,id)"),
        payment_order_table::NAME => payment_order_table::append_constraints(ddl, postgres),
        _ if procurement_tables::constraints(name, ddl, postgres) => (),
        _ if treasury_tables::append_constraints(name, ddl) => (),
        _ if acquiring_tables::append_constraints(name, ddl) => (),
        _ if crate::bank_statement_tables::append_constraints(name, ddl) => (),
        _ => return,
    }
    ddl.push_str(
        ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn bank_smoke_dual_db_ddl_and_rls() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        for table in tables() {
            assert!(baseline.contains(&table));
            let pg = DualDbDdlCompiler::compile_pg19(&table)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, {}, false, false)", table.name, matches!(table.mutability, MutabilityPolicy::AppendOnlyWorm))));
            assert!(sqlite.contains(") STRICT;"));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
                if table.name == CONNECTION {
                    assert!(ddl.contains("proxyma_secret_ref TEXT"));
                    assert!(ddl.contains("CHECK (fencing_token_seq >= 0)"));
                    assert_eq!(
                        table.columns.iter().map(|c| c.name).collect::<Vec<_>>(),
                        [
                            "id",
                            "org_id",
                            "igk_contract_id",
                            "provider_code",
                            "proxyma_secret_ref",
                            "expires_at_ms",
                            "refresh_pending",
                            "token_generation",
                            "fencing_token_seq",
                            "refresh_job_id",
                            "refresh_lease_until_ms"
                        ]
                    );
                } else if [QR, ACCOUNT].contains(&table.name) {
                    let (column, parent, index, keys) = if table.name == ACCOUNT {
                        (
                            "connection_id",
                            CONNECTION,
                            "bnk_account_number_uq",
                            "org_id, account_20, bik_9",
                        )
                    } else {
                        ("account_id", ACCOUNT, "bnk_sbp_qr_qrc_uq", "org_id, qrc_id")
                    };
                    assert!(ddl.contains(&format!(
                        "FOREIGN KEY (org_id, {column}) REFERENCES {parent} (org_id, id)"
                    )));
                    assert!(ddl.lines().any(|l| {
                        l.contains(&format!("CREATE UNIQUE INDEX IF NOT EXISTS {index} ON "))
                            && l.ends_with(&format!("({keys});"))
                    }));
                }
            }
        }
        Ok(())
    }
}
