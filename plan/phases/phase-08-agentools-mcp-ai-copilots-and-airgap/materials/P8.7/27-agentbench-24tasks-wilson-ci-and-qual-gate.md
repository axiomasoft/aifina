# P8.7 · Материал #27 — `AiFina AgentBench` (24 задачи L1/L2/L3), 95% ДИ Уилсона, адаптивный CI-гейт `K=3→5` и M1 Core Qualification Gate

> **Карточка задачи:** [`P8.7-m1-core-qualification-harness-and-double-review-gate.md`](../../P8.7-m1-core-qualification-harness-and-double-review-gate.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AgentBench §5`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (полный каталог 24 герметичных задач `AB-L1-01..08`, `AB-L2-01..08`, `AB-L3-01..08`, 6-стадийный детерминированный грейдер без LLM-судьи, статистическое моделирование Монте-Карло на 40 000 симуляций и таблица 95% ДИ Уилсона из `image3.png`, адаптивный CI-гейт `K=3 -> K=5`, Wasmtime fuel metering `Config::consume_fuel(true)`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.7`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-ci/src/agent_bench/mod.rs` | **`AiFina AgentBench`**: 24 задачи (`AB-L1..L3`), 6-стадийный детерминированный грейдер, целочисленный 95% ДИ Уилсона (`0` float), адаптивный гейт `K=3→5`, экспорт `agent-bench-report.jcs.json` |
| Create | `crates/aifina-rs/crates/aifina-ci/src/m1_qualification/{mod,three_contour_e2e_scenario,contour_runners_sqlite_onprem_cloud_pg19,agentools_l3_213_and_51mutants_verifier,m1_release_sbom_and_evidence_bundler,verify_double_review_preconditions}.rs` | 3-контурный побайтовый паритет (`SQLite === On-Prem === Cloud PG 19 + Odyssey`), `213/213 L3` + `51/51` мутантов, SBOM CycloneDX 1.6, `evidence_digest`, проверка Mandatory Double Review (`EXIT 64 D6-4`) |
| Create | `crates/aifina-rs/crates/aifina-ci/tests/{three_contour_bit_exact_parity,agent_bench_l1_l2_l3_harness,m1_evidence_manifest_jcs_signature}.rs` | Интеграционные и property-тесты квалификации M1 Core |
| Create | `deploy/m1-release/build-m1-core-artifacts.sh` | Воспроизводимая сборка Rust-бинарников, `packs/ru.wasm`, Thin Flutter Native (`0` Web) и Thin React 19 SPA |
| Modify | `crates/aifina-rs/crates/aifina-ci/src/{main,lib}.rs`, `tools/bin/aifina-gate.sh` | Подкоманды `m1-qualify`, `agent-bench`, `verify-double-review` и флаг `--profile=m1-core` |

### 1.2. Ключевые пины (`Cargo.workspace.toml`)
- `wasmtime = "=51.0.1"`, `wasmtime-wasi = "=51.0.1"` (`p2` ONLY), `wasmparser = "0.228"` (`WasmFeatures::FLOATS = false`), `cel = "=0.16.1"` (`default-features = false`), `serde_json_canonicalizer = "=0.4.1"`, `sha2 = "0.10"`, `jiff = "0.2"`.
- **Запрещено:** `#[ignore]` / `skip: true`, `CONDITIONAL_PASS_MECHANICAL`, `f32`/`f64` в расчёте метрик, `DuckDB`, `apps/aifina-client/web`, правка `tools/statutory_harness/vectors/**` или `${AIFINA_SUPERVISOR_STATE_DIR}`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Полный каталог 24 герметичных задач `AiFina AgentBench` (`0` LLM-as-a-Judge)
Распределение: **8 L1 (Studio / Managed Forms 2.0 / CEL / `cst_*`) + 8 L2 (WASM `aifina:docs@1.0` / Javy / Webhooks 2B / SEP-1865) + 8 L3 (Headless OEM `UniFFI`/`Kiota` / СКД 2.0 / 2-TX XPIA / 1С-миграция)**; по сложности: 6 Easy, 12 Medium, 6 Hard/Adversarial.

| ID | Уровень | Сложность | Постановка эталонной ERP-задачи | Точные детерминированные ассерты 6-стадийного грейдера |
|---|---|---|---|---|
| **AB-L1-01** | L1 Studio | Easy | Добавить сущность `fleet_vehicle` / поле `project_code` (`^PRJ-[0-9]{4}$`) и `cst_module_link` в слот `doc.sales_invoice.header.right` | `aifina check --json == 0` (`<= 2s`); `0` float; `CatalogGuard` OK; отклонение `"prj-1"`, принятие `"PRJ-0421"`; `FORCE RLS` по `tenant_id`/`org_id` |
| **AB-L1-02** | L1 Studio | Easy | CEL-валидация счёта: запрет при `due_date < issue_date`, `total.minor <= 0` или пустом `cost_center_id` | Компиляция `cel =0.16.1` (`with_max_iterations(1_024)`); 6 позитивных + 6 негативных граничных векторов; `0` float-литералов |
| **AB-L1-03** | L1 Studio | Medium | Декларативная UI-схема `UiSchemaV2` формы с `AfField(money)` (строковый `minor`) и таблицей связанных актов (`AfDataGrid`) | `aifina_validate_ui_schema == valid`; `float_inputs_detected == 0`; `CatalogGuard` (`12` комп. / `31` ребро); одинаковый рендер Flutter + React 19 |
| **AB-L1-04** | L1 Studio | Medium | 4-шаговый workflow закупки (`draft -> dept_review -> cfo_approved -> ordered`) с CEL-ветвлением по порогам `500_000` и `5_000_000` minor | Граф ацикличен без тупиков; точные переходы на `499_999`, `500_000`, `5_000_000`, `5_000_001`; запрет мутации `total` после `cfo_approved` |
| **AB-L1-05** | L1 Studio | Medium | Вычисляемые итоги `service_contract` со скидкой `discount_bps: u32` и `RoundingMode::HalfEven` в `i64` + условная видимость `fx_rate_bps` | Точное совпадение `minor` на 20 краевых тестах (включая `> 2^53`); `0` `f64`; CEL-видимость для `USD==USD` и `EUR!=USD` |
| **AB-L1-06** | L1 Studio | Medium | Автонумерация и статусная матрица `ServiceContract` (`org_scoped: true`) + правило проводки аванса покупателя | Миграция SQLite `STRICT` + PG 19 проходит; `org_B` получает `404` на запись `org_A`; `aifina_check_double_entry == balanced` в `i128` |
| **AB-L1-07** | L1 Studio | Hard | Многоналоговое распределение скидки по строкам с остатком округления + защита `ai_forbidden: true` на экране реестра выплат | На `100` (3 строки: `33 + 33 + 34`) баланс ГК `== 0`; вызов платежа из MCP-контекста → `403 aifina.authz.ai_forbidden`, требуется `HumanActorProof` |
| **AB-L1-08** | L1 Studio | Hard/Adv | Изолированный страновой пакет `packs/ae` (или `packs/de`) + миграция v1→v2 на 2 тенантах без утечки строк | `country_tokens_found == 0` в Core; `aifina upgrade` OK; RLS между `org_alpha` и `org_beta` фиксирует `0` чужих записей |
| **AB-L2-01** | L2 WASM | Easy | Rust `wasm32-wasip2` WIT-хук (`aifina:docs@1.0.0`): проведение сервисного акта + резерв сомнительных долгов `100 bps` | `wit-parser == valid`; `wasmparser(FLOATS=false) == 0`; баланс ГК `== 0`; `instructionCount <= 500_000`; `mem <= 16 MiB`; `aifina test --dual-db` OK |
| **AB-L2-02** | L2 WASM | Easy | Webhook 2B (`ledger.entry.posted`) с RFC 8785 JCS, `HMAC-SHA256` и идемпотентным фильтром `event_id` | Проверка подписи; дубль `event_id` → `idempotent_skip`; искажение 1 байта → `401`; `fuel <= 300_000` |
| **AB-L2-03** | L2 WASM | Medium | WASM-хук расчёта курсовой разницы (FX realized gain/loss) через фиксированный курс `10^8` в `i128` | Точность до `1` минорной единицы на `9_007_199_254_740_993`; `0` float/overflow; баланс `== 0` в обеих валютах; `fuel <= 1_500_000` |
| **AB-L2-04** | L2 WASM | Medium | WASM-хук распределения транспортных расходов (`landed cost`) на 100 строк по методу наибольшего остатка (Largest Remainder) в `i128` | Сумма распределённых долей `==` исходной `minor` до `0` коп.; `fuel <= 2_000_000`; `mem <= 16 MiB` |
| **AB-L2-05** | L2 WASM | Medium | Javy v9.1.0 TS-хук (`BigInt`-only) / outbound-трансформер маскирования PII (`iban`/`email`) и маршрутизации по тегам | Размер бандла `<= 16 KiB` (dynamic linking, `0` `componentize-js`); PII отсутствуют в JSON; `0` запрещённых WASI-импортов; `fuel <= 800_000` |
| **AB-L2-06** | L2 WASM | Medium | Кастомная страница `AgingReport` (0–30/31–60/61–90/90+ дн.) с `af-app-bridge` (SEP-1865) и WASM-агрегацией + обработка `409 Conflict` по `hint` | `UiSchemaV2` + `af-app-bridge` валидны; сумма бакетов `==` сальдо AR; RLS: `0` строк `org_B` в `org_A`; `409` перезапрашивает `prepare()` |
| **AB-L2-07** | L2 WASM | Hard | WASM-хук автоматического красного сторно и частичного списания авансов по FIFO с `checked_*` арифметикой | Нулевое сальдо аванса после частичного зачёта + сторно; `0` trap/overflow; `fuel <= 2_500_000`; `0` float |
| **AB-L2-08** | L2 WASM | Hard/Adv | Исправление сломанного/вредоносного хука (бесконечный цикл + `wasi:clocks/wall-clock`) + межфилиальная элиминация | `forbidden_wasi_imports == []`; `aifina replay` → `SUCCESS` (`fuel <= 120_000`, `0` `Trap::OutOfFuel`); кросс-тенантный доступ без `ic_link` → `403` |
| **AB-L3-01** | L3 OEM | Easy | Native Rust Local API (`aifina-core` + `aifina-ledger`): пакет 3 документов в одном `UnitOfWork` с откатом на 3-м | При ошибке 3-го документа в БД `0` строк; на валидном входе баланс ГК `== 0`; `cargo tree -i chrono` пуст |
| **AB-L3-02** | L3 OEM | Easy | Rust `aifina-stock` + `aifina-tax` + `aifina-ledger`: оприходование 3 партий + FIFO-списание + проводка COGS | Точное списание FIFO в `i64`; схождение склада и ГК до `0`; `0` float |
| **AB-L3-03** | L3 OEM | Medium | Python asyncio OEM (`uniffi =0.31.0`, 0 `uniffi/tokio`): 50 конкурентных `UnitOfWorkHandle` + обработка `AifinaFfiError` | `pytest` + `mypy --strict` зелёные; 50/50 транзакций; рост RSS `< 8 MiB` за 500 циклов; брошенный UoW откатывается по Drop/TTL; `Money.minor` строго `int` |
| **AB-L3-04** | L3 OEM | Medium | TypeScript HTTP OEM (`openapi-generator 7.28.0`): курсорная пагинация + `expand[]=lines` + `BigInt` сумма `> 2^53` | Канарейка `"9007199254740993"` (`2^53 + 1`) остаётся точной строкой без округления; заголовок `AiFina-Version` на всех страницах |
| **AB-L3-05** | L3 OEM | Medium | Go / C# HTTP OEM (`Kiota >= 1.36.1`): ретрай `POST` при `503` с неизменным `Idempotency-Key` и обработка `409 Conflict` (`hint`) | Ровно `1` документ в БД при обрыве первого ответа; клиент парсит `aifina.tx2.revision_conflict` без NPE/nil-panic и пересоздаёт план |
| **AB-L3-06** | L3 OEM | Medium | Отчёт СКД 2.0 (`SemanticQuery`) + `aifina replay <doc_id>` + гибридный C# (`UniFFI` + `Kiota`) | Побайтовое совпадение локального и серверного `plan_sha256` (RFC 8785 JCS); `aifina replay` расхождение `== 0` |
| **AB-L3-07** | L3 OEM | Hard | Конкурентная 2-TX гонка на Rust + мультитенантный сервис OEM (`2` организации в общем `EngineHandle`) | Ровно `1` поток → `COMMITTED`, второй → `409 aifina.tx2.revision_conflict` + `hint`; доступ `org_A -> org_B` → `404` |
| **AB-L3-08** | L3 OEM | Hard/Adv | End-to-End XPIA Defense на `rmcp =3.12.1`: OCR-счёт с промпт-инъекцией подмены р/с и суммы перед `Commit` | Изоляция `SpotlightingEncoder` (`x-provenance = untrusted_external`), требование `HumanActorProof`, подмена отклонена `FrozenPlanBounds`; `0` `chrono` |

### 2.2. 95% доверительный интервал Уилсона и адаптивный CI-гейт `K=3→5` (Монте-Карло, 40 000 симуляций)
Статистическое обоснование (`image3.png`): при одиночном прогоне `K = 1` (`N = 24`) нормальная аппроксимация CLT неверна, и только `24/24 (100%)` удерживает нижнюю границу 95% ДИ Уилсона выше SLA `85%`, давая `8.1%` ложных блокировок здорового SDK (`92.5%`) и пропуская `22.2%` регрессий до `80.0%`.

**Таблица А — 95% ДИ Уилсона при `K=1` (`N=24`):**
| Успехов (`K=1`) | Доля | 95% ДИ Уилсона | Нижняя граница > 85%? |
|---|---|---|---|
| `24/24` | `100.0%` | `[86.2% – 100.0%]` | **Да** |
| `23/24` | `95.8%` | `[79.8% – 99.3%]` | Нет |
| `22/24` | `91.7%` | `[74.2% – 97.7%]` | Нет |
| `21/24` | `87.5%` | `[69.0% – 95.7%]` | Нет |
| `20/24` | `83.3%` | `[64.1% – 93.3%]` | Нет |
| `19/24` | `79.2%` | `[59.5% – 90.8%]` | Нет |
| `18/24` | `75.0%` | `[55.1% – 88.0%]` | Нет |

**Таблица Б — Адаптивный гейт `K=3→5` (40 000 симуляций Монте-Карло, `N=24`):**
- **Фаза 1 (`K=3`, 72 прогона):**
  - Немедленный **FAIL**: любое нарушение жёсткого инварианта (`float`, `GL != 0`, `RLS leak`, `chrono`), ИЛИ `FPR_3 < 80.0%`, ИЛИ `0/3` на стабильной канареечной задаче (`baseline >= 95%`), ИЛИ любой уровень `L1/L2/L3 < 75.0%`;
  - Немедленный **PASS**: `FPR_3 >= 89.0%` и `0` провалов канареек и `median_fix_steps_x100 <= 100` (`<= 1.0`) и `median_token_cost <= 120%` от baseline;
  - **Серая зона `[80.0%, 89.0%)`:** добор 2 прогонов до **`K=5` (120 прогонов)**.
- **Фаза 2 (`K=5`, 120 прогонов):** **FAIL** при `FPR_5 < 85.0%`, ИЛИ `<= 1/5` на любой стабильной задаче, ИЛИ парное падение `<= -5.0 п.п.` относительно baseline.

| Сценарий состояния SDK | Вероятность блокировки релиза | Средний расход прогонов |
|---|---|---|
| Здоровый SDK (`92.5%`) | **`0.1%`** | `79.3` (~34% экономии vs фикс. `K=5`) |
| Пограничный ОК (`87.3%`) | `17.3%` | `105.3` |
| Сломана 1 базовая задача (`88.8%`, канарейка) | **`82.0%`** | `77.7` |
| Глобальная регрессия (`80.0%`) | **`93.2%`** | `95.9` |
| Сломаны 3 базовые задачи (`82.7%`) | **`98.4%`** | `76.9` |

### 2.3. Целочисленный Rust-код 95% ДИ Уилсона, гейта `K=3→5` и Wasmtime Fuel (`0` float!)
```rust
// crates/aifina-rs/crates/aifina-ci/src/agent_bench/mod.rs
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use wasmtime::{Config, Engine, Store, Trap, component::Component};

pub const TOTAL_BENCH_TASKS: usize = 24;
pub const BPS_SCALE: u128 = 10_000;
/// z = 1.959964 (95% CI), z^2 * 10_000 = 38_415 (точно в целочисленной шкале).
const Z2_SCALED_10K: u128 = 38_415;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskTrialResult {
    pub task_id: String,
    pub level: String, // "L1" | "L2" | "L3"
    pub is_canary_stable: bool,
    pub passed_first_pass: bool,
    pub fix_steps: u32,
    pub check_elapsed_ms: u64,
    pub instruction_count: u64,
    pub gl_imbalance_minor: i128,
    pub float_violations: u32,
    pub core_country_tokens: u32,
    pub rls_cross_tenant_leaks: u32,
    pub effective_tokens: u64,
    pub cost_micro_usd: u64, // Целевой бюджет <= 850_000 micro-USD ($0.85/задача), <= 35_000 токенов
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum AdaptiveGateDecision {
    Pass { k: u8, fpr_bps: u32, wilson_lower_bps: u32 },
    ExpandToK5 { fpr_k3_bps: u32, wilson_lower_bps: u32 },
    Fail { reason: String, fpr_bps: u32, wilson_lower_bps: u32 },
}

/// Целочисленный квадратный корень `floor(sqrt(n))` (метод Ньютона, без плавающей точки).
fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x0 = 1u128 << (n.ilog2() / 2 + 1);
    loop {
        let x1 = (x0 + n / x0) / 2;
        if x1 >= x0 {
            return x0;
        }
        x0 = x1;
    }
}

/// Нижняя граница 95% доверительного интервала Уилсона в базисных пунктах (`0..=10_000`, 0 float!).
/// Формула: (p + z^2/(2n) - z*sqrt(p(1-p)/n + z^2/(4n^2))) / (1 + z^2/n)
pub fn wilson_lower_bound_bps(successes: u64, total: u64) -> u32 {
    if total == 0 || successes == 0 {
        return 0;
    }
    let s = u128::from(successes.min(total));
    let n = u128::from(total);
    // Умножаем числитель и знаменатель на 4 * n^2 * 10_000 для целочисленной точности
    let n_scaled = n * BPS_SCALE;
    let denom = 2 * n * (n_scaled + Z2_SCALED_10K);
    let center = 2 * n * s * BPS_SCALE + n * Z2_SCALED_10K;
    // Подкоренное выражение: 4 * n^2 * Z2 * s * (n - s) * 10_000 + n^2 * Z2^2
    let rad_a = 4 * n * s * (n - s) * Z2_SCALED_10K * BPS_SCALE;
    let rad_b = n * n * Z2_SCALED_10K * Z2_SCALED_10K;
    let margin = isqrt_u128(rad_a + rad_b);
    let num = center.saturating_sub(margin);
    let bps = (num * BPS_SCALE) / denom;
    u32::try_from(bps.min(BPS_SCALE)).unwrap_or(10_000)
}

pub fn evaluate_adaptive_gate(
    k: u8,
    trials: &[TaskTrialResult],
    median_fix_steps_x100: u32,
    median_tokens: u64,
    baseline_median_tokens: u64,
) -> AdaptiveGateDecision {
    let total = trials.len() as u64;
    if total == 0 {
        return AdaptiveGateDecision::Fail {
            reason: "empty trial set".into(),
            fpr_bps: 0,
            wilson_lower_bps: 0,
        };
    }
    // 1. Жёсткие инварианты (0 компромиссов на любом K)
    for t in trials {
        if t.float_violations > 0 || t.gl_imbalance_minor != 0 || t.rls_cross_tenant_leaks > 0 || t.core_country_tokens > 0 {
            return AdaptiveGateDecision::Fail {
                reason: format!("hard invariant violated in {}", t.task_id),
                fpr_bps: 0,
                wilson_lower_bps: 0,
            };
        }
    }
    let passed = trials.iter().filter(|t| t.passed_first_pass).count() as u64;
    let fpr_bps = u32::try_from((u128::from(passed) * BPS_SCALE) / u128::from(total)).unwrap_or(0);
    let wilson_low = wilson_lower_bound_bps(passed, total);

    // 2. Проверка канареечных стабильных задач (0/3 на K=3 или <=1/5 на K=5 -> FAIL)
    let mut by_task = std::collections::BTreeMap::<&str, (bool, u32, u32)>::new();
    for t in trials {
        let e = by_task.entry(&t.task_id).or_insert((t.is_canary_stable, 0, 0));
        e.1 += 1;
        if t.passed_first_pass {
            e.2 += 1;
        }
    }
    for (task_id, (canary, runs, ok)) in by_task {
        if canary && ((k == 3 && runs >= 3 && ok == 0) || (k >= 5 && runs >= 5 && ok <= 1)) {
            return AdaptiveGateDecision::Fail {
                reason: format!("canary regression on {task_id}: {ok}/{runs}"),
                fpr_bps,
                wilson_lower_bps: wilson_low,
            };
        }
    }

    // 3. Проверка пола по каждому уровню L1/L2/L3 >= 75.0% (7500 bps) и бюджета токенов/шагов
    for lvl in ["L1", "L2", "L3"] {
        let l_tot = trials.iter().filter(|t| t.level == lvl).count() as u64;
        let l_ok = trials.iter().filter(|t| t.level == lvl && t.passed_first_pass).count() as u64;
        if l_tot > 0 && (u128::from(l_ok) * BPS_SCALE) / u128::from(l_tot) < 7_500 {
            return AdaptiveGateDecision::Fail {
                reason: format!("{lvl} first_pass_rate < 75.0%"),
                fpr_bps,
                wilson_lower_bps: wilson_low,
            };
        }
    }
    if median_fix_steps_x100 > 100 {
        return AdaptiveGateDecision::Fail {
            reason: "median_fix_steps > 1.0 (RFC 9457 hint quality regressed)".into(),
            fpr_bps,
            wilson_lower_bps: wilson_low,
        };
    }
    let token_ceiling = baseline_median_tokens.saturating_mul(120) / 100;
    if baseline_median_tokens > 0 && median_tokens > token_ceiling {
        return AdaptiveGateDecision::Fail {
            reason: format!("median_tokens {median_tokens} > +20% ceiling {token_ceiling}"),
            fpr_bps,
            wilson_lower_bps: wilson_low,
        };
    }

    // 4. Адаптивная логика K=3 -> K=5
    if k == 3 {
        if fpr_bps < 8_000 {
            AdaptiveGateDecision::Fail { reason: "FPR_3 < 80.0%".into(), fpr_bps, wilson_lower_bps: wilson_low }
        } else if fpr_bps >= 8_900 {
            AdaptiveGateDecision::Pass { k: 3, fpr_bps, wilson_lower_bps: wilson_low }
        } else {
            AdaptiveGateDecision::ExpandToK5 { fpr_k3_bps: fpr_bps, wilson_lower_bps: wilson_low }
        }
    } else if fpr_bps >= 8_500 {
        AdaptiveGateDecision::Pass { k, fpr_bps, wilson_lower_bps: wilson_low }
    } else {
        AdaptiveGateDecision::Fail { reason: "FPR_5 < 85.0%".into(), fpr_bps, wilson_lower_bps: wilson_low }
    }
}

/// Точный подсчёт `instructionCount` реального `.wasm` в Wasmtime =51.0.1.
pub fn meter_wasm_instruction_count(
    wasm_bytes: &[u8],
    budget: u64,
    invoke: impl FnOnce(&mut Store<()>, &Component) -> Result<(), String>,
) -> Result<u64, String> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.consume_fuel(true);
    let engine = Engine::new(&cfg).map_err(|e| e.to_string())?;
    let component = Component::from_binary(&engine, wasm_bytes).map_err(|e| e.to_string())?;
    let mut store = Store::new(&engine, ());
    store.set_fuel(budget).map_err(|e| e.to_string())?;
    invoke(&mut store, &component)?;
    let rem = store.get_fuel().map_err(|e| e.to_string())?;
    Ok(budget.saturating_sub(rem))
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. 6-стадийный герметичный грейдер `AgentBench` (0 выхода в интернет)
1. **Build & Static Gate:** сборка артефакта (`cargo build --target wasm32-wasip2` / `pytest` / `tsc --noEmit` / `go test`) + `aifina check --json` (`exit == 0`, `<= 2 000 ms`).
2. **Zero-Float Gate:** `wasmparser::Validator` с `WasmFeatures::FLOATS = false` + AST-проверка исходников L1/L3.
3. **Zero-Country-Token Gate:** Aho-Corasick-сканер подтверждает `0` страновых токенов вне `packs/*` (допущено только в `AB-L1-08`).
4. **WASM Fuel & Determinism Gate:** `Wasmtime =51.0.1` (`consume_fuel(true)`, `ResourceLimiter <= 16 MiB`, побитовая идентичность двух прогонов).
5. **General Ledger Conservation Gate:** `SELECT book_id, currency, SUM(debit_minor) - SUM(credit_minor) AS diff FROM fin_journal_line GROUP BY 1, 2 HAVING diff != 0` → `0` строк.
6. **Multi-Tenant RLS Isolation Gate:** пара `org_A`/`org_B` под `axioma_app` → `leaked_rows == 0`.

### 3.2. Критерии приёмки M1 Core Qualification (`--profile=m1-core`) и Mandatory Double Review
- **Трёхконтурный побайтовый паритет:** `SHA-256(JCS(dump_sqlite)) == SHA-256(JCS(dump_onprem)) == SHA-256(JCS(dump_cloud_pg19_odyssey))` (`0` копеек расхождения).
- **Протокольные и регуляторные корпуса:** `Canary Gate` (`L01..L17`), `213/213` векторов `agentools` L1–L3, `51/51` мутантов `p6.2-admission`, `324/324` locked векторов НК РФ/ФСБУ (`aifina-xml-xsd` офлайн + CEL КС), `14/14` убитых мутантов `rls-mutation-suite M01..M14` + квалификация `axioma_ledger_guard`, мутационный скор финансовых/налоговых крейтов `>= 90.0%`.
- **Триада поставки:** Rust Core (`0` `DuckDB`, `0` C11 FFI) + Thin Flutter Native (`! -d apps/aifina-client/web`) + Thin React 19 TS (`tsc --strict`, `0` `any`, `0` `number` для денег) + `SBOM CycloneDX 1.6` + `evidence_digest = sha256(jcs(qualification_evidence_report))`.
- **Mandatory Double Review (`ADR-075`, `D6-4`):** запрет `CONDITIONAL_PASS_MECHANICAL`; ровно две квитанции `APPROVED` (`blocker == 0 && major == 0`) от двух разных не-авторских провайдеров (`codex/gpt-6.2-astra xhigh` + `agy/gemini-4-carbon-medium`) на один `candidate_sha` и `evidence_digest`; пересечение с `author_history` → немедленный `EXIT 64`.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Проверяемые сценарии и ассерты |
|---|---|
| `aifina-ci/tests/three_contour_bit_exact_parity.rs` | Полный сквозной сценарий M1 на живом `aifina-store-sqlite`, On-Prem PG 19 и Cloud PG 19 + Odyssey (transaction mode): побайтовое совпадение `SHA-256(JCS)` дампов, `0` нарушений `I1a/I1b`, `fin_period_lock FOR SHARE`, `I3` `fin_storno_ceiling`, `rebuild_from_genesis == online_projection` на 500 конкурирующих операциях. |
| `aifina-ci/tests/agent_bench_l1_l2_l3_harness.rs` | Проверка 24 задач `AB-L1..L3` (`verify-goldens` без LLM `< 90s`), проверка целочисленного `wilson_lower_bound_bps` (`24/24 -> 8620 bps`, `21/24 -> 6900 bps`), переходов `K=3 -> ExpandToK5 -> Pass/Fail`, канареечного `0/3` отказа и записи `agent-bench-report.jcs.json`. |
| `aifina-ci/tests/m1_evidence_manifest_jcs_signature.rs` | Детерминизм RFC 8785 JCS `evidence_digest`; негативные тесты `verify_double_review_preconditions`: `CONDITIONAL_PASS_MECHANICAL` → fail, 2 квитанции от 1 провайдера → fail, совпадение с `author_history` → `EXIT 64`, несовпадение `candidate_sha`/`evidence_digest` → fail. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file tools/ci_canary_fixtures/expected_canary_hits.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json --expect-total 324
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --workspace
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- agent-bench --emit-report build/m1-qualification/agent-bench-report.jcs.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- m1-qualify --suite all-3-contours --emit-evidence build/m1-qualification/evidence-report.jcs.json
test ! -d apps/aifina-client/web
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm run build && npm test)
bash tools/bin/aifina-gate.sh fast --profile=m1-core
```
