use super::*;

pub(super) async fn seed_journal(
    su: &PgPool,
    org_s: &str,
    ten_id: &TenantId,
    actor_owner: &ActorId,
    actor_cfo: &ActorId,
) -> Result<(), String> {
    let seed_sql = format!(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING;
         INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ('{org_s}', 1000, 'Org P2.4 R3', 'RU', 'RUB', 'LEGAL_ENTITY', '{ten_id}', 1, 'ACTIVE', '{{}}')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.core_membership (id, org_id, created_at, user_id, role, last_active_persona)
         VALUES ('mem_01J00000000000000000000073', '{org_s}', 1000, '{actor_owner}', 'owner', 'owner'),
                ('mem_01J00000000000000000000074', '{org_s}', 1000, '{actor_cfo}', 'cfo', 'cfo')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.authz_ability
         (id, created_at, version, key, source, resource_type, action, sensitivity, risk_class, ai_forbidden, title, status)
         VALUES
         ('abi_01J00000000000000000000065', 0, 1, 'payroll.summary.read', 'core', 'fin_journal_line', 'read', 'commercial', 'tier_0_read', FALSE, 'Payroll Summary Read', 'active')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on) VALUES
         ('acc_01J00000000000000000000126', '{org_s}', 1000, '26', 'MGMT','active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000151', '{org_s}', 1000, '51', 'MGMT','active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000170', '{org_s}', 1000, '70', 'MGMT','passive', 'RUB', '2026-01-01')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) VALUES
         ('acv_01J00000000000000000000126', '{org_s}', 1000, 'acc_01J00000000000000000000126', '26', 'balance', 'active', TRUE, '{{\"en\":\"26\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000151', '{org_s}', 1000, 'acc_01J00000000000000000000151', '51', 'balance', 'active', TRUE, '{{\"en\":\"51\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000170', '{org_s}', 1000, 'acc_01J00000000000000000000170', '70', 'balance', 'passive', TRUE, '{{\"en\":\"70\"}}', '/', '2026-01-01', 1000)
         ON CONFLICT DO NOTHING;"
    );
    sqlx::raw_sql(AssertSqlSafe(seed_sql))
        .execute(su)
        .await
        .map_err(|e| e.to_string())?;

    let mut seed_tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    for (entry, credit, amount, description, sensitive) in [
        (
            "jrn_01J00000000000000000000911",
            "acv_01J00000000000000000000151",
            120_000,
            "Commercial Rent",
            false,
        ),
        (
            "jrn_01J00000000000000000000912",
            "acv_01J00000000000000000000170",
            900_000,
            "Executive Bonus",
            true,
        ),
    ] {
        let mut fixture = aifina_testkit::journal_fixture::JournalFixture::new(
            org_s,
            actor_owner.as_str(),
            entry,
            "2026-06-15",
            "acv_01J00000000000000000000126",
            credit,
        );
        fixture.amount = amount;
        fixture.description = description;
        fixture.sensitive = sensitive;
        sqlx::raw_sql(AssertSqlSafe(fixture.sql()?.complete()))
            .execute(&mut *seed_tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    sqlx::query(
        "INSERT INTO public.fin_journal_line_classification
         (org_id, entry_id, is_executive_secret, executive_resource_id)
         VALUES ($1, 'jrn_01J00000000000000000000912', TRUE, 'pay_01J00000000000000000000912')
         ON CONFLICT DO NOTHING",
    )
    .bind(org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}
