//! Exercise the durable invocation boundary against the v1 behavior corpus.
//! The external provider gets only inputs. Match committed evidence against fixture literals.
use aifina_core::{
    CommandReceiptId, PrefixedUlid, SessionId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{
    CommandBus, SemanticQuery,
    assistant_metering::{MeteringIntent, ProviderDecision},
};
use aifina_store_sqlite::adapters::{
    agent_events::{Evidence, project},
    assistant_metering::{Change, VaultUpdate},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
#[path = "scripts.rs"]
mod scripts;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn agentools_root() -> PathBuf {
    if let Some(root) = std::env::var_os("AIFINA_PROJECTS_ROOT").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(root).join("packages/agentools");
        if candidate.is_dir() {
            return candidate;
        }
    }
    let rel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/agentools");
    if rel.is_dir() {
        return rel;
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join("projects/packages/agentools");
    }
    rel
}

fn corpus() -> Test<BTreeMap<String, Value>> {
    let root = agentools_root();
    let mut cases = BTreeMap::new();
    for (level, count) in [("l1", 120), ("l2", 56), ("l3", 37)] {
        let start = cases.len();
        for entry in fs::read_dir(root.join("fixtures/v1/vectors").join(level))? {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let case: Value = serde_json::from_slice(&fs::read(&path)?)?;
            let id = case["id"].as_str().ok_or("missing id")?.to_owned();
            assert_eq!(path.file_stem().and_then(|s| s.to_str()), Some(id.as_str()));
            assert_eq!(case["vector_class"], "behavior", "{id}");
            assert_eq!(case["spec_rev"], "v1", "{id}");
            assert!(cases.insert(id.clone(), case).is_none(), "duplicate {id}");
        }
        assert_eq!(cases.len() - start, count, "{level}");
    }
    Ok(cases)
}

// v1 matcher: ordered event subsequence, partial object properties, exact list lengths.
fn contains(expected: &Value, actual: &Value) -> bool {
    match expected {
        Value::Object(map) => {
            actual.is_object()
                && map
                    .iter()
                    .all(|(k, v)| actual.get(k).is_some_and(|a| contains(v, a)))
        }
        Value::Array(values) => actual.as_array().is_some_and(|rows| {
            rows.len() == values.len() && values.iter().zip(rows).all(|(v, a)| contains(v, a))
        }),
        _ => expected == actual,
    }
}
fn check(id: &str, expect: &Value, result: &Value) -> Test {
    assert_eq!(result["final_state"], expect["final_state"], "{id}");
    assert_eq!(result["error"]["code"], expect["error"]["code"], "{id}");
    let mut audit = result["audit"].as_array().ok_or("missing audit")?.iter();
    for field in ["events", "observations"] {
        for row in expect[field].as_array().into_iter().flatten().filter(|v| {
            v["kind"]
                .as_str()
                .is_some_and(|k| k.starts_with("audit.") || k == "audit_sink")
        }) {
            assert!(
                audit.any(|event| contains(row, event)),
                "{id} missing {row}, got {}",
                result["audit"]
            );
        }
    }
    Ok(())
}

pub(super) async fn exercise(
    bus: &dyn CommandBus,
    query: &dyn SemanticQuery,
    owner: &TenantCtx,
    receipt_status: u16,
) -> Test {
    let root = tempfile::tempdir()?;
    let vault = aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter::new(
        root.path(),
        zeroize::Zeroizing::new([12; 32]),
    )?;
    let mut passed = 0;
    for (id, case) in corpus()? {
        let ctx = TenantCtx {
            session_id: SessionId::generate(),
            correlation_id: CommandReceiptId::generate(),
            ..owner.clone()
        };
        let run = PrefixedUlid::generate("evt")?;
        let fingerprint = jcs_sha256_hex(&(&case["given"], &case["script"]))?;
        let request = jcs_sha256_hex(&(&id, &ctx.org_id, &ctx.session_id))?;
        Change::open(MeteringIntent {
            run: run.clone(),
            plan: PrefixedUlid::generate("pln")?,
            step: 1,
            fingerprint: fingerprint.clone(),
            decision: ProviderDecision::Deterministic,
            reserve: 0,
            provider_terms: None,
            expires_at_ms: jiff::Timestamp::now().as_millisecond() + 300_000,
        })
        .commit(bus, &ctx)
        .await
        .map_err(|e| format!("{id} open: {e}"))?;
        let result = scripts::invoke(&case["given"], &case["script"], &case["spec_rule_ids"])
            .map_err(|e| format!("unsupported {id}: {e}"))?;
        let evidence = Evidence {
            id: run.clone(),
            tool: case["given"]["tools"][0]["name"]
                .as_str()
                .ok_or("tool")?
                .into(),
            arguments: canonicalize_jcs_string(&json!({"sha256":fingerprint}))?,
            result: canonicalize_jcs_string(&result)?,
            metadata: canonicalize_jcs_string(&json!({"request":request,"vector":id}))?,
            vault: VaultUpdate {
                previous: vec![],
                sealed: vault.encrypt_content(&ctx.org_id, &request, b"{}")?,
            },
        };
        let open = project(query, &ctx, run.as_str()).await?;
        assert_eq!(open.data["window"]["state"], "intent", "{id}");
        assert!(open.data["event"].is_null(), "{id}");
        let ctx = TenantCtx {
            correlation_id: CommandReceiptId::generate(),
            ..ctx
        };
        let receipt = evidence
            .record(bus, &ctx, request, &fingerprint)
            .await
            .map_err(|e| format!("{id} record: {e}"))?;
        assert_eq!(receipt.status_code, receipt_status, "{id}");
        assert!(!receipt.idempotency_replayed, "{id}");
        let page = project(query, &ctx, run.as_str())
            .await
            .map_err(|e| format!("{id} read: {e}"))?;
        assert_eq!(page.data["window"]["state"], "settled", "{id}");
        assert_eq!(page.data["event"]["metadata"]["vector"], id);
        for actual in [&page.data["event"]["result"], &receipt.data["toolResult"]] {
            check(&id, &case["expect"], actual).map_err(|e| format!("{id}: {e}"))?;
        }
        let outsider = TenantCtx {
            session_id: SessionId::generate(),
            ..ctx
        };
        assert!(
            project(query, &outsider, run.as_str()).await?.data["event"].is_null(),
            "{id}"
        );
        let output = &page.data["event"]["result"];
        eprintln!(
            "vector {id} {} {} audit={} settled isolated",
            output["final_state"], output["error"]["code"], output["audit"]
        );
        passed += 1;
    }
    assert_eq!(passed, 213);
    Ok(())
}
