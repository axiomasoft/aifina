//! Shared oracles for certified-provider boundaries. No private keys or real identities.
use crate::document_scenario::Call;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::*;
use serde_json::{Value, json};
use std::sync::Mutex;

/// Test errors retain the original store, protocol or assertion context.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Same envelope in independent serial and interrupted histories.
pub const ENV: &str = "doc_01J00000000000000000000321";
/// Enrolled vault subject.
pub const VAULT: &str = "pii_01J00000000000000000000322";
/// Detached payload, CP1251 with CRLF.
pub const ORIGINAL: &[u8] = b"\xcf\xee\xe4\xef\xe8\xf1\xfc\r\n";
/// Independent Nettle Streebog vectors, including the original line ending.
pub const DIGEST: &str = "9831b07878bf94c32c489ef69f7ff1c994af0a9ac0114e12b54cbbe022e78752";
const WIDE: &str = "b92c5b63eb4bcdddf1697d034ca65d4efa0e69e52099a25f0bad3ad5e504abcb5fb80bc6b1713317dacc5f24d4169b4749b7dbc21ebcad1311d62f39b0864476";
const XML:&[u8]=r#"<Доверенность ВерсФорм="003"><СвДов НомДовер="mandate" ДатаВыдДовер="2026-01-01" СрокДейст="2026-12-31"/><СвДоверит ИННЮЛ="7700000001"/><СвУпПред ИННФЛ="770000000012" СНИЛС="sample" ДатаРожд="1970-01-01" ФИО="sample"/><МашПолн КодПолн="DOC" НаимПолн="Document"/></Доверенность>"#.as_bytes();
/// 2026-04-01 10:00 UTC.
pub const TEN: i64 = 1_775_037_600_000;
/// Tables under paired tenant policies.
pub const TABLES: &[&str] = &[
    "doc_ukep_challenge",
    "doc_ukep_signature",
    "local_cades_enhance_queue",
    "doc_mchd_registry",
    "doc_mchd_cache",
    "doc_edo_envelope",
    "doc_edo_artifact",
    "doc_edo_delivery",
];
/// Ordered composite parent edges, in addition to the organization FK.
pub const EDGES: &[(usize, &str, &str, bool)] = &[
    (0, "envelope_id", TABLES[5], false),
    (1, "envelope_id", TABLES[5], false),
    (1, "signer_vault_id", "hr_pii_vault", false),
    (1, "mchd_id", TABLES[3], false),
    (2, "signature_id", TABLES[1], false),
    (3, "representative_vault_id", "hr_pii_vault", false),
    (4, "mchd_id", TABLES[3], false),
    (5, "document_id", "doc_primary_header", false),
    (6, "id", TABLES[5], false),
];
/// Original title, incoming X Long, mandate and grantor under the host's immutable custody.
pub async fn provision(
    ctx: &TenantCtx,
    cas: &dyn FileCustodyPort,
    root: &std::path::Path,
) -> Res<String> {
    let put = async |b: &[u8], k: &str| {
        cas.put_immutable_blob(&ctx.org_id, b, "application/octet-stream", k)
            .await
            .map(|p| p.blob_ref)
    };
    let path = root.join(ctx.org_id.as_str()).join(ENV);
    std::fs::create_dir_all(&path)?;
    std::fs::write(
        path.join(format!("{DIGEST}.json")),
        canonicalize_jcs_bytes(&json!({
            "id":"doc_01J00000000000000000000323","guid":"mandate","principalInn":"7700000001",
            "representativeVaultId":VAULT,"xml":put(XML,"authority").await?,"grantorSignature":put(b"grant","grantor").await?,
            "authorityCode":"DOC","authorityName":"Document","documentAmount":{"minor":"10001","currency":"USD"},
            "parents":[{"guid":"root","allowsSubdelegation":true,"authorityCodes":["DOC"]}]
        }))?,
    )?;
    Ok(aifina_core::canonicalize_jcs_string(&[
        put(ORIGINAL, "title").await?,
        put(b"incoming", "signed").await?,
    ])?)
}
/// Independent service controls and a record of each actual CPRR request.
#[derive(Default)]
pub struct Services {
    case: Mutex<&'static str>,
    requests: Mutex<std::collections::BTreeSet<String>>,
}
impl Services {
    /// Select one failure at a time.
    pub fn select(&self, case: &'static str) {
        *self.case.lock().unwrap_or_else(|e| e.into_inner()) = case;
    }
    fn case(&self) -> &'static str {
        *self.case.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn timestamp(&self) -> i64 {
        match self.case() {
            "revoked" | "repeat" => TEN + 900_000,
            "outside" => 1_735_689_600_000,
            _ => TEN,
        }
    }
    fn calls(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}
fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "test provider unavailable",
    )
    .with_status(503)
}
impl XsdValidator for Services {
    fn validate(&self, xml: &[u8], schema: &str) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: xml == XML && schema == "EMCHD_1_003" && self.case() != "schema",
            schema_id: schema.into(),
            engine: "fixture".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}
impl EgressPort for Services {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(r.target_uri, "https://registry.test/check");
            assert_eq!(r.tls_pin_sha256, Some("12".repeat(32)));
            let raw = r.body_bytes.as_deref().ok_or_else(unavailable)?;
            let req: Value = serde_json::from_slice(raw).map_err(|_| unavailable())?;
            let id = req["requestId"].as_str().ok_or_else(unavailable)?;
            assert!(
                self.requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.into())
            );
            let mode = self.case();
            let inn = if mode == "representative" {
                "770000000013"
            } else {
                "770000000012"
            };
            assert_eq!(raw,canonicalize_jcs_bytes(&json!({"mchdGuid":"mandate","principalInn":"7700000001","representativeInn":inn,"requestId":id})).map_err(|_|unavailable())?);
            if mode == "unavailable" {
                return Err(unavailable());
            }
            let revoked = matches!(mode, "historical" | "revoked" | "repeat");
            let body = json!({"mchdGuid":"mandate","principalInn":"7700000001","representativeInn":inn,
            "requestId":id,"receivedAtMs":jiff::Timestamp::now().as_millisecond()-if mode=="stale"{300_001}else{0},
            "status":if revoked{"REVOKED"}else{"ACTIVE"},"revocationEffectiveAtMs":revoked.then_some(TEN+300_000),
            "amountLimit":{"minor":if mode=="excess"{"10000"}else{"10001"},"currency":if mode=="currency"{"EUR"}else{"USD"}}});
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&body).map_err(|_| unavailable())?,
            })
        })
    }
}
impl CryptoProvider for Services {
    fn sign_detached(
        &self,
        _: SignRequest,
        _: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(unavailable())
    }
    fn verify_detached(
        &self,
        payload: &[u8],
        s: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        let mode = self.case();
        let grant = payload == XML;
        let valid = if grant {
            s.der_bytes == b"grant" && mode != "grantor"
        } else {
            payload == ORIGINAL
                && matches!(
                    s.der_bytes.as_slice(),
                    b"bes" | b"wide" | b"xlong" | b"incoming"
                )
        };
        let time = self.timestamp();
        Ok(VerificationReport {
            valid: valid && s.detached,
            status_code: 0,
            cades_level: if s.der_bytes == b"incoming" && matches!(mode, "archive" | "no_index") {
                CadesLevel::CadesEA
            } else {
                s.level
            },
            trusted_tsp_gen_time_ms: (s.level == CadesLevel::CadesXLongType1).then_some(time),
            min_tsa_cert_not_after_ms: None,
            signer_inn: if grant {
                "7700000001"
            } else if mode == "representative" {
                "770000000013"
            } else {
                "770000000012"
            }
            .into(),
            signer_snils: Some(
                if mode == "identity" {
                    "wrong"
                } else {
                    "sample"
                }
                .into(),
            ),
            cert_serial_hex: "01".into(),
            skzi_product: "fixture".into(),
            skzi_version: "1".into(),
        })
    }
    fn enhance_cades(
        &self,
        s: &CmsSignature,
        level: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        assert_eq!(level, CadesLevel::CadesXLongType1);
        assert!(matches!(s.der_bytes.as_slice(), b"bes" | b"wide"));
        if self.case() == "tsa" {
            return Err(unavailable());
        }
        Ok(CmsSignature {
            level,
            detached: true,
            der_bytes: b"xlong".to_vec(),
        })
    }
    fn inspect_cms_metadata(&self, s: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        let enhanced = matches!(s.der_bytes.as_slice(), b"xlong" | b"incoming");
        let mode = self.case();
        let wide = s.der_bytes == b"wide" || (enhanced && mode == "wide");
        Ok(CmsMetadata {
            signer_thumbprint: "ab".repeat(32),
            signature_value_digest: "10".repeat(32),
            digest_oid: if wide {
                "1.2.643.7.1.1.2.3"
            } else {
                "1.2.643.7.1.1.2.2"
            }
            .into(),
            content_digest_hex: if wide { WIDE } else { DIGEST }.into(),
            has_signing_cert_v2: true,
            has_cades_xlt1_attrs_21_to_25: enhanced && mode != "missing25",
            has_ocsp_response: enhanced && mode != "ocsp",
            t_sig_ms: enhanced.then_some(self.timestamp()),
            has_ats_hash_index_v3: mode == "archive",
            archive_timestamp_v3_count: u32::from(matches!(mode, "archive" | "no_index")),
            tsa_cert_not_after_ms: vec![],
            archive_gen_times_ms: vec![],
            signer_inn: None,
            signer_snils: None,
            cert_serial_hex: "01".into(),
        })
    }
}
/// Reject a different code even when the status coincides.
pub fn problem<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Res {
    let e = result.err().ok_or("expected failure")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}
/// Verify the exact shared receipt and evidence projection, excluding transport WAL positions.
pub fn status(r: &CommandReceipt, expected: &str, replay: bool) -> Res {
    assert_eq!(r.idempotency_replayed, replay);
    let mut body = r.data.clone();
    if let Some(m) = body.as_object_mut()
        && m.remove("committedAtUtcMs").is_some()
    {
        assert_eq!(m.remove("newVersion"), Some(json!(1)));
    }
    body.as_object_mut().ok_or("receipt")?.remove("walLsn");
    assert_eq!(
        canonicalize_jcs_bytes(&body)?,
        format!(r#"{{"aggregateId":"doc_01J00000000000000000000321","status":"{expected}"}}"#)
            .as_bytes()
    );
    Ok(())
}
/// Force a new lookup for every validation. Lost registry responses must not create US 2007.
pub async fn mandates(
    services: &Services,
    path: &std::path::Path,
    dispatch: impl AsyncFn(Call) -> Result<CommandReceipt, ProblemDetails>,
    inspect: impl AsyncFn() -> Res<(String, i64, i64)>,
) -> Res {
    let original: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    const OK: &str = "MCHD_VERIFIED";
    const WAIT: &str = "IN_PENDING_CPRR_RETRY";
    const HOLD: &str = "IN_HOLD_MCHD_2007";
    services.select("no_index");
    let before = services.calls();
    problem(
        dispatch(Call::new(
            "edo.mchd.validate",
            "no_index",
            json!({"envelopeId":ENV}),
        ))
        .await,
        422,
        "aifina.edo.invalid",
    )?;
    assert_eq!(services.calls(), before);
    for (mode, expected, deliveries) in [
        ("active", OK, 0),
        ("archive", OK, 0),
        ("unavailable", WAIT, 0),
        ("stale", WAIT, 0),
        ("historical", OK, 0),
        ("revoked", HOLD, 1),
        ("repeat", HOLD, 1),
        ("schema", HOLD, 1),
        ("authority", HOLD, 1),
        ("grantor", HOLD, 1),
        ("representative", HOLD, 1),
        ("parent", HOLD, 1),
        ("delegation", HOLD, 1),
        ("cycle", HOLD, 1),
        ("excess", HOLD, 1),
        ("currency", HOLD, 1),
        ("identity", HOLD, 1),
        ("outside", HOLD, 1),
    ] {
        let mut policy = original.clone();
        match mode {
            "authority" => policy["authorityName"] = json!("Other"),
            "parent" => policy["parents"][0]["authorityCodes"] = json!(["OTHER"]),
            "delegation" => policy["parents"][0]["allowsSubdelegation"] = json!(false),
            "cycle" => policy["parents"][0]["guid"] = json!("mandate"),
            _ => {}
        }
        std::fs::write(path, canonicalize_jcs_bytes(&policy)?)?;
        services.select(mode);
        let before = services.calls();
        let receipt = dispatch(Call::new(
            "edo.mchd.validate",
            mode,
            json!({"envelopeId":ENV}),
        ))
        .await?;
        status(&receipt, expected, false)?;
        assert_eq!(services.calls(), before + 1, "{mode}");
        assert_eq!(inspect().await?, (expected.into(), deliveries, 0), "{mode}");
    }
    Ok(())
}

/// Populate the last schema without a challenge table (ebfc90c5 parent).
pub fn predecessor(baseline: &str, pg: bool) -> Res<String> {
    let prefix = if pg {
        "-- Table: public."
    } else {
        "-- Table: "
    };
    let (start, rest) = baseline
        .split_once(&format!("{prefix}doc_ukep_challenge"))
        .ok_or("challenge ddl")?;
    let (_, end) = rest
        .split_once(&format!("{prefix}doc_mchd_registry"))
        .ok_or("registry ddl")?;
    Ok(format!("{start}{prefix}doc_mchd_registry{end}"))
}
/// Scoped fixture SQL, using only generated identifiers and host-produced JCS references.
pub fn seed(ctx: &TenantCtx, pg: bool, refs: &str) -> String {
    let org = &ctx.org_id;
    let cipher = if pg { "decode('01','hex')" } else { "X'01'" };
    let reference = refs.replace('\'', "''");
    format!("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES('{org}','{VAULT}','{VAULT}','{}',{cipher},1);
    INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES('{org}','{ENV}','DIADOC','box','party','message','entity');
    INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES('{org}','{ENV}','IN_RECEIVED_RAW','{reference}');","aa".repeat(32))
}
/// Stable prior identity including the queue and original digest.
pub fn history(ctx: &TenantCtx, pg: bool) -> String {
    let org = &ctx.org_id;
    let actor = &ctx.actor_id;
    let blob = |s: &str| {
        if pg {
            format!("decode('{s}','hex')")
        } else {
            format!("X'{s}'")
        }
    };
    format!("INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,payload_streebog256,cms_der,cades_level,inspection_jcs)
    VALUES('{org}','doc_01J00000000000000000000324','{ENV}','{actor}','chl_01J00000000000000000000325','{VAULT}',{},{},'CADES_BES','{{\"principalInn\":\"7700000001\",\"profile\":\"CADES_BES\",\"requiresMandate\":true}}');
    INSERT INTO local_cades_enhance_queue(org_id,id,signature_id,next_attempt_at_ms,state) VALUES('{org}','doc_01J00000000000000000000326','doc_01J00000000000000000000324',1,'PENDING');",blob(DIGEST),blob("626573"))
}
/// Query exact durable values, excluding random transport identities.
pub const EVIDENCE:&str="SELECT s.id,q.id,s.payload_streebog256,s.cms_der,s.cades_level,q.state,s.inspection_jcs
 FROM doc_ukep_signature s JOIN local_cades_enhance_queue q ON q.org_id=s.org_id AND q.signature_id=s.id
 WHERE s.org_id=$1 AND s.envelope_id=$2";
/// Store evidence for comparison after reopening.
pub type Evidence = (String, String, Vec<u8>, Vec<u8>, String, String, String);
/// Literal expected states with single-row cardinality and redacted inspection.
pub fn evidence(rows: Vec<Evidence>, done: bool, prior: bool) -> Res<(String, String)> {
    assert_eq!(rows.len(), 1);
    let (s, q, digest, cms, level, state, raw) = rows.into_iter().next().ok_or("signature")?;
    if prior {
        assert_eq!(s, "doc_01J00000000000000000000324");
        assert_eq!(q, "doc_01J00000000000000000000326");
    }
    assert_eq!(hex::encode(digest), DIGEST);
    let expected = if done {
        ("CADES_X_LONG_TYPE1", "DONE", b"xlong".as_slice())
    } else {
        ("CADES_BES", "PENDING", b"bes".as_slice())
    };
    assert_eq!((level.as_str(), state.as_str(), cms.as_slice()), expected);
    assert!(!raw.contains("770000000012") && !raw.contains("sample"));
    let v: Value = serde_json::from_str(&raw)?;
    assert_eq!(v["profile"], expected.0);
    assert_eq!(v["requiresMandate"], true);
    if done {
        aifina_core::PrefixedUlid::parse_with_prefix(
            "req",
            v["mandateRequestId"].as_str().ok_or("missing request")?,
        )?;
    }
    Ok((s, q))
}
/// Durable receipt count and posting fence at each transition.
pub const COUNTS:&str="SELECT edo_state,
 (SELECT count(*) FROM doc_edo_delivery WHERE org_id=$1 AND effect_jcs LIKE '%US2007_MCHD_HOLD%' AND state='PENDING'),
 (SELECT count(*) FROM fin_journal_entry WHERE org_id=$1)
 FROM doc_edo_artifact WHERE org_id=$1 AND id=$2";
