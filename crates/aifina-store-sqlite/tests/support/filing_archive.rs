//! Both test targets must pass their own publisher's Signed type to the shared fixture.
use super::super::signed;
use super::{Fx, Test};
use serde_json::json;

#[test]
fn expiry_rejects_manifest_in_place_of_signed_archive() -> Test {
    let mut pack = signed::release(Some(signed::schedule()))?;
    pack.bytes = pack.manifest.as_bytes().to_vec();
    let mut f = Fx::with_pack(&pack)?;
    f.seed(
        "export",
        &[(
            "sale",
            "EAEU_DIRECT_EXPORT",
            90_000,
            "2026-05-15",
            json!({"destinationCountry":"BY","commodityCode":"6109100000","grossWeightMg":1500,"direction":"EXPORT"}),
        )],
    )?;
    f.cmd(
        "sellers.report.post",
        json!({"cabinetId":f.cab,"externalReportId":"export"}),
    )?;
    let err = f
        .cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-12"}))
        .err()
        .ok_or("accepted manifest without archive")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (
            422,
            "aifina.validation.invalid_payload",
            "installed archive digest mismatch"
        )
    );
    assert_eq!(
        f.get("export")?["vatZeroTracker"][0]["status"],
        "PENDING_180D"
    );
    assert!(f.outbox("org.radar.signal.v1")?.is_empty());
    Ok(())
}
