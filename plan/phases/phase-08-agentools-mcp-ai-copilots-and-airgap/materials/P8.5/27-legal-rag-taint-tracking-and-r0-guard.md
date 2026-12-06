# P8.5 · Материал #27 — Правовой RAG `KnowKit R0/R1/R2`, Taint-Tracking (`UntrustedData<T>`), `R0SubstringGuard` и Светофор ст. 54.1 НК РФ

> **Карточка задачи:** [`P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md`](../../P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX §5`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (Two-Leg Sensitivity & Taint-Tracking, Decode-Time HMAC `x-provenance` + `UntrustedData<T>` для внешних выписок ЕГРЮЛ/арбитража/RAG-чанков, CaMeL Control/Data Flow Isolation, RFC 9457 `hint`, криптографическая фиксация `SHA-256` первоисточников НПА и `Ed25519` досье).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.5`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/legal_rag/{mod,knowkit_bitemporal_r0_r1_r2_store,legal_cross_ref_expander,r0_substring_guard,legal_rag_copilot_service}.rs` | Битемпоральное хранилище `R0/R1/R2`, граф перекрёстных ссылок `kk_legal_cross_ref_edges`, целочисленный порог реранкера `>= 720_000_000 nano`, посимвольный барьер `R0SubstringGuard` |
| Create | `crates/aifina-rs/crates/aifina-parties/src/radar/{mod,traffic_light_scorer,due_diligence_dossier_archiver}.rs` | Страново-нейтральный движок скоринга (`0..100` `i64`, `HardVetoEngine`, 0 страновых токенов!) и архиватор досье `PDF/A-3u` + `Ed25519` + 5-летний `Legal Hold` |
| Create | `packs/ru/connector/src/art54_1_ru_registries.rs` | Параллельный опрос ЕГРЮЛ/ФНС/ст. 76 НК/ЗСК/ЕФРСБ/КАД Арбитр/ФССП/РНП/МВД строго через `EgressPort` (`0` прямого `reqwest`/`TcpStream`) |
| Create | `packs/ru/assets/typst/art54_1_due_diligence_dossier.typ` | Шаблон досье должной осмотрительности `PDF/A-3u` для `Typst 0.15.1` (`aifina-render`) |
| Create | `apps/aifina-client/lib/src/renderers/af_counterparty_radar_and_legal_rag.dart`, `apps/aifina-web/src/components/AfCounterpartyRadarAndLegalRag.tsx` | Тонкие рендереры `UiSchemaV2` (`0%` бизнес-логики) |
| Modify | `aifina-parties/src/lib.rs`, `aifina-store-pg/src/rls_manifest.rs`, `aifina-api/src/{copilots/mod,mcp/catalog/domain_128_tools,mcp/catalog/federation_6_tools,mcp/stateless_handler}.rs`, `aifina-studio/src/builtin_schemas.rs` | Экспорт `radar`, парный `FORCE RLS` на `pty_due_diligence_check`, привязка тулов `045`, `124`, `F03` |

### 1.2. Ключевые пины (`Cargo.workspace.toml`)
- `aifina-parties` (Уровень 2 DAG, `#![forbid(unsafe_code)]`, `#![deny(clippy::float_arithmetic)]`, **0** страновых токенов!), `aifina-ports` (`EgressPort`, `FileCustodyPort`, `DocumentRenderPort`), `aifina-render` (`typst = "=0.15.1"`, `typst-pdf = "=0.15.1"`, `lopdf = "0.35"`), `ed25519-dalek = "2.1"`, `sha2 = "0.10"`, `serde_json_canonicalizer = "=0.4.1"`, `jiff = "0.2"`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Taint-Tracking `UntrustedData<T>` для выписок ЕГРЮЛ/арбитража и внешних RAG-чанков
Любые внешние ответы из `EgressPort` (комментарии ЕФРСБ, решения КАД Арбитр, произвольные строки из выписок ЕГРЮЛ) оборачиваются на границе декодирования в непрозрачный тип `UntrustedData<T>` с HMAC-провинансом (`SpotlightingEncoder`, `trust_level = UntrustedExternal`). Извлечение в промпт LLM разрешено **только** после санитизации PII и спотлайтинга, а в `TrafficLightScorer` передаются исключительно детерминированные структурированные поля (`bool`/`i64`/`BusinessDate`) — **LLM никогда не участвует в расчёте баллов светофора и `Hard Veto`!**

```rust
// crates/aifina-rs/crates/aifina-parties/src/radar/mod.rs (фрагмент Taint-обёртки)
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};

/// Маркерный контейнер недоверенных данных из внешних госреестров / RAG.
/// Предотвращает прямую интерполяцию в промпт LLM без прохождения Spotlighting + PII-скруббера.
#[derive(Clone, Debug)]
pub struct UntrustedData<T> {
    inner: T,
    source_system: String,
    raw_sha256_hex: String,
    tainted: bool,
}

impl<T> UntrustedData<T> {
    pub fn ingest(inner: T, source_system: impl Into<String>, raw_bytes: &[u8]) -> Self {
        Self {
            inner,
            source_system: source_system.into(),
            raw_sha256_hex: hex::encode(Sha256::digest(raw_bytes)),
            tainted: true,
        }
    }

    pub fn raw_sha256_hex(&self) -> &str {
        &self.raw_sha256_hex
    }

    pub fn source_system(&self) -> &str {
        &self.source_system
    }

    pub fn is_tainted(&self) -> bool {
        self.tainted
    }

    /// Контролируемый доступ исключительно для детерминированного парсера / скорера (НЕ для LLM).
    pub fn inspect_for_deterministic_scoring(&self) -> &T {
        &self.inner
    }
}
```

### 2.2. Битемпоральный SQL-фильтр `KnowKit R0/R1/R2` и посимвольный барьер `R0SubstringGuard`
SQL-фильтр до векторного поиска и при обходе графа `kk_legal_cross_ref_edges` (1..2 прыжка):
```sql
SELECT r1.norm_id, r1.r0_doc_id, r1.r0_char_start, r1.r0_char_end,
       r1.r1_verbatim_text, r0.canonical_text_utf8, r0.content_sha256_hex
FROM kk_legal_norm_r1 r1
JOIN kk_legal_doc_r0 r0 ON r0.doc_id = r1.r0_doc_id
WHERE r1.valid_from <= $1
  AND (r1.valid_to IS NULL OR r1.valid_to > $1)
  AND ($2::text IS NULL OR r0.published_on <= $2);
```

```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/legal_rag/r0_substring_guard.rs
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Минимальный порог реранкера в нано-единицах (`0.72 * 10^9`, строго целочисленная шкала).
pub const MIN_RERANK_SCORE_NANO: i64 = 720_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegalCitationClaim {
    pub r0_doc_id: String,
    pub r1_norm_id: String,
    pub verbatim_quote: String,
}

#[derive(Clone, Debug)]
pub struct VerifiedR0Source {
    pub r0_doc_id: String,
    pub canonical_text_utf8: String,
    pub expected_sha256_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum LegalRagOutcome {
    VerifiedAnswer { answer_text: String, verified_citations: Vec<LegalCitationClaim> },
    AbstainInsufficientEvidence { best_rerank_score_nano: i64, r2_toc_hints: Vec<String> },
    AbstainWithDirectR0Cards { problem_code: &'static str, hint: &'static str, direct_r0_cards: Vec<String> },
}

/// Каноническая нормализация ТОЛЬКО пробелов и кавычек (`«»` -> `"`, `\s+` -> `' '`).
/// Все цифры, проценты, даты, номера статей и пункты сохраняются ПОСИМВОЛЬНО!
pub fn normalize_for_r0_guard(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        let mapped = match ch {
            '«' | '»' | '“' | '”' | '„' => '"',
            '\u{00A0}' | '\t' | '\n' | '\r' => ' ',
            other => other,
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub struct R0SubstringGuard;

impl R0SubstringGuard {
    /// Проверяет:
    /// 1) целостность `SHA-256(canonical_text_utf8) == expected_sha256_hex` (защита от подмены первоисточника);
    /// 2) точное посимвольное вхождение `normalize(verbatim_quote)` в `normalize(canonical_text_utf8)`.
    pub fn verify_claim(claim: &LegalCitationClaim, src: &VerifiedR0Source) -> Result<(), &'static str> {
        if claim.r0_doc_id != src.r0_doc_id {
            return Err("aifina.ai.legal_r0_doc_mismatch");
        }
        let actual_hash = hex::encode(Sha256::digest(src.canonical_text_utf8.as_bytes()));
        if !bool::from(actual_hash.as_bytes().ct_eq(src.expected_sha256_hex.as_bytes())) {
            return Err("aifina.ai.legal_r0_sha256_tampered");
        }
        let norm_quote = normalize_for_r0_guard(&claim.verbatim_quote);
        if norm_quote.is_empty() {
            return Err("aifina.ai.legal_quote_empty");
        }
        let norm_r0 = normalize_for_r0_guard(&src.canonical_text_utf8);
        if !norm_r0.contains(&norm_quote) {
            return Err("aifina.ai.legal_quote_not_in_r0");
        }
        Ok(())
    }

    pub fn gate_rerank_and_draft(
        best_rerank_score_nano: i64,
        r2_toc_hints: Vec<String>,
        draft_text: Option<String>,
        claims: Vec<LegalCitationClaim>,
        sources: &[VerifiedR0Source],
    ) -> LegalRagOutcome {
        if best_rerank_score_nano < MIN_RERANK_SCORE_NANO {
            return LegalRagOutcome::AbstainInsufficientEvidence {
                best_rerank_score_nano,
                r2_toc_hints,
            };
        }
        let Some(answer_text) = draft_text else {
            return LegalRagOutcome::AbstainWithDirectR0Cards {
                problem_code: "aifina.ai.legal_draft_missing",
                hint: "Displaying verified R0 cards directly.",
                direct_r0_cards: sources.iter().map(|s| s.canonical_text_utf8.clone()).collect(),
            };
        };
        if claims.is_empty() {
            return LegalRagOutcome::AbstainWithDirectR0Cards {
                problem_code: "aifina.ai.legal_quote_not_in_r0",
                hint: "Every legal assertion must carry at least one verbatim R0 citation.",
                direct_r0_cards: sources.iter().map(|s| s.canonical_text_utf8.clone()).collect(),
            };
        }
        for claim in &claims {
            let Some(src) = sources.iter().find(|s| s.r0_doc_id == claim.r0_doc_id) else {
                return LegalRagOutcome::AbstainWithDirectR0Cards {
                    problem_code: "aifina.ai.legal_quote_not_in_r0",
                    hint: "Cited R0 document was not retrieved for the requested as_of_economic_date.",
                    direct_r0_cards: sources.iter().map(|s| s.canonical_text_utf8.clone()).collect(),
                };
            };
            if let Err(code) = Self::verify_claim(claim, src) {
                return LegalRagOutcome::AbstainWithDirectR0Cards {
                    problem_code: code,
                    hint: "LLM quote diverged from immutable R0 text; falling back to direct R0 cards.",
                    direct_r0_cards: sources.iter().map(|s| s.canonical_text_utf8.clone()).collect(),
                };
            }
        }
        LegalRagOutcome::VerifiedAnswer {
            answer_text,
            verified_citations: claims,
        }
    }
}
```

### 2.3. Страново-нейтральный `TrafficLightScorer` и `HardVetoEngine` (`crates/aifina-parties/src/radar/traffic_light_scorer.rs`)
```rust
// crates/aifina-rs/crates/aifina-parties/src/radar/traffic_light_scorer.rs
#![forbid(unsafe_code)]

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TrafficLightColor {
    Green,  // score >= 75 && 0 Hard Veto
    Yellow, // 40..=74 && 0 Hard Veto -> Tier 2 HITL + деловая цель
    Red,    // score < 40 || Hard Veto -> блок автопилота Tier 3
}

#[derive(Clone, Debug)]
pub struct DueDiligenceSignals {
    // 6 безусловных стоп-факторов Hard Veto
    pub liquidated_or_struck_off: bool,
    pub bankruptcy_proceedings_active: bool,
    pub compliance_risk_high: bool,         // ЗСК RED_HIGH (передаётся из packs/ru)
    pub disqualified_or_invalid_id: bool,
    pub unverified_registry_over_180d: bool,
    pub active_tax_account_freeze_on_prepay: bool,
    // Взвешенные штрафные факторы (0 страновых токенов в Core!)
    pub age_under_6_months: bool,           // -20
    pub headcount_le_1_on_large_deal: bool, // -20
    pub recent_director_or_region_change_90d: bool, // -15
    pub compliance_risk_medium_or_partial_freeze: bool, // -30
    pub enforcement_debt_over_25pct_deal: bool, // -20
    pub unfair_supplier_blacklist: bool,    // -25
}

#[derive(Clone, Debug, Serialize)]
pub struct TrafficLightVerdict {
    pub color: TrafficLightColor,
    pub score: i64, // 0..=100
    pub veto_triggered: bool,
    pub triggered_rules: Vec<&'static str>,
}

pub fn score_due_diligence(s: &DueDiligenceSignals) -> TrafficLightVerdict {
    let mut rules = Vec::new();
    if s.liquidated_or_struck_off { rules.push("VETO_LIQUIDATED"); }
    if s.bankruptcy_proceedings_active { rules.push("VETO_BANKRUPTCY"); }
    if s.compliance_risk_high { rules.push("VETO_COMPLIANCE_HIGH"); }
    if s.disqualified_or_invalid_id { rules.push("VETO_DISQUALIFIED_OFFICER"); }
    if s.unverified_registry_over_180d { rules.push("VETO_UNVERIFIED_180D"); }
    if s.active_tax_account_freeze_on_prepay { rules.push("VETO_ACCOUNT_FREEZE_PREPAY"); }

    let veto_triggered = !rules.is_empty();
    let mut score: i64 = 100;
    if s.age_under_6_months { score -= 20; rules.push("PENALTY_YOUNG_ENTITY"); }
    if s.headcount_le_1_on_large_deal { score -= 20; rules.push("PENALTY_LOW_HEADCOUNT"); }
    if s.recent_director_or_region_change_90d { score -= 15; rules.push("PENALTY_RECENT_CHANGE"); }
    if s.compliance_risk_medium_or_partial_freeze { score -= 30; rules.push("PENALTY_COMPLIANCE_MEDIUM"); }
    if s.enforcement_debt_over_25pct_deal { score -= 20; rules.push("PENALTY_ENFORCEMENT_DEBT"); }
    if s.unfair_supplier_blacklist { score -= 25; rules.push("PENALTY_UNFAIR_SUPPLIER"); }
    score = score.clamp(0, 100);

    let color = if veto_triggered || score < 40 {
        TrafficLightColor::Red
    } else if score >= 75 {
        TrafficLightColor::Green
    } else {
        TrafficLightColor::Yellow
    };

    TrafficLightVerdict { color, score, veto_triggered, triggered_rules: rules }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

1. **Криптографическое подтверждение источников НПА и 5-летний `Legal Hold`:**
   - Таблицы `kk_legal_doc_r0` / `kk_legal_norm_r1` — WORM (0 `UPDATE`/`DELETE`), `SHA-256(canonical_text_utf8)` сверяется на каждом проходе `R0SubstringGuard`.
   - `DueDiligenceDossierArchiver` формирует канонический RFC 8785 JCS-манифест с `SHA-256` всех сырых ответов реестров, верстает `PDF/A-3u` через `DocumentRenderPort` (`Typst 0.15.1` + XMP `lopdf`), подписывает `Ed25519` и кладёт в `FileCustodyPort` с `apply_retention_hold(5 years)` → любая попытка удаления возвращает `423 Locked` (`aifina.vault.legal_hold_active`).
2. **Защита от утечки PII и SSRF:**
   - Все запросы к внешним реестрам в `packs/ru/connector/src/art54_1_ru_registries.rs` идут **исключительно через `EgressPort`** (SSRF allowlist + `CircuitBreaker`); прямые `reqwest`/`hyper`/`TcpStream` заблокированы гейтом CI.
   - Перед передачей контекста в генеративную модель RAG текст пропускается через Two-Leg Sensitivity / PII-скруббер (0 ПДн физлиц/паспортов ЕИО в промпте).
3. **Коды RFC 9457:**
   - `urn:aifina:problem:ai:legal-quote-not-in-r0` (`aifina.ai.legal_quote_not_in_r0`, `422`) — цитата не входит дословно в `R0`, откат к прямым карточкам `R0`.
   - `urn:aifina:problem:vault:legal-hold-active` (`aifina.vault.legal_hold_active`, `423`) — попытка удалить досье ст. 54.1 до истечения 5 лет.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Проверяемые сценарии и ассерты |
|---|---|
| `aifina-api/tests/knowkit_bitemporal_2025_vs_2026_isolation.rs` | Редакции НК РФ `2025` (`20% / 60 млн`) vs `2026+` (`22% / 20 млн`) vs `2027` (ФСБУ 9/2025): запрос на `2026-03-15` возвращает строго редакцию `2026+` (`0` утечек 2025 и 2027); `LegalCrossRefExpander` автоматически подтягивает переходную норму 425-ФЗ. |
| `aifina-api/tests/r0_substring_guard_hallucination_abstain.rs` | `proptest` (`200` мутаций подстрок: `22% -> 20%`, вымышленный подпункт, перестановка слов) и `rerank_score_nano = 719_999_999` → `100%` блок LLM-нарратива и переход в `AbstainWithDirectR0Cards` / `AbstainInsufficientEvidence`; дословная цитата с кавычками `«»` и скором `>= 720_000_000` проходит. |
| `aifina-parties/tests/art54_1_radar_scoring_and_hard_veto.rs` | Производственный поставщик (`score = 92 -> Green`), молодая компания с `ССЧ = 1` (`score = 60 -> Yellow`), крупная компания с банкротством/красным ЗСК (`Hard Veto -> Red` даже при `score > 75`); `FORCE RLS` на `pty_due_diligence_check` между `org_a` и `org_b`. |
| `aifina-parties/tests/due_diligence_vaulter_5y_legal_hold.rs` | Сборка `PDF/A-3u` + JCS + `Ed25519` подпись + `FileCustodyPort::delete_blob` до 5 лет → `423 Locked`. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! grep -rnE '(^|[^[:alnum:]_])(f32|f64)([^[:alnum:]_]|$)' crates/aifina-rs/crates/aifina-api/src/copilots/legal_rag crates/aifina-rs/crates/aifina-parties/src/radar
! grep -rnE 'reqwest::|hyper::|TcpStream::connect' crates/aifina-rs/crates/aifina-parties/src/radar packs/ru/connector/src/art54_1_ru_registries.rs
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-parties -p aifina-api -p aifina-studio -p aifina-store-pg --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-parties --package aifina-api --test knowkit_bitemporal_2025_vs_2026_isolation --test r0_substring_guard_hallucination_abstain
```
