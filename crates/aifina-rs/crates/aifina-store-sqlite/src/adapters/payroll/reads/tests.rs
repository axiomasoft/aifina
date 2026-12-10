use super::{EFS1_OUTBOX, EMPLOYMENTS, PERSONS, REGISTER, list_query};
use rusqlite::{Connection, TransactionBehavior};

#[test]
fn list_filters_and_order_use_indexes_on_fresh_and_upgraded_stores()
-> Result<(), Box<dyn std::error::Error>> {
    let paths = [
        (PERSONS, None, "hr_person_created_idx", "org_id=?"),
        (
            PERSONS,
            Some("person"),
            "sqlite_autoindex_hr_person_1",
            "org_id=? AND id=?",
        ),
        (EMPLOYMENTS, None, "hr_employment_hired_idx", "org_id=?"),
        (
            EMPLOYMENTS,
            Some("person"),
            "hr_employment_person_hired_idx",
            "org_id=? AND person_id=?",
        ),
        (EFS1_OUTBOX, None, "hr_efs1_created_idx", "org_id=?"),
        (
            EFS1_OUTBOX,
            Some("employment"),
            "hr_efs1_employment_created_idx",
            "org_id=? AND employment_id=?",
        ),
        (REGISTER, None, "pay_calc_created_idx", "org_id=?"),
        (
            REGISTER,
            Some("2026-03"),
            "pay_calc_month_created_idx",
            "org_id=? AND in_period_month=?",
        ),
    ];
    let verify = |db: &Connection| -> rusqlite::Result<()> {
        for (queries, filter, index, search) in paths {
            let (sql, args) = list_query(queries, "org", filter);
            let plan = db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
                .query_map(args, |r| r.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?
                .join("\n");
            assert!(plan.contains(&format!("{index} ({search})")), "{plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        }
        Ok(())
    };

    let mut db = Connection::open_in_memory()?;
    db.execute_batch(include_str!(
        "../../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    verify(&db)?;

    // The deployed tables had the same keys and rows, but none of the seven list indexes.
    for (_, _, index, _) in paths {
        if !index.starts_with("sqlite_autoindex") {
            db.execute_batch(&format!("DROP INDEX {index}"))?;
        }
    }
    for _ in 0..2 {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::adapters::apply_data_plane_migrations(&tx)?;
        tx.commit()?;
        verify(&db)?;
    }
    Ok(())
}
