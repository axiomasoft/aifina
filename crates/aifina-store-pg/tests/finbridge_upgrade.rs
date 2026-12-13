//! Exercise the data-plane runner on populated, released PostgreSQL layouts.
#![forbid(unsafe_code)]

#[path = "finbridge_upgrade/evidence.rs"]
mod evidence;
#[path = "support/finbridge_baseline.rs"]
mod finbridge_baseline;
#[path = "finbridge_upgrade/lineage.rs"]
mod lineage;
#[path = "finbridge_upgrade/openings.rs"]
mod openings;
#[path = "finbridge_upgrade/ownership.rs"]
mod ownership;
#[path = "support/pg_databases.rs"]
mod pg_databases;
#[path = "finbridge_upgrade/predecessor.rs"]
mod predecessor;
pub mod support;

use aifina_store_pg::apply_data_plane_p23_migrations;
include!("finbridge_upgrade/host.rs");

impl Host {
    async fn upgrade(&mut self, pass: u8) -> TestResult {
        let before = rows(&self.admin).await?;
        let old = catalog(&self.admin).await?;
        self.app.close().await;
        let guard = DDL.lock().await;
        apply_data_plane_p23_migrations(&self.admin).await?;
        drop(guard);
        self.reopen().await?;
        let current = catalog(&self.admin).await?;
        assert_eq!(&current, fresh().await?);
        for item in old
            .iter()
            .filter(|x| x.starts_with("grant:") || x.starts_with("fk:"))
        {
            assert!(current.contains(item), "lost {item}");
        }
        let after = rows(&self.admin).await?;
        for (table, data) in before {
            assert_eq!(after[&table], data, "{table}");
        }
        self.history(initial()).await?;
        eprintln!("{} install {pass} and reopen verified", self.pg.src_db);
        Ok(())
    }
}
