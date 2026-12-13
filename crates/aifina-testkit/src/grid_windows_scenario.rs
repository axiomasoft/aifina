//! Transport-neutral assertions for two-debit journal entries in keyset order.
use crate::{
    document_scenario::Call,
    journal_compaction_scenario::{Check, post},
    report_delivery_scenario::card,
};
use aifina_core::{PartyId, PrefixedUlid, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Shared HTTP/native account-card request.
pub fn request(epoch: u32) -> Value {
    json!({"filters":card().filters, "limit":80, "queryEpoch":epoch})
}

/// Literal projection of the product screen, checked on both entry points.
pub fn screen(v: &Value) {
    assert_eq!(v["schemaVersion"], "aifina.ui/v2");
    assert_eq!(v["schemaId"], "ledger.manual_memo");
    let grid = &v["root"]["children"][0]["children"][1];
    assert_eq!(
        *grid,
        json!({"id":"entries","component":"AfDataGrid","queryRef":"reports.card",
        "pinnedFooterRows":1,"columns":[{"key":"date","kind":"date","title":"Date"},
        {"key":"debit","kind":"money","title":"Debit"},{"key":"credit","kind":"money","title":"Credit"}]})
    );
}

/// Direct entry is only a preview. Durable changes below use the journal bus.
pub fn edit(n: u32, minor: &str) -> Value {
    json!({"rowId":"row_00000000000000000000000001","field":"amount",
        "clientOpId":format!("cmd_{n:026}"),"value":{"minor":minor,"currency":"USD"}})
}

/// Independent expected totals. Each posting contributes n+3 and 7 minors.
fn footer(page: &Value, epoch: u32, horizon: &str, total: &str) {
    assert_eq!(page["queryEpoch"], epoch);
    assert_eq!(page["pinnedWatermark"], horizon);
    let zero = json!({"minor":"0","currency":"USD"});
    let debit = json!({"minor":total,"currency":"USD"});
    let (opening, closing) = if epoch == 8 {
        ("651", "1323")
    } else {
        ("0", total)
    };
    assert_eq!(
        page["pinnedFooterRows"],
        json!([{"opening_dr":{"minor":opening,"currency":"USD"},"opening_cr":zero,
        "debit":debit,"credit":zero,"closing_dr":{"minor":closing,"currency":"USD"},"closing_cr":zero}])
    );
}

/// First 41 posts have 21 odd entries on March 6 followed by 20 even on March 7.
pub struct Boundary {
    first: Vec<u8>,
    cursor: Value,
    ids: BTreeSet<String>,
}

impl Boundary {
    /// Resolve the first page independently of the generated journal identities.
    pub fn first(page: &Value) -> Check<Self> {
        footer(page, 7, "41", "1271");
        let rows = page["rows"].as_array().ok_or("missing rows")?;
        assert_eq!(rows.len(), 80);
        let mut ids = BTreeSet::new();
        let mut previous = "";
        let (pairs, remainder) = rows.as_chunks::<2>();
        assert!(remainder.is_empty());
        for (pair, seq) in pairs
            .iter()
            .zip((1..=41).step_by(2).chain((2..=38).step_by(2)))
        {
            let day = if seq % 2 == 1 {
                "2026-03-06"
            } else {
                "2026-03-07"
            };
            let mut amounts = Vec::new();
            for row in pair {
                assert_eq!(row["key"]["sortKey"], format!("41/{day}/{seq:020}"));
                let id = row["key"]["ulid"].as_str().ok_or("line")?;
                assert_eq!(PrefixedUlid::parse(id)?.prefix(), "jln");
                assert!(ids.insert(id.to_owned()));
                assert_eq!(row["cells"]["date"], json!({"text":day}));
                assert_eq!(row["cells"]["debit"]["currency"], "USD");
                amounts.push(
                    row["cells"]["debit"]["minor"]
                        .as_str()
                        .ok_or("minor")?
                        .parse::<i64>()?,
                );
                previous = id;
            }
            assert!(pair[0]["key"]["ulid"].as_str().ok_or("id")? < previous);
            amounts.sort_unstable();
            let mut expected = [seq + 3, 7];
            expected.sort_unstable();
            assert_eq!(amounts, expected);
        }
        assert_eq!(
            page["cursor"]["sortKey"],
            "41/2026-03-07/00000000000000000038"
        );
        assert_eq!(page["cursor"]["ulid"], previous);
        Ok(Self {
            first: canonicalize_jcs_bytes(page)?,
            cursor: page["cursor"].clone(),
            ids,
        })
    }

    /// The continuation must survive a committed writer and subsequent reopen.
    pub fn next(&self) -> Value {
        let mut v = request(7);
        v["cursor"] = self.cursor.clone();
        v
    }

    /// Only entry 40 remains. Entry 42 is outside the pinned prefix.
    pub fn tail(&self, page: &Value) -> Check {
        footer(page, 7, "41", "1271");
        assert_eq!(page.get("cursor"), Some(&Value::Null));
        let rows = page["rows"].as_array().ok_or("tail")?;
        assert_eq!(rows.len(), 2);
        let mut amounts = Vec::new();
        for r in rows {
            assert_eq!(r["key"]["sortKey"], "41/2026-03-07/00000000000000000040");
            let id = r["key"]["ulid"].as_str().ok_or("id")?;
            assert!(!self.ids.contains(id));
            assert_eq!(r["cells"]["debit"]["currency"], "USD");
            amounts.push(r["cells"]["debit"]["minor"].as_str().ok_or("minor")?);
        }
        amounts.sort_unstable();
        assert_eq!(amounts, ["43", "7"]);
        assert_ne!(rows[0]["key"]["ulid"], rows[1]["key"]["ulid"]);
        Ok(())
    }

    /// Revisit page zero without an explicit pin, then advance filters and reject stale retries.
    pub async fn verify(&self, mut fetch: impl AsyncFnMut(Value, u16) -> Check<Value>) -> Check {
        assert_eq!(
            canonicalize_jcs_bytes(&fetch(request(7), 200).await?)?,
            self.first
        );
        self.tail(&fetch(self.next(), 200).await?)?;
        let mut changed = request(7);
        changed["filters"]["period"]["start"] = "2026-03-07".into();
        let mut drift = self.next();
        drift["pinnedWatermark"] = "42".into();
        for bad in [changed.clone(), drift] {
            assert_eq!(
                fetch(bad, 422).await?["code"],
                "aifina.studio.invalid_session"
            );
        }
        changed["queryEpoch"] = 8.into();
        let day = fetch(changed, 200).await?;
        footer(&day, 8, "42", "672");
        assert_eq!(day["rows"].as_array().ok_or("day")?.len(), 42);
        assert_eq!(
            fetch(self.next(), 422).await?["code"],
            "aifina.studio.invalid_session"
        );
        footer(&fetch(request(9), 200).await?, 9, "42", "1323");
        Ok(())
    }
}

/// Seed three independent contributors with a restricted credit leg.
pub async fn seal(mut send: impl AsyncFnMut(Call) -> Check) -> Check {
    let dir = PrefixedUlid::from_parts("dir", 1, 0, 1)?;
    send(Call::new(
        "org.direction.create",
        "grid-direction",
        json!({"id":dir,"name":"Unit"}),
    ))
    .await?;
    for n in 44..=46 {
        let party = PartyId::from_parts(1, 0, u64::try_from(n)?);
        send(Call::new(
            "party.create",
            &format!("grid-party-{n}"),
            json!({"id":party,"kind":"org","name":format!("Supplier {n}")}),
        ))
        .await?;
        let mut call = post(n);
        for line in call.body["entries"][0]["lines"]
            .as_array_mut()
            .ok_or("lines")?
        {
            line["leg"]["hotSlots"]["partyId"] = json!(party);
        }
        call.body["entries"][0]["lines"][3]["leg"]["hotSlots"]["directionId"] = json!(dir);
        send(call).await?;
    }
    Ok(())
}

/// Restricted readers see only the safe aggregate, never a drill or the hidden opposite leg.
pub async fn restricted(port: &dyn SemanticQuery, owner: &TenantCtx, peers: &[TenantCtx]) -> Check {
    let mut q = card();
    q.limit = 200;
    for peer in peers {
        let control = port.execute(peer, q.clone()).await?;
        assert_eq!(control.data["pinnedWatermark"], "1");
        assert_eq!(
            control.data["rows"]
                .as_array()
                .ok_or("foreign control")?
                .len(),
            2
        );
        q.view_key = "reports.account_osv".into();
        assert_eq!(
            port.execute(peer, q.clone()).await?.data["rows"][0]["turnoverDr"],
            json!({"minor":"13","currency":"USD"})
        );
        q.view_key = "reports.card".into();
    }
    let control = port.execute(owner, q.clone()).await?;
    assert_eq!(control.data["rows"].as_array().ok_or("rows")?.len(), 90);
    let mut limited = owner.clone();
    limited.read_sensitive = false;
    limited.visible_direction_ids.clear();
    let sealed = port
        .execute(
            &limited,
            QueryRequest {
                view_key: "analytics.turnover".into(),
                filters: json!({"period":{"start":"2026-03-01","end":"2026-03-31"},
        "currency":"USD","bookCode":"MGMT","partialPolicy":"sealed_contour_partial"}),
                limit: 20,
                cursor: None,
            },
        )
        .await?;
    assert_eq!(
        sealed.data,
        json!({"rows":[{"scope":"__SEALED__","grpMask":3,
        "turnoverDr":{"minor":"165","currency":"USD"},"turnoverCr":{"minor":"165","currency":"USD"}}],"partialScope":true})
    );
    assert!(sealed.next_cursor.is_none());
    q.view_key = "reports.account_osv".into();
    let osv = port.execute(owner, q.clone()).await?;
    assert_eq!(
        osv.data["rows"][0]["turnoverDr"],
        json!({"minor":"1488","currency":"USD"})
    );
    for key in ["reports.card", "reports.account_osv", "reports.drilldown"] {
        q.view_key = key.into();
        if key == "reports.drilldown" {
            q.filters["token"] = osv.data["rows"][0]["debitToken"].clone();
        }
        let e = port
            .execute(&limited, q.clone())
            .await
            .err()
            .ok_or("expanded sealed cell")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.analytics.scope_partial_restricted")
        );
    }
    Ok(())
}

/// Exact predecessor identities and principal amounts after journal backfill.
pub fn history(data: &Value) -> Check {
    assert_eq!(data["pinnedWatermark"], "37");
    assert_eq!(data["rows"].as_array().ok_or("legacy rows")?.len(), 2);
    for (i, side) in ["debit", "credit"].iter().enumerate() {
        let r = &data["rows"][i];
        assert_eq!(
            r["lineId"],
            format!("jln_01J0000000000000000000000{}", i + 1)
        );
        assert_eq!(r["side"], *side);
        assert_eq!(r["amount"], json!({"minor":"951","currency":"USD"}));
    }
    Ok(())
}

/// Compare a separate clean serial journal with the raced, reopened journal.
/// Project out generated identifiers while preserving sort position, date, side and units.
pub async fn serial(port: &dyn SemanticQuery, control: &TenantCtx, raced: &TenantCtx) -> Check {
    let mut expected = Vec::new();
    for owner in [control, raced] {
        let mut q = card();
        q.limit = 200;
        let result = port.execute(owner, q).await?;
        assert_eq!(result.data["pinnedWatermark"], "42");
        assert!(result.next_cursor.is_none());
        let mut rows = Vec::new();
        for row in result.data["rows"].as_array().ok_or("serial rows")? {
            assert_eq!(row["side"], "debit");
            assert_eq!(row["amount"]["currency"], "USD");
            rows.push(canonicalize_jcs_bytes(&(
                &row["occurredOn"],
                &row["sortKey"],
                &row["amount"],
            ))?);
        }
        rows.sort_unstable();
        assert_eq!(rows.len(), 84);
        if expected.is_empty() {
            expected = rows;
        } else {
            assert_eq!(rows, expected);
        }
    }
    eprintln!("serial and replayed pin 42: 84 rows, 1323 USD minor");
    Ok(())
}
