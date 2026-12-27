//! Signed wire seam routes for construction KS-2/KS-3 packages and M-15 tolling reports.

use crate::{
    ApiState, idempotency::unique_key, middleware::PipelineRequestContext,
    router::dispatch_idempotent_command, wire::jcs_problem_response,
};
use aifina_bridges::{
    construction::{KsPackageEnvelope, M15ReportEnvelope},
    sibling::deal::invalid,
};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_store_sqlite::adapters::construction::{CMD_KS_PACKAGE, CMD_M15_REPORT};
use axum::{
    Router,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;

#[path = "construction_lookup.rs"]
mod lookup;

pub(crate) const KS_PACKAGES_PATH: &str = "/api/v1/seams/construction/ks-packages";
pub(crate) const KS_PACKAGE_LOOKUP_PATH: &str = lookup::KS_PACKAGE_LOOKUP_PATH;
pub(crate) const M15_REPORTS_PATH: &str = "/api/v1/seams/construction/m15-reports";

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(KS_PACKAGES_PATH, post(ks_packages))
        .route(KS_PACKAGE_LOOKUP_PATH, get(lookup::ks_package_lookup))
        .route(M15_REPORTS_PATH, post(m15_reports))
}

fn raw_jcs(headers: &HeaderMap, pctx: &PipelineRequestContext) -> Result<Vec<u8>, ProblemDetails> {
    unique_key(headers, || invalid("ambiguous Idempotency-Key header"))?;
    canonicalize_jcs_bytes(&pctx.parsed_body).map_err(invalid)
}

async fn ks_packages(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let (env, accepted) = match raw_jcs(&headers, &pctx).and_then(|raw| {
        let env = KsPackageEnvelope::parse(&raw)?;
        if env.gen_contractor_fee_netted.is_some_and(|f| f.minor != 0) {
            return Err(aifina_core::problem_from_code(
                "aifina.construction.netting_gen_fee_prohibited",
                "netting general contractor fee inside KS-2 is prohibited",
            )
            .with_status(422)
            .with_hint("Post 100% subcontract works plus a separate counter UPD 5.03 with VAT."));
        }
        let acc = env.accepted_net()?;
        Ok((env, acc))
    }) {
        Ok(pair) => pair,
        Err(p) => return jcs_problem_response(&p),
    };
    dispatch_idempotent_command(state, pctx, CMD_KS_PACKAGE, StatusCode::OK, move |_| {
        json!({
            "schema": env.schema,
            "contractUuid": env.contract_uuid,
            "stageNumber": env.stage_number,
            "acceptedNet": {"currency": accepted.currency.as_str(), "minor": accepted.minor.to_string()},
            "ks2Vat": env.ks2_vat,
            "retainageGuarantee": env.retainage_guarantee,
        })
    })
    .await
}

async fn m15_reports(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let env = match raw_jcs(&headers, &pctx).and_then(|raw| M15ReportEnvelope::parse(&raw)) {
        Ok(e) => e,
        Err(p) => return jcs_problem_response(&p),
    };
    dispatch_idempotent_command(state, pctx, CMD_M15_REPORT, StatusCode::OK, move |_| {
        json!({
            "schema": env.schema,
            "contractUuid": env.contract_uuid,
            "operation": env.operation,
            "itemCode": env.item_code,
            "qtyMicro": env.qty_micro,
            "amount": env.amount,
            "m15DocRef": env.m15_doc_ref,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApiConfig, build_router, wire::WireSignatureInput};
    use aifina_bridges::construction::{KS_PACKAGE_SCHEMA, M15_REPORT_SCHEMA};
    use aifina_core::jcs_sha256_hex;
    use aifina_licensing::{
        PlaneCVerdict, ThreePlaneEvaluator,
        op_registry::{OperationLicenseClass, classify_http_operation},
    };
    use aifina_ports::{EntitlementMode, UiSchemaDocument};
    use aifina_studio::{adapters::yaml_loader, domain::catalog_guard::CatalogGuard};
    use aifina_testkit::license::test_signing_key;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::Value;
    use std::{
        collections::{BTreeMap, BTreeSet},
        path::Path,
    };
    use tower::ServiceExt;

    const NOW: i64 = 1_800_000_000;

    async fn call(
        app: &Router,
        path: &str,
        body: &[u8],
        sig: Option<String>,
        idemp: Option<&str>,
    ) -> Result<(u16, String, Vec<u8>), Box<dyn std::error::Error>> {
        let mut r = Request::builder()
            .method("POST")
            .uri(path)
            .header("Content-Type", "application/json");
        if let Some(s) = sig {
            r = r.header("X-Axioma-Wire-Signature", s);
        }
        if let Some(k) = idemp {
            r = r.header("Idempotency-Key", k);
        }
        let res = app
            .clone()
            .oneshot(r.body(Body::from(body.to_vec()))?)
            .await?;
        let st = res.status().as_u16();
        let rep = res
            .headers()
            .get("X-Idempotency-Replayed")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        Ok((st, rep, to_bytes(res.into_body(), 65_536).await?.to_vec()))
    }

    #[tokio::test]
    async fn wire_seam_envelopes_and_studio_forms() -> Result<(), Box<dyn std::error::Error>> {
        let sk = test_signing_key();
        let mut st = ApiState::new(ApiConfig::default(), Default::default());
        let tenant_id = st.default_tenant_id.clone();
        let org_id = st.default_org_id.clone();
        st.bind_wire_key("cns", sk.verifying_key(), tenant_id, org_id);
        st.set_clock_override_epoch_secs(Some(NOW));
        let st = Arc::new(st);
        let app = build_router(Arc::clone(&st));
        let (dg, u7) = ("ab".repeat(32), "0195a000-abcd-7ef0-8abc-def012345678");
        let ks = format!(
            r#"{{"acceptedOn":"2026-06-25","contractUuid":"{u7}","edoEnvelopeRef":"edo-003","ks2TotalGross":{{"currency":"RUB","minor":"1220000000"}},"ks2Vat":{{"currency":"RUB","minor":"220000000"}},"retainageGuarantee":{{"currency":"RUB","minor":"61000000"}},"retainageReleaseDate":"2028-06-25","role":"GENERAL_CONTRACTOR","schema":"{KS_PACKAGE_SCHEMA}","smeta421Digest":"{dg}","stageNumber":1}}"#
        );
        let sg = |p: &str, b: &[u8], n: u8| {
            WireSignatureInput {
                method: "POST",
                target: p,
                timestamp_secs: NOW,
                nonce: &format!("construction-test-nonce-{n:02}"),
                jcs_body: b,
            }
            .header_value("cns", &sk)
        };

        assert_eq!(
            call(
                &app,
                KS_PACKAGES_PATH,
                ks.as_bytes(),
                None,
                Some("construction-idemp-k0")
            )
            .await?
            .0,
            401
        );
        assert_eq!(
            call(
                &app,
                KS_PACKAGES_PATH,
                ks.as_bytes(),
                Some(sg(KS_PACKAGES_PATH, ks.as_bytes(), 1)),
                None
            )
            .await?
            .0,
            400
        );
        let flt = ks.replace("\"1220000000\"", "1220000000.0");
        assert!(matches!(
            call(
                &app,
                KS_PACKAGES_PATH,
                flt.as_bytes(),
                Some(sg(KS_PACKAGES_PATH, flt.as_bytes(), 2)),
                Some("construction-idemp-kf")
            )
            .await?
            .0,
            400 | 422
        ));

        assert_eq!(
            classify_http_operation("POST", KS_PACKAGES_PATH),
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:construction"
            }
        );
        let v = PlaneCVerdict {
            active_slots: BTreeSet::from(["app:accounting".into()]),
            slot_paid_through: BTreeMap::new(),
            max_active_orgs: Some(1),
            max_concurrent_seats: Some(10),
            max_active_venues: None,
            max_storage_bytes: 0,
            tariffler_policy_epoch: 1,
            monthly_ai_credits_minor: 0,
            extra_quotas: BTreeMap::new(),
            scope_key: None,
            scope_attrs: BTreeMap::new(),
        };
        assert_eq!(
            ThreePlaneEvaluator::require_slot(&v, "conf:construction")
                .err()
                .ok_or("402")?
                .status,
            402
        );
        st.set_entitlement_mode(&st.default_org_id, EntitlementMode::ExpiredReadExportOnly);
        assert_eq!(
            call(
                &app,
                KS_PACKAGES_PATH,
                ks.as_bytes(),
                Some(sg(KS_PACKAGES_PATH, ks.as_bytes(), 3)),
                Some("construction-idemp-kro")
            )
            .await?
            .0,
            402
        );
        st.set_entitlement_mode(&st.default_org_id, EntitlementMode::Active);

        let (s1, r1, b1) = call(
            &app,
            KS_PACKAGES_PATH,
            ks.as_bytes(),
            Some(sg(KS_PACKAGES_PATH, ks.as_bytes(), 4)),
            Some("construction-idemp-ks1"),
        )
        .await?;
        let (s2, r2, b2) = call(
            &app,
            KS_PACKAGES_PATH,
            ks.as_bytes(),
            Some(sg(KS_PACKAGES_PATH, ks.as_bytes(), 5)),
            Some("construction-idemp-ks1"),
        )
        .await?;
        assert_eq!(
            (s1, r1.as_str(), s2, r2.as_str(), b1 == b2),
            (200, "false", 200, "true", true),
            "b1={} b2={}",
            String::from_utf8_lossy(&b1),
            String::from_utf8_lossy(&b2),
        );

        let m15 = format!(
            r#"{{"amount":{{"currency":"RUB","minor":"200000000"}},"contractUuid":"{u7}","itemCode":"STEEL-01","m15DocRef":"M15-001","operation":"RECEIPT_M15","qtyMicro":"10000000","reportedOn":"2026-05-04","role":"GENERAL_CONTRACTOR","schema":"{M15_REPORT_SCHEMA}","smeta421Digest":"{dg}"}}"#
        );
        assert_eq!(
            call(
                &app,
                M15_REPORTS_PATH,
                m15.as_bytes(),
                Some(sg(M15_REPORTS_PATH, m15.as_bytes(), 6)),
                Some("construction-idemp-m1")
            )
            .await?
            .0,
            200
        );
        let bad = m15.replace("\"10000000\"", "\"0\"");
        assert_eq!(
            call(
                &app,
                M15_REPORTS_PATH,
                bad.as_bytes(),
                Some(sg(M15_REPORTS_PATH, bad.as_bytes(), 7)),
                Some("construction-idemp-m0")
            )
            .await?
            .0,
            422
        );

        let yaml_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs/construction/studio/construction_forms.aifina.yaml");
        let yaml = std::fs::read_to_string(&yaml_path)?;
        assert!(yaml.lines().count() <= 160);
        let doc: Value = serde_json::from_slice(&yaml_loader::load(&yaml)?.jcs)?;
        CatalogGuard::from_schema()
            .map_err(|e| format!("{e:?}"))?
            .validate_renderer_document(&UiSchemaDocument {
                form_key: "construction.pbu2_workbench".into(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&doc)?,
                schema_json: doc,
            })?;
        Ok(())
    }
}
