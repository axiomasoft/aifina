//! Negative security, subscription, scope, and payload-decoding matrix for bank notifications.
use super::*;
use aifina_store_sqlite::engines::bank::storage;

#[tokio::test]
async fn bank_notifications_verified_scope_and_direct_dispatch_rejection() -> Result<(), Error> {
    let f = setup_with_provider(false, false, "tochka", SigningKey::from_bytes(&[31; 32])).await?;
    assert_eq!(
        call(&f.app, "/api/v1/bank/connections", None, "").await?.0,
        200
    );
    let ctx = f.local.1.get().expect("authenticated context");
    let n = mk_notice(&f.org, &f.conn, "tochka", "direct-bypass-001");
    let payload =
        json!({"connectionId": f.conn, "eventId": "direct-bypass-001", "provider": "tochka"});
    let digest = expected_digest(&f.org, &f.conn, "tochka", "direct-bypass-001");

    // 1. Direct dispatch without Verified::run MUST fail with 401 aifina.auth.unauthenticated.
    let e1 = f
        .local
        .dispatch(
            ctx,
            CommandEnvelope {
                command_key: storage::NOTICE.into(),
                idempotency_key: digest,
                payload: payload.clone(),
            },
        )
        .await
        .expect_err("unscoped notice must fail");
    assert_eq!(
        (e1.status, e1.code.as_str()),
        (401, "aifina.auth.unauthenticated")
    );

    // 2. Dispatch inside Verified::run with forged idempotency key MUST fail with 401.
    let verified = n.verify(&f.sk.verifying_key(), &sign_notice(&f.sk, &n)?)?;
    let e2 = verified
        .run(f.local.dispatch(
            ctx,
            CommandEnvelope {
                command_key: storage::NOTICE.into(),
                idempotency_key: "forged-key".into(),
                payload,
            },
        ))
        .await
        .expect_err("forged key must fail");
    assert_eq!(
        (
            e2.status,
            e2.code.as_str(),
            count_jobs(&f.host, &f.org).await?
        ),
        (401, "aifina.auth.unauthenticated", 0)
    );
    Ok(())
}

#[tokio::test]
async fn bank_notifications_negative_auth_subscription_and_payload_matrix() -> Result<(), Error> {
    let (sk_tochka, sk_tbank, sk_wrong) = (
        SigningKey::from_bytes(&[41; 32]),
        SigningKey::from_bytes(&[42; 32]),
        SigningKey::from_bytes(&[99; 32]),
    );
    let f = setup_with_provider(false, false, "tochka", sk_tochka.clone()).await?;
    let (other_org, other_conn) = (OrgId::generate(), PaymentId::generate());
    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT INTO core_organization(id,tenant_account_id) VALUES(?1,?2)",
            [other_org.as_str(), TenantId::generate().as_str()],
        )?;
        tx.conn()?.execute(
            "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref,expires_at_ms) VALUES(?1,?2,'tochka','sec_01J00000000000000000000009',4000000000000)",
            [other_conn.as_str(), other_org.as_str()],
        )?;
        tx.commit()?;
    }
    drop(f.app);
    let mut state = Arc::try_unwrap(f.state).map_err(|_| "ApiState referenced")?;
    let mut bank = Arc::try_unwrap(state.bank.take().expect("bank")).map_err(|_| "bank ref")?;
    bank.keys = ring_from_json(&[("tochka", &sk_tochka), ("tbank", &sk_tbank)])?;
    state.bank = Some(Arc::new(bank));
    let state = Arc::new(state);
    let app = build_router(state.clone());

    let n_ok = mk_notice(&f.org, &f.conn, "tochka", "neg-base-001");
    let body_ok =
        canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": "neg-base-001"}))?;
    let sig_ok = sign_notice(&sk_tochka, &n_ok)?;
    let long_ev = "e".repeat(257);

    // 1. Auth & signature failures -> 401 aifina.auth.unauthenticated, counter increments.
    let auth_cases = [
        ("unknown_bank", body_ok.clone(), Some(sig_ok.clone())),
        ("alfa", body_ok.clone(), Some(sig_ok.clone())),
        ("tochka", body_ok.clone(), None),
        ("tochka", body_ok.clone(), Some(String::new())),
        ("tochka", body_ok.clone(), Some("!!!not-base64!!!".into())),
        ("tochka", body_ok.clone(), Some("AAAA".into())),
        (
            "tochka",
            body_ok.clone(),
            Some(sign_notice(&sk_wrong, &n_ok)?),
        ),
        (
            "tochka",
            body_ok,
            Some(sign_notice(
                &sk_tochka,
                &mk_notice(&other_org, &f.conn, "tochka", "neg-base-001"),
            )?),
        ),
        (
            "tochka",
            canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": ""}))?,
            Some(sign_notice(
                &sk_tochka,
                &mk_notice(&f.org, &f.conn, "tochka", ""),
            )?),
        ),
        (
            "tochka",
            canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": "   "}))?,
            Some(sign_notice(
                &sk_tochka,
                &mk_notice(&f.org, &f.conn, "tochka", "   "),
            )?),
        ),
        (
            "tochka",
            canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": &long_ev}))?,
            Some(sign_notice(
                &sk_tochka,
                &mk_notice(&f.org, &f.conn, "tochka", &long_ev),
            )?),
        ),
    ];
    let mut expected_invalid = 0u64;
    for (i, (prov, body, sig)) in auth_cases.into_iter().enumerate() {
        let (st, _, raw) =
            post_webhook(&app, prov, body, sig.as_deref(), &format!("neg-auth-{i}")).await?;
        expected_invalid += 1;
        assert_eq!(
            (st, problem_code(&raw).as_str(), invalid_sigs(&state)),
            (401, "aifina.auth.unauthenticated", expected_invalid)
        );
    }

    // 2. Body decoding failures -> 400 aifina.validation.invalid_payload, auth counter unchanged.
    for (i, body) in [
        b"{not-valid-json".to_vec(),
        canonicalize_jcs_bytes(&json!({"connectionId": f.conn}))?,
        canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": "e1", "extra": true}))?,
        canonicalize_jcs_bytes(
            &json!({"connectionId": "doc_01J00000000000000000000001", "eventId": "e1"}),
        )?,
    ]
    .into_iter()
    .enumerate()
    {
        let (st, _, raw) = post_webhook(
            &app,
            "tochka",
            body,
            Some(&sig_ok),
            &format!("neg-body-{i}"),
        )
        .await?;
        assert_eq!(
            (st, problem_code(&raw).as_str(), invalid_sigs(&state)),
            (400, "aifina.validation.invalid_payload", expected_invalid)
        );
    }

    // 3. Mismatched subscription (unknown conn, cross-provider conn, cross-org conn) -> 401, 0 jobs.
    let unknown_conn = PaymentId::generate();
    for (prov, sk, conn_id, ev) in [
        ("tochka", &sk_tochka, &unknown_conn, "sub-unknown-conn"),
        ("tbank", &sk_tbank, &f.conn, "sub-wrong-provider"),
        ("tochka", &sk_tochka, &other_conn, "sub-other-org"),
    ] {
        let body = canonicalize_jcs_bytes(&json!({"connectionId": conn_id, "eventId": ev}))?;
        let sig = sign_notice(sk, &mk_notice(&f.org, conn_id, prov, ev))?;
        let (st, _, raw) = post_webhook(&app, prov, body, Some(&sig), ev).await?;
        assert_eq!(
            (st, problem_code(&raw).as_str()),
            (401, "aifina.auth.unauthenticated")
        );
    }
    assert_eq!(count_jobs(&f.host, &f.org).await?, 0);

    // 4. Exact 256-byte eventId boundary succeeds -> 202 and 1 job.
    let ev_256 = "e".repeat(256);
    let body_256 = canonicalize_jcs_bytes(&json!({"connectionId": f.conn, "eventId": &ev_256}))?;
    let sig_256 = sign_notice(&sk_tochka, &mk_notice(&f.org, &f.conn, "tochka", &ev_256))?;
    let (st, _, _) = post_webhook(&app, "tochka", body_256, Some(&sig_256), "boundary-256").await?;
    assert_eq!((st, count_jobs(&f.host, &f.org).await?), (202, 1));
    Ok(())
}
