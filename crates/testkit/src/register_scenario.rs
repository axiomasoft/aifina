//! Cross-store history, extension references and immutable accrual contract.
use crate::document_scenario::Call;
use aifina_core::{CustomRecordId, DocumentId, PartyId, PrefixedUlid};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn id(prefix: &str) -> Result<PrefixedUlid, String> {
    PrefixedUlid::generate(prefix).map_err(|e| e.to_string())
}
pub(crate) async fn exercise(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    doc: &DocumentId,
) -> Result<(), String> {
    let root = id("dir")?;
    let child = id("dir")?;
    for (node, parent, tag) in [(&root, None, "root"), (&child, Some(&root), "child")] {
        dispatch(Call::new(
            "org.direction.create",
            tag,
            json!({"id":node,"parentId":parent,"name":tag}),
        ))
        .await?;
    }
    assert_eq!(
        query("org.direction.tree", json!({"id":root})).await?,
        json!([root, child])
    );
    dispatch(Call::new("org.article.create","article",json!({"id":id("art")?,"name":"Revenue","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}))).await?;
    let party = PartyId::generate();
    dispatch(Call::new(
        "party.create",
        "party",
        json!({"id":party,"kind":"org","name":"Example"}),
    ))
    .await?;
    let custom = CustomRecordId::generate();
    let data = json!({"tags":["example"],"version":2});
    dispatch(Call::new(
        "studio.record.create",
        "custom",
        json!({"id":custom,"entityKey":"custom.reference","data":data}),
    ))
    .await?;
    assert_eq!(query("studio.record", json!({"id":custom})).await?, data);
    for (entity, target) in [
        ("party_party", party.as_str()),
        ("doc_header", doc.as_str()),
    ] {
        dispatch(Call::new("studio.link.create",entity,json!({"id":id("lnk")?,"source":{"entity":"custom.reference","id":custom},"target":{"entity":entity,"id":target},"linkName":entity}))).await?;
    }

    let resource = id("res")?;
    for (key, view, field, subject, value_field, first, second) in [
        (
            "party.version.supersede",
            "party.version.as_of",
            "partyId",
            party.as_str(),
            "attributes",
            json!({"name":"Alpha","branchCode":null,"taxStatus":"STANDARD"}),
            json!({"name":"Beta","branchCode":null,"taxStatus":"STANDARD"}),
        ),
        (
            "info.version.supersede",
            "info.as_of",
            "resourceId",
            resource.as_str(),
            "value",
            json!({"rate":1}),
            json!({"rate":2}),
        ),
    ] {
        let old = id("ver")?;
        let version = |version: &PrefixedUlid, previous: Option<&PrefixedUlid>, value: &Value| json!({(field):subject,"id":version,"previous":previous,"valid":{"validFrom":"2026-03-01","validTo":"2026-04-01"},(value_field):value});
        let filters =
            |day: &str, at: u64| json!({(field):subject,"slice":{"validOn":day,"knownAtMs":at}});
        dispatch(Call::new(
            key,
            &format!("{key}-old"),
            version(&old, None, &first),
        ))
        .await?;
        let known = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        let at = u64::try_from(known.as_millis()).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(2));
        let replacement = id("ver")?;
        assert!(
            dispatch(Call::new(
                key,
                &format!("{key}-overlap"),
                version(&replacement, None, &second)
            ))
            .await
            .is_err()
        );
        dispatch(Call::new(
            key,
            &format!("{key}-new"),
            version(&replacement, Some(&old), &second),
        ))
        .await?;
        assert!(
            dispatch(Call::new(
                key,
                &format!("{key}-stale"),
                version(&id("ver")?, Some(&old), &first)
            ))
            .await
            .is_err()
        );
        assert_eq!(query(view, filters("2026-03-01", at)).await?, first);
        const LATEST: u64 = 9_007_199_254_740_991;
        assert_eq!(query(view, filters("2026-03-31", LATEST)).await?, second);
        assert_eq!(
            query(view, filters("2026-04-01", LATEST)).await?,
            Value::Null
        );
        assert_eq!(
            query(view, filters("2026-02-28", LATEST)).await?,
            Value::Null
        );
    }
    let base = id("cal")?;
    let accrual =
        |id: &PrefixedUlid, prior: Option<&PrefixedUlid>, period: &str, days: i64, amount: &str| {
            json!({
                "id": id,
                "displacesEntryId": prior,
                "registrationPeriod": period,
                "actionStart": "2026-03-01",
                "actionEnd": "2026-03-02",
                "baseStart": "2026-02-01",
                "baseEnd": "2026-02-28",
                "effectiveDaysMilli": days,
                "amount": {"minor": amount, "currency": "USD"}
            })
        };
    let closed_err = dispatch(Call::new(
        "calc.accrual.record",
        "accrual-closed-period",
        accrual(&id("cal")?, None, "2026-02-01", 2000, "10"),
    ))
    .await
    .err()
    .ok_or("accrual into closed/past registration_period must fail")?;
    assert!(
        closed_err.contains("period_locked"),
        "expected period_locked rejection for past period, got: {closed_err}"
    );
    assert!(
        dispatch(Call::new(
            "calc.accrual.record",
            "accrual-negative-primary-days",
            accrual(&id("cal")?, None, "2026-03-01", -1000, "-10")
        ))
        .await
        .is_err()
    );
    dispatch(Call::new(
        "calc.accrual.record",
        "accrual",
        accrual(&base, None, "2026-03-01", 2000, "10"),
    ))
    .await?;
    dispatch(Call::new(
        "calc.accrual.record",
        "displace",
        accrual(&id("cal")?, Some(&base), "2026-03-01", -2000, "-10"),
    ))
    .await?;
    assert!(
        dispatch(Call::new(
            "calc.accrual.record",
            "duplicate-displacement",
            accrual(&id("cal")?, Some(&base), "2026-03-01", -2000, "-10")
        ))
        .await
        .is_err()
    );
    Ok(())
}
