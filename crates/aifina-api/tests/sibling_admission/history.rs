use super::*;

#[tokio::test]
async fn renewal_keeps_the_signed_subject_and_local_epoch_floor() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    let step: Step = serde_json::from_value(json!({
        "run_id":"closing","scenario_id":"review","steps":["draft","review"],"step_id":"draft",
        "payload":{"dealUuid":"01963a80-7c10-7000-8000-0000000000da"}
    }))?;
    let token = sign("old", 7, &claims("prepare", NOW))?;
    let launch = verify(
        &token,
        &f.state.sibling_verifying_keys,
        &Default::default(),
        NOW,
    )?;
    let (ctx, subject) = f
        .state
        .admit(launch, NOW * 1000, CommandReceiptId::generate())
        .await?;
    assert_eq!(ctx.policy_epoch, 42);
    assert_eq!(subject.subject_id, "01963a80-7c10-7000-8000-998877665544");
    let plan = Plan::freeze(&step, &ctx, subject);
    let mut next = step;
    next.step_id = "review".into();
    for (jti, epoch, subject_id, allowed) in [
        ("equal", 42, "01963a80-7c10-7000-8000-998877665544", true),
        ("advanced", 43, "01963a80-7c10-7000-8000-998877665544", true),
        (
            "regressed",
            41,
            "01963a80-7c10-7000-8000-998877665544",
            false,
        ),
        (
            "canonical",
            43,
            "01963a80-7c10-7000-8000-000000000002",
            false,
        ),
    ] {
        f.state.set_policy_epoch(&OrgId::parse(ORG)?, epoch);
        let mut c = claims(jti, NOW + 51);
        c["subject_id"] = json!(subject_id);
        c["aifina_policy_epoch"] = json!(epoch);
        let token = sign("new", 8, &c)?;
        let launch = verify(
            &token,
            &f.state.sibling_verifying_keys,
            &Default::default(),
            NOW + 51,
        )?;
        let (ctx, subject) = f
            .state
            .admit(launch, (NOW + 51) * 1000, CommandReceiptId::generate())
            .await?;
        assert_eq!(ctx.actor_id.as_str(), USER);
        let result = plan.check(&next, &ctx, &subject);
        if allowed {
            result?;
        } else {
            assert_eq!(result.unwrap_err().code, "axioma.auth.permission_denied");
        }
    }
    f.counts(5).await
}

#[tokio::test]
async fn alias_history_survives_unmerge_on_every_dimension() -> Result<(), Error> {
    const ALIAS: &str = "01963a80-7c10-7000-8000-000000000099";
    for (kind, field) in [
        ("account", "account_id"),
        ("company", "company_id"),
        ("subject", "subject_id"),
    ] {
        let f = Fixture::new(|p| match kind {
            "account" => p[0].account_id = ALIAS.into(),
            "company" => p[0].company_id = ALIAS.into(),
            _ => {}
        })
        .await?;
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        // Append a bounded survivor and an alias. The unmerged direct link
        // belongs to a different principal or placement from valid_to onward.
        assert_eq!(db.execute("INSERT INTO ext_identity_link
            (id,org_id,external_system,entity_kind,external_id,internal_id,created_at,valid_from,valid_to)
            SELECT 'ext_01J00000000000000000000007',org_id,external_system,entity_kind,
            '01963a80-7c10-7000-8000-000000000098',internal_id,1,1,1800000002000
            FROM ext_identity_link WHERE entity_kind=?1",[kind])?,1);
        db.execute("INSERT INTO ext_identity_alias
            (id,org_id,external_system,entity_kind,alias_external_id,canonical_link_id,canonical_internal_ulid,merged_at,created_at)
            SELECT 'ext_01J00000000000000000000008',org_id,external_system,entity_kind,?1,id,internal_id,
            1800000000000,1800000000000 FROM ext_identity_link WHERE id='ext_01J00000000000000000000007'",[ALIAS])?;
        tx.commit()?;
        let check_window =
            async |kid: &str, seed, cases: &[(&str, i64, Outcome)]| -> Result<(), Error> {
                for &(jti, offset, outcome) in cases {
                    f.state.set_clock_override_epoch_secs(Some(NOW + offset));
                    let mut c = claims(jti, NOW);
                    c[field] = json!(ALIAS);
                    f.check(Current, &sign(kid, seed, &c)?, outcome).await?;
                }
                Ok(())
            };
        check_window(
            "old",
            7,
            &[
                ("before", -1, DENIED),
                ("merge", 0, OK),
                ("last", 1, OK),
                ("end", 2, DENIED),
            ],
        )
        .await?;
        let tx = f.host.begin_immediate_write().await?;
        let other = match kind {
            "account" => "ten_01J0000000000000000000000B",
            "company" => "org_01J0000000000000000000000B",
            _ => "usr_01J0000000000000000000000B",
        };
        tx.conn()?.execute("INSERT INTO ext_identity_link
            (id,org_id,external_system,entity_kind,external_id,internal_id,created_at,valid_from)
            VALUES ('ext_01J00000000000000000000009',?1,'EXT_DEALS',?2,?3,?4,1800000002000,1800000002000)",
            [ORG,kind,ALIAS,other])?;
        // A second direct candidate overlapping the alias makes even
        // identical internal IDs ambiguous for that interval alone.
        tx.conn()?.execute("INSERT INTO ext_identity_link
            (id,org_id,external_system,entity_kind,external_id,internal_id,created_at,valid_from,valid_to)
            SELECT 'ext_01J0000000000000000000000A',org_id,external_system,entity_kind,
            ?1,internal_id,1,1800000000500,1800000000900
            FROM ext_identity_link WHERE id='ext_01J00000000000000000000007'",[ALIAS])?;
        tx.commit()?;
        check_window(
            "new",
            8,
            &[
                ("unmerge", 2, DENIED),
                ("historical", 1, OK),
                ("original", 0, OK),
                ("prior", -1, DENIED),
            ],
        )
        .await?;
        let mut c = claims("overlap", NOW);
        c[field] = json!(ALIAS);
        let token = sign("new", 8, &c)?;
        let launch = verify(
            &token,
            &f.state.sibling_verifying_keys,
            &Default::default(),
            NOW,
        )?;
        let result = f
            .state
            .admit(launch, 1800000000500, CommandReceiptId::generate())
            .await;
        assert_eq!(result.unwrap_err().code, "axioma.auth.permission_denied");
        f.counts(4).await?;
    }
    Ok(())
}
