# P7.6 · Материал #24 — Javy `v9.1.0` Dynamic JS, WIT `aifina:docs@1.0.0`, SQL `SAVEPOINT sp_module_hook`, RFC 9457 и метрики `aifina test` / `aifina replay`

> **Карточка задачи:** [`P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md`](../../P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md)
> **Нормативные спеки:** [`Spec v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Spec v2/03 §3.1`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Spec v2/07 §1`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`aifina-docs.wit`](../../../../examples/wit/aifina-docs.wit)
> **Статус:** Готовый механический чертёж для реализации Трека 2A (`Rust wasm32-wasip2` + `TS/JS Javy v9.1.0`), исполнения хуков в SQL `SAVEPOINT sp_module_hook`, диагностики `aifina test` / `aifina replay <doc_id>` и маппинга трапов в RFC 9457.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Карта файлов (строго синхронизирована с `P7.6 §2 Locked Write Set`)

```text
/home/vostrikov/projects/aifina/
├── contracts/wit/
│   └── aifina-docs.wit                                                  # Канонический WIT (1-в-1 с plan/examples/wit/aifina-docs.wit)
├── crates/aifina-rs/crates/
│   ├── aifina-wasm-host/
│   │   ├── Cargo.toml                                                   # wasmtime = "=51.0.1", wasmtime-wasi = "=51.0.1" (p2 ONLY)
│   │   ├── src/
│   │   │   ├── lib.rs                                                   # Реэкспорт PostingSandbox, JavyGuestExtractor, ReplayRunner
│   │   │   ├── posting_sandbox.rs                                       # Wasmtime bindgen! для aifina:docs@1.0.0 + диспетчер Rust/Javy + ReplayRunner
│   │   │   └── javy_runtime_guest/                                      # Отдельный wasm32-wasip2 таргет сборки провайдера aifina-js-runtime.wasm (НЕ линкуется в хост!)
│   │   │       ├── Cargo.toml                                           # javy = "8.1.0", javy-plugin-api = "7.1.0", wit-bindgen (строго target wasm32-wasip2!)
│   │   │       └── src/lib.rs                                           # javy_plugin!("aifina-javy-v2", ...) + WitMoney IntoJs/FromJs (BigInt ONLY)
│   │   └── tests/
│   │       └── adversarial_fuel_oom_and_javy_test.rs                    # Бесконечный цикл 10M, OOM 16 MiB, banned imports, Rust + Javy <= 16 KiB, BigInt Money
│   └── aifina-studio/
│       ├── src/
│       │   ├── lib.rs
│       │   └── hooks/
│       │       ├── savepoint_hook_dispatcher.rs                         # Batch Prefetch -> SAVEPOINT sp_module_hook -> PostingDelta verify -> ROLLBACK TO SAVEPOINT
│       │       └── lifecycle_runner.rs                                  # (priority ASC, extension_id ASC): before_validate (Apps 2B CB), before_post/on_post, after_commit Outbox
│       └── tests/
│           └── wasm_savepoint_rollback_f11_test.rs                      # Dual-DB SQLite + PG 19: F11, OPUS-Z5-07 503 без кэша в cmd_receipt, 3 хука (priority, extension_id)
└── sdk/ts-wasm/                                                         # Пакет @aifina/sdk-wasm для TS-разработчиков Трека 2A
    ├── biome.strict.json                                                # Запрет Number для денег, Date.now, Math.random, fetch
    └── src/money.ts                                                     # BigInt-only Money + MoneyOps (mulBpsHalfEven, allocate)
```

### 1.2. Зафиксированные пины тулчейна Javy и запрещённые альтернативы

| Компонент | Зафиксированная версия / Конфиг | Инвариант / Причина выбора |
|---|---|---|
| **Хост-рантайм** | `wasmtime = "=51.0.1"`, `wasmtime-wasi = "=51.0.1"` (`features = ["p2"]` ONLY) | `0` `async`, `0` `p0`/`p1`/`p3`, `0` `rquickjs` в хост-процессе (`CVE-2026-63762` в C-коде QuickJS-ng не может уронить под!) |
| **CLI сборки TS/JS** | **`javy v9.1.0`** (`javy build -C dynamic -C plugin=...`) + `esbuild` + `wasm-tools` + `wac` | Формирует гостевой артефакт **`1–16 KiB`** (`~220 B` обёртки + QuickJS байткод; потолок RegHub `64 KiB`) |
| **Провайдер внутри WASM** | **`aifina-js-runtime.wasm`** (`wasm32-wasip2`: `javy = "8.1.0"`, `javy-plugin-api = "7.1.0"`, `javy-codegen = "4.0.1"`, QuickJS-ng `>= 0.16.2`) | Исполняет QuickJS-ng **внутри линейной памяти Wasmtime 51.0.1** под общими `16 MiB` / `10M fuel` / `15 ms epoch` / `cranelift_nan_canonicalization(true)` |
| **Запрещённые альтернативы** | `rquickjs` на хосте, `componentize-js` (`~8 MiB`), `componentize-py` (`10–22 MiB`), `javy` static (`>= 869 KiB`), `wasm-rquickjs` (`wasi-p3`, `>= 869 KiB`) | Отклоняются на `aifina check` и `Stage B` модерации RegHub |

> **Защита от ложного срабатывания bash-гейта `P7.6 §5`:** в `P7.6 §5` выполняется `assert_no_matches 'wasi:(filesystem|sockets|clocks|random|cli/environment)' contracts/wit/aifina-docs.wit crates/aifina-rs/crates/aifina-wasm-host/src/posting_sandbox.rs`. В `posting_sandbox.rs` **запрещено** писать эти строковые префиксы даже в комментариях — вся проверка импортов вызывается из `crate::policy::validate_wasm_policy(...)` (`src/policy.rs`), а линкер настраивается через `crate::linker::configure_strict_7_interface_linker(...)` (`src/linker.rs`). Также запрещены `.unwrap()` и `.expect()` во всём `src/`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Канонический WIT `contracts/wit/aifina-docs.wit` (`package aifina:docs@1.0.0;`)

```wit
// contracts/wit/aifina-docs.wit — 1-в-1 с plan/examples/wit/aifina-docs.wit
package aifina:docs@1.0.0;

interface posting {
    /// ISO 4217 minor units (s64) + 3-char uppercase currency code.
    record money {
        minor: s64,
        currency: string,
    }

    /// Single double-entry journal line emitted by a posting hook.
    record entry-line {
        /// Strictly "DEBIT" or "CREDIT".
        side: string,
        account-code: string,
        amount: money,
        dims: list<tuple<string, string>>,
    }

    /// Prefetched immutable document snapshot passed to hooks (0 N+1 callbacks).
    record doc-event {
        doc-id: string,                     // Prefixed ULID "doc_01J..."
        doc-type: string,
        org-id: string,                     // Prefixed ULID "org_01J..."
        party-id: option<string>,           // Optional Prefixed ULID "pty_01J..."
        economic-date: string,              // BusinessDate "YYYY-MM-DD"
        total-amount: money,
        tags: list<tuple<string, string>>,  // Вкл. ("lifecycle.phase", "before-post"|"on-post"|"validate-doc"|"on-transition")
        ext-json: string,                   // Canonical RFC 8785 JCS полей Studio cst_* и Module Links
        org-settings-jcs: string,           // Prefetched настройки организации (JCS)
    }

    /// Structured RFC 9457 error with actionable hint for users and AI agents.
    record posting-error {
        code: string,                       // Canonical: "aifina.ext.<reason>"
        detail: string,
        hint: string,
    }

    /// Composable double-entry delta; host verifies sum(DEBIT) == sum(CREDIT) before seal.
    record posting-delta {
        entries: list<entry-line>,
        warnings: list<string>,
    }
}

world doc-posting-hook {
    use posting.{doc-event, posting-delta, posting-error};

    /// Pure pre-posting / document validation (no side effects; rejects inside SAVEPOINT on Err).
    export before-post: func(ev: doc-event) -> result<_, posting-error>;

    /// Deterministic posting augmentation executed in (priority ASC, extension_id ASC) order.
    export on-post: func(ev: doc-event) -> result<posting-delta, posting-error>;
}
```

> **Маппинг всех 4 хук-событий жизненного цикла на `aifina:docs@1.0.0` (без поломки ABI):**
> - `validate-doc` и `before-post` вызывают `export before-post(ev)` с тегом `("lifecycle.phase", "validate-doc" | "before-post")` внутри `SAVEPOINT` (`0` мутаций, только `Ok(())` / `Err(posting-error)`).
> - `on-post` и `on-transition` (переход статуса документа, напр. `DRAFT -> POSTED` или `POSTED -> REVERSED`) вызывают `export on-post(ev)` с тегами `("lifecycle.phase", "on-post" | "on-transition")` и `("transition.from", ...)`, `("transition.to", ...)` внутри `SAVEPOINT sp_module_hook`.
> - `after-post` / `after-commit` **НИКОГДА не исполняется внутри DB-транзакции с внешним I/O**: после `COMMIT` события доставляются асинхронно из **Transactional Outbox** (`Standard Webhooks`, Трек 2B).

### 2.2. Двухкомпонентная схема Javy `v9.1.0` (`aifina-js-runtime.wasm` + гость `1–16 KiB`)

#### Почему нужен WASI 0.2 Provider Component (обход плоского ABI `invoke`)
`javy build -C dynamic` создаёт компактный core-модуль (`~220 B` WAT-обвязки + секция данных с байткодом QuickJS = `1–16 KiB`), который импортирует плоскую функцию `invoke(bytecode_ptr, bytecode_len, fn_name_ptr, fn_name_len)` и не умеет напрямую принимать вложенные WIT-записи (`doc-event`, `money { minor: s64 }`, `posting-delta`).

**Финальное решение AiFina 2.0 (без развилок):**
1. Ядро один раз компилирует и вшивает WASI 0.2 провайдер **`aifina-js-runtime.wasm`** (собран на Rust `wasm32-wasip2` с `wit-bindgen` + `javy 8.1.0` / `javy-plugin-api 7.1.0` / QuickJS-ng `>= 0.16.2`), который нативно реализует WIT-мир `aifina:docs/doc-posting-hook@1.0.0` + принимает срез QuickJS-байткода гостя.
2. `aifina build --wasm` собирает TS-код через `esbuild` + `javy v9.1.0` (`-C dynamic -C plugin=sdk/aifina-js-plugin.init.wasm`) в артефакт `dist/hook.javy.wasm` (`1–16 KiB`).
3. При загрузке `aifina-wasm-host` проверяет `providerSha256` и `import_namespace == "aifina-javy-v2"`, извлекает секцию QuickJS-байткода через `wasmparser` (либо компонует `wac plug` с минимальным WIT-адаптером) и исполняет его внутри `aifina-js-runtime.wasm` под `HookEngine` (`16 MiB`, `10M fuel`, `15 ms epoch`).

#### Код `WitMoney` внутри WASI 0.2 провайдера `aifina-js-runtime.wasm` (`BigInt` ONLY, запрет `Number`)

```rust
// crates/aifina-rs/crates/aifina-wasm-host/src/javy_runtime_guest/src/lib.rs
// Компилируется СТРОГО под --target wasm32-wasip2 (НИКОГДА не включается в хост-бинарник!)
use rquickjs::{BigInt, Ctx, Exception, FromJs, IntoJs, Object, Value};

pub struct WitMoney {
    pub minor: i64,
    pub currency: [u8; 3], // ISO-4217 uppercase, e.g. *b"RUB"
}

impl<'js> IntoJs<'js> for WitMoney {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        let obj = Object::new(ctx.clone())?;
        // Прямая передача i64 -> QuickJS BigInt (0 промежуточного IEEE-754 float!)
        obj.set("minor", BigInt::from_i64(ctx.clone(), self.minor)?)?;
        let curr = core::str::from_utf8(&self.currency).map_err(|_| {
            Exception::throw_type(ctx, "Money.currency is not valid ASCII ISO-4217")
        })?;
        obj.set("currency", curr)?;
        Ok(obj.into_value())
    }
}

impl<'js> FromJs<'js> for WitMoney {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Self> {
        let obj = value.into_object().ok_or_else(|| {
            Exception::throw_type(ctx, "Money must be { minor: bigint, currency: string }")
        })?;
        let minor_val: Value = obj.get("minor")?;
        // ЖЁСТКИЙ ЗАПРЕТ JS Number (float64): допускается исключительно BigInt в диапазоне WIT s64
        let minor_bi = minor_val.try_into_big_int().map_err(|_| {
            Exception::throw_type(
                ctx,
                "Money.minor MUST be BigInt (JS Number is forbidden; use e.g. 1250050n)",
            )
        })?;
        let minor = minor_bi.to_i64().map_err(|_| {
            Exception::throw_range(ctx, "Money.minor overflows signed 64-bit integer (WIT s64)")
        })?;
        let curr_str: String = obj.get("currency")?;
        let b = curr_str.as_bytes();
        if b.len() != 3 || !b.iter().all(|c| c.is_ascii_uppercase()) {
            return Err(Exception::throw_type(
                ctx,
                "Money.currency must be 3-letter uppercase ISO-4217 code",
            ));
        }
        Ok(Self {
            minor,
            currency: [b[0], b[1], b[2]],
        })
    }
}
```

#### Детерминированный скрипт сборки `aifina build --wasm` и `sdk/ts-wasm/src/money.ts`

```bash
#!/usr/bin/env bash
set -euo pipefail

# 0. Однократная инициализация провайдера командой ядра (фиксирует providerSha256):
# cargo build --manifest-path crates/aifina-rs/crates/aifina-wasm-host/src/javy_runtime_guest/Cargo.toml \
#   --target wasm32-wasip2 --release
# javy init-plugin target/wasm32-wasip2/release/aifina_js_runtime.wasm \
#   -o sdk/aifina-js-plugin.init.wasm

# 1. Линтинг запрета Number для денежных полей, Date.now, Math.random, fetch/WebSocket
npx biome check --config-path node_modules/@aifina/sdk-wasm/biome.strict.json src/

# 2. Детерминированный бандлинг TypeScript -> ES2023 без Node/DOM API
npx esbuild src/hook.ts \
  --bundle \
  --format=esm \
  --target=es2023 \
  --platform=neutral \
  --minify \
  --tree-shaking=true \
  --define:process.env.NODE_ENV='"production"' \
  --outfile=target/javy/hook.mjs

# 3. Компиляция через Javy v9.1.0 в динамически линкуемый модуль QuickJS-байткода (1..16 KiB)
javy build target/javy/hook.mjs \
  -C dynamic \
  -C plugin="$AIFINA_SDK_SHARE/aifina-js-plugin.init.wasm" \
  -C wit="$AIFINA_SDK_SHARE/wit/aifina-js-entry.wit" \
  -C wit-world=aifina-js-entry \
  -o target/javy/hook.raw.wasm

# 4. Удаление кастомных debug/producers секций (побайтовая воспроизводимость сборки!)
wasm-tools strip -a target/javy/hook.raw.wasm -o dist/hook.javy.wasm

# 5. Структурная валидация и гейт размера (цель <= 16 KiB; жёсткий потолок RegHub <= 64 KiB)
wasm-tools validate dist/hook.javy.wasm
SIZE_BYTES=$(wc -c < dist/hook.javy.wasm)
echo "Javy v9.1.0 dynamic artifact ready: dist/hook.javy.wasm (${SIZE_BYTES} bytes)"
test "$SIZE_BYTES" -le 16384
```

```typescript
// sdk/ts-wasm/src/money.ts — обязательная BigInt-обёртка для TS-разработчиков Трека 2A
declare const __brand: unique symbol;
export type CurrencyCode = string & { readonly [__brand]: "ISO4217" };

const S64_MIN = -(1n << 63n);     // -9_223_372_036_854_775_808n
const S64_MAX = (1n << 63n) - 1n; //  9_223_372_036_854_775_807n

export interface Money {
  readonly minor: bigint;
  readonly currency: CurrencyCode;
}

function assertS64BigInt(value: unknown): bigint {
  if (typeof value !== "bigint") {
    throw new TypeError(
      `[AiFina Money] Запрещён тип ${typeof value}; передавайте строго BigInt (напр. 1250050n).`
    );
  }
  if (value < S64_MIN || value > S64_MAX) {
    throw new RangeError(`[AiFina Money] Выход за границы WIT s64: ${value.toString()}`);
  }
  return value;
}

export const MoneyOps = {
  of(minor: bigint, currency: string): Money {
    if (!/^[A-Z]{3}$/.test(currency)) {
      throw new TypeError(`[AiFina Money] Некорректный ISO-4217 код валюты: ${currency}`);
    }
    return Object.freeze({
      minor: assertS64BigInt(minor),
      currency: currency as CurrencyCode,
    });
  },

  add(a: Money, b: Money): Money {
    if (a.currency !== b.currency) {
      throw new TypeError(`[AiFina Money] Валюты не совпадают: ${a.currency} !== ${b.currency}`);
    }
    return MoneyOps.of(a.minor + b.minor, a.currency);
  },

  sub(a: Money, b: Money): Money {
    if (a.currency !== b.currency) {
      throw new TypeError(`[AiFina Money] Валюты не совпадают: ${a.currency} !== ${b.currency}`);
    }
    return MoneyOps.of(a.minor - b.minor, a.currency);
  },

  /** Точное умножение на рациональную ставку (num / den) с явным режимом округления (0 скрытых дефолтов!) */
  mulRational(
    amount: Money,
    rateNum: bigint,
    rateDen: bigint,
    mode: "HALF_UP" | "HALF_EVEN" | "FLOOR" | "CEIL"
  ): Money {
    assertS64BigInt(amount.minor);
    assertS64BigInt(rateNum);
    assertS64BigInt(rateDen);
    if (rateDen <= 0n) throw new RangeError("[AiFina Money] rateDen должен быть > 0");

    const prod = amount.minor * rateNum;
    const q = prod / rateDen;
    const r = prod % rateDen;
    if (r === 0n) return MoneyOps.of(q, amount.currency);

    const absR2 = (r < 0n ? -r : r) * 2n;
    let rounded = q;
    if (mode === "HALF_UP") {
      if (absR2 >= rateDen) rounded += prod >= 0n ? 1n : -1n;
    } else if (mode === "HALF_EVEN") {
      if (absR2 > rateDen || (absR2 === rateDen && (q & 1n) !== 0n)) {
        rounded += prod >= 0n ? 1n : -1n;
      }
    } else if (mode === "FLOOR") {
      if (prod < 0n) rounded -= 1n;
    } else if (mode === "CEIL") {
      if (prod > 0n) rounded += 1n;
    }
    return MoneyOps.of(rounded, amount.currency);
  },

  /** Детерминированное распределение суммы по весам без потери копеек */
  allocate(total: Money, weights: readonly bigint[]): Money[] {
    if (weights.length === 0) throw new RangeError("[AiFina Money] Пустой список весов");
    let weightSum = 0n;
    for (const w of weights) {
      if (w < 0n) throw new RangeError("[AiFina Money] Отрицательный вес запрещён");
      weightSum += w;
    }
    if (weightSum === 0n) throw new RangeError("[AiFina Money] Сумма весов равна 0");

    const shares = weights.map((w) => (total.minor * w) / weightSum);
    let distributed = 0n;
    for (const s of shares) distributed += s;

    let rem = total.minor - distributed;
    const step = rem >= 0n ? 1n : -1n;
    let i = 0;
    while (rem !== 0n) {
      if ((weights[i] ?? 0n) > 0n) {
        shares[i] = (shares[i] ?? 0n) + step;
        rem -= step;
      }
      i = (i + 1) % shares.length;
    }
    return shares.map((s) => MoneyOps.of(s, total.currency));
  },
} as const;
```

### 2.3. Исполнение хуков внутри SQL `SAVEPOINT sp_module_hook` с `0` I/O в транзакции (`savepoint_hook_dispatcher.rs`)

```rust
// crates/aifina-rs/crates/aifina-studio/src/hooks/savepoint_hook_dispatcher.rs
use std::collections::BTreeMap;

use aifina_wasm_host::executor::{ExecutionProfile, WasmProblemDetails};

/// Описание зарегистрированного хука (отсортировано по `(priority ASC, extension_id ASC)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookBinding {
    pub priority: i32,
    pub extension_id: String, // "ext_01J..."
    pub artifact_sha256: [u8; 32],
    pub mandatory_for_posting: bool,
}

#[derive(Debug, Clone)]
pub struct EntryLineDto {
    pub side: String,         // строго "DEBIT" | "CREDIT"
    pub account_code: String,
    pub amount_minor: i64,
    pub currency: String,
    pub dims: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct PostingDeltaDto {
    pub entries: Vec<EntryLineDto>,
    pub warnings: Vec<String>,
}

/// Абстракция транзакции БД (единообразно реализуется поверх `aifina-store-pg` и `aifina-store-sqlite`).
#[allow(async_fn_in_trait)]
pub trait SavepointTx {
    async fn exec_savepoint(&mut self, name: &str) -> Result<(), String>;
    async fn rollback_to_savepoint(&mut self, name: &str) -> Result<(), String>;
    async fn release_savepoint(&mut self, name: &str) -> Result<(), String>;
    async fn is_period_locked(&mut self, org_id: &str, economic_date: &str) -> Result<bool, String>;
    /// Одним запросом собирает `ext_json` (cst_* + cst_module_link) и `org_settings_jcs` (0 N+1 SQL!).
    async fn batch_prefetch_hook_context(
        &mut self,
        org_id: &str,
        doc_id: &str,
    ) -> Result<(String, String), String>;
    async fn append_hook_entries(
        &mut self,
        doc_id: &str,
        extension_id: &str,
        entries: &[EntryLineDto],
    ) -> Result<(), String>;
}

#[derive(Debug, Clone)]
pub enum HookDispatchOutcome {
    Committed {
        applied_hooks: usize,
        warnings: Vec<String>,
        profiles: Vec<(String, ExecutionProfile)>,
    },
    /// Любой отказ хука -> `ROLLBACK TO SAVEPOINT sp_module_hook` И полный откат `Ledger::post`!
    Aborted {
        problem: WasmProblemDetails,
        /// `true` ТОЛЬКО для `Trap::Interrupt` (epoch 15 ms -> 503 INFRA_RETRYABLE, OPUS-Z5-07):
        /// `aifina-api` НЕ записывает бизнес-отказ в `cmd_receipt`!
        cache_failure_in_cmd_receipt: bool,
    },
}

/// Проверяет инвариант двойной записи (`sum(DEBIT) == sum(CREDIT)`) по каждой валюте
/// и запрет невалидных сторон / отрицательных или переполняющих сумм.
pub fn verify_posting_delta_balanced(delta: &PostingDeltaDto) -> Result<(), String> {
    let mut totals_by_ccy: BTreeMap<&str, (i128, i128)> = BTreeMap::new();
    for line in &delta.entries {
        if line.amount_minor <= 0 {
            return Err(format!(
                "entry line for account `{}` has non-positive amount_minor={}",
                line.account_code, line.amount_minor
            ));
        }
        let slot = totals_by_ccy.entry(line.currency.as_str()).or_insert((0, 0));
        match line.side.as_str() {
            "DEBIT" => slot.0 = slot.0.saturating_add(i128::from(line.amount_minor)),
            "CREDIT" => slot.1 = slot.1.saturating_add(i128::from(line.amount_minor)),
            other => {
                return Err(format!(
                    "invalid entry side `{other}` (expected strictly DEBIT or CREDIT)"
                ));
            }
        }
    }
    for (ccy, (dr, cr)) in totals_by_ccy {
        if dr != cr {
            return Err(format!(
                "unbalanced PostingDelta in {ccy}: debit={dr} != credit={cr} (diff={})",
                dr - cr
            ));
        }
    }
    Ok(())
}

/// Исполняет все хуки `before-post` и `on-post` строго в порядке `(priority ASC, extension_id ASC)`
/// внутри единого `SAVEPOINT sp_module_hook`.
/// - 0 сетевого/файлового I/O внутри транзакции (все вебхуки Apps 2B идут ДО TX или ПОСЛЕ COMMIT).
/// - Базовые проводки ядра не передаются на мутацию — хуки возвращают исключительно аддитивную `PostingDelta`.
pub async fn run_posting_hooks_in_savepoint<Tx, FBefore, FOnPost>(
    tx: &mut Tx,
    org_id: &str,
    doc_id: &str,
    economic_date: &str,
    mut bindings: Vec<HookBinding>,
    mut invoke_before_post: FBefore,
    mut invoke_on_post: FOnPost,
) -> Result<HookDispatchOutcome, String>
where
    Tx: SavepointTx,
    FBefore: FnMut(&HookBinding, &str, &str) -> Result<ExecutionProfile, WasmProblemDetails>,
    FOnPost: FnMut(&HookBinding, &str, &str) -> Result<(PostingDeltaDto, ExecutionProfile), WasmProblemDetails>,
{
    // 1. Детерминированная сортировка: (priority ASC, extension_id ASC), 0 last-writer-wins
    bindings.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.extension_id.cmp(&b.extension_id))
    });

    if bindings.is_empty() {
        return Ok(HookDispatchOutcome::Committed {
            applied_hooks: 0,
            warnings: Vec::new(),
            profiles: Vec::new(),
        });
    }

    // 2. Проверка замка периода и Batch Prefetch ДО входа в WASM (0 N+1 SQL)
    if tx.is_period_locked(org_id, economic_date).await? {
        return Err(format!("period locked for org={org_id} date={economic_date}"));
    }
    let (ext_json, org_settings_jcs) = tx.batch_prefetch_hook_context(org_id, doc_id).await?;

    // 3. Вход в SAVEPOINT sp_module_hook
    tx.exec_savepoint("sp_module_hook").await?;

    let mut all_warnings = Vec::new();
    let mut profiles = Vec::new();

    for binding in &bindings {
        // 3a. before-post (чистая предпроверка)
        match invoke_before_post(binding, &ext_json, &org_settings_jcs) {
            Ok(prof) => profiles.push((format!("{}:before-post", binding.extension_id), prof)),
            Err(problem) => {
                tx.rollback_to_savepoint("sp_module_hook").await?;
                let cache_fail = !problem.retryable; // OPUS-Z5-07: 503 epoch timeout НЕ кэшируем!
                return Ok(HookDispatchOutcome::Aborted {
                    problem,
                    cache_failure_in_cmd_receipt: cache_fail,
                });
            }
        }

        // 3b. on-post (аддитивная PostingDelta)
        match invoke_on_post(binding, &ext_json, &org_settings_jcs) {
            Ok((delta, prof)) => {
                if let Err(imbalance_msg) = verify_posting_delta_balanced(&delta) {
                    tx.rollback_to_savepoint("sp_module_hook").await?;
                    return Ok(HookDispatchOutcome::Aborted {
                        problem: WasmProblemDetails {
                            problem_type: "urn:aifina:problem:wasm:unbalanced-delta",
                            code: "aifina.wasm.unbalanced_delta",
                            title: "Plugin Emitted Unbalanced Journal Delta",
                            status: 422,
                            retryable: false,
                            detail: format!("Hook `{}` rejected: {imbalance_msg}", binding.extension_id),
                            hint: "Проверьте, что сумма DEBIT строго равна сумме CREDIT по каждой валюте.".to_owned(),
                            profile: prof,
                        },
                        cache_failure_in_cmd_receipt: true,
                    });
                }
                if !delta.entries.is_empty() {
                    tx.append_hook_entries(doc_id, &binding.extension_id, &delta.entries)
                        .await?;
                }
                all_warnings.extend(delta.warnings);
                profiles.push((format!("{}:on-post", binding.extension_id), prof));
            }
            Err(problem) => {
                tx.rollback_to_savepoint("sp_module_hook").await?;
                let cache_fail = !problem.retryable;
                return Ok(HookDispatchOutcome::Aborted {
                    problem,
                    cache_failure_in_cmd_receipt: cache_fail,
                });
            }
        }
    }

    tx.release_savepoint("sp_module_hook").await?;
    Ok(HookDispatchOutcome::Committed {
        applied_hooks: bindings.len(),
        warnings: all_warnings,
        profiles,
    })
}
```

### 2.4. Формат `replay-bundle.jcs.json` (RFC 8785) и метрики `aifina test`

Для побитового кросс-архитектурного воспроизведения (`x86_64` ↔ `aarch64`) команда `aifina replay <doc_id>` читает канонический JSON (RFC 8785 через `serde_json_canonicalizer = "=0.4.1"`), где **все 64-битные целые (`minor`, `fuelBudget`, `wallClockNs`, `plgModuleEpoch`) сериализуются десятичными ASCII-строками**:

```json
{
  "artifacts": [
    {
      "artifactSha256": "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4",
      "javyProviderSha256": "4b227777d4dd1fc61c6f884f48641d02b4d121d3fd328cb08b5531fcacdabf8a",
      "kind": "wasm_2a_javy",
      "pluginId": "ext_01J9X4M2N0P5Q7R8S9T0V1W2X3",
      "priority": 100,
      "version": "1.4.2"
    }
  ],
  "bundleDigestSha256": "9c1185a5c5e9fc54612808977ee8f548b2258d31672f919c87a3b4c5d6e7f801",
  "deterministicEnv": {
    "fuelBudget": "10000000",
    "maxMemoryBytes": "16777216",
    "memoryInitCow": false,
    "monotonicStartNs": "0",
    "rngSeedHex": "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
    "wallClockNs": "1796529540125000000"
  },
  "engineSpec": {
    "craneliftNanCanonicalization": true,
    "relaxedSimd": false,
    "wasmtimeVersion": "51.0.1",
    "witWorld": "aifina:docs/doc-posting-hook@1.0.0"
  },
  "expectedOutcome": {
    "instructionCount": "10000000",
    "instructionCountExact": true,
    "memoryUsageKiB": 1472,
    "moduleSizeKiB": 11,
    "problemCode": "aifina.wasm.out_of_fuel",
    "status": "TRAPPED",
    "trapVariant": "OutOfFuel"
  },
  "inputs": {
    "docEvent": {
      "docId": "doc_01J9X4K8Z1A2B3C4D5E6F7G8H9",
      "docType": "sales_invoice",
      "economicDate": "2026-12-06",
      "extJson": "{\"contractLimitMinor\":\"10000000\"}",
      "orgId": "org_01J9X000000000000000000001",
      "orgSettingsJcs": "{\"accountingPolicyYear\":2026,\"taxRegime\":\"OSNO\"}",
      "partyId": "pty_01J9X111111111111111111112",
      "tags": [["lifecycle.phase", "before-post"]],
      "totalAmount": { "currency": "RUB", "minor": "12500000" }
    }
  },
  "plgModuleEpoch": "48192",
  "schemaVersion": "aifina.replay.v2"
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Жизненный цикл хуков проведения и запрет I/O в транзакции

```mermaid
flowchart LR
    PRE["1. before_validate / pre_enrich (ДО DB TX)<br/>Apps 2B HTTP + CircuitBreaker (35% / 100 / 5m / 2m / 3s)"] --> BEGIN["2. BEGIN TenantTx + Batch Prefetch<br/>(ext-json + org-settings-jcs, 0 N+1 SQL)"]
    BEGIN --> CORE["3. Проводки ядра Ledger::post<br/>(иммутабельны для плагинов)"]
    CORE --> SP["4. SAVEPOINT sp_module_hook<br/>(priority ASC, extension_id ASC)"]
    SP --> WASM["5. Wasmtime 51.0.1 HookEngine<br/>INIT_FUEL=1M -> set_fuel(10M) | 16 MiB | 15 ms epoch | 0 I/O"]
    WASM -- "Ok + sum(DR)==sum(CR)" --> REL["6. RELEASE SAVEPOINT -> fin_entry_seal -> COMMIT"]
    WASM -- "Trap / OutOfFuel / OOM / 15ms / Err / Imbalance" --> RB["6b. ROLLBACK TO SAVEPOINT sp_module_hook<br/>+ полный ROLLBACK TenantTx"]
    REL --> OBX["7. after_commit (ПОСЛЕ COMMIT)<br/>Transactional Outbox -> Standard Webhooks (20s timeout)"]
```

### 3.2. Таблица метрик `aifina test` и порогов `aifina check`

| Метрика `aifina test --json` | Способ замера в `aifina-wasm-host` | Зелёный бюджет (`P7.6` / RegHub) | Отказ при превышении |
|---|---|---|---|
| **`instructionCount`** | `HOOK_FUEL_BUDGET - store.get_fuel()` (`exact = true` при `Ok`/`OutOfFuel`, `exact = false` после `Interrupt`/trap) | `<= 10_000_000` (рекомендуемо `<= 2_000_000`) | `422 urn:aifina:problem:wasm:out-of-fuel` |
| **`memoryUsageKiB`** | `store.data().limiter.peak_memory_bytes.div_ceil(1024)` | `<= 16_384 KiB` (`16 MiB`, 1 линейная память) | `422 urn:aifina:problem:wasm:memory-limit-exceeded` |
| **`moduleSizeKiB`** | `wasm_bytes.len().div_ceil(1024)` | Javy JS: **`1..16 KiB`** (hard cap `64 KiB`); Rust `wasm32-wasip2`: `<= 1_536 KiB` | `aifina check`: `ERR_BUNDLE_TOO_LARGE` |
| **`wallTimeUs`** | `Instant::now()` вокруг `instantiate` + WIT-вызова | `< 5 000 µs` целевой (`<= 15 000 µs` hard epoch) | `503 urn:aifina:problem:wasm:epoch-timeout` (`INFRA_RETRYABLE`) |

### 3.3. Маппинг ошибок на границе Javy / WIT / `SAVEPOINT` → RFC 9457

| Источник сбоя | HTTP | `type` (RFC 9457) | `code` | `retryable` | Запись в `cmd_receipt` |
|---|---:|---|---|---|---|
| JS вернул `Number` вместо `BigInt` в `Money.minor` | `422` | `urn:aifina:problem:wasm:money-type-error` | `aifina.wasm.money_type_error` | `false` | Да (детерминированный отказ) |
| JS `BigInt` вышел за `[-2^63, 2^63-1]` | `422` | `urn:aifina:problem:wasm:money-range-error` | `aifina.wasm.money_range_error` | `false` | Да |
| `Err(posting-error)` из `before-post`/`on-post` | `422` | `urn:aifina:problem:ext:posting-rejected` | `posting_error.code` (`aifina.ext.*`) | `false` | Да (с пробросом `posting_error.hint`) |
| `sum(DEBIT) != sum(CREDIT)` в `PostingDelta` | `422` | `urn:aifina:problem:wasm:unbalanced-delta` | `aifina.wasm.unbalanced_delta` | `false` | Да + `ROLLBACK TO SAVEPOINT` |
| `Trap::OutOfFuel` (`10_000_000`) | `422` | `urn:aifina:problem:wasm:out-of-fuel` | `aifina.wasm.out_of_fuel` | `false` | Да + `ROLLBACK TO SAVEPOINT` |
| `Trap::Interrupt` (эпоха `15 ms`) | **`503`** | `urn:aifina:problem:wasm:epoch-timeout` | `aifina.wasm.epoch_timeout` | **`true`** | **НИКОГДА (`OPUS-Z5-07` — `INFRA_RETRYABLE`)** |
| OOM (`> 16 MiB`) / `StackOverflow` (`> 512 KiB`) | `422` | `urn:aifina:problem:wasm:memory-limit-exceeded` | `aifina.wasm.memory_limit_exceeded` | `false` | Да + `ROLLBACK TO SAVEPOINT` |

### 3.4. Острые углы и инварианты кросс-платформенного реплея

1. **CoW vs размер страницы ОС (`4 KiB` x86_64 vs `16 KiB` ARM64 macOS):** при включённом `memory_init_cow(true)` инстанцирование списывает разное число fuel. Разделение `INIT_FUEL = 1_000_000` (на `instantiate`) → `store.set_fuel(10_000_000)` (строго перед вызовом `before-post`/`on-post`) + `memory_init_cow(false)` в `aifina replay` гарантирует побитовое равенство `instructionCount` между Linux x86_64 и macOS ARM64.
2. **Оценка `Store::get_fuel()` после trap:** Wasmtime кэширует локальный счётчик топлива в регистрах, поэтому при `Trap::Interrupt` / `Trap::MemoryOutOfBounds` значение `get_fuel()` приблизительно (`instructionCountExact: false`); при нормальном завершении и `Trap::OutOfFuel` оно точно (`instructionCountExact: true`).
3. **Запрет синхронного HTTP в транзакции:** попытка вызвать `EgressPort` из хука Трека 2A физически невозможна (0 сетевых импортов в 7-интерфейсном линкере), а синхронный `pre_enrich` Трека 2B допускается строго до `BEGIN TenantTx` под `CircuitBreaker` (`35%` ошибок, `>= 100` событий за `5 min`, `cooldown = 2 min`, timeout `<= 3 s`).

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты `P7.6`

| Файл и тест-функция | Входные данные | Ожидаемые ассерты |
|---|---|---|
| `adversarial_fuel_oom_and_javy_test.rs::test_infinite_loop_out_of_fuel_exact_10m` | Rust/Javy хук `loop {}` | `422 aifina.wasm.out_of_fuel`, `instruction_count == 10_000_000`, `instruction_count_exact == true`, `retryable == false` |
| `adversarial_fuel_oom_and_javy_test.rs::test_memory_bomb_16mib_rejected` | `memory.grow` до `32 MiB` / `64 MiB` | `422 aifina.wasm.memory_limit_exceeded`, `memory_usage_kib <= 16_384`, `0` panic |
| `adversarial_fuel_oom_and_javy_test.rs::test_javy_money_bigint_precision_and_number_reject` | a) `minor = 9_007_199_254_740_993n` (`2^53 + 1`); b) JS `Number` `9007199254740993`; c) `1n << 63n` | a) точное сохранение младшего бита `9_007_199_254_740_993`; b) `TypeError` → `422`; c) `RangeError` → `422` |
| `adversarial_fuel_oom_and_javy_test.rs::test_rust_and_javy_dynamic_size_and_aot_latency` | Реальный Rust `wasm32-wasip2` и Javy `v9.1.0` dynamic хук (`<= 16 KiB`) через AOT `.cwasm` + Pooling | `module_size_kib <= 16` для Javy; тёплое инстанцирование `< 50 µs` в CI; `aifina test` печатает `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB` |
| `wasm_savepoint_rollback_f11_test.rs::test_savepoint_rollback_matrix_dual_db` | Проводка `Дт 62.01 Кт 90.01.1 = 122_000_00` коп. + 4 вредоносных хука (A: `OutOfFuel`, B: `15 ms` epoch timeout, C: невязка `1` коп., D: `Err(posting-error)`) на SQLite + PG 19 | В каждом кейсе `ROLLBACK TO SAVEPOINT sp_module_hook` + полный откат `Ledger::post` (`0` строк в `fin_journal_entry`), соединение БД чистое; в кейсе B `status == 503`, `retryable == true`, **`cmd_receipt` НЕ содержит бизнес-отказ** |
| `wasm_savepoint_rollback_f11_test.rs::test_deterministic_priority_and_extension_id_order` | 3 хука с `(priority=10, ext_b)`, `(priority=10, ext_a)`, `(priority=20, ext_c)` | Строгий порядок исполнения `ext_a -> ext_b -> ext_c`; `0` `last writer wins` |
| `wasm_savepoint_rollback_f11_test.rs::test_replay_bundle_x86_arm64_determinism` | `replay-bundle.jcs.json` (RFC 8785) с `memory_init_cow(false)`, фиксированными часами и `ChaCha20Rng` | Побайтовое совпадение `JCS(output)`, `instructionCount`, `memoryUsageKiB` и `trapVariant` при повторных прогонах |

### 4.2. Исполняемые команды проверки (`P7.6`)

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Механическая проверка контракта WIT и запрет unwrap/expect/float
test -s contracts/wit/aifina-docs.wit
! grep -rnE 'wasi:(filesystem|sockets|clocks|random|cli/environment)' \
  contracts/wit/aifina-docs.wit \
  crates/aifina-rs/crates/aifina-wasm-host/src/posting_sandbox.rs
! grep -rnE '(^|[^[:alnum:]_])(unwrap|expect)[[:space:]]*\(' \
  crates/aifina-rs/crates/aifina-wasm-host/src \
  crates/aifina-rs/crates/aifina-studio/src
! grep -rnE '(^|[^[:alnum:]_])(f32|f64|float32|float64)([^[:alnum:]_]|$)' contracts/wit/aifina-docs.wit

# 2. Rust fmt, Clippy -D warnings и Zero-Skip тесты
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-wasm-host -p aifina-studio --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-wasm-host -p aifina-studio
```
