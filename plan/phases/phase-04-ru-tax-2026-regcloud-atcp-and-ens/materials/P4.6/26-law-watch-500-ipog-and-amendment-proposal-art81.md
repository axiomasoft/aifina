# P4.6 · Материал #26 — 500-профильный IPOG полигон, Clean-Room конвейер Law-Watch и `AmendmentProposal v2` со ст. 81 НК РФ Safe Harbor Interlock

> **Карточка задачи:** [`P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md`](../../P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`amendment-proposal.v2.schema.json`](../../../../examples/schemas/amendment-proposal.v2.schema.json) · [`atcp-v2-manifest.schema.json`](../../../../examples/schemas/atcp-v2-manifest.schema.json)

---

## 1. Карта файлов, крейтов и точных пинов

**Граница чистоты (`L03`):** `crates/aifina-tax/src/amendment.rs` обязан оставаться **на 100% юрисдикционно-нейтральным (`0` страновых токенов, `0` упоминаний РФ/ФНС/ЕНС/ст. 81 в коде и комментариях крейта `aifina-tax`)**; вся РФ-специфика (6 госканалов, 89 субъектов, расчёт пеней ст. 75 и проверка сальдо ЕНС для `SafeHarborInterlock`) живёт строго в `packs/ru/connector/src/law_watch/`.

| Путь файла | Ответственность |
|---|---|
| `crates/aifina-rs/crates/aifina-tax/src/amendment.rs` | Универсальный insert-only `AmendmentProposalEngine` строго по `amendment-proposal.v2.schema.json` + `SafeHarborInterlock` + `RevokedPackImpactScanner` (`0` страновых токенов, `0 DELETE` в `tax_pack_install`) |
| `crates/aifina-rs/crates/aifina-api/src/routes/tax_regcontent.rs` | `POST /api/v1/tax/regcontent/apply-bundle` (`Axum 0.8` + `utoipa 6` + `CommandBus`, ability `tax.regcontent.manage`) |
| `packs/ru/connector/src/law_watch/sps_domain_deny_guard.rs` | Жёсткая блокировка доменов коммерческих СПС (`consultant.ru`, `garant.ru`, `1c.ru`, `its.1c.ru`, `glavbukh.ru`, `klerk.ru` — ст. 1260/1334 ГК РФ) |
| `packs/ru/connector/src/law_watch/gov_cleanroom_ingestor.rs` | 6 официальных госканалов (пп. 1 п. 6 ст. 1259 ГК РФ): `PRV_GOV`, `SOZD_DUMA`, `REGULATION_ORV`, `FNS_SFND`, `SFR_ROSSTAT_AF`, `FIAS_GAR_KBK` через `EgressPort` + `FileCustodyPort` CAS |
| `packs/ru/connector/src/law_watch/amending_law_parser.rs` | Структурный накатчик (ссылки глубины до 2, контекст `1..4 KiB`) + флаг `require_exclusion_pair_test` |
| `packs/ru/connector/src/law_watch/citation_and_art5_gate.rs` | Посимвольный контроль `verbatim_quote` + барьер ст. 5 НК РФ против ухудшающей обратной силы |
| `packs/ru/connector/src/law_watch/cross_family_adversarial.rs` | Физическая изоляция `Extractor != AdversarialVerifier` (`CHECK (extractor_provider <> verifier_provider)`, верификатор не видит `patch_jcs`) |
| `packs/ru/connector/src/law_watch/shadow_polygon_500.rs` | Детерминированный **500-профильный IPOG полигон** (`t=2`/`t=3`/4-way покрытие 4 608 состояний + 89 субъектов РФ) внутри `aifina-parser-sandbox` (`bwrap --unshare-net`) |
| `packs/ru/connector/src/law_watch/hitl_queue_and_breaker.rs` | Очереди `QUEUE_A_FEDERAL` (2 разных аудитора, SoD), `QUEUE_B_REGIONAL` (1 аудитор), `QUEUE_C_CALENDAR` (1 методолог) + circuit-breaker `> 5%` на окне `20` |
| `packs/ru/connector/src/law_watch/tuf_ceremony_bundler.rs` | Церемония `YubiKey 5 FIPS Ed25519` (`1-of-2 -> 2-of-3`, корень `2-of-3`) + Air-Gap `.atcp-bundle` |
| `packs/ru/connector/migrations/{pg,sqlite}/0016_ru_regcloud_law_watch_hitl_and_tuf.sql` | 7 таблиц `regcloud_*` + Paired `FORCE RLS` / SQLite `STRICT` |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Детерминированный 500-профильный IPOG регрессионный полигон (`shadow_polygon_500.rs`)
Пространство валидных налоговых состояний РФ = **18** допустимых пар `(Режим × Модальность НДС)` × **256** (`4⁴`) кортежей четырёх операционных осей = **`4 608` состояний**:
- `Advances`: `[NO_ADV, ADV_PREPAY_CLOSE, ADV_CROSS_PERIOD, ADV_RETRO_RETURN]`
- `Exports`: `[DOMESTIC, EXPORT_0_CONFIRMED, EXPORT_0_UNCONFIRMED_180D, EAEU_IMPORT]`
- `Marketplaces`: `[DIRECT, MP_SELLER_KOMISSIYA, MP_AGENT_SUBAGENT, MP_CROSSBORDER_B2C]`
- `Construction_Capex`: `[STANDARD_TRADE_SVC, SMR_OWN_NEEDS, CONSTRUCTION_LONG_CYCLE, OS_CAPEX_PBU18_KUDIR]`

| Страта | Допустимые модальности НДС | Квота (`500` итого) | Региональное покрытие 89 субъектов |
|---|---|---|---|
| `OSNO` | `VAT_22`, `VAT_10`, `VAT_0`, `VAT_EXEMPT_ART149_MIXED` (4) | `160` (`4 × 40`) | 15 покрытых + 74 непокрытых (`UnverifiedNoPackCoverage`) |
| `USN_15` | `VAT_EXEMPT_20M`, `VAT_5`, `VAT_7`, `VAT_22`, `VAT_10` (5) | `140` (`5 × 28`) | Проверка 20M/272.5M/490.5M, 228-ФЗ, КУДиР, карантина переезда |
| `USN_6` | `VAT_EXEMPT_20M`, `VAT_5`, `VAT_7`, `VAT_22`, `VAT_0` (5) | `110` (`5 × 22`) | Пробой 20M, маркетплейсы, турналог `max(calc, 100₽*сут)` |
| `AUSN` | `VAT_NONE_AUSN`, `VAT_AGENT_IMPORT` (2) | `50` (`2 × 25`) | Банковская разметка 1.3.3, мин. налог 3%, агентский НДС |
| `PSN` | `VAT_NONE_PSN`, `VAT_IMPORT_CUSTOMS` (2) | `40` (`2 × 20`) | Кросс-лимит `20M→15M→10M`, ретро-слёт `LOST_RIGHT_RETRO_USN` |
| **Итого** | **18 пар × 256 = 4 608 состояний** | **`500`** | **t=2: `384/384` (100%), t=3: `1 984/1 984` (100%), 4-way: `256/256` (100%)** |

```rust
// packs/ru/connector/src/law_watch/shadow_polygon_500.rs
/// Детерминированный (0 ГПСЧ) жадный построитель 500 IPOG-профилей + Blast-Radius Isolation Gate.
/// 1. Для каждой из 18 подстрат (r, v) перебирает кортежи 0..256 и выбирает максимизирующий
///    лексикографический вектор прироста (new_t2_pairs, new_t3_triples, new_4way_tuple).
/// 2. Назначает 89 субъектов РФ по кругу (15 покрытых + 74 непокрытых).
/// 3. Внутри `aifina-parser-sandbox` (`bwrap --unshare-net`) прогоняет 16-месячную ленту событий
///    (переход через Новый год) на `pack_old` и `pack_candidate`.
/// 4. Гейт приемки:
///    - если `eval_cel_zero_float(diff.impact_cone_cel, profile) == false` -> ОБЯЗАТЕЛЬНО 0 коп. дельты;
///    - для regional_overlay региона X: ни один профиль региона Y != X (кроме карантина переезда из X)
///      не может измениться (`foreign_region_leak_count == 0`, иначе `aifina.tax.polygon_blast_radius_leak`);
///    - на 74 непокрытых регионах региональные слоты ОБЯЗАНЫ возвращать `UnverifiedNoPackCoverage`.
```

### 2.2 Универсальный `AmendmentProposal v2` и `SafeHarborInterlock` (`crates/aifina-tax/src/amendment.rs`)
Полностью юрисдикционно-нейтральный код (0 страновых токенов!), 1-в-1 совместимый с `plan/examples/schemas/amendment-proposal.v2.schema.json`.

```rust
#![forbid(unsafe_code)]

use aifina_core::{CurrencyCode, FilingUnitId, OrgId, PrefixedUlid, ProblemDetails, TaxId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AmendmentReasonKind {
    RetroactiveStatute,
    LatePrimaryDocument,
    ThresholdBreachRecalc,
    AccountingErrorCorrection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SafeHarborStatus {
    NotRequired,
    BlockedInsufficientBalance,
    Satisfied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeHarborInterlock {
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legal_basis_ref: Option<String>,
    pub status: SafeHarborStatus,
    pub required_positive_balance_minor: String, // строгая десятичная ASCII-строка (0 f64!)
    pub verified_treasury_balance_minor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_at_utc_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReturnBoxDiff {
    pub tag_code: String,
    pub before_minor: String,
    pub after_minor: String,
    pub delta_minor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AmendmentProposalV2 {
    pub schema_version: String, // const "aifina.tax.amendment/v2"
    pub proposal_id: TaxId,     // tax_01J...
    pub org_id: OrgId,          // org_01J...
    pub filing_unit_id: FilingUnitId,
    pub reporting_period: String,
    pub amendment_sequence_no: u8, // 1..=99
    pub reason_kind: AmendmentReasonKind,
    pub baseline_pack_sha256: String,
    pub target_pack_sha256: String,
    pub baseline_rule_snapshot_hash: String,
    pub target_rule_snapshot_hash: String,
    pub currency: CurrencyCode,
    pub tax_delta_minor: String,
    pub estimated_penalty_minor: String,
    pub safe_harbor_interlock: SafeHarborInterlock,
    pub box_diffs: Vec<ReturnBoxDiff>,
    pub created_at_utc_ms: i64,
}

/// Вычисляет статус предохранителя доплаты перед подачей уточнёнки.
/// Для юрисдикций с требованием пред-оплаты (например, ст. 81 п. 4 пп. 1 в РФ-паке)
/// подача блокируется, пока verified_treasury_balance_minor < tax_delta_minor + estimated_penalty_minor.
pub fn evaluate_safe_harbor_interlock(
    interlock_required_by_pack: bool,
    legal_basis_ref: Option<String>,
    tax_delta_minor: i64,
    estimated_penalty_minor: i64,
    verified_treasury_balance_minor: i64,
    verified_at_utc_ms: i64,
) -> Result<SafeHarborInterlock, ProblemDetails> {
    if estimated_penalty_minor < 0 {
        return Err(ProblemDetails::validation("aifina.tax.invalid_penalty", "penalty cannot be negative"));
    }
    // Если уточнёнка к уменьшению (tax_delta_minor <= 0) или юрисдикция не требует пред-оплату:
    if !interlock_required_by_pack || tax_delta_minor <= 0 {
        return Ok(SafeHarborInterlock {
            required: false,
            legal_basis_ref,
            status: SafeHarborStatus::NotRequired,
            required_positive_balance_minor: "0".to_owned(),
            verified_treasury_balance_minor: verified_treasury_balance_minor.to_string(),
            verified_at_utc_ms: Some(verified_at_utc_ms),
        });
    }
    let required_pos = tax_delta_minor
        .checked_add(estimated_penalty_minor)
        .ok_or_else(|| ProblemDetails::internal("aifina.tax.overflow", "required balance overflow"))?;
    let status = if verified_treasury_balance_minor >= required_pos {
        SafeHarborStatus::Satisfied
    } else {
        SafeHarborStatus::BlockedInsufficientBalance
    };
    Ok(SafeHarborInterlock {
        required: true,
        legal_basis_ref,
        status,
        required_positive_balance_minor: required_pos.to_string(),
        verified_treasury_balance_minor: verified_treasury_balance_minor.to_string(),
        verified_at_utc_ms: Some(verified_at_utc_ms),
    })
}

/// Блокирующий гейт перед отправкой уточнённой декларации N+1.
pub fn assert_amendment_safe_to_submit(proposal: &AmendmentProposalV2) -> Result<(), ProblemDetails> {
    if proposal.safe_harbor_interlock.required
        && proposal.safe_harbor_interlock.status != SafeHarborStatus::Satisfied
    {
        return Err(ProblemDetails::unprocessable(
            "aifina.tax.amendment_safe_harbor_blocked",
            "positive treasury balance is insufficient to cover tax delta plus accrued penalties before filing",
        ));
    }
    Ok(())
}
```

**Контрольный пример расчёта ст. 81 п. 4 пп. 1 НК РФ (`packs/ru/connector`):**
- `taxDeltaMinor = "3000000"` (`30 000.00 ₽`), исторический минимум положительного сальдо ЕНС `500_000` коп. (`5 000.00 ₽`) → эффективная недоимка для пеней = `2_500_000` коп.
- Просрочка 38 дней при ключевой ставке `21%` (`2100 bps`): `30` дн. × `1/300` (`2_500_000 * 2100 * 30 / 3_000_000 = 52_500` коп.) + `8` дн. × `1/150` (`2_500_000 * 2100 * 8 / 1_500_000 = 28_000` коп.) → `estimatedPenaltyMinor = "80500"`.
- `requiredPositiveBalanceMinor = "3080500"`; при `verifiedTreasuryBalanceMinor = "500000"` → статус `BLOCKED_INSUFFICIENT_BALANCE`, формируется черновик пополнения ЕНП на `2_580_500` коп. (`25 805.00 ₽`); после зачисления (`>= 3_080_500`) статус переходит в `SATISFIED` и отправка разблокируется.

### 2.3 DDL `tax_amendment_proposal` и 7 таблиц `regcloud_*` (`0016_ru_regcloud_law_watch_hitl_and_tuf.sql`)
- `tax_amendment_proposal` (в `aifina-tax`, PG 19 Paired `FORCE RLS` + SQLite `STRICT`): `id TEXT PRIMARY KEY`, `org_id TEXT NOT NULL`, `filing_unit_id TEXT NOT NULL REFERENCES tax_filing_unit(id)`, `reporting_period TEXT NOT NULL`, `amendment_sequence_no INTEGER NOT NULL CHECK (amendment_sequence_no BETWEEN 1 AND 99)`, `reason_kind TEXT NOT NULL`, `baseline_pack_sha256 TEXT NOT NULL`, `target_pack_sha256 TEXT NOT NULL`, `baseline_rule_snapshot_hash TEXT NOT NULL`, `target_rule_snapshot_hash TEXT NOT NULL`, `tax_delta_minor BIGINT NOT NULL`, `estimated_penalty_minor BIGINT NOT NULL CHECK (estimated_penalty_minor >= 0)`, `safe_harbor_status TEXT NOT NULL CHECK (safe_harbor_status IN ('NOT_REQUIRED','BLOCKED_INSUFFICIENT_BALANCE','SATISFIED'))`, `proposal_jcs TEXT NOT NULL`, `base_snapshot_id TEXT REFERENCES tax_return_snapshot(id)`, `created_at_ms BIGINT NOT NULL`.
- `regcloud_candidate_patch`: жёсткое ограничение БД **`CHECK (extractor_provider <> verifier_provider)`**.
- `regcloud_shadow_run`: **`CHECK (profiles_total = 500)`** и **`CHECK (foreign_region_leak_count = 0)`**.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457
| Код ошибки | HTTP | Условие | `hint` |
|---|---|---|---|
| `aifina.tax.cleanroom_copyrighted_source_forbidden` | 403 | Обращение к `consultant.ru`, `garant.ru`, `1c.ru`, `its.1c.ru`, `glavbukh.ru`, `klerk.ru` | Используйте только 6 официальных государственных первоисточников (ст. 1259 ГК РФ) |
| `aifina.tax.law_quote_hallucination` | 422 | Расхождение `verbatim_quote` с CAS-снэпшотом НПА даже на 1 символ | Исправьте цитату строго по официальному тексту документа |
| `aifina.tax.art5_nk_retroactive_worse_forbidden` | 422 | Ухудшающий патч с обратной силой или вступлением ранее 1 мес. и 1-го числа очередного налогового периода | Скорректируйте `valid_from` согласно ст. 5 НК РФ |
| `aifina.tax.polygon_blast_radius_leak` | 422 | `foreign_region_leak_count > 0` при прогоне 500-профильного IPOG полигона | Локализуйте условие `condition_cel` / `targetRegionCode` регионального оверлея |
| `aifina.tax.hitl_circuit_open_manual_only` | 503 | `reject_count * 100 > window_size * 5` (`>= 2` отказов из последних `20`) | Автогенерация приостановлена; требуется ручной разбор методологом |
| `aifina.tax.amendment_safe_harbor_blocked` | 422 | Подача уточнёнки `N+1` к доплате при `safe_harbor_status == BLOCKED_INSUFFICIENT_BALANCE` | Пополните ЕНС до `requiredPositiveBalanceMinor` (ст. 81 п. 4 пп. 1 НК РФ) перед отправкой |

### 3.2 Инварианты неизменности и HITL
- **`0 DELETE` в `tax_pack_install`:** исторические и отозванные (`revocationAdvisory`) версии никогда не удаляются; мартовский `FILED_LOCKED` период воспроизводится побайтово по старым `pack_sha256` и `rule_snapshot_hash`.
- **SoD HITL:** `QUEUE_A_FEDERAL` требует `2` независимых `APPROVE` (`reviewer_1 != reviewer_2`); `tuf_ceremony_bundler` блокирует подписание `YubiKey Ed25519` без кворума HITL и зелёного `regcloud_shadow_run`.

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `cleanroom_e2e::full_law_watch_adversarial_500_ipog_hitl_bundle` | НПА с оговоркой «за исключением...», 2 разных провайдера, 500 IPOG профилей, 2 аудитора `QUEUE_A_FEDERAL`, `POST /api/v1/tax/regcontent/apply-bundle` | `require_exclusion_pair_test == true`, `t=2/t=3/4-way == 100%`, `foreign_region_leak_count == 0`, 74 региона -> `UnverifiedNoPackCoverage`, bundle установлен |
| `amendment_and_revocation::march_filed_locked_vs_july_revocation_and_art81` | Q1 `FILED_LOCKED` на `v1`, в июле `v2` + доплата `3_000_000` + пени `80_500` при сальдо `500_000` -> пополнение `2_580_500` | `0 DELETE` в `tax_pack_install`, реплей Q1 побайтово идентичен, `AmendmentProposalV2` валиден по схеме, подача заблокирована до пополнения и разблокирована после (`SATISFIED`) |
| `negative_guards::sps_quote_art5_blast_radius_and_circuit_breaker` | `consultant.ru`, 1 искажённое слово, ухудшающий ретро-патч, оверлей `77` затрагивает `78`, 2 `REJECT` из 20 | 5/5 соответствующих RFC 9457 отказов + `CIRCUIT_OPEN_MANUAL_ONLY` |
| `rls_mutation_suite` | `M01..M14` на `regcloud_*` и `tax_amendment_proposal` | `14/14` мутантов убиты |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json --expect-total 324
! rg -n '\b(f32|f64)\b' packs/ru/connector/src/law_watch crates/aifina-rs/crates/aifina-tax/src/amendment.rs
cargo clippy --manifest-path crates/aifina-rs/Cargo.toml -p aifina-tax -p aifina-api -p aifina-pack-ru-connector --all-targets -- -D warnings
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-tax,aifina-pack-ru-connector,aifina-api
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- regcloud_ tax_amendment_proposal
```
