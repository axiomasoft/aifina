# P6.4 · Материал #25 — Песочница `calamine >= 0.39.0` (RUSTSEC-2026-0628), квоты `128 MiB / 500k cells / 5s / 50x`, `UntrustedData` + `FrozenPlanBounds` и анти-BEC сверка

> **Карточка задачи:** [`P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md`](../../P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) (§4.1, §5) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§3.2, §4.1) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `calamine >= 0.39.0` строго внутри одноразового `aifina-parser-sandbox` (`1 doc = 1 fresh worker`), `FrozenPlanBounds` + `UntrustedData` замораживаются ДО чтения первого байта, `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.4`
| Файл | Назначение | Жёсткий инвариант |
|---|---|---|
| `crates/aifina-rs/crates/aifina-xml-xsd/src/tabular_calamine_sandbox.rs` | Потоковый разбор `.xlsx`/`.xls`/`.xlsb`/`.ods` на **`calamine >= 0.39.0`** внутри одноразового воркера с жёсткими квотами и пре-проверкой Zip-ratio `<= 50x` | Закрывает **RUSTSEC-2026-0628** (CVSS 7.5) и **RUSTSEC-2026-0436** (`zip 9`, закрывает `RUSTSEC-2026-0367..0369`) |
| `crates/aifina-rs/crates/aifina-parser-sandbox/src/worker.rs` | Одноразовый воркер (`1 doc = 1 fresh worker`: Linux `bwrap + seccomp-bpf + RLIMIT_CPU=5s + pids.max=1`, macOS `(deny default)` Seatbelt, Win AppContainer+JobObject) | Обмен строго `length-prefixed` `stdin/stdout`, `0` сети, `0` записи на диск |
| `crates/aifina-rs/crates/aifina-docs/src/ocr/xpia_orchestrator.rs` | `stage_ocr_document`: `ClamAV >= 1.5.5 == CLEAN` -> `UntrustedData` -> `session.mark_tainted(UntrustedExternal)` -> `FrozenPlanBounds` ДО чтения байтов -> QR `ST00012`/ККТ fast-path -> `SpotlightingEncoder` | `write_scope = [DocDraftEntryCreate]`, `tools = []`, `allow_party_mutation = false`, `allow_bank_account_mutation = false` (`L14`) |
| `crates/aifina-rs/crates/aifina-docs/src/ocr/pdf_hidden_span_sanitizer.rs` | Вырезание скрытых PDF-спанов (контраст `< 1.08`, `opacity == 0`, шрифт `< 3 pt`, render mode `3`, вне `CropBox`) + запись `PROMPT_INJECTION_ATTEMPT` в `sys_audit_record` | Хаос-сценарий `F15` |
| `crates/aifina-rs/crates/aifina-render/src/hsv_stamp_filter.rs` | Целочисленный HSV-фильтр синих/фиолетовых печатей (`Hue ∈ [195°, 265°]`, `S > 71`, `V > 64` -> белый, чёрный тонер `V <= 64` сохраняется на 100%) | `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()` |
| `crates/aifina-rs/crates/aifina-docs/src/ocr/bec_antifraud.rs` | Сверка ключа ЦБ № 515 (`bik_9`, `account_20`) с `party_party` и историей проводок `Дт 60 Кт 51` -> `BEC_BANK_ACCOUNT_MISMATCH` | `bec_quarantine_hold = true` до УКЭП-письма в ЭДО или `dual_control` CFO |

### 1.2. Зафиксированные пины
```toml
# crates/aifina-rs/Cargo.toml (фрагмент)
calamine     = "0.39.0"  # Минимум >= 0.39.0 (от 03.12.2026: RUSTSEC-2026-0628 CVSS 7.5 + zip 9)
rust_decimal = { version = "1.36", features = ["serde-with-str", "maths"] }
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Песочный парсер таблиц `calamine >= 0.39.0` с квотами `128 MiB / 500_000 cells / 5 s / 50x`
```rust
// crates/aifina-rs/crates/aifina-xml-xsd/src/tabular_calamine_sandbox.rs (#![forbid(unsafe_code)])
use std::io::Cursor;
use aifina_core::Failure;
use aifina_ports::tabular::{ParsedTabularSheet, SandboxQuota};
use calamine::{Data, Reader, open_workbook_auto_from_rs};

pub const DEFAULT_TABULAR_MAX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB
pub const DEFAULT_TABULAR_MAX_CELLS: u64 = 500_000;
pub const DEFAULT_TABULAR_MAX_CPU_SECS: u64 = 5;
pub const DEFAULT_TABULAR_MAX_ZIP_RATIO: u32 = 50;

/// Пре-проверка центрального каталога ZIP (для .xlsx / .xlsb / .ods) ДО распаковки calamine:
/// блокирует Zip-bomb по суммарному разжатому размеру (<= 128 MiB), коэффициенту (<= 50x) и path traversal.
pub fn preflight_zip_bomb_check(raw: &[u8], quota: &SandboxQuota) -> Result<(), Failure> {
    if raw.len() < 4 || &raw[0..4] != b"PK\x03\x04" {
        // Не-ZIP формат (бинарный .xls CFB): проверяется лимитом размера входа и RLIMIT_AS воркера.
        if (raw.len() as u64) > quota.max_uncompressed_bytes {
            return Err(bomb_err("Размер входного бинарного .xls превышает 128 MiB"));
        }
        return Ok(());
    }
    let cursor = Cursor::new(raw);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| bomb_err(&format!("Повреждённый ZIP-контейнер таблицы: {e}")))?;

    let mut total_uncompressed: u64 = 0;
    let compressed_total = (raw.len() as u64).max(1);

    for idx in 0..archive.len() {
        let entry = archive
            .by_index_raw(idx)
            .map_err(|e| bomb_err(&format!("Ошибка заголовка ZIP-записи #{idx}: {e}")))?;
        let name = entry.name();
        if name.starts_with('/') || name.contains("..") || name.contains('\\') {
            return Err(bomb_err(&format!("Запрещённый путь внутри архива: {name}")));
        }
        let u_size = entry.size();
        let c_size = entry.compressed_size().max(1);
        total_uncompressed = total_uncompressed
            .checked_add(u_size)
            .ok_or_else(|| bomb_err("Переполнение суммарного размера ZIP"))?;
        if total_uncompressed > quota.max_uncompressed_bytes {
            return Err(bomb_err("Суммарный распакованный объём таблицы превышает 128 MiB"));
        }
        if u_size > 1_048_576 && (u_size / c_size) > u64::from(quota.max_zip_ratio) {
            return Err(bomb_err("Коэффициент сжатия ZIP-файла превышает лимит 50x"));
        }
    }
    if total_uncompressed > 1_048_576 && (total_uncompressed / compressed_total) > u64::from(quota.max_zip_ratio) {
        return Err(bomb_err("Общий коэффициент сжатия контейнера превышает лимит 50x"));
    }
    Ok(())
}

/// Исполняется СТРОГО внутри одноразового процесса `aifina-parser-worker` (RLIMIT_CPU=5s, RLIMIT_AS=512MiB).
pub fn parse_spreadsheet_in_worker(raw: &[u8], quota: &SandboxQuota) -> Result<Vec<ParsedTabularSheet>, Failure> {
    preflight_zip_bomb_check(raw, quota)?;

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(raw))
        .map_err(|e| bomb_err(&format!("calamine 0.39 open failed: {e}")))?;

    let sheet_names = workbook.sheet_names().to_vec();
    let mut total_cells: u64 = 0;
    let mut sheets = Vec::with_capacity(sheet_names.len());

    for name in sheet_names {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|e| bomb_err(&format!("calamine sheet '{name}': {e}")))?;

        let (height, width) = range.get_size();
        let sheet_cells = (height as u64).saturating_mul(width as u64);
        total_cells = total_cells.saturating_add(sheet_cells);
        if total_cells > quota.max_cells {
            return Err(bomb_err("Превышен лимит 500 000 ячеек на документ"));
        }

        let mut rows = Vec::with_capacity(height);
        for row in range.rows() {
            let mut out_row = Vec::with_capacity(row.len());
            for cell in row {
                // Строгий перевод в ASCII-строку без передачи f64 за границу песочницы
                let txt = match cell {
                    Data::Empty => String::new(),
                    Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
                    Data::Int(v) => v.to_string(),
                    Data::Bool(b) => if *b { "true".to_owned() } else { "false".to_owned() },
                    Data::Float(v) => format!("{v}"), // дальнейший парсинг в rust_decimal::Decimal -> i64 minor!
                    Data::DateTime(dt) => format!("{dt}"),
                    Data::Error(e) => format!("#ERR:{e:?}"),
                };
                out_row.push(txt);
            }
            rows.push(out_row);
        }
        sheets.push(ParsedTabularSheet { name, rows, cell_count: sheet_cells });
    }
    Ok(sheets)
}

fn bomb_err(msg: &str) -> Failure {
    Failure::unprocessable(
        "aifina.parser.tabular_bomb_rejected",
        msg,
        Some("Уменьшите файл до <= 128 MiB / <= 500 000 ячеек и убедитесь, что это не сжатая бомба."),
    )
}
```
*Примечание о производительности:* `calamine 0.39.0` обрабатывает `1 122 279` ячеек/с (в `1.75×` быстрее Go `excelize` и в `9.43×` быстрее Python `openpyxl`), поэтому потолок `500 000` ячеек штатно укладывается в `< 0.5 s` при квоте `RLIMIT_CPU = 5 s`.

### 2.2. Порядок XPIA-защиты (`UntrustedData` + `SpotlightingEncoder` + `FrozenPlanBounds`)
```rust
// crates/aifina-rs/crates/aifina-docs/src/ocr/xpia_orchestrator.rs (#![forbid(unsafe_code)])
use aifina_authz::{FrozenPlanBounds, SpotlightingEncoder, TaintSource, UntrustedData, WriteScope};
use aifina_core::{Failure, PrefixedUlid};
use aifina_ports::custody::{AvScanStatus, FileCustodyPort};

pub struct OcrIntakeContext {
    pub org_id: PrefixedUlid,
    pub blob_ref: PrefixedUlid,
    pub bounds: FrozenPlanBounds,
    pub tainted_by: TaintSource,
}

/// Инвариант INV-ASSIST-3 / L14:
/// 1) Проверка ClamAV >= 1.5.5 == CLEAN;
/// 2) Заморозка FrozenPlanBounds (write_scope = [DocDraftEntryCreate], tools = [], 0 party/bank mutations);
/// 3) Обёртка UntrustedData<Vec<u8>> и маркировка TaintSource::UntrustedExternal СТРОГО ДО чтения байтов!
pub fn lock_xpia_bounds_before_read(
    custody: &dyn FileCustodyPort,
    org_id: PrefixedUlid,
    blob_ref: PrefixedUlid,
) -> Result<(OcrIntakeContext, UntrustedData<Vec<u8>>), Failure> {
    let av = custody.get_av_status(org_id, blob_ref)?;
    if av != AvScanStatus::Clean {
        return Err(Failure::forbidden(
            "aifina.ocr.antivirus_not_clean",
            "Входной файл не прошёл проверку ClamAV >= 1.5.5.",
            Some("Дождитесь завершения антивирусного сканирования или загрузите чистый файл."),
        ));
    }

    let bounds = FrozenPlanBounds::freeze(
        vec![WriteScope::DocDraftEntryCreate],
        Vec::new(), // tools = [] (физический запрет вызова любых инструментов VLM!)
        false,      // allow_party_mutation = false
        false,      // allow_bank_account_mutation = false
    );

    let raw_bytes = custody.get_blob_bytes(org_id, blob_ref)?;
    let untrusted = UntrustedData::from_external(raw_bytes, TaintSource::UntrustedExternal);

    let ctx = OcrIntakeContext {
        org_id,
        blob_ref,
        bounds,
        tainted_by: TaintSource::UntrustedExternal,
    };
    Ok((ctx, untrusted))
}

/// Подготовка очищенного текста (после удаления скрытых PDF-спанов) для VLM:
/// SpotlightingEncoder применяет PUA-датамаркировку, отделяя данные от системных инструкций.
pub fn encode_sanitized_text_for_vlm(sanitized_text: &UntrustedData<String>) -> String {
    SpotlightingEncoder::datamark_pua(sanitized_text.as_ref_tainted())
}
```

### 2.3. Целочисленный HSV-фильтр синих печатей (`hsv_stamp_filter.rs`, `0` `f32`/`f64`)
```rust
// crates/aifina-rs/crates/aifina-render/src/hsv_stamp_filter.rs (#![forbid(unsafe_code)])
/// Удаляет синие/фиолетовые оттиски печатей (H in [195, 265], S > 71 (~28%), V > 64 (~25%)),
/// на 100% сохраняя чёрный тонер печатных цифр (V <= 64). Строго целочисленная арифметика (0 f32/f64).
pub fn strip_blue_stamp_rgb_in_place(rgb: &mut [u8]) {
    for px in rgb.chunks_exact_mut(3) {
        let (r, g, b) = (u32::from(px[0]), u32::from(px[1]), u32::from(px[2]));
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let v = max_c; // [0..255]
        if v <= 64 || max_c == min_c {
            continue; // Чёрный тонер или серый/белый фон — не трогаем!
        }
        let delta = max_c - min_c;
        let s = (delta * 255) / max_c; // [0..255]
        if s <= 71 {
            continue;
        }
        // Hue в градусах [0..360) строго в i32
        let h_i32: i32 = if max_c == r {
            let diff = g as i32 - b as i32;
            ((60 * diff) / delta as i32).rem_euclid(360)
        } else if max_c == g {
            let diff = b as i32 - r as i32;
            120 + (60 * diff) / delta as i32
        } else {
            let diff = r as i32 - g as i32;
            240 + (60 * diff) / delta as i32
        };
        if (195..=265).contains(&h_i32) {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
        }
    }
}
```

### 2.4. Анти-BEC сверка реквизитов (`bec_antifraud.rs`)
```rust
// crates/aifina-rs/crates/aifina-docs/src/ocr/bec_antifraud.rs (#![forbid(unsafe_code)])
use aifina_core::Failure;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BecVerdict {
    VerifiedMatch,
    BecBankAccountMismatch { reason: String, bec_quarantine_hold: bool },
}

pub fn check_supplier_bank_details(
    bik_9: &str,
    account_20: &str,
    has_valid_edo_ukep: bool,
    known_verified_pairs: &[(String, String)], // Из party_party и истории проводок Дт 60 Кт 51
    cb_515_key_valid: bool,
) -> Result<BecVerdict, Failure> {
    if !cb_515_key_valid {
        return Err(Failure::unprocessable(
            "aifina.ocr.invalid_bik_account_key_515",
            "Расчётный счёт не проходит контрольный ключ БИК по Положению ЦБ № 515.",
            Some("Проверьте опечатки OCR в БИК (9 цифр) и р/с (20 цифр)."),
        ));
    }
    let matched = known_verified_pairs
        .iter()
        .any(|(b, a)| b == bik_9 && a == account_20);

    if !matched && !known_verified_pairs.is_empty() && !has_valid_edo_ukep {
        return Ok(BecVerdict::BecBankAccountMismatch {
            reason: format!("Неизвестная пара ({bik_9}, {account_20}) для поставщика с подтверждённой историей Дт 60 Кт 51 без УКЭП."),
            bec_quarantine_hold: true, // Блокирует создание платёжки в aifina-treasury P5.5 до УКЭП-письма или dual_control CFO!
        });
    }
    Ok(BecVerdict::VerifiedMatch)
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Матрица квот и барьеров `P6.4`
| Контур | Лимит / Правило | Поведение при нарушении (RFC 9457) |
|---|---|---|
| `calamine >= 0.39.0` (RUSTSEC-2026-0628) | `128 MiB` uncompressed, `500_000` cells, `5 s` CPU, zip-ratio `<= 50x`, `RLIMIT_AS = 512 MiB`, `pids.max = 1` | `422 urn:aifina:problem:parser:tabular-bomb-rejected` (или `504` при убийстве воркера по CPU/RAM) |
| PDF hidden spans (`F15`) | Контраст `< 1.08`, `opacity == 0`, шрифт `< 3 pt`, render mode `3`, вне `CropBox` | Спаны удаляются; синхронная запись `PROMPT_INJECTION_ATTEMPT` в `sys_audit_record` |
| `FrozenPlanBounds` (`L14`) | Заморожен ДО чтения байтов; `write_scope = [DocDraftEntryCreate]`, `tools = []` | `403 urn:aifina:problem:authz:xpia-bound-violation` при любой попытке записи в `party_party`/`bnk_*`/`fin_journal_entry` |
| НДС `20%` в `2026+` | `document_date >= 2026-01-01` и ставка `20%` (не УКД/ИСФ к `<= 2025-12-31`) | Флаг карантина `LEGACY_VAT_20_IN_2026` (запрет автопроведения) |
| Анти-BEC | Новый `(bik_9, account_20)` без УКЭП у поставщика с историей `Дт 60 Кт 51` | Карантин `BEC_BANK_ACCOUNT_MISMATCH` (`bec_quarantine_hold = true`) |
| Дедуп `Скан <-> ЭДО` (`E2E-15`) | `deal_fingerprint_sha256` или `doc_date ± 3 дн.` и `|Δ| <= max(1, n_lines)` коп. | `POSSIBLE_DUPLICATE_HARD_BLOCK` -> `AttachEdoOriginalToExistingRecord` (`0` вторых проводок `41/60`, перенос `economic_date` в `ДатаПрин`) |

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_f15_xlsx_zip_bomb_1_2gib_rejected_at_128mib` | `aifina-xml-xsd` | `.xlsx` `800 KiB -> 1.2 GiB` мгновенно отклоняется `aifina.parser.tabular_bomb_rejected` внутри `aifina-parser-sandbox` |
| `test_calamine_500k_cell_quota_and_ratio_50x` | `aifina-xml-xsd` | `500_001` ячеек и zip-ratio `60x` -> `422 tabular_bomb_rejected`; валидная таблица `100k` ячеек проходит за `< 0.5 s` |
| `test_f15_pdf_hidden_white_text_xpia_blocked` | `aifina-docs` | Белый текст `opacity = 0` со сменой р/с вырезан, записан `PROMPT_INJECTION_ATTEMPT`, `0` мутаций `party_party` / `bnk_payment_order_58n` |
| `test_hsv_stamp_filter_removes_blue_keeps_black_digits` | `aifina-render` | Синий оттиск (`Hue = 222°`) очищен в `(255,255,255)`, чёрные цифры `RGB(20,20,20)` сохранены на 100% без `f32`/`f64` |
| `test_bec_bank_account_mismatch_quarantine` | `aifina-docs` | Подмена р/сч поставщика на скане без УКЭП выставляет `BEC_BANK_ACCOUNT_MISMATCH` (`bec_quarantine_hold = true`) |
| `test_e2e15_scan_then_edo_no_double_posting` | `aifina-docs` | Фото УПД № `775` (`16.04.2026`) + ЭДО (`18.04.2026`) -> ровно `1` проводка `Дт 41.01 Кт 60.01`, `ДатаПрин == "16.04.2026"` |

```bash
# Команды верификации P6.4
MANIFEST="crates/aifina-rs/Cargo.toml"
! rg -n 'calamine\s*=\s*"(=)?0\.(2[0-9]|3[0-8])\.' crates/aifina-rs/Cargo.toml
cargo test --manifest-path "$MANIFEST" -p aifina-render hsv_stamp_filter
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd tabular_calamine
cargo test --manifest-path "$MANIFEST" -p aifina-parser-sandbox
cargo test --manifest-path "$MANIFEST" -p aifina-docs xpia_ocr_and_dedup
```
