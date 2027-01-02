//! Quarter projection of approved, active and sealed donor postings.
use super::*;
use quick_xml::{
    Writer,
    events::{BytesEnd, BytesStart, BytesText, Event},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Quarter {
    run_id: PrefixedUlid,
    year: u16,
    quarter: u8,
}

pub(super) async fn project(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    q: Quarter,
) -> Result<serde_json::Value, ProblemDetails> {
    let run = load(db, ctx, &q.run_id).await?;
    if run["status"] != "PARALLEL_RUN" || run["confirmation_digest"].is_empty() {
        return Err(conflict("parallel run required for export"));
    }
    if !(1..=4).contains(&q.quarter) || !(1..=9999).contains(&q.year) {
        return Err(invalid("invalid calendar quarter"));
    }
    let mut args = scoped(ctx, &q.run_id);
    let month = q.quarter * 3;
    args.extend([
        format!("{:04}-{:02}", q.year, month - 2).into(),
        format!("{:04}-{month:02}", q.year).into(),
    ]);
    let rows=db.rows("SELECT v.source_doc_id AS reference,e.occurred_on AS date,l.currency,CAST(l.amount_minor AS TEXT) AS amount
      FROM imp_doc_sync_state v JOIN fin_journal_entry e ON e.org_id=v.org_id AND e.id=v.posted_entry_id
      JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
      WHERE v.tenant_id=$1 AND v.org_id=$2 AND v.run_id=$3 AND v.is_active AND l.book_code='RSBU'
        AND l.side='debit' AND e.posting_period BETWEEN $4 AND $5
      ORDER BY e.occurred_on,v.source_doc_id",args).await?;
    Ok(serde_json::json!({"enterpriseData":render(rows)?}))
}

fn render(rows: Vec<Row>) -> Result<String, ProblemDetails> {
    let mut writer = Writer::new(Vec::new());
    let mut tag = BytesStart::new("Message");
    tag.push_attribute(("FormatVersion", "1.20"));
    writer.write_event(Event::Start(tag)).map_err(failure)?;
    writer
        .write_event(Event::Start(BytesStart::new("Body")))
        .map_err(failure)?;
    for row in rows {
        let w = &mut writer;
        let money = Money::new(
            row["amount"].parse().map_err(invalid)?,
            CurrencyCode::parse(&row["currency"]).map_err(invalid)?,
        )
        .map_err(invalid)?;
        if money.currency.try_scale().map_err(invalid)?.decimals() != 2 {
            return Err(invalid("unsupported EnterpriseData scale"));
        }
        let amount = aifina_render::format_minor_kopecks(money.minor);
        w.create_element("Document.Operation")
            .write_inner_content(|w| {
                for (field, val) in [
                    ("Ref", &row["reference"]),
                    ("Date", &row["date"]),
                    ("Currency", &row["currency"]),
                    ("Amount", &amount),
                ] {
                    w.create_element(field)
                        .write_text_content(BytesText::new(val))?;
                }
                Ok::<_, std::io::Error>(())
            })
            .map_err(failure)?;
    }
    for name in ["Body", "Message"] {
        writer
            .write_event(Event::End(BytesEnd::new(name)))
            .map_err(failure)?;
    }
    String::from_utf8(writer.into_inner()).map_err(failure)
}

#[cfg(test)]
#[test]
fn quarter_projection_preserves_kopecks_dates_and_references()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = render(vec![Row::from([
        ("reference".into(), "doc_01J00000000000000000000422".into()),
        ("date".into(), "2026-03-31".into()),
        ("currency".into(), "USD".into()),
        ("amount".into(), "900000000000001".into()),
    ])])?;
    assert_eq!(
        xml,
        r#"<Message FormatVersion="1.20"><Body><Document.Operation><Ref>doc_01J00000000000000000000422</Ref><Date>2026-03-31</Date><Currency>USD</Currency><Amount>9000000000000.01</Amount></Document.Operation></Body></Message>"#
    );
    let summary = aifina_xml_xsd::enterprise_data_stream::stream_enterprise_data(
        xml.as_bytes(),
        CurrencyCode::RUB,
        |r| {
            assert_eq!(r.reference, "doc_01J00000000000000000000422");
            assert_eq!(
                r.amount.map(|m| (m.minor, m.currency)),
                Some((900_000_000_000_001, CurrencyCode::USD))
            );
            Ok(())
        },
    )?;
    assert_eq!(
        (summary.format_version.as_str(), summary.object_count),
        ("1.20", 1)
    );
    Ok(())
}

#[test]
fn export_rejects_unknown_currency_scale() {
    let err = render(vec![Row::from([
        ("currency".into(), "ZZZ".into()),
        ("amount".into(), "100".into()),
    ])])
    .expect_err("unknown currency must not default to two decimals");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.migration.invalid_import");
}
