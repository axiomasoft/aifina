use super::*;
use aifina_store_pg::{TenantPrologueCtx, begin_write_tx};

const PROVIDER: &str = "exp_01JEF966K6L7M8N9P0Q1R2S3TB";
const ACCOUNT: &str = "bnk_01J00000000000000000000002";
const DAY: &str = "2026-04-12";

fn discrepancy(after: i64, revision: i64, amount: &str) -> Value {
    fact(9, after, |f| {
        f["revision"] = json!(revision);
        change_identity(f, PROVIDER);
        f["money"]["amount"] = json!(amount);
    })
}

struct Gap {
    bank: i64,
    journal: i64,
    closing: i64,
    gl: i64,
    variance: i64,
    pairs: &'static [&'static str],
}

impl Gap {
    async fn exercise(&self, name: &'static str) -> TestResult {
        let s = Scenario::new(name, Case::Osno).await?;
        s.post(payment()).await?;
        let original = || discrepancy(1, 1, "1.00");
        let before = s.state().await?;
        refused(
            s.send(INGEST, original())
                .await
                .err()
                .ok_or("missing bank source")?,
            500,
            STORAGE,
            "missing or ambiguous independent bank discrepancy",
        );
        assert_eq!(s.state().await?, before);
        let incoming = self.bank > 0;
        let books = if incoming {
            [["51", "62.01"], ["M.CASH", "M.AR"]]
        } else {
            [["62.01", "51"], ["M.AR", "M.CASH"]]
        };
        let entry = s
            .memo(&source(&payment()), DAY, self.journal, books, None)
            .await?;
        let statement = PrefixedUlid::generate("bnk")?;
        let balance = PrefixedUlid::generate("bnk")?;
        let org = s.host.ctx.org_id.as_str();
        let db = &s.host.owner;
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&s.host.ctx, 1, false)?;
        let mut tx = begin_write_tx(db, &prologue).await?;
        let actual = sqlx::query(AssertSqlSafe(sql::DISCREPANCY_FIXTURE.replace('?', "$")))
            .bind(statement.as_str())
            .bind(DAY)
            .bind(incoming)
            .bind(PROVIDER)
            .bind("1".repeat(64))
            .bind(&entry)
            .bind(self.bank.abs())
            .execute(tx.conn())
            .await?;
        assert_eq!(actual.rows_affected(), 1);
        let spot = sql::SPOT_BALANCE
            .trim()
            .trim_end_matches(';')
            .replace('?', "$");
        let gl: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "WITH spot(n,bu,nu,currency,currencies) AS ({spot})
            SELECT n::bigint FROM spot WHERE currency='RUB' AND currencies=1"
        )))
        .bind(org)
        .bind("RSBU")
        .bind("51")
        .bind("RUB")
        .bind(DAY)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(gl, self.gl);
        sqlx::query("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,
            inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
            VALUES($1,$2,$3,$4,'RUB',7320000,$5,$6,$7,$8,0,$9,'GAP_DETECTED')")
            .bind(org).bind(balance.as_str()).bind(ACCOUNT).bind(DAY).bind(self.bank.max(0))
            .bind((-self.bank).max(0)).bind(self.closing).bind(self.gl).bind(self.variance).execute(tx.conn()).await?;
        sqlx::query("UPDATE core_organization o SET settings=(o.settings::jsonb ||
            jsonb_build_object('bankLedgerAccounts',jsonb_build_object($2::text,
              (SELECT id FROM fin_account WHERE org_id=o.id AND code='51' AND book_scope IN ('RSBU','SHARED')))))::text
            WHERE o.id=$1").bind(org).bind(ACCOUNT).execute(tx.conn()).await?;
        tx.commit().await?;
        s.incomplete(
            INGEST,
            original,
            "bank discrepancy requires visibility of the complete journal entry",
        )
        .await?;
        let before = s.state().await?;
        refused(
            s.send(INGEST, discrepancy(1, 1, "1.01"))
                .await
                .err()
                .ok_or("wrong gap accepted")?,
            500,
            STORAGE,
            "unsubstantiated bank discrepancy amount or direction",
        );
        assert_eq!(s.state().await?, before);
        s.rollback(INGEST, original()).await?;
        let (posted, other) = s
            .race(
                s.send(INGEST, original()),
                s.other(discrepancy(0, 2, "1.00")),
            )
            .await?;
        accepted(&posted, "POSTED", false);
        refused(
            other.err().ok_or("statement reused")?,
            500,
            STORAGE,
            "bank discrepancy already posted",
        );
        s.rejected_peer().await?;
        let s = s.reopen().await?;
        s.cached(INGEST, original(), &posted, "POSTED").await?;
        let reference = source(&original());
        s.pairs(&s.main, &reference, 2, 2, self.pairs).await?;
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM fin_journal_entry j
            JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id
            JOIN fin_journal_line c ON c.org_id=j.org_id AND c.entry_id=$3
            JOIN fin_account_version a ON a.org_id=c.org_id AND a.id=c.account_version_id AND a.code='51'
            WHERE f.source_fact_ref=$1 AND j.idempotency_key=$2 || c.id")
            .bind(reference).bind(format!("finbridge:discrepancy:{balance}:{statement}:{entry}:")).bind(entry)
            .fetch_one(&s.host.owner).await?;
        assert_eq!(count, 2);
        s.progress("2", "2").await
    }
}

#[tokio::test]
async fn overstated_inflow_consumes_one_shortage() -> TestResult {
    Gap {
        bank: 300,
        journal: 400,
        closing: 7_320_300,
        gl: 7_320_400,
        variance: -100,
        pairs: &["RSBU/76.19/62.01/100", "MGMT/76.19/M.AR/100"],
    }
    .exercise("shortage")
    .await
}
#[tokio::test]
async fn overstated_outflow_consumes_one_excess() -> TestResult {
    Gap {
        bank: -350,
        journal: 450,
        closing: 7_319_650,
        gl: 7_319_550,
        variance: 100,
        pairs: &["RSBU/62.02/76.19/100", "MGMT/M.ADV_IN/76.19/100"],
    }
    .exercise("excess")
    .await
}
