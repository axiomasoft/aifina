use super::*;
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};

pub(super) const STREAM: &str = "ext_01J00000000000000000000001";
pub(super) const OPEN: &str = "ext_01J00000000000000000000002";
pub(super) const CLOSED: &str = "ext_01J00000000000000000000003";
pub(super) const OPAQUE: &str = "ext_01J00000000000000000000004";
pub(super) const REFUND_IDENTITY: &str = "ext_01J00000000000000000000005";
pub(super) const PAYMENT_IDENTITY: &str = "ext_01J00000000000000000000006";
pub(super) const INVOICE: &str =
    "sha256:8a28ac5562b1a4363622b95832130af3ba721bf206d4a2ad07ba936232ba74db";
pub(super) const PAYMENT: &str =
    "sha256:c9fe65afb21a2ccc71e11819e46ff621ba0e73454c57d5b09463941cdb792cf1";
pub(super) const INVOICE_HASH: &str =
    "sha256:321faa2de1d094a90da8d524d32344e412cea163252c3545185d810590c0908c";
pub(super) const PAYMENT_HASH: &str =
    "sha256:7d13fa2bb61b350283c8954243f226d8f6765cdb304f0fcde1ab31240d829a36";
pub(super) const REFUND: &str =
    "sha256:b1187cc8ccae899742dca48a0b9a602a1748401aa3fdcf0da27720f12a2538bd";
pub(super) const REFUND_HASH: &str =
    "sha256:f9e08d98562e6915ad2caf627f515c5ae94d19743e03197666a685a21fa08d2f";
pub(super) const FINGERPRINT: &str =
    "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";

pub(super) struct Posting {
    pub group: String,
    pub entry: String,
    pub line: String,
    pub credit: String,
}

pub(super) async fn posting(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    sealed: bool,
) -> TestResult<Posting> {
    let entry = JournalEntryId::generate().to_string();
    let sql = JournalFixture::new(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        &entry,
        "2026-04-01",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    )
    .sql()?;
    let ddl = if sealed {
        sql.complete()
    } else {
        sql.headers + &sql.lines + &sql.pairs
    };
    sqlx::raw_sql(AssertSqlSafe(ddl)).execute(tx.conn()).await?;
    let (group, line, credit) = sqlx::query_as(
        "SELECT e.posting_group_id,d.id,c.id FROM fin_journal_entry e
         JOIN fin_journal_line d ON (d.org_id,d.entry_id)=(e.org_id,e.id) AND d.line_no=1
         JOIN fin_journal_line c ON (c.org_id,c.entry_id)=(e.org_id,e.id) AND c.line_no=2
         WHERE e.id=$1 AND e.book_code='MGMT' AND d.side='debit' AND c.side='credit'
         AND d.amount_minor=10000 AND c.amount_minor=10000 AND d.currency='RUB' AND c.currency='RUB'")
        .bind(&entry).fetch_one(tx.conn()).await?;
    Ok(Posting {
        group,
        entry,
        line,
        credit,
    })
}

pub(super) fn rule() -> TestResult<PinnedTaxRate> {
    Ok(PinnedTaxRate {
        rule_version_id: PrefixedUlid::parse("tax_01J00000000000000000000001")?,
        rate: RationalRate::new(1, 4)?,
        rounding: RoundingMode::HalfEven,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    })
}

fn signer() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[13; 32])
}

pub(super) async fn subscriber(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    name: &str,
) -> TestResult<String> {
    let service = fixtures::service(ctx, &signer());
    let src = &service.source.source;
    Ok(storage(tx, ctx)
        .await?
        .subscription(&StreamBinding {
            tenant_ref: "tenant",
            installation: &src.installation_ref,
            environment: &src.environment,
            seller: &src.seller_ref,
            subscriber: name,
        })
        .await?)
}

pub(super) fn signed(
    ctx: &TenantCtx,
    index: usize,
) -> TestResult<(
    aifina_bridges::finbridge::ValidatedFact,
    String,
    &'static str,
)> {
    let mut lines = fixtures::facts::SUBLEDGER_FACTS.lines().skip(index * 2);
    let sig = lines.next().ok_or("missing signature")?;
    let body = lines.next().ok_or("missing body")?;
    let service = fixtures::service(ctx, &signer());
    let fact = aifina_bridges::finbridge::FactValidator::new()?.validate(
        &service.source.source,
        body.as_bytes(),
        sig,
    )?;
    Ok((fact, canonicalize_jcs_string(sig)?, body))
}

pub(super) async fn seed(host: &Host, layout: Installed, conflict: bool) -> TestResult {
    let mut tx = host.write().await?;
    let ctx = &host.owner;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let service = fixtures::service(ctx, &signer());
    let src = &service.source.source;
    sqlx::query("INSERT INTO finbridge_stream VALUES($1,$2,$3,'tenant',$4,$5,$6,'main',10406,10406,10404,'[42]',6)")
        .bind(STREAM).bind(org).bind(tenant).bind(&src.installation_ref).bind(&src.environment).bind(&src.seller_ref)
        .execute(tx.conn()).await?;
    let peer = if conflict { &host.primary } else { &host.peer };
    for (index, posting, reference, digest, cursor) in [
        (0, peer, PAYMENT, PAYMENT_HASH, 10401),
        (2, &host.primary, INVOICE, INVOICE_HASH, 10404),
    ] {
        let (fact, proof, body) = signed(ctx, index)?;
        assert_eq!(fact.economic_content_sha256(), digest);
        assert_eq!(fact.details().source_fact_ref, reference);
        storage(&mut tx, ctx)
            .await?
            .record_delivery(
                STREAM,
                &Delivery {
                    cursor,
                    reference: Some(reference),
                    envelope: body,
                    proof: &proof,
                    outcome: "POSTED",
                    quarantine: None,
                },
            )
            .await?;
        sqlx::query("INSERT INTO finbridge_inbox_fact VALUES
              ($1,$2,$3,$4,$5,$6,$7,'2026-12',$8::text::jsonb->>'factType',$8::text::jsonb->>'schema',
              $8,'RUB',$9,'POSTED_GL',100,$10,'[\"original\"]','[]')")
            .bind(PrefixedUlid::generate("ext")?.as_str()).bind(org).bind(tenant).bind(STREAM).bind(cursor)
            .bind(reference).bind(digest).bind(body).bind(&posting.group).bind(canonicalize_jcs_string(&rule()?)?)
            .execute(tx.conn()).await?;
    }
    sqlx::query("INSERT INTO finbridge_posting_provenance
        (id,org_id,tenant_id,source_fact_ref,cursor_seq,effect_version,posting_group_id,entry_id,line_id)
        VALUES ('ext_01J00000000000000000000010',$1,$2,$3,10404,4,$4,$5,$6)")
        .bind(org).bind(tenant).bind(INVOICE).bind(&host.primary.group).bind(&host.primary.entry)
        .bind(&host.primary.line).execute(tx.conn()).await?;
    if layout == Installed::Receipts {
        sqlx::query(
            "INSERT INTO finbridge_economic_identity VALUES ($1,$2,$3,$4,$5),($6,$2,$3,$7,$8)",
        )
        .bind(REFUND_IDENTITY)
        .bind(org)
        .bind(tenant)
        .bind(REFUND)
        .bind(REFUND_HASH)
        .bind(PAYMENT_IDENTITY)
        .bind(PAYMENT)
        .bind(PAYMENT_HASH)
        .execute(tx.conn())
        .await?;
    }
    sqlx::query(r#"INSERT INTO finbridge_quarantine VALUES
        ($1,$2,$3,$4,10405,$5,$6,NULL,'{"hint":"first"}','[11]','VAT_HINT_MISMATCH','RUB',9,-2,'[9,-2]',100,5,NULL,NULL,NULL,'OPEN'),
        ($7,$2,$3,$4,10402,$8,$9,NULL,'{}','[9]','VAT_HINT_MISMATCH','RUB',1,0,'[1,0]',80,2,90,3,10403,'REPLAYED_RESOLVED'),
        ($10,$2,$3,$4,10403,NULL,NULL,$11,'{}','[10]','UNKNOWN_SCHEMA_VERSION',NULL,NULL,NULL,NULL,90,3,NULL,NULL,NULL,'OPEN')"#)
        .bind(OPEN).bind(org).bind(tenant).bind(STREAM).bind(REFUND).bind(REFUND_HASH).bind(CLOSED).bind(PAYMENT)
        .bind(PAYMENT_HASH).bind(OPAQUE).bind(FINGERPRINT).execute(tx.conn()).await?;
    sqlx::query(r#"INSERT INTO finbridge_delivery VALUES
        ('ext_01J00000000000000000000011',$1,$2,$3,10402,$4,'{}','[9]',$5,'QUARANTINED'),
        ('ext_01J00000000000000000000012',$1,$2,$3,10403,NULL,'{}','[10]',$6,'QUARANTINED'),
        ('ext_01J00000000000000000000013',$1,$2,$3,10405,$7,'{"hint":"first"}','[11]',$8,'QUARANTINED'),
        ('ext_01J00000000000000000000014',$1,$2,$3,10406,$7,'{"hint":"second"}','[12]',$8,'QUARANTINED')"#)
        .bind(org).bind(tenant).bind(STREAM).bind(PAYMENT).bind(CLOSED).bind(OPAQUE).bind(REFUND).bind(OPEN)
        .execute(tx.conn()).await?;
    // The pinned layouts predate the rename of three reconciliation columns.
    sqlx::query("INSERT INTO finbridge_acc62_recon VALUES
        ('ext_01J00000000000000000000015',$1,$2,$3,10406,6,'RUB','[8]',0,12,3,0,9,0,1,3,-2,0,true,110)")
        .bind(org).bind(tenant).bind(STREAM).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
