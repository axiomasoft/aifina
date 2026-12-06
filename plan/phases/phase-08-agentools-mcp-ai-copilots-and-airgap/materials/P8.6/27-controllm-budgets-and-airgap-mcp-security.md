# P8.6 · Материал #27 — Оконный метеринг `ControLLM` (`0` float), `StreamingPiiScrubber` (`< 0.4 мс`) и `Air-Gap Local AI Pack` (`SO_PEERCRED`, Шамир `3-из-5`, `mlock()`)

> **Карточка задачи:** [`P8.6-controllm-window-metering-and-airgap-local-ai-pack.md`](../../P8.6-controllm-window-metering-and-airgap-local-ai-pack.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX §5`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (целочисленный учёт токенов/квот без float, RFC 9457 `urn:aifina:problem:licensing:*` + `hint`, Zero-Trust изоляция периметра, `jiff 0.2` без `chrono`, `Ed25519` + RFC 8785 JCS вместо RS256, строгий `EgressPort` allowlist и детерминированный fallback).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.6`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/privacy/{mod,streaming_pii_scrubber,ru_pii_checksum_validators}.rs` | Потоковый маскировщик ПДн (`aho-corasick` + валидаторы ИНН-12/СНИЛС/Луна/счета `40817/40802/423*`, `< 400 мкс` на `4 KiB`) + сейф суррогатов `XChaCha20-Poly1305` |
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/metering/{mod,controllm_2round_window_transport,assistant_recovery_reconciler}.rs` | Crash-safe автомат `Reserve -> Settle \| ExpireRelease` (окно `W = 2` раунда, `UUIDv5`, жёсткий circuit-breaker квот тенанта, `0` float) и воркер сверки после `SIGKILL` |
| Create | `crates/aifina-rs/crates/aifina-api/src/copilots/airgap/{mod,shamir_gf256_297_lease_verifier,unix_peercred_local_ai_transport}.rs` | Верификация `AxiomaOfflineLeaseToken` (`Ed25519` + JCS), Шамир `3-из-5` над `GF(2^256 + 297)`, транспорт `tokio::net::UnixStream::peer_cred()` (`0` C11 FFI) |
| Create | `crates/aifina-rs/crates/aifina-licensing/src/monotonic_clock_and_ethical_degradation.rs` | `MonotonicClockGuard` (`envelopeSeq`), горизонт `paidThroughPeriod` / `slotPaidThrough` (`LEGACY_STATUTORY_COMPLETION`), вечное чтение `INV-BILL-2` |
| Create | `crates/aifina-rs/crates/aifina-crypto-gost/src/mlock_rag_dek.rs` | RAII `MlockedRagDek` (`libc::mlock` + `MADV_DONTDUMP` + `Zeroize` + `munlock` на `Drop`, постраничная `4 KiB` расшифровка `XChaCha20-Poly1305`) |
| Create | `deploy/airgap-ai-pack/{manifest.tuf.template.json,systemd/aifina-airgap-ai.service,profiles/hardware-profiles-qwen3-loqum-docling.yaml}` | Профили `cpu-4b`/`gpu-9b`/`gpu-35b-a3b` (`Qwen3.5` + `Loqum` + `Docling`) и systemd-юнит с `PrivateNetwork=yes` |
| Modify | `aifina-crypto-gost/src/lib.rs`, `aifina-licensing/src/lib.rs`, `aifina-store-pg/src/rls_manifest.rs`, `aifina-api/src/{copilots/mod,router}.rs` | Экспорт `MlockedRagDek`, `MonotonicClockGuard`, `FORCE RLS` на `cllm_metering_records`, маршрутизатор `AssistantRoute { Cloud, Local, Deterministic }` |

### 1.2. Точные пины (`Cargo.workspace.toml`)
- `chacha20poly1305 = "0.10"`, `ed25519-dalek = "2.1"`, `sha2 = "0.10"`, `zeroize = "1.8"`, `subtle = "2.6"`, `serde_json_canonicalizer = "=0.4.1"`, `jiff = "0.2"`, `libc = "0.2"`, `tokio = "1.43"`, `aho-corasick = "1.1"`.
- **Запрещено:** `RS256` / `jsonwebtoken`, `chrono`, `f32`/`f64` в расчёте кредитов, C11 FFI, любой внешний TCP/UDP egress в `aifina-airgap-ai.service`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Целочисленный метеринг `ControLLM` (окно `W = 2`, Circuit-Breaker квот, `0` float)
Все стоимости, токены и лимиты считаются строго в целых микро-кредитах (`i64`, `1 кредит = 1_000_000` микро-единиц, `0` `f32`/`f64`).

```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/metering/controllm_2round_window_transport.rs
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ROLLING_WINDOW_ROUNDS: u32 = 2;
pub const TARGET_COGS_CEILING_MINOR_RUB: i64 = 25_000; // 250.00 RUB/org/month in kopecks

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MeteringState {
    Reserve,
    Settle,
    ExpireRelease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AssistantRoute {
    Cloud,
    Local,         // Air-Gap Unix socket /run/aifina/llm.sock (0 external egress)
    Deterministic, // 0 LLM tokens: rule-based MC-01..MC-36, PaymentPurposeExtractor, direct R0 cards
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenUsageMicro {
    pub cached_input_tokens: i64,
    pub uncached_input_tokens: i64,
    pub output_tokens: i64,
    pub voice_duration_ms: i64,
    pub ocr_pages: i64,
}

#[derive(Clone, Debug)]
pub struct TariffMicroRates {
    pub cached_input_micro_per_1k: i64,
    pub uncached_input_micro_per_1k: i64,
    pub output_micro_per_1k: i64,
    pub voice_micro_per_sec: i64,
    pub ocr_micro_per_20p_slice: i64,
}

#[derive(Clone, Debug)]
pub struct TenantQuotaBudget {
    pub tenant_id: String,
    pub hard_cap_micro: i64,
    pub used_micro: i64,
    pub in_flight_reserved_micro: i64,
    pub circuit_breaker_open: bool,
}

/// Детерминированный ключ идемпотентности биллинга `UUIDv5`-совместимого формата из `(plan_id, step_index)`.
pub fn derive_metering_key(plan_id: &str, step_index: u32) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:controllm:v2\0");
    h.update(plan_id.as_bytes());
    h.update(b":");
    h.update(step_index.to_be_bytes());
    let digest = h.finalize();
    // Форматирование первых 16 байт в RFC 4122 v5 layout для детерминированного ключа
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Точный расчёт списания в целых микро-кредитах с потолочным округлением (`ceil_div`, 0 float).
pub fn compute_capture_micro(u: &TokenUsageMicro, r: &TariffMicroRates) -> Result<i64, String> {
    let ceil_div = |num: i128, den: i128| -> Result<i128, String> {
        if num < 0 || den <= 0 {
            return Err("aifina.metering.invalid_usage".into());
        }
        Ok((num + den - 1) / den)
    };
    let c_in = ceil_div(i128::from(u.cached_input_tokens) * i128::from(r.cached_input_micro_per_1k), 1_000)?;
    let u_in = ceil_div(i128::from(u.uncached_input_tokens) * i128::from(r.uncached_input_micro_per_1k), 1_000)?;
    let out = ceil_div(i128::from(u.output_tokens) * i128::from(r.output_micro_per_1k), 1_000)?;
    let voice_secs = ceil_div(i128::from(u.voice_duration_ms), 1_000)?;
    let voice = voice_secs.checked_mul(i128::from(r.voice_micro_per_sec)).ok_or("aifina.metering.overflow")?;
    let ocr_slices = ceil_div(i128::from(u.ocr_pages), 20)?;
    let ocr = ocr_slices.checked_mul(i128::from(r.ocr_micro_per_20p_slice)).ok_or("aifina.metering.overflow")?;
    let total = c_in + u_in + out + voice + ocr;
    i64::try_from(total).map_err(|_| "aifina.metering.overflow".into())
}

/// Жёсткий circuit-breaker квоты тенанта перед записью Write-Ahead Intent `RESERVE`.
/// При исчерпании квоты переводит конвейер в `AssistantRoute::Deterministic` (rule-based fallback, 0 LLM).
pub fn check_tenant_quota_or_fallback(
    budget: &mut TenantQuotaBudget,
    window_reserve_micro: i64,
) -> Result<AssistantRoute, (&'static str, AssistantRoute)> {
    if budget.circuit_breaker_open {
        return Err(("aifina.licensing.quota_circuit_breaker_open", AssistantRoute::Deterministic));
    }
    let projected = budget
        .used_micro
        .saturating_add(budget.in_flight_reserved_micro)
        .saturating_add(window_reserve_micro);
    if projected > budget.hard_cap_micro {
        budget.circuit_breaker_open = true;
        return Err(("aifina.licensing.ai_quota_exceeded", AssistantRoute::Deterministic));
    }
    budget.in_flight_reserved_micro = budget.in_flight_reserved_micro.saturating_add(window_reserve_micro);
    Ok(AssistantRoute::Cloud)
}
```

### 2.2. Профиль Air-Gap Local AI Pack (`aifina-airgap-ai.service`, `SO_PEERCRED`, Шамир `3-из-5` и `MlockedRagDek`)
```ini
# deploy/airgap-ai-pack/systemd/aifina-airgap-ai.service
[Unit]
Description=AiFina Air-Gap Local AI Pack (Qwen3.5 + Loqum + KnowKit Docling)
After=local-fs.target

[Service]
Type=simple
User=aifina-ai
Group=aifina-ai
# Ядерная изоляция сети: 0 внешних TCP/UDP сокетов и 0 внешнего egress!
PrivateNetwork=yes
RestrictAddressFamilies=AF_UNIX
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
RuntimeDirectory=aifina
RuntimeDirectoryMode=0700
UMask=0077
ExecStart=/opt/aifina/airgap-ai/run-local-runtime --unix-socket /run/aifina/llm.sock
MemoryDenyWriteExecute=no
LimitMEMLOCK=67108864

[Install]
WantedBy=multi-user.target
```

```rust
// crates/aifina-rs/crates/aifina-api/src/copilots/airgap/unix_peercred_local_ai_transport.rs
#![forbid(unsafe_code)]

#[cfg(unix)]
use tokio::net::UnixStream;

/// Нативная проверка UID/GID пира `/run/aifina/llm.sock` через `SO_PEERCRED` (0 C11 FFI!).
#[cfg(unix)]
pub async fn connect_verified_airgap_socket(
    socket_path: &str,
    expected_uid: u32,
    expected_gid: u32,
) -> Result<UnixStream, String> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("aifina.airgap.socket_connect_failed: {e}"))?;
    let cred = stream
        .peer_cred()
        .map_err(|e| format!("aifina.airgap.peer_cred_failed: {e}"))?;
    if cred.uid() != expected_uid || cred.gid() != expected_gid {
        return Err(format!(
            "aifina.airgap.peer_cred_mismatch: got uid={} gid={}, expected {}:{}",
            cred.uid(),
            cred.gid(),
            expected_uid,
            expected_gid
        ));
    }
    Ok(stream)
}
```

```rust
// crates/aifina-rs/crates/aifina-crypto-gost/src/mlock_rag_dek.rs
// Единственный точечный unsafe-адаптер поверх libc::mlock/madvise/munlock с `// SAFETY:`.
#![deny(unsafe_code)]

use zeroize::Zeroize;

pub struct MlockedRagDek {
    key: Box<[u8; 32]>,
    locked: bool,
}

impl MlockedRagDek {
    pub fn new(mut raw: [u8; 32]) -> Result<Self, String> {
        let mut boxed = Box::new(raw);
        raw.zeroize();
        #[cfg(target_os = "linux")]
        let locked = {
            let ptr = boxed.as_mut_ptr().cast::<libc::c_void>();
            // SAFETY: `boxed` указывает на валидную, выровненную область длиной ровно 32 байта в куче.
            let rc_lock = unsafe { libc::mlock(ptr, 32) };
            // SAFETY: указатель валиден; MADV_DONTDUMP исключает страницу из core dump.
            let _ = unsafe { libc::madvise(ptr, 32, libc::MADV_DONTDUMP) };
            if rc_lock != 0 {
                boxed.zeroize();
                return Err("aifina.airgap.mlock_failed".into());
            }
            true
        };
        #[cfg(not(target_os = "linux"))]
        let locked = false;

        Ok(Self { key: boxed, locked })
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.key
    }
}

impl Drop for MlockedRagDek {
    fn drop(&mut self) {
        self.key.zeroize();
        #[cfg(target_os = "linux")]
        if self.locked {
            let ptr = self.key.as_mut_ptr().cast::<libc::c_void>();
            // SAFETY: та же область 32 байта, ранее заблокированная `mlock` в `new()`.
            let _ = unsafe { libc::munlock(ptr, 32) };
        }
    }
}
```

### 2.3. Валидаторы ПДн РФ (`ru_pii_checksum_validators.rs`) и k-анонимность
- **ИНН ФЛ (12 цифр):** контрольная 11-я цифра по весам `[7,2,4,10,3,5,9,4,6,8] mod 11 mod 10`, 12-я по `[3,7,2,4,10,3,5,9,4,6,8] mod 11 mod 10` (не задевает 10-значные ИНН ЮЛ, КБК и счета `40702...`).
- **СНИЛС (11 цифр):** `sum(d[i]*(9-i)) mod 101`, `100 -> 00`.
- **Банковские карты (`16..19` цифр):** алгоритм Луна.
- **Счета ФЛ/ИП (20 цифр):** префиксы `40817`, `40802`, `40820`, `42301..42307`.
- **Two-Leg Sensitivity на зарплате (`счёт 70`):** k-анонимность `COUNT(DISTINCT person_id) >= 3` и доля топ-1 `<= 50%` до попадания в контекст ИИ.
- **Порядок размаскировки:** `[[PERSON_01]]` восстанавливается внутри периметра хоста **ДО** расчёта `args_fingerprint_sha256` и передачи в `McpToolCoordinator`.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

1. **Автомат биллинга `ControLLM`:** `Write-Ahead Intent (RESERVE) → reserve_v2(W=2) → (SETTLE [capture_v2] | EXPIRE_RELEASE [release_v2])`. `AssistantRecoveryReconciler` сверяет все зависшие `RESERVE` с `agt_cmd_receipt`/`agt_run` по `UUIDv5(plan_id, step_index)`: закоммиченный шаг → идемпотентный `SETTLE`, откаченный/просроченный → `EXPIRE_RELEASE` (`0` зависших резервов, `0` двойных списаний).
2. **Схема Шамира `3-из-5` над `GF(2^256 + 297)`:** 5 аппаратных якорей (`CPU`, `DMI_BOARD`, `TPM_OR_OSGUID`, `BOOT_DISK`, `GPU_OR_NIC`); интерполяция Лагранжа в `Zeroizing` буферах восстанавливает мастер-секрет при любых `>= 3` совпадениях → `HKDF-SHA256` → `MlockedRagDek`. Подпись `AxiomaOfflineLeaseToken` строго **`Ed25519` + RFC 8785 JCS** (`0` RS256).
3. **Этическая деградация (`INV-BILL-2`, `INV-BILL-7`):**
   - `MonotonicClockGuard`: `os_now_sec >= max(tpm_nv_counter_ts, fin_journal_entry_max_created_at, signed_hwm_ts) - 300`; коллизия хеша при равном `envelopeSeq` → `ENVELOPE_CONFLICT_QUARANTINE` (без ложного `TAMPER_FAIL_CLOSED`).
   - При истечении подписки / AI-лицензии система переходит в `EntitlementState::LegacyStatutoryCompletion` + `AssistantRoute::Deterministic`: **разрешены** закрытие оплаченных периодов `<= paidThroughPeriod` / `slotPaidThrough` (`MC-01..MC-36` rule-based, `MonthCloseDag`, УКД, сторно, декларации, вечное чтение/экспорт 402-ФЗ); блокируется только новая первичка в неоплаченных периодах `> paidThroughPeriod` (`urn:aifina:problem:licensing:legacy-completion-period-exceeded`, `code: "aifina.licensing.legacy_completion_period_exceeded"`).
4. **Строгий `EgressPort` в Air-Gap:** при активном профиле `AirGap` allowlist `EgressPort` пуст (`0` внешних HTTP-соединений), а любые попытки обращения к облачным провайдерам LLM возвращают `403 aifina.airgap.egress_forbidden` с автоматическим fallback на `AssistantRoute::Local` или `AssistantRoute::Deterministic`.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Проверяемые сценарии и ассерты |
|---|---|
| `tests/pii_scrubber_sub_0_4ms_and_roundtrip.rs` | `100%` маскирование ИНН-12, СНИЛС, паспортов, `40817/40802/423*`, карт по Луну и ФИО на потоке `4 KiB` за медианно **`< 400 мкс`**; `0` ложных срабатываний на ИНН ЮЛ (10 цифр), КБК и счетах `40702...`; обратимая размаскировка до `args_fingerprint_sha256`; `0` сырых ПДн в исходящем payload `ModelTransport`. |
| `tests/controllm_2round_window_and_crash_reconciler.rs` | 5-шаговый диалог окнами `W = 2`, раздельный учёт cached/uncached/output/voice/OCR в `i64`; срабатывание circuit-breaker квоты → `AssistantRoute::Deterministic`; `proptest` (`50` трасс с `SIGKILL`/таймаутом между `RESERVE` и коммитом) → после `AssistantRecoveryReconciler` `0` зависших резервов и `0` двойных списаний. |
| `tests/shamir_3of5_gf256_mlock_and_ethical_degradation.rs` | Все `C(5,3) = 10` троек якорей в `GF(2^256 + 297)` восстанавливают идентичный `DEK_rag` в `MlockedRagDek`, любые `2` доли дают отказ, после `Drop` память занулена; после истечения `2026-04-20` при `paidThroughPeriod = "2026-03"` закрытие марта и УКД к марту проходят, а новая апрельская реализация блокируется `aifina.licensing.legacy_completion_period_exceeded`. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! grep -rnE 'RS256|jsonwebtoken' crates/aifina-rs/crates/{aifina-api/src/copilots,aifina-licensing/src} deploy/airgap-ai-pack
! grep -rnE '(^|[^[:alnum:]_])(f32|f64)([^[:alnum:]_]|$)' crates/aifina-rs/crates/aifina-api/src/copilots/{metering,airgap}
grep -q '^PrivateNetwork=yes$' deploy/airgap-ai-pack/systemd/aifina-airgap-ai.service
grep -q '^RestrictAddressFamilies=AF_UNIX$' deploy/airgap-ai-pack/systemd/aifina-airgap-ai.service
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-crypto-gost -p aifina-licensing -p aifina-api -p aifina-store-pg --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-crypto-gost --package aifina-licensing --package aifina-api --test pii_scrubber_sub_0_4ms_and_roundtrip --test controllm_2round_window_and_crash_reconciler --test shamir_3of5_gf256_mlock_and_ethical_degradation
```
