//! Signed bank notification admission, key rotation, and six-provider evidence matrix.
use super::*;
use aifina_core::canonicalize_jcs_string;
use aifina_licensing::TrustedKeyRing;
use aifina_store_sqlite::local_authority_anchor::LocalDbAuthorityState;
use axum::http::HeaderMap;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};

#[path = "bank_notifications_negative.rs"]
mod negative;

/// Six distinct normalized examples with provider-to-ingress evidence mapping.
/// AiFina verifies Proxyma's Ed25519 normalized envelope; provider-native ingress checks
/// remain external to this crate and are not proven by Ed25519 envelope verification alone.
const PROVIDERS: [(&str, u8, u8, &str, &str, &str, &str); 6] = [
    (
        "tochka",
        11,
        21,
        "tochka-stmt-2026-04-14-0001",
        "tochka-stmt-2026-04-14-0002",
        "tochka-stmt-2026-04-14-0003",
        "Proxyma RS256 compact JWT (rotating JWK) -> Ed25519 Notice",
    ),
    (
        "tbank",
        12,
        22,
        "tbank-op-2026-04-14-0101",
        "tbank-op-2026-04-14-0102",
        "tbank-op-2026-04-14-0103",
        "Proxyma source CIDR + header signature -> Ed25519 Notice",
    ),
    (
        "alfa",
        13,
        23,
        "alfa-tx-2026-04-14-0201",
        "alfa-tx-2026-04-14-0202",
        "alfa-tx-2026-04-14-0203",
        "Proxyma provisioned profile contract (external) -> Ed25519 Notice",
    ),
    (
        "modulbank",
        14,
        24,
        "modul-hist-2026-04-14-0301",
        "modul-hist-2026-04-14-0302",
        "modul-hist-2026-04-14-0303",
        "Proxyma source IP + SHA1Hash HMAC -> Ed25519 Notice",
    ),
    (
        "sber_gost",
        15,
        25,
        "sber-gost-2026-04-14-0401",
        "sber-gost-2026-04-14-0402",
        "sber-gost-2026-04-14-0403",
        "Proxyma mTLS SAN + GOST JWS (application/jose) -> Ed25519 Notice",
    ),
    (
        "vtb_cbr_fapi",
        16,
        26,
        "vtb-fapi-2026-04-14-0501",
        "vtb-fapi-2026-04-14-0502",
        "vtb-fapi-2026-04-14-0503",
        "Proxyma provisioned FAPI profile (external) -> Ed25519 Notice",
    ),
];

fn mk_notice(org: &OrgId, conn: &PaymentId, provider: &str, event_id: &str) -> Notice {
    Notice {
        org_id: org.clone(),
        connection_id: conn.clone(),
        provider: provider.into(),
        event_id: event_id.into(),
    }
}

fn sign_notice(sk: &SigningKey, notice: &Notice) -> Result<String, Error> {
    Ok(URL_SAFE_NO_PAD.encode(sk.sign(&canonicalize_jcs_bytes(notice)?).to_bytes()))
}

/// Independent RFC 8785 JCS digest from literal key order without calling `Notice::key`.
fn expected_digest(org: &OrgId, conn: &PaymentId, provider: &str, event_id: &str) -> String {
    let raw = format!(
        "{{\"connectionId\":\"{conn}\",\"eventId\":\"{event_id}\",\"orgId\":\"{org}\",\"provider\":\"{provider}\"}}"
    );
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}

fn ring_from_json(entries: &[(&str, &SigningKey)]) -> Result<TrustedKeyRing, Error> {
    let map: BTreeMap<String, String> = entries
        .iter()
        .map(|(p, sk)| {
            (
                (*p).to_owned(),
                STANDARD.encode(sk.verifying_key().to_bytes()),
            )
        })
        .collect();
    Ok(TrustedKeyRing::from_json_str(&canonicalize_jcs_string(
        &map,
    )?)?)
}

async fn post_webhook(
    app: &Router,
    provider: &str,
    raw_body: Vec<u8>,
    sig: Option<&str>,
    idem_key: &str,
) -> Result<(u16, HeaderMap, Vec<u8>), Error> {
    let mut b = Request::post(format!("/api/v1/webhooks/bank/{provider}"))
        .header("Authorization", "Bearer operator")
        .header("Idempotency-Key", idem_key)
        .header("Content-Type", "application/json");
    if let Some(s) = sig {
        b = b.header("X-Proxyma-Signature", s);
    }
    let resp = app.clone().oneshot(b.body(Body::from(raw_body))?).await?;
    let (status, headers) = (resp.status().as_u16(), resp.headers().clone());
    Ok((
        status,
        headers,
        resp.into_body().collect().await?.to_bytes().to_vec(),
    ))
}

async fn count_jobs(host: &SqliteLifecycleHost, org: &OrgId) -> Result<i64, Error> {
    let id = org.as_str().to_owned();
    host.with_reader(move |db| {
        Ok(db
            .query_row(
                "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1",
                [id.as_str()],
                |r| r.get::<_, i64>(0),
            )
            .expect("job count"))
    })
    .await
    .map_err(Into::into)
}

async fn job_row(
    host: &SqliteLifecycleHost,
    org: &OrgId,
    key: &str,
) -> Result<(String, String, String), Error> {
    let (id, k) = (org.as_str().to_owned(), key.to_owned());
    host.with_reader(move |db| {
        Ok(db
            .query_row(
                "SELECT connection_id, job_kind, state FROM bnk_sync_job WHERE org_id=?1 AND request_key=?2",
                [id.as_str(), k.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("job row"))
    })
    .await
    .map_err(Into::into)
}

async fn wait_idle(state: &Arc<ApiState>, idle_refs: usize) -> Result<(), Error> {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while Arc::strong_count(state) > idle_refs {
            tokio::task::yield_now().await;
        }
    })
    .await
    .map_err(|_| format!("idle timeout (refs={})", Arc::strong_count(state)))?;
    Ok(())
}

async fn assert_settled(
    f: &BankFixture,
    prov: &str,
    idle_refs: usize,
    digest: Option<&str>,
    expected: i64,
) -> Result<(), Error> {
    let id = f.org.as_str().to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let org = id.clone();
            let done = f
                .host
                .with_reader(move |db| {
                    Ok(db
                        .query_row(
                            "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1 AND state='DONE'",
                            [org.as_str()],
                            |r| r.get::<_, i64>(0),
                        )
                        .expect("done job count"))
                })
                .await
                .expect("reader");
            if done == expected {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| format!("{prov}: timeout waiting for {expected} DONE jobs"))?;
    wait_idle(&f.state, idle_refs).await?;
    assert_eq!(count_jobs(&f.host, &f.org).await?, expected);
    assert_eq!(f.gateway.1.load(Ordering::SeqCst), expected as usize);
    if let Some(key) = digest {
        assert_eq!(
            job_row(&f.host, &f.org, key).await?,
            (f.conn.as_str().into(), "STATEMENT".into(), "DONE".into())
        );
    }
    Ok(())
}

fn invalid_sigs(state: &ApiState) -> u64 {
    state
        .bank
        .as_ref()
        .expect("bank")
        .invalid_webhook_signatures
        .load(Ordering::Relaxed)
}

fn problem_code(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body).expect("problem")["code"]
        .as_str()
        .expect("code")
        .to_owned()
}

fn replayed(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
}

async fn rebuild_rotated(
    f: BankFixture,
    provider: &str,
    sk2: SigningKey,
) -> Result<BankFixture, Error> {
    let BankFixture {
        _dir,
        app,
        host,
        local,
        store,
        sk: seal_sk,
        org,
        conn,
        account,
        state,
        gateway,
    } = f;
    drop(app);
    wait_idle(&state, 1).await?;
    let mut state = Arc::try_unwrap(state).map_err(|_| "ApiState still referenced")?;
    let empty = ApiState::new(ApiConfig::default(), Default::default());
    (state.bank, state.command_bus, state.semantic_query) =
        (None, empty.command_bus, empty.semantic_query);
    drop((local, store));
    drop(Arc::try_unwrap(host).map_err(|_| "SqliteLifecycleHost still referenced")?);

    let db_dir = _dir.path().join("db");
    let host = Arc::new(SqliteLifecycleHost::open(
        db_dir.join("bank.db"),
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let seal = LocalAuthorityAnchor::load_and_verify(
        _dir.path().join("seal"),
        &db_dir,
        seal_sk.verifying_key(),
        &LocalDbAuthorityState {
            lineage_id: "local".into(),
            writer_epoch: 1,
            effect_seq: 0,
            doc_numbers: Default::default(),
        },
    )?;
    let store = Arc::new(SqliteBankStore(host.clone(), Arc::new(RwLock::new(seal))));
    state.bank = Some(Arc::new(BankRuntime {
        payment_mfa_keys: ring_from_json(&[("operator-mfa", &sk2)])?,
        preflight_dir: _dir.path().join("preflight"),
        keys: ring_from_json(&[(provider, &sk2)])?,
        invalid_webhook_signatures: AtomicU64::new(0),
        store: store.clone(),
        transport: Arc::new(Proxyma {
            egress: gateway.clone(),
            endpoint: "https://bank.test/proxyma".into(),
            pin: "00".repeat(32),
        }),
    }));
    let local = Arc::new(Local(host.clone(), OnceLock::new()));
    (state.command_bus, state.semantic_query) = (local.clone(), local.clone());
    let state = Arc::new(state);
    let app = build_router(state.clone());
    Ok(BankFixture {
        _dir,
        app,
        host,
        local,
        store,
        sk: sk2,
        org,
        conn,
        account,
        state,
        gateway,
    })
}

#[tokio::test]
async fn bank_notifications_six_providers_delivery_dedup_and_key_rotation() -> Result<(), Error> {
    for &(prov, seed1, seed2, ev1, ev2, ev3, ingress_map) in &PROVIDERS {
        assert!(!ingress_map.is_empty());
        let (sk1, sk2) = (
            SigningKey::from_bytes(&[seed1; 32]),
            SigningKey::from_bytes(&[seed2; 32]),
        );
        let f = setup_with_provider(false, false, prov, sk1.clone()).await?;
        {
            let tx = f.host.begin_immediate_write().await?;
            let db = tx.conn()?;
            install_journal_tables(db)?;
            db.execute(
                "INSERT INTO ref_currency VALUES(?1,'RUB','643',2,'HALF_EVEN','HALF_EVEN',1)",
                [PaymentId::generate().as_str()],
            )?;
            tx.commit()?;
        }
        let idle_refs = Arc::strong_count(&f.state);
        let path = format!("/api/v1/webhooks/bank/{prov}");

        let n1 = mk_notice(&f.org, &f.conn, prov, ev1);
        let body1 = canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": ev1}))?;
        let sig1 = sign_notice(&sk1, &n1)?;
        let digest1 = expected_digest(&f.org, &f.conn, prov, ev1);

        // 1. Initial delivery overwrites caller Idempotency-Key with delivery digest.
        let (st1, hdr1, raw1) =
            post_webhook(&f.app, prov, body1.clone(), Some(&sig1), "caller-alpha").await?;
        assert_eq!((st1, replayed(&hdr1)), (202, Some("false")));
        let env1: Value = serde_json::from_slice(&raw1)?;
        let receipt1 = env1["meta"]["cmdReceiptId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .expect("non-empty cmdReceiptId");
        assert_eq!(
            (&env1["data"], &env1["meta"]["idempotencyReplayed"]),
            (&json!({"status": "QUEUED"}), &json!(false))
        );
        assert_settled(&f, prov, idle_refs, Some(&digest1), 1).await?;

        // 2. Duplicate delivery with different caller Idempotency-Key replays exact receipt.
        let (st_dup, hdr_dup, raw_dup) =
            post_webhook(&f.app, prov, body1.clone(), Some(&sig1), "caller-beta").await?;
        assert_eq!((st_dup, replayed(&hdr_dup)), (202, Some("true")));
        assert_eq!(
            serde_json::from_slice::<Value>(&raw_dup)?["meta"]["cmdReceiptId"].as_str(),
            Some(receipt1)
        );
        assert_settled(&f, prov, idle_refs, None, 1).await?;

        // 3. Concurrent duplicate delivery (two simultaneous contenders, distinct caller keys).
        let n2 = mk_notice(&f.org, &f.conn, prov, ev2);
        let body2 = json!({"connectionId": f.conn, "eventId": ev2});
        let sig2 = sign_notice(&sk1, &n2)?;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let contender = |key: &'static str| {
            let (app, p, b, body, sig) = (
                f.app.clone(),
                path.clone(),
                barrier.clone(),
                body2.clone(),
                sig2.clone(),
            );
            async move {
                b.wait().await;
                call_with_key(&app, &p, Some(&body), &sig, key).await
            }
        };
        let ((st_a, raw_a), (st_b, raw_b)) =
            tokio::try_join!(contender("conc-a"), contender("conc-b"))?;
        assert!(st_a == 202 || st_b == 202);
        for (st, raw) in [(st_a, &raw_a), (st_b, &raw_b)] {
            assert!(
                st == 202
                    || (st == 409 && problem_code(raw) == "aifina.idempotency.command_in_progress")
            );
        }
        let (st_after, hdr_after, _) = post_webhook(
            &f.app,
            prov,
            canonicalize_jcs_bytes(&body2)?,
            Some(&sig2),
            "conc-c",
        )
        .await?;
        assert_eq!(
            (st_after, replayed(&hdr_after), invalid_sigs(&f.state)),
            (202, Some("true"), 0)
        );
        let digest2 = expected_digest(&f.org, &f.conn, prov, ev2);
        assert_settled(&f, prov, idle_refs, Some(&digest2), 2).await?;

        // 4. Reopen encrypted SQLite host + rebuild BankRuntime with rotated public key (sk2).
        let f = rebuild_rotated(f, prov, sk2.clone()).await?;
        let idle_refs = Arc::strong_count(&f.state);
        // 4a. Old signature (sk1) MUST fail 401 BEFORE idempotency replay.
        let (st_old, _, raw_old) =
            post_webhook(&f.app, prov, body1.clone(), Some(&sig1), "rot-old").await?;
        assert_eq!(
            (
                st_old,
                problem_code(&raw_old).as_str(),
                invalid_sigs(&f.state),
                f.gateway.1.load(Ordering::SeqCst),
            ),
            (401, "aifina.auth.unauthenticated", 1, 2)
        );

        // 4b. Fresh signature (sk2) over identical event 1 reuses original receipt, 0 new jobs.
        let (st_re, hdr_re, raw_re) = post_webhook(
            &f.app,
            prov,
            body1,
            Some(&sign_notice(&sk2, &n1)?),
            "rot-fresh",
        )
        .await?;
        assert_eq!((st_re, replayed(&hdr_re)), (202, Some("true")));
        assert_eq!(
            serde_json::from_slice::<Value>(&raw_re)?["meta"]["cmdReceiptId"].as_str(),
            Some(receipt1)
        );
        assert_settled(&f, prov, idle_refs, None, 2).await?;

        // 4c. Brand new event signed with rotated key sk2 is admitted cleanly.
        let n3 = mk_notice(&f.org, &f.conn, prov, ev3);
        let body3 = canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": ev3}))?;
        let (st3, hdr3, _) = post_webhook(
            &f.app,
            prov,
            body3,
            Some(&sign_notice(&sk2, &n3)?),
            "rot-new",
        )
        .await?;
        assert_eq!((st3, replayed(&hdr3)), (202, Some("false")));
        let digest3 = expected_digest(&f.org, &f.conn, prov, ev3);
        assert_settled(&f, prov, idle_refs, Some(&digest3), 3).await?;
    }
    Ok(())
}
