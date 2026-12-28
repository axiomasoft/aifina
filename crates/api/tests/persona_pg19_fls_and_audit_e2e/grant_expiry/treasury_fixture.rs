//! Stored treasury payment requests for the live PG19 four-eyes scenario, mirroring the fixture
//! of `routes/treasury_smoke.rs`: payer account, payee party, budget line, unsigned 58n form and a
//! preflight registry snapshot. The approvals then run through the real pack handler instead of
//! a stub, so they need a persisted request whose creator differs from the approver.
use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId, PaymentId, PrefixedUlid};
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules, treasury_requests as treasury,
};

const PAYMENT_DAY: &str = "2026-12-08";
const MINOR: i64 = 10_000;

/// Seeded rows plus the unsigned forms of the stored requests.
pub(super) struct TreasuryFixture {
    /// Payee account shared by both requests (the account whose change arms the SOD-01 latch).
    pub payee_account: String,
    preflight: tempfile::TempDir,
}

/// One stored request: its id and the `treasury.payment_request.create` payload.
pub(super) struct StoredRequest {
    pub id: PaymentId,
    pub create_payload: Value,
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl TreasuryFixture {
    /// Seeds the reference rows and the preflight snapshot; returns the fixture and two requests.
    pub(super) async fn seed(
        su: &PgPool,
        org_id: &OrgId,
        now_ms: i64,
    ) -> Result<(Self, [StoredRequest; 2]), String> {
        let org = org_id.as_str();
        let payee_id = PartyId::generate();
        let payer_account_id = PaymentId::generate();
        let connection_id = PaymentId::generate();
        let article = PrefixedUlid::generate("art").map_err(err)?;
        let direction = PrefixedUlid::generate("dir").map_err(err)?;
        let limit_id = PrefixedUlid::generate("lim").map_err(err)?;
        let rules = PaymentRules::bundled().map_err(err)?;
        let build = |id: &PaymentId, number: &str| {
            rules
                .build_enp(PaymentHeader {
                    id: id.clone(),
                    number: number.into(),
                    date: BusinessDate::parse(PAYMENT_DAY).map_err(err)?,
                    account: "40702810200000000001".into(),
                    bic: "044525225".into(),
                    amount: Money::new(MINOR, CurrencyCode::RUB).map_err(err)?,
                    vat_code: "NONE".into(),
                    priority: 5,
                })
                .map_err(err)
        };
        let ids = [PaymentId::generate(), PaymentId::generate()];
        let forms = [build(&ids[0], "71")?, build(&ids[1], "72")?];
        let form = &forms[0];

        let mut tx = su.begin().await.map_err(err)?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org)
            .execute(&mut *tx)
            .await
            .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.bnk_connection (id, org_id, provider_code, proxyma_secret_ref, expires_at_ms)
             VALUES ($1, $2, 'tochka', 'sec_01J00000000000000000000001', 4000000000000)",
        )
        .bind(connection_id.as_str())
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.bnk_account (id, org_id, connection_id, account_20, bik_9, currency_code)
             VALUES ($1, $2, $3, $4, $5, 'RUB')",
        )
        .bind(payer_account_id.as_str())
        .bind(org)
        .bind(connection_id.as_str())
        .bind(&form.order.payer_account20)
        .bind(&form.payer_bic)
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.ref_direction (org_id, id, created_at, name, name_sort_key, is_active, hierarchy_path)
             VALUES ($1, $2, 1, 'Main', 'main', TRUE, '/')",
        )
        .bind(org)
        .bind(direction.as_str())
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.ref_article (org_id, id, created_at, name, name_sort_key, is_active, parent_path,
                                             is_sensitive, article_kind, nu_deductible_mode)
             VALUES ($1, $2, 1, 'Rent', 'rent', TRUE, '/', FALSE, 'CF_OP', 'DEDUCTIBLE_100')",
        )
        .bind(org)
        .bind(article.as_str())
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.party_party (org_id, id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
             VALUES ($1, $2, 1, 'COMPANY', 'Payee', 'payee', '{}', TRUE, FALSE, '/')",
        )
        .bind(org)
        .bind(payee_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.trs_bdds_limit (org_id, id, currency_code, limit_minor, reserved_minor, consumed_minor, policy)
             VALUES ($1, $2, 'RUB', 1500000, 0, 0, 'BLOCKING_ESCALATE')",
        )
        .bind(org)
        .bind(limit_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        sqlx::query(
            "INSERT INTO public.trs_budget_scope (org_id, id, direction_id, article_id, period_month)
             VALUES ($1, $2, $3, $4, '2026-12')",
        )
        .bind(org)
        .bind(limit_id.as_str())
        .bind(direction.as_str())
        .bind(article.as_str())
        .execute(&mut *tx)
        .await
        .map_err(err)?;
        tx.commit().await.map_err(err)?;

        // The registry snapshot is valid around the wall clock used by the pack handler.
        let preflight = tempfile::tempdir().map_err(err)?;
        let folder = preflight.path().join(org).join(payee_id.as_str());
        std::fs::create_dir_all(&folder).map_err(err)?;
        let dest = json!({
            "account": form.order.payee_account20,
            "bic": form.order.payee_bik9,
        });
        let snapshot = json!({
            "orgId": org, "payeeId": payee_id, "paymentDate": form.order.document_date,
            "observedAtMs": now_ms - 3_600_000, "validUntilMs": now_ms + 3_600_000,
            "accountBlocked": false, "redRisk": false, "npdStatus": "NOT_APPLICABLE",
            "activeInn": form.order.payee_inn, "activeBic": form.order.payee_bik9,
            "owned": dest, "registered": dest,
        });
        std::fs::write(
            folder.join(format!("{PAYMENT_DAY}.json")),
            canonicalize_jcs_string(&snapshot).map_err(err)?,
        )
        .map_err(err)?;

        let payee_account = form.order.payee_account20.clone();
        let requests = [0, 1].map(|i| StoredRequest {
            id: ids[i].clone(),
            create_payload: json!({
                "id": ids[i], "limitId": limit_id,
                "payerAccountId": payer_account_id, "payeeId": payee_id,
                "payeeAccount": payee_account, "plannedDay": forms[i].order.document_date,
                "statutoryPriority21": 5, "priorityBucket": 2,
                "amount": forms[i].order.amount, "form": forms[i],
            }),
        });
        Ok((
            Self {
                payee_account,
                preflight,
            },
            requests,
        ))
    }

    /// Runs `fut` with the preflight registry the pack handler reads.
    pub(super) async fn with_registry<T>(&self, fut: impl Future<Output = T>) -> T {
        treasury::PREFLIGHT_DIR
            .scope(self.preflight.path().to_path_buf(), fut)
            .await
    }

    /// Approval payload bound to the stored request (id, amount and destination must match).
    pub(super) fn approve_payload(&self, request: &StoredRequest) -> Value {
        json!({
            "id": request.id,
            "resourceId": request.id,
            "bankAccount": self.payee_account,
            "amount": request.create_payload["amount"],
        })
    }
}
