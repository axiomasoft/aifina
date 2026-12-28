//! Only a digest-pinned ATCP with an externally registered signing key can add global sources.
use super::*;
use aifina_docs::legal_rag::sources::LegalSources;
use aifina_docs::legal_rag::{LegalPeriod, NormKey};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use aifina_tax::ports::Param;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    archive_base64: String,
}

pub(super) async fn install(
    db: &mut impl TaxStorePort,
    input: &Value,
    local: bool,
) -> Result<String, ProblemDetails> {
    let request: Import = serde_json::from_value(input.clone()).map_err(invalid)?;
    let pack = aifina_tax_host::atcp_archive::decode_archive(&request.archive_base64, None)?;
    let digest = hex::encode(Sha256::digest(&pack.bytes));
    let rows=db.rows("SELECT id,signature_meta FROM regc_package WHERE pack_kind='legal_evidence' AND manifest_hash=$1",vec![digest.as_str().into()]).await?;
    let package = rows.first().ok_or_else(denied)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Anchor {
        legal_verify_key_hex: String,
        legal_evidence_sha256: String,
    }
    let anchor: Anchor = serde_json::from_str(&package["signature_meta"]).map_err(invalid)?;
    let key: [u8; 32] = hex::decode(&anchor.legal_verify_key_hex)
        .map_err(invalid)?
        .try_into()
        .map_err(|_| denied())?;
    VerifyingKey::from_bytes(&key)
        .map_err(invalid)?
        .verify_strict(
            &pack.archive.manifest,
            &Signature::from_slice(&pack.archive.signature).map_err(invalid)?,
        )
        .map_err(|_| denied())?;
    let file = pack
        .archive
        .files
        .get("legal.json")
        .ok_or_else(|| invalid("legal.json missing"))?;
    if hex::encode(Sha256::digest(file)) != anchor.legal_evidence_sha256 {
        return Err(denied());
    }
    let sources: LegalSources = serde_json::from_slice(file).map_err(invalid)?;
    sources.validate()?;
    if sources
        .revisions
        .iter()
        .any(|r| r.signing_key_ref != anchor.legal_verify_key_hex)
    {
        return Err(denied());
    }
    if local {
        for r in &sources.revisions {
            insert(
                db,
                "kk_legal_doc_r0",
                &[("revision", r.revision.as_str())],
                r.period,
                r,
            )
            .await?
        }
        for n in &sources.norms {
            insert(db, "kk_legal_norm_r1", &keys(&n.key), n.period, n).await?
        }
        for h in &sources.headings {
            insert(db, "kk_legal_toc_r2", &keys(&h.key), h.period, h).await?
        }
        for e in &sources.edges {
            let [rev, norm] = keys(&e.from);
            insert(
                db,
                "kk_legal_cross_ref_edges",
                &[
                    rev,
                    norm,
                    ("to_revision", e.to.revision.as_str()),
                    ("to_norm_id", e.to.norm_id().as_str()),
                ],
                e.period,
                e,
            )
            .await?
        }
    } else {
        db.rows(
            "SELECT axioma.install_legal_sources($1,$2)::text AS installed",
            vec![
                digest.into(),
                std::str::from_utf8(file).map_err(invalid)?.into(),
            ],
        )
        .await?;
    }
    canonicalize_jcs_string(
        &json!({"aggregateId":package["id"],"revisions":sources.revisions.len()}),
    )
    .map_err(invalid)
}
fn keys(k: &NormKey) -> [(&'static str, &str); 2] {
    [
        ("revision", k.revision.as_str()),
        ("norm_id", k.norm_id().as_str()),
    ]
}
async fn insert(
    db: &mut impl TaxStorePort,
    table: &str,
    keys: &[(&str, &str)],
    p: LegalPeriod,
    record: &impl serde::Serialize,
) -> Result<(), ProblemDetails> {
    let raw = canonicalize_jcs_string(record).map_err(invalid)?;
    let mut args: Vec<Param> = keys.iter().map(|(_, v)| (*v).into()).collect();
    let predicate = keys
        .iter()
        .enumerate()
        .map(|(i, (k, _))| format!("{k}=${}", i + 1))
        .collect::<Vec<_>>()
        .join(" AND ");
    let old = db
        .rows(
            &format!("SELECT evidence FROM {table} WHERE {predicate}"),
            args.clone(),
        )
        .await?;
    if let Some(row) = old.first() {
        return if row["evidence"] == raw {
            Ok(())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "Immutable legal source differs",
            )
            .with_status(409))
        };
    }
    let names = keys.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(",");
    args.extend([
        p.valid_from.to_string().into(),
        p.valid_to.map(|d| d.to_string()).unwrap_or_default().into(),
        p.published_at.to_string().into(),
        raw.into(),
    ]);
    let bindings = (1..=args.len())
        .map(|i| {
            if i == keys.len() + 2 {
                format!("NULLIF(${i},'')")
            } else {
                format!("${i}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!("INSERT INTO {table}({names},valid_from,valid_to,published_at,evidence) VALUES({bindings})"),args).await?;
    Ok(())
}

#[test]
fn legal_evidence_immutable_revision_including_replace() -> Result<(), Box<dyn std::error::Error>> {
    let db = rusqlite::Connection::open_in_memory()?;
    let specs = aifina_schema_gen::legal_tables::tables();
    db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
        &specs[0],
    )?)?;
    let rev = aifina_core::DocumentId::generate();
    db.execute("INSERT INTO kk_legal_doc_r0(revision,valid_from,published_at,evidence) VALUES(?1,'2026-03-01','2026-02-01','original')",[rev.as_str()])?;
    for sql in [
        "UPDATE kk_legal_doc_r0 SET evidence='changed'",
        "DELETE FROM kk_legal_doc_r0",
        "INSERT OR REPLACE INTO kk_legal_doc_r0 SELECT revision,valid_from,valid_to,published_at,'changed' FROM kk_legal_doc_r0",
    ] {
        assert!(db.execute(sql, []).is_err());
    }
    assert_eq!(
        db.query_row("SELECT evidence FROM kk_legal_doc_r0", [], |r| r
            .get::<_, String>(0))?,
        "original"
    );
    Ok(())
}
