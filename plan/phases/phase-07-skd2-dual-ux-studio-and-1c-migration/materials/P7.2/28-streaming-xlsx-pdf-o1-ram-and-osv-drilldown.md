# P7.2 · Материал #28 — Потоковый экспорт O(1) RAM (rust_xlsxwriter 0.105 + Typst 0.15.1), ОСВ/Шахматка/ОДДС и подписанный DrilldownToken

> **Карточка задачи:** [`P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md`](../../P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md)
> **Нормативные спеки:** [`00-ARCHITECTURE-OVERRIDE.md`](../../../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/05 Dual-DB, СКД 2.0 & VOPR`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Закон Reuse First & Чистота ядра:** Самописный `xlsx_zip64_stream.rs` удалён навсегда; `skd_pivot_xlsx.rs <= 250 LOC` поверх **`rust_xlsxwriter = "=0.105.0"`** (`constant_memory` + `zmij`, 0 `chrono`, 0 `DuckDB`); `0` `f32`/`f64` в `aifina-analytics/src` и `skd_pivot_xlsx.rs`; `0` `unwrap()`/`expect()`; `0` страновых токенов РФ в `crates/aifina-analytics/src` (Акт сверки `5.01` и маппинг ФСБУ 4/2023 строго в `packs/ru/`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P7.2`

| Файл (`§2 Locked Write Set`) | Действие | Точная зона ответственности |
|---|---|---|
| `crates/aifina-rs/crates/aifina-analytics/src/reports/trial_balance_osv.rs` | Create | Общая ОСВ (разделы плана счетов из `.atcp`, забаланс `I1b`, `ExpandBifurcateRollup`, флаги `SYS_ACTIVE_RED_SALDO` / `SYS_PASSIVE_RED_SALDO`, `__SEALED__` по `INV-SEM-2`). |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/account_osv_and_card.rs` | Create | ОСВ по счёту и Карточка счёта с keyset-курсором `(occurred_on, entry_seq, line_id)` на `pinned_watermark` без скана с начала года. |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/account_analysis_and_chess.rs` | Create | Анализ счёта и Шахматка строго из `rpt_rollup_corr_month` (`fin_journal_corr_pair`) + `Lambda Tail Merge`, исключение `is_internal_reclass = true` по умолчанию. |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/general_ledger_official.rs` | Create | Официальная Главная книга (помесячные обороты с корреспонденциями) → `DocumentRenderPort` (`Typst 0.15.1` `PDF/A-2u`). |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/mgmt_cascade_pnl_and_bridge.rs` | Create | Каскадный P&L (`Revenue -> CM1 -> CM2 -> OPEX -> EBITDA -> EBIT -> Net Profit`) + мост сверки `MGMT <-> RSBU` по 9 кодам `ReconBridgeCode` (`unexplained_residual_minor == 0`). |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/mgmt_balance_and_cashflow.rs` | Create | Управленческий Баланс (`Assets === Liabilities + Equity`) и ДДС `Direct === Indirect === ClosingCash - OpeningCash`. |
| `crates/aifina-rs/crates/aifina-analytics/src/reports/plan_fact_and_unit_economics.rs` | Create | План-Факт БДР/БДДС (`Money` + `bps` на `RationalRate` + `RoundingMode::HalfUp`) и Unit-экономика. |
| `crates/aifina-rs/crates/aifina-analytics/src/drilldown/uri_codec.rs` | Create | Подписанный HMAC-SHA256 `DrilldownToken` (`aifina://drilldown/v1?payload=...&sig=...`) поверх RFC 8785 JCS (`INV-DRILL-1`). |
| `crates/aifina-rs/crates/aifina-analytics/src/export/skd_export_service.rs` | Create | Двухфазный потоковый экспорт (`export_ro_pool` → `mpsc(256)` → `spawn_blocking` → закрытие соединения БД → `FileCustodyPort` `BLAKE3`/`SHA-256`). |
| `crates/aifina-rs/crates/aifina-render/src/skd_pivot_xlsx.rs` | Create | Тонкая обёртка `<= 250 LOC` над `rust_xlsxwriter = "=0.105.0"` (`constant_memory`, `statfs != TMPFS_MAGIC`, 3-уровневые шапки, барьер `10^15-1`, формульный escape, `< 32 MiB` RAM). |
| `crates/aifina-rs/crates/aifina-render/src/lib.rs` | Modify | Экспорт `skd_pivot_xlsx`, единый числовой мост Excel для `<= 10^15-1`, рендерер `Typst 0.15.1` (`PDF/A-2u`/`Ua_1`/`A_3u`, тома `1 500` строк + `comemo::evict(0)` + `Semaphore::new(2)`). |
| `packs/ru/src/reports/reconciliation_act_501.rs` + `packs/ru/src/lib.rs` | Create / Modify | РФ-специфичный Акт сверки `5.01` (Приказ ФНС № ЕД-7-26/405@, `windows-1251` через `encoding_rs 0.8`) и маппинг ФСБУ 4/2023. |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/lib.rs` | Modify | Регистрация XSD-схемы Акта сверки `5.01` через `libxml2 2.15.4` (`NONET`, 0 `NOENT`/`DTD`) внутри `aifina-parser-sandbox`. |
| `crates/aifina-rs/crates/aifina-api/src/routes/reports.rs` | Modify | `POST /api/v1/reports/export/{xlsx,pdf}` (`streaming_artifact`, отпечаток `{b,m,o,p,q,r}`, `lease_token` CAS) + `GET /api/v1/reports/artifacts/{id}` (`axum-range = "1.0.0"`, `HTTP 206`/`416`). |

### 1.2 Точные пины зависимостей (`aifina-render/Cargo.toml` и `aifina-api/Cargo.toml`)

```toml
# crates/aifina-rs/crates/aifina-render/Cargo.toml
[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
rust_xlsxwriter.workspace = true    # "=0.105.0", default-features = false, features = ["constant_memory", "zmij"] (0 chrono!)
rust_decimal.workspace = true       # "1.36", features = ["serde-with-str", "maths"]
typst.workspace = true              # "=0.15.1"
typst-pdf.workspace = true          # "=0.15.1"
comemo.workspace = true             # "0.4"
lopdf.workspace = true              # "0.35" (XMP-метаданные PDF/A <=100 LOC)
blake3.workspace = true             # "1.5"
sha2.workspace = true               # "0.10"
hex.workspace = true                # "0.4"
jiff.workspace = true               # "0.2" (0 chrono!)
tokio.workspace = true              # "1.43"
nix.workspace = true                # "0.29", features = ["fs"] -> безопасный statfs без unsafe!
thiserror.workspace = true          # "2.0"

[dev-dependencies]
calamine.workspace = true           # "0.39.0" (закрывает RUSTSEC-2026-0628; верификация валидности .xlsx в тестах)

# В crates/aifina-rs/crates/aifina-api/Cargo.toml дополнительно:
# axum-range.workspace = true       # "1.0.0" (HTTP 206 Partial Content / 416 / If-Range)
```

### 1.3 Инженерный бюджет `O(1)` RAM на 1 активный потоковый экспорт (`200k–1M` строк)

| Компонент пайплайна (`200 000+` строк) | Бюджет ОЗУ (КиБ) | Обоснование константности `O(1)` |
|---|---:|---|
| `sqlx::PgConnection` TCP/wire буфер | `128` | Декодирование по 1 `DataRow` через `sqlx::fetch`, без `fetch_all`. |
| Ограниченный канал `mpsc::channel(256)` + батч DTO | `256` | Жёсткий backpressure на `<= 256` строк в полёте. |
| `rust_xlsxwriter` `constant_memory` буфер строки | `64` | Завершённая строка немедленно сбрасывается на физический диск (`set_tempdir`). |
| Кэш `Format` + inline strings (0 Shared Strings Table) | `512` | В `constant_memory` таблица SST не строится в ОЗУ. |
| Потоковый ZIP-компрессор (`zip 9.0` / `zlib-rs`, level 3) | `512` | Читает временный XML листа с диска слайсами (фикс `#120` в `>= 0.105`). |
| `ArtifactHashWriter` (`BufWriter` 256 КиБ) + фрейм Tokio | `384` | Фиксированный буфер записи в `FileCustodyPort` с потоковым `BLAKE3` + `SHA-256`. |
| Резерв фрагментации аллокатора | `4 096` | Консервативный запас. |
| **Итого на 1 активный экспорт** | **`5 952 (~5.8 MiB)`** | **Запас `> 26 MiB` ниже жёсткого потолка `< 32 MiB`.** |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 `crates/aifina-render/src/skd_pivot_xlsx.rs` (`<= 250 LOC`, `0` `f32`/`f64`, `0` `unsafe`, `0` `unwrap`)

```rust
#![forbid(unsafe_code)]
use std::fmt::Write as _;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use aifina_core::{BusinessDate, Money};
use rust_decimal::Decimal;
use rust_xlsxwriter::{DocProperties, ExcelDateTime, Format, FormatAlign, Workbook, Worksheet, XlsxError};
use sha2::{Digest, Sha256};

/// Барьер 15 значащих десятичных цифр IEEE-754 в Excel: 9_999_999_999_999.99 при scale = 2.
pub const MAX_EXCEL_EXACT_MINOR: i64 = 999_999_999_999_999;
pub const EXCEL_MAX_ROWS: u32 = 1_048_576;
const IO_BUF_BYTES: usize = 256 * 1024;
pub const REDACTED_MASK_LABEL: &str = "[СКРЫТО: ФОТ k<3/50%]";

#[derive(Debug, thiserror::Error)]
pub enum RenderExportError {
    #[error("scratch dir `{0}` does not exist or resides on tmpfs (RAM disk forbidden)")]
    InvalidScratchFilesystem(PathBuf),
    #[error("excel maximum row limit ({EXCEL_MAX_ROWS}) exceeded")]
    RowLimitExceeded,
    #[error("xlsx error: {0}")]
    Xlsx(#[from] XlsxError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("typst pdf/a error: {0}")]
    TypstPdf(String),
}

/// Безопасная проверка без `unsafe`: scratch-каталог `constant_memory` обязан быть на физическом диске, НЕ `tmpfs`.
pub fn verify_disk_scratch_dir(dir: &Path) -> Result<(), RenderExportError> {
    if !dir.is_dir() {
        return Err(RenderExportError::InvalidScratchFilesystem(dir.to_path_buf()));
    }
    #[cfg(target_os = "linux")]
    {
        let st = nix::sys::statfs::statfs(dir)
            .map_err(|_| RenderExportError::InvalidScratchFilesystem(dir.to_path_buf()))?;
        if st.filesystem_type() == nix::sys::statfs::TMPFS_MAGIC {
            return Err(RenderExportError::InvalidScratchFilesystem(dir.to_path_buf()));
        }
    }
    Ok(())
}

/// Очистка запрещённых управляющих символов XML 1.0 + детекция формульной инъекции (=, +, -, @, \t, \r, \n).
/// Возвращает `true`, если ячейку нужно записать с `Format::set_quote_prefix()`.
pub fn sanitize_excel_text(input: &str, out_buf: &mut String) -> bool {
    out_buf.clear();
    let trimmed = input.trim_start_matches(' ');
    let is_formula_risk = trimmed
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r' | b'\n'));
    for ch in input.chars() {
        let cp = ch as u32;
        if cp == 0x09 || cp == 0x0A || cp == 0x0D || cp >= 0x20 {
            out_buf.push(ch);
        }
    }
    is_formula_risk
}

/// Потоковый Writer без `Seek` для `Workbook::save_to_writer()` (работает за счёт `zip 9.0` в `0.105.0`).
pub struct ArtifactHashWriter<W: Write> {
    inner: BufWriter<W>,
    blake3: blake3::Hasher,
    sha256: Sha256,
    written: u64,
}

pub struct ArtifactHashes {
    pub byte_len: u64,
    pub blake3_hex: String,
    pub sha256_hex: String,
}

impl<W: Write> ArtifactHashWriter<W> {
    pub fn new(w: W) -> Self {
        Self {
            inner: BufWriter::with_capacity(IO_BUF_BYTES, w),
            blake3: blake3::Hasher::new(),
            sha256: Sha256::new(),
            written: 0,
        }
    }

    pub fn finish(mut self) -> io::Result<ArtifactHashes> {
        self.inner.flush()?;
        Ok(ArtifactHashes {
            byte_len: self.written,
            blake3_hex: self.blake3.finalize().to_hex().to_string(),
            sha256_hex: hex::encode(self.sha256.finalize()),
        })
    }
}

impl<W: Write> Write for ArtifactHashWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.blake3.update(&buf[..n]);
        self.sha256.update(&buf[..n]);
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> { self.inner.flush() }
}

#[derive(Debug, Clone)]
pub struct SkdXlsxRow {
    pub outline_level: u8,          // 0..=7 для сворачиваемой иерархии СКД 2.0
    pub occurred_on: Option<BusinessDate>,
    pub account_code: String,       // Всегда строка с quote_prefix (защита 20-значных счетов)
    pub corr_account_code: String,
    pub party_or_label: String,
    pub is_red_saldo: bool,         // SYS_ACTIVE_RED_SALDO / SYS_PASSIVE_RED_SALDO
    pub is_sealed_row: bool,        // Строка __SEALED__ (INV-SEM-2)
    pub amounts: Vec<Option<Money>>,// None -> REDACTED_MASK_LABEL
}

pub struct SkdXlsxHeaderTier {
    pub col_start: u16,
    pub col_end: u16,
    pub title: String,
}

pub struct SkdXlsxSpec {
    pub sheet_name: String,
    pub scratch_disk_dir: PathBuf,
    pub created_utc_ymd: (u16, u8, u8),
    pub freeze_row: u32,
    pub freeze_col: u16,
    pub header_tiers: Vec<Vec<SkdXlsxHeaderTier>>, // 1..3 этажа шапки (БУ/НУ/ПР/ВР)
}

pub struct SkdStreamingXlsxWriter {
    workbook: Workbook,
    row_idx: u32,
    money_fmt: Format,
    red_saldo_fmt: Format,
    redacted_fmt: Format,
    safe_text_fmt: Format,
    plain_text_fmt: Format,
    date_fmt: Format,
    scratch: String,
}

impl SkdStreamingXlsxWriter {
    pub fn open(spec: &SkdXlsxSpec) -> Result<Self, RenderExportError> {
        verify_disk_scratch_dir(&spec.scratch_disk_dir)?;
        let mut workbook = Workbook::new();
        workbook.set_tempdir(&spec.scratch_disk_dir)?;
        workbook.set_zip_compression_level(3);

        let dt = ExcelDateTime::from_ymd(spec.created_utc_ymd.0, spec.created_utc_ymd.1, spec.created_utc_ymd.2)?;
        let props = DocProperties::new().set_creation_datetime(&dt);
        workbook.set_properties(&props);

        // В rust_xlsxwriter >= 0.105 возвращает Result (Issue #195)
        let ws = workbook.add_worksheet_with_constant_memory()?;
        ws.set_name(&spec.sheet_name)?;
        ws.set_freeze_panes(spec.freeze_row, spec.freeze_col)?;

        let hdr_fmt = Format::new().set_bold().set_align(FormatAlign::Center);
        let mut row_idx: u32 = 0;
        for tier in &spec.header_tiers {
            for cell in tier {
                if cell.col_start == cell.col_end {
                    ws.write_string_with_format(row_idx, cell.col_start, &cell.title, &hdr_fmt)?;
                } else {
                    ws.merge_range(row_idx, cell.col_start, row_idx, cell.col_end, &cell.title, &hdr_fmt)?;
                }
            }
            row_idx += 1;
        }

        Ok(Self {
            workbook,
            row_idx,
            money_fmt: Format::new().set_num_format("#,##0.00;[Red]-#,##0.00;\"-\""),
            red_saldo_fmt: Format::new().set_bold().set_num_format("[Red]-#,##0.00;[Red]-#,##0.00;\"-\""),
            redacted_fmt: Format::new().set_italic(),
            safe_text_fmt: Format::new().set_quote_prefix(),
            plain_text_fmt: Format::new(),
            date_fmt: Format::new().set_num_format("yyyy-mm-dd"),
            scratch: String::with_capacity(256),
        })
    }

    pub fn write_row(&mut self, row: &SkdXlsxRow) -> Result<(), RenderExportError> {
        if self.row_idx >= EXCEL_MAX_ROWS {
            return Err(RenderExportError::RowLimitExceeded);
        }
        let ws = self.workbook.worksheet_from_index(0)?;
        if row.outline_level > 0 {
            ws.set_row_level(self.row_idx, row.outline_level.min(7))?;
        }
        let r = self.row_idx;
        if let Some(d) = row.occurred_on {
            let dt = ExcelDateTime::from_ymd(d.year() as u16, d.month() as u8, d.day() as u8)?;
            ws.write_datetime_with_format(r, 0, &dt, &self.date_fmt)?;
        }
        ws.write_string_with_format(r, 1, &row.account_code, &self.safe_text_fmt)?;
        ws.write_string_with_format(r, 2, &row.corr_account_code, &self.safe_text_fmt)?;

        let label = if row.is_sealed_row { "__SEALED__" } else { &row.party_or_label };
        let risk = sanitize_excel_text(label, &mut self.scratch);
        let txt_fmt = if risk { &self.safe_text_fmt } else { &self.plain_text_fmt };
        ws.write_string_with_format(r, 3, self.scratch.as_str(), txt_fmt)?;

        let num_fmt = if row.is_red_saldo { &self.red_saldo_fmt } else { &self.money_fmt };
        for (idx, amt_opt) in row.amounts.iter().enumerate() {
            let col = 4u16.saturating_add(idx as u16);
            write_money_cell(ws, r, col, *amt_opt, num_fmt, &self.redacted_fmt, &self.safe_text_fmt, &mut self.scratch)?;
        }
        self.row_idx += 1;
        Ok(())
    }

    pub fn finish_to_writer<W: Write>(mut self, out: W) -> Result<ArtifactHashes, RenderExportError> {
        let mut hashing = ArtifactHashWriter::new(out);
        self.workbook.save_to_writer(&mut hashing)?;
        Ok(hashing.finish()?)
    }
}

fn write_money_cell(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    money_opt: Option<Money>,
    money_fmt: &Format,
    redacted_fmt: &Format,
    exact_text_fmt: &Format,
    scratch: &mut String,
) -> Result<(), XlsxError> {
    let Some(m) = money_opt else {
        ws.write_string_with_format(row, col, REDACTED_MASK_LABEL, redacted_fmt)?;
        return Ok(());
    };
    if m.minor.unsigned_abs() <= MAX_EXCEL_EXACT_MINOR as u64 {
        let dec = Decimal::new(m.minor, 2);
        crate::write_excel_decimal_boundary(ws, row, col, dec, money_fmt)?;
    } else {
        scratch.clear();
        let sign = if m.minor < 0 { "-" } else { "" };
        let abs = m.minor.unsigned_abs();
        let _ = write!(scratch, "{sign}{}.{:02}", abs / 100, abs % 100);
        ws.write_string_with_format(row, col, scratch.as_str(), exact_text_fmt)?;
    }
    Ok(())
}
```

### 2.2 `crates/aifina-render/src/lib.rs`: Числовой мост Excel и Архивный PDF/A (`Typst 0.15.1` + `comemo::evict(0)`)

```rust
#![forbid(unsafe_code)]
pub mod skd_pivot_xlsx;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{Format, Worksheet, XlsxError};
use tokio::sync::Semaphore;
use typst::foundations::Smart;
use typst::layout::PagedDocument;
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards, Timestamp};

pub const MAX_INTERACTIVE_PDF_ROWS: usize = 5_000;
pub const MAX_ROWS_PER_TYPST_VOLUME: usize = 1_500;
pub const MAX_CONCURRENT_TYPST_JOBS: usize = 2;

/// Единственная граница конвертации `Decimal -> IEEE-754` строго после проверки `|minor| <= 10^15 - 1`.
#[allow(clippy::float_arithmetic)]
pub(crate) fn write_excel_decimal_boundary(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    dec: Decimal,
    fmt: &Format,
) -> Result<(), XlsxError> {
    let Some(v) = dec.to_f64() else {
        return ws.write_string_with_format(row, col, &dec.to_string(), fmt).map(|_| ());
    };
    ws.write_number_with_format(row, col, v, fmt)?;
    Ok(())
}

pub struct TypstPdfArchiver {
    compile_slots: Semaphore,
}

impl TypstPdfArchiver {
    pub fn new() -> Self {
        Self { compile_slots: Semaphore::new(MAX_CONCURRENT_TYPST_JOBS) }
    }

    /// Компиляция одного тома (`<= 1 500` строк) в PDF/A-2u + PDF/UA-1 (или PDF/A-3u с вложенным XML)
    /// с обязательным сбросом глобального мемо-кэша `comemo::evict(0)` после освобождения PagedDocument.
    pub async fn compile_volume_pdf_a<W>(
        &self,
        world_factory: impl FnOnce() -> W + Send + 'static,
        embed_xml_attachment: bool,
        deterministic_ts: Option<Timestamp>,
    ) -> Result<Vec<u8>, skd_pivot_xlsx::RenderExportError>
    where
        W: typst::World + 'static,
    {
        let _permit = self.compile_slots.acquire().await.map_err(|e| {
            skd_pivot_xlsx::RenderExportError::TypstPdf(format!("typst semaphore closed: {e}"))
        })?;

        tokio::task::spawn_blocking(move || {
            let world = world_factory();
            let compiled = typst::compile::<PagedDocument>(&world);
            let doc = compiled.output.map_err(|errs| {
                skd_pivot_xlsx::RenderExportError::TypstPdf(format!("typst compile failed: {errs:?}"))
            })?;

            let standards = if embed_xml_attachment {
                PdfStandards::new(&[PdfStandard::A_3u])
            } else {
                PdfStandards::new(&[PdfStandard::A_2u, PdfStandard::Ua_1])
            }
            .map_err(|e| skd_pivot_xlsx::RenderExportError::TypstPdf(e.message().to_string()))?;

            let options = PdfOptions {
                ident: Smart::Auto,
                timestamp: deterministic_ts,
                page_ranges: None,
                standards,
                tagged: true, // Обязательно для A-2a/A-2u + PDF/UA-1
            };

            let pdf_bytes = typst_pdf::pdf(&doc, &options).map_err(|diags| {
                let msg = diags.iter().map(|d| d.message.as_str()).collect::<Vec<_>>().join("; ");
                skd_pivot_xlsx::RenderExportError::TypstPdf(msg)
            })?;

            drop(doc);
            comemo::evict(0); // КРИТИЧНО: предотвращает утечку 0.7..4+ GiB между томами!
            Ok(pdf_bytes)
        })
        .await
        .map_err(|e| skd_pivot_xlsx::RenderExportError::TypstPdf(format!("blocking join failed: {e}")))?
    }
}
```

### 2.3 Двухфазный экспорт `SkdExportService` и `HTTP 206` докачка на `axum-range = "1.0.0"`

```rust
// crates/aifina-analytics/src/export/skd_export_service.rs  (#![forbid(unsafe_code)])
use std::fs::File;
use std::path::PathBuf;
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{FileCustodyPort, PinnedWatermark};
use aifina_render::skd_pivot_xlsx::{ArtifactHashes, SkdStreamingXlsxWriter, SkdXlsxRow, SkdXlsxSpec};
use futures_util::TryStreamExt;
use sqlx::{PgPool, Row};
use tokio::sync::mpsc;

const STREAM_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub struct ExportArtifactReceipt {
    pub blob_ref: PrefixedUlid,
    pub byte_len: u64,
    pub blake3_hex: String,
    pub sha256_hex: String,
    pub pinned_watermark: PinnedWatermark,
    pub mime_type: &'static str,
}

/// Фаза 1: выделенный `export_ro_pool` (REPEATABLE READ READ ONLY) -> `mpsc(256)` -> `spawn_blocking`
///         `rust_xlsxwriter constant_memory` -> `COMMIT` + `drop(conn)` (БД освобождается ДО скачивания!).
/// Фаза 2: атомарная регистрация в `FileCustodyPort` -> выдача клиенту через `axum-range` (`206`).
pub async fn export_account_card_xlsx(
    export_ro_pool: &PgPool,
    primary_pool: &PgPool,
    custody: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    spec: SkdXlsxSpec,
    min_lsn: Option<&str>,
    account_id: &str,
    from: BusinessDate,
    to: BusinessDate,
) -> Result<ExportArtifactReceipt, ProblemDetails> {
    // 1. RYOW через WAIT FOR LSN (top-level ДО BEGIN)
    let (mut conn, _used_standby) = crate::planner::pg19_rollup_cube_backend::acquire_consistent_report_conn(
        primary_pool,
        export_ro_pool,
        min_lsn,
        150,
    )
    .await
    .map_err(|e| ProblemDetails::internal("aifina.analytics.export_route_failed", e.to_string()))?;

    // 2. Единый снимок REPEATABLE READ READ ONLY + 1-RTT 8-GUC (`purpose_code = 'export_redacted'`)
    sqlx::raw_sql("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *conn)
        .await
        .map_err(|e| ProblemDetails::internal("aifina.analytics.export_tx_failed", e.to_string()))?;
    sqlx::raw_sql("SET LOCAL statement_timeout = '120000ms'")
        .execute(&mut *conn)
        .await
        .map_err(|e| ProblemDetails::internal("aifina.analytics.export_tx_failed", e.to_string()))?;

    crate::planner::pg19_rollup_cube_backend::apply_8guc_analytics_prologue(
        &mut conn,
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        &ctx.book_ids_csv(),
        &ctx.dept_scope_csv(),
        ctx.role_mask,
        if ctx.can_read_sensitive { 1 } else { 0 },
        ctx.policy_epoch,
        "export_redacted",
    )
    .await
    .map_err(|e| ProblemDetails::internal("aifina.analytics.guc_failed", e.to_string()))?;

    // 3. Аллокация staging-файла на физическом диске + blocking writer поток
    let (blob_ref, staging_path) = custody.allocate_staging_file(&ctx.org_id, "xlsx").await?;
    let (tx_rows, mut rx_rows) = mpsc::channel::<SkdXlsxRow>(STREAM_CHANNEL_CAPACITY);
    let staging_clone: PathBuf = staging_path.clone();

    let writer_handle = tokio::task::spawn_blocking(move || -> Result<ArtifactHashes, String> {
        let mut xlsx = SkdStreamingXlsxWriter::open(&spec).map_err(|e| e.to_string())?;
        while let Some(row) = rx_rows.blocking_recv() {
            xlsx.write_row(&row).map_err(|e| e.to_string())?;
        }
        let out_file = File::create(&staging_clone).map_err(|e| e.to_string())?;
        let hashes = xlsx.finish_to_writer(out_file).map_err(|e| e.to_string())?;
        Ok(hashes)
    });

    // 4. Потоковое чтение по 1 строке с backpressure через mpsc(256)
    let stream_res: Result<(), ProblemDetails> = async {
        let mut rows = sqlx::query(
            "SELECT occurred_on, account_version_id, corr_account_ver_id,
                    COALESCE(party_id, '') AS party_label, currency_code,
                    CASE WHEN is_sensitive_entry AND (SELECT axioma.current_sensitivity_clearance()) = 0
                         THEN NULL ELSE debit_minor END AS dt_minor,
                    CASE WHEN is_sensitive_entry AND (SELECT axioma.current_sensitivity_clearance()) = 0
                         THEN NULL ELSE credit_minor END AS kt_minor
             FROM fin_journal_line
             WHERE org_id = (SELECT axioma.current_org_id())
               AND account_version_id = $1
               AND occurred_on >= $2 AND occurred_on <= $3
             ORDER BY occurred_on ASC, entry_seq ASC, id ASC",
        )
        .bind(account_id)
        .bind(from.as_str())
        .bind(to.as_str())
        .fetch(&mut *conn);

        while let Some(r) = rows.try_next().await.map_err(|e| ProblemDetails::internal("aifina.analytics.cursor_failed", e.to_string()))? {
            let cur_str: String = r.try_get("currency_code").map_err(|e| ProblemDetails::internal("aifina.analytics.decode", e.to_string()))?;
            let cur = aifina_core::CurrencyCode::parse(&cur_str)?;
            let dt: Option<i64> = r.try_get("dt_minor").map_err(|e| ProblemDetails::internal("aifina.analytics.decode", e.to_string()))?;
            let kt: Option<i64> = r.try_get("kt_minor").map_err(|e| ProblemDetails::internal("aifina.analytics.decode", e.to_string()))?;
            let date_str: String = r.try_get("occurred_on").map_err(|e| ProblemDetails::internal("aifina.analytics.decode", e.to_string()))?;
            let dto = SkdXlsxRow {
                outline_level: 0,
                occurred_on: Some(BusinessDate::parse(&date_str)?),
                account_code: r.try_get("account_version_id").unwrap_or_default(),
                corr_account_code: r.try_get("corr_account_ver_id").unwrap_or_default(),
                party_or_label: r.try_get("party_label").unwrap_or_default(),
                is_red_saldo: false,
                is_sealed_row: dt.is_none() && kt.is_none(),
                amounts: vec![dt.map(|minor| Money { minor, currency: cur }), kt.map(|minor| Money { minor, currency: cur })],
            };
            if tx_rows.send(dto).await.is_err() {
                return Err(ProblemDetails::internal("aifina.analytics.xlsx_writer_stopped", "XLSX writer stopped early"));
            }
        }
        Ok(())
    }
    .await;

    // 5. НЕМЕДЛЕННОЕ освобождение соединения БД (до коммита в CAS и до скачивания!)
    drop(tx_rows);
    let _ = sqlx::raw_sql("COMMIT").execute(&mut *conn).await;
    drop(conn);

    if let Err(err) = stream_res {
        let _ = tokio::fs::remove_file(&staging_path).await;
        return Err(err);
    }
    let hashes = writer_handle
        .await
        .map_err(|e| ProblemDetails::internal("aifina.analytics.join_error", e.to_string()))?
        .map_err(|e| ProblemDetails::internal("aifina.render.xlsx_failed", e))?;

    // 6. Атомарная фиксация артефакта (sync_data + rename .part -> .bin) в FileCustodyPort
    custody
        .commit_streaming_artifact(
            &ctx.org_id,
            &blob_ref,
            &staging_path,
            hashes.byte_len,
            &hashes.blake3_hex,
            &hashes.sha256_hex,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )
        .await?;

    Ok(ExportArtifactReceipt {
        blob_ref,
        byte_len: hashes.byte_len,
        blake3_hex: hashes.blake3_hex,
        sha256_hex: hashes.sha256_hex,
        pinned_watermark: PinnedWatermark {
            snapshot_xid8: 0,
            write_lsn: min_lsn.map(str::to_owned),
            xor_digest_hex: String::new(),
            policy_epoch: ctx.policy_epoch,
        },
        mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    })
}
```

**Выдача через `axum-range = "1.0.0"` (`crates/aifina-api/src/routes/reports.rs`):**

```rust
use axum::http::header;
use axum::response::IntoResponse;
use axum_extra::TypedHeader;
use axum_range::{KnownSize, Ranged};

/// Докачка артефакта экспорта (`HTTP 200` / `206 Partial Content` / `416 Range Not Satisfiable`)
/// с поддержкой `Accept-Ranges: bytes`, `ETag` (по BLAKE3/SHA-256) и чанков `64 KiB`.
pub async fn download_export_artifact(
    range: Option<TypedHeader<axum_extra::headers::Range>>,
    file: tokio::fs::File,
    total_len: u64,
    etag: String,
    mime_type: &'static str,
) -> impl IntoResponse {
    let body = KnownSize::sized(file, total_len);
    let ranged = Ranged::new(range.map(|TypedHeader(r)| r), body);
    (
        [
            (header::CONTENT_TYPE, mime_type.to_owned()),
            (header::ACCEPT_RANGES, "bytes".to_owned()),
            (header::ETAG, format!("\"{etag}\"")),
        ],
        ranged,
    )
}
```

### 2.4 Подписанный `DrilldownToken` (`crates/aifina-analytics/src/drilldown/uri_codec.rs`, `INV-DRILL-1`)

```rust
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReconBridgeCode {
    Identical,
    VatExtractionBridge,
    TimingAccrualDiff,
    ValuationPolicyDiff,
    ScopeMgmtOnly,
    TaxNonDeductiblePerm,
    CurrentProfitTax,
    TaxTemporaryDiff,
    IntercompanyElimination,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrilldownPayload {
    pub v: u8,                           // строго 1
    pub org_id: String,                  // PrefixedUlid org_01J...
    pub book_code: String,               // RSBU | MGMT | MGMT_ELIM
    pub period_from: String,             // BusinessDate YYYY-MM-DD
    pub period_to: String,               // BusinessDate YYYY-MM-DD
    pub pinned_watermark_xid8: String,   // десятичная строка i64 (0 потерь в JSON)
    pub policy_epoch: String,            // десятичная строка i64
    pub account_filter: Option<String>,
    pub corr_account_filter: Option<String>,
    pub dimension_filter: Vec<(String, String)>,
    pub recon_bridge_code: Option<ReconBridgeCode>,
    pub expected_cell_minor: String,     // десятичная строка i64 для сверки INV-DRILL-1!
    pub has_red_saldo: bool,             // SYS_ACTIVE_RED_SALDO / SYS_PASSIVE_RED_SALDO
    pub scope_partial: bool,             // true если ячейка или её контекст под SCP __SEALED__
}

pub struct DrilldownUriCodec;

impl DrilldownUriCodec {
    pub fn encode_uri(payload: &DrilldownPayload, tenant_hmac_key: &[u8]) -> Result<String, ProblemDetails> {
        let jcs_bytes = serde_json_canonicalizer::to_vec(payload).map_err(|e| {
            ProblemDetails::internal("aifina.analytics.drilldown_jcs_failed", e.to_string())
        })?;
        let mut mac = HmacSha256::new_from_slice(tenant_hmac_key).map_err(|_| {
            ProblemDetails::internal("aifina.analytics.drilldown_hmac_key", "Invalid HMAC key")
        })?;
        mac.update(&jcs_bytes);
        let sig_bytes = mac.finalize().into_bytes();

        let p_b64 = URL_SAFE_NO_PAD.encode(&jcs_bytes);
        let s_b64 = URL_SAFE_NO_PAD.encode(sig_bytes);
        Ok(format!("aifina://drilldown/v1?payload={p_b64}&sig={s_b64}"))
    }

    pub fn decode_and_verify(
        uri: &str,
        expected_org_id: &PrefixedUlid,
        tenant_hmac_key: &[u8],
    ) -> Result<DrilldownPayload, ProblemDetails> {
        let query = uri.strip_prefix("aifina://drilldown/v1?").ok_or_else(|| {
            ProblemDetails::forbidden(
                "aifina.analytics.drilldown_signature_invalid",
                "Malformed drilldown URI scheme",
                "Use an unmodified DrilldownToken returned by the report endpoint.",
            )
        })?;
        let mut payload_b64 = None;
        let mut sig_b64 = None;
        for part in query.split('&') {
            if let Some(v) = part.strip_prefix("payload=") { payload_b64 = Some(v); }
            if let Some(v) = part.strip_prefix("sig=") { sig_b64 = Some(v); }
        }
        let (Some(p_b64), Some(s_b64)) = (payload_b64, sig_b64) else {
            return Err(ProblemDetails::forbidden(
                "aifina.analytics.drilldown_signature_invalid",
                "Missing payload or signature parameter",
                "Re-fetch the parent report cell to obtain a valid DrilldownToken.",
            ));
        };
        let jcs_bytes = URL_SAFE_NO_PAD.decode(p_b64).map_err(|_| {
            ProblemDetails::forbidden("aifina.analytics.drilldown_signature_invalid", "Bad base64 payload", "Invalid token.")
        })?;
        let provided_sig = URL_SAFE_NO_PAD.decode(s_b64).map_err(|_| {
            ProblemDetails::forbidden("aifina.analytics.drilldown_signature_invalid", "Bad base64 signature", "Invalid token.")
        })?;

        let mut mac = HmacSha256::new_from_slice(tenant_hmac_key).map_err(|_| {
            ProblemDetails::internal("aifina.analytics.drilldown_hmac_key", "Invalid HMAC key")
        })?;
        mac.update(&jcs_bytes);
        let expected_sig = mac.finalize().into_bytes();

        if provided_sig.len() != expected_sig.len() || provided_sig.ct_eq(expected_sig.as_slice()).unwrap_u8() != 1 {
            return Err(ProblemDetails::forbidden(
                "aifina.analytics.drilldown_signature_invalid",
                "HMAC-SHA256 verification failed",
                "Token was tampered with or signed for a different tenant session.",
            ));
        }

        let payload: DrilldownPayload = serde_json::from_slice(&jcs_bytes).map_err(|_| {
            ProblemDetails::forbidden("aifina.analytics.drilldown_signature_invalid", "Invalid JSON payload", "Corrupt token.")
        })?;
        if payload.v != 1 || payload.org_id != expected_org_id.as_str() {
            return Err(ProblemDetails::forbidden(
                "aifina.analytics.drilldown_signature_invalid",
                "Drilldown token org_id mismatch or unsupported version",
                "Cross-tenant drilldown is forbidden.",
            ));
        }
        let _ = BusinessDate::parse(&payload.period_from)?;
        let _ = BusinessDate::parse(&payload.period_to)?;
        Ok(payload)
    }
}
```

### 2.5 Контракты отчётов: `MGMT <-> RSBU` Мост, `Direct === Indirect CF` и граница `packs/ru`

1. **Уравнение моста `MGMT <-> RSBU` (`INV-FIN-03`):**
   `NetProfit_MGMT_minor - PreTaxProfit_RSBU_minor == Σ bridge_items[code in 3..=9].delta_minor`, с жёсткой проверкой `unexplained_residual_minor == 0`. Каждая строка моста несёт `DrilldownToken` с заполненным `recon_bridge_code`.
2. **Уравнение ДДС (`Direct === Indirect`):**
   - *Прямой метод:* обороты по счетам периметра `fin_cash_scope` из конфигурации книги, за вычетом внутренних переводов между своими счетами и транзитных конвертаций (`Δ == 0`).
   - *Косвенный метод:* `NetProfit + D&A - ΔWorkingCapital(из rpt_rollup_corr_month / fin_journal_corr_pair) - NonCashNetting(AP<->AR) - UnpaidCapEx - InternalReclass(is_internal_reclass=true) + FxEffect(4490) == NetCashFlow_Direct_minor == ClosingCash_minor - OpeningCash_minor` (`Δ == 0` коп.).
3. **Граница РФ (`packs/ru/src/reports/reconciliation_act_501.rs`):**
   - Генерация XML формата `5.01` (Приказ ФНС № ЕД-7-26/405@) в кодировке `windows-1251` через `encoding_rs = "0.8"` (`WINDOWS_1251.encode`).
   - Валидация строго через `XsdValidator` (`crates/aifina-xml-xsd` → `libxml2 2.15.4` `NONET`, без `NOENT`/`DTDLOAD`/`<!DOCTYPE>` внутри `aifina-parser-sandbox`).
   - Маппинг Баланса ФСБУ 4/2023 (Приказ № 157н: `1105` Гудвил, `1110` НМА, `1150` ОС, `1160` Инвестнедвижимость, `1210` Запасы, `1230` ДЗ, `1250` ДС, `1310`/`1340`/`1350`/`1370`, `1410`/`1510`/`1520`, разделы `1100..1700`) загружается как данные в `rpt_statement_line_map` из `packs/ru`.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Машина состояний `streaming_artifact` и идемпотентности экспорта

```mermaid
stateDiagram-v2
    [*] --> IdemLookup : POST /api/v1/reports/export/{xlsx,pdf} + Idempotency-Key
    IdemLookup --> Replay303 : cmd_receipt COMPLETED и fingerprint {b,m,o,p,q,r} совпал
    IdemLookup --> Conflict409 : fingerprint {b,m,o,p,q,r} не совпал
    IdemLookup --> CheckRowCap : Новый запрос (взят lease_token CAS)
    CheckRowCap --> RedirectXlsx : format=pdf и rows > 5_000
    CheckRowCap --> StreamDbToDisk : Захват export_ro_pool (REPEATABLE READ READ ONLY)
    StreamDbToDisk --> ReleaseDbAndCommitCas : Курсор исчерпан -> COMMIT + drop(conn)
    StreamDbToDisk --> CleanupPartOnError : ENOSPC / timeout / cancel -> unlink(.part) + ROLLBACK
    ReleaseDbAndCommitCas --> Ready206 : FileCustodyPort sync_data + rename -> cmd_receipt COMPLETED
    Ready206 --> [*] : GET /api/v1/reports/artifacts/{id} (axum-range 200/206/416)
```

### 3.2 Лимиты, обходы CVE и ловушки библиотек

| Область | Ограничение / CVE | Жёсткое правило реализации |
|---|---|---|
| **`rust_xlsxwriter = "=0.105.0"`** | Issue `#120` (буферизация листа в ОЗУ при ZIP), `#195` (`add_worksheet_with_constant_memory() -> Result`), `#205` (yanked `zip 8.x` → `zip 9.0` без `Seek`). | Использовать строго `=0.105.0`, `features = ["constant_memory", "zmij"]`, вызов `add_worksheet_with_constant_memory()?`, `set_zip_compression_level(3)`, `save_to_writer(&mut hashing)?`. |
| **`TMPDIR` на `tmpfs`** | В Linux `/tmp` часто смонтирован в RAM (`TMPFS_MAGIC = 0x01021994`), что разрушает `O(1)` бюджет памяти. | `verify_disk_scratch_dir` проверяет `nix::sys::statfs::statfs(dir)` и отклоняет `tmpfs` ошибкой `InvalidScratchFilesystem`. |
| **Excel точность и формулы** | IEEE-754 в Excel точен только до 15 десятичных цифр (`10^15 - 1`); ячейки, начинающиеся с `= + - @ \t \r \n`, исполняются как формулы (CSV/XLSX injection); XML 1.0 запрещает байты `0x00..0x08`, `0x0B`, `0x0C`, `0x0E..0x1F`. | `|minor| > 999_999_999_999_999` и 20-значные счета → строка с `set_quote_prefix()`; `sanitize_excel_text` вырезает управляющие символы XML 1.0 и применяет `set_quote_prefix()`. |
| **`Typst = "=0.15.1"` OOM & `.notdef`** | Одна `#table` на 10–25k строк потребляет `0.7..4+ GiB` ОЗУ; отсутствующий глиф `.notdef` ломает валидацию `PDF/A`. | Интерактивный PDF/A `<= 5 000` строк (свыше → авто-редирект в XLSX), нарезка карточек на тома `<= 1 500` строк + обязательный `comemo::evict(0)` после каждого тома + `Semaphore::new(2)` + вшитые кириллические шрифты (`ignore_system_fonts`). |
| **`calamine >= 0.39.0`** | Закрывает **RUSTSEC-2026-0628** в `< 0.39.0`. | Валидация сгенерированных `.xlsx` в тестах выполняется строго через `calamine = "0.39.0"`. |
| **Защита пула БД от медленных клиентов** | `sqlx::fetch` удерживает соединение пула до конца стрима. | Выделенный `export_ro_pool`; соединение закрывается (`COMMIT` + `drop`) в Фазе 1 **ДО** передачи байтов клиенту в Фазе 2. |

### 3.3 Таблица кодов ошибок RFC 9457

| HTTP | `code` | `type` | Причина | `hint` |
|---:|---|---|---|---|
| `403` | `aifina.analytics.drilldown_signature_invalid` | `urn:aifina:problem:analytics:drilldown_signature_invalid` | Подделка HMAC-SHA256 или `org_id` в `DrilldownToken` (`ERR_DRILLDOWN_SIGNATURE_INVALID`). | Перезапросите родительский отчёт и не изменяйте параметры URI расшифровки. |
| `409` | `aifina.idempotency.fingerprint_mismatch` | `urn:aifina:problem:idempotency:fingerprint_mismatch` | Повторный `Idempotency-Key` с иным отпечатком `{b,m,o,p,q,r}` экспорта. | Сгенерируйте новый `Idempotency-Key` для изменившихся параметров фильтра. |
| `416` | `aifina.render.range_not_satisfiable` | `urn:aifina:problem:render:range_not_satisfiable` | Заголовок `Range` вышел за `total_len` артефакта. | Проверьте `Content-Range: bytes */<total>` и повторите загрузку с корректного смещения. |
| `422` | `aifina.render.pdf_row_limit_exceeded` | `urn:aifina:problem:render:pdf_row_limit_exceeded` | Запрос интерактивного PDF/A на `> 5 000` строк. | Переключите формат выгрузки на потоковый `xlsx` или сузьте интервал дат. |
| `422` | `aifina.analytics.bridge_residual_nonzero` | `urn:aifina:problem:analytics:bridge_residual_nonzero` | Нарушение `INV-FIN-03`: неразложенный остаток моста `MGMT <-> RSBU != 0`. | Проверьте незамапленные проводки в `fin_journal_entry` и повторите расчёт моста. |
| `500` | `aifina.render.invalid_scratch_fs` | `urn:aifina:problem:render:invalid_scratch_fs` | Scratch-каталог `rust_xlsxwriter` отсутствует или смонтирован на `tmpfs`. | Настройте `AIFINA_EXPORT_SCRATCH_DIR` на физический дисковый раздел (NVMe/ext4/xfs). |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-сьюты (`P7.2 §4`)

| Тестовый файл | Тест-функции | Входные векторы и ожидаемые ассерты |
|---|---|---|
| `aifina-analytics/tests/rsbu_reports_suite_test.rs` | `quarter_book_osv_chess_ledger_zero_kopeck_parity`, `internal_reclass_excluded_by_default_and_toggleable`, `sensitive_scp_k3_50pct_in_osv_and_chess`, `recon_act_501_xml_cp1251_xsd_valid`, `general_ledger_typst_pdf_a2u_valid` | Квартальная книга (авансы, реализации `22%`, `fin_journal_corr_pair`, `is_internal_reclass = true`, возвраты, красное сторно, валюта, ОС, лизинг): Общая ОСВ === ОСВ по счёту === Анализ === Шахматка === Главная книга до `0` копеек; XML Акт сверки `5.01` (`windows-1251`) проходит `libxml2 NONET` в `aifina-parser-sandbox` с `0` ошибками; PDF Главной книги содержит `PDF/A-2u` метаданные. |
| `aifina-analytics/tests/mgmt_pnl_bridge_and_cf_parity_test.rs` | `prop_300_traces_bridge_zero_residual_and_cf_direct_eq_indirect` | `300` прогонов `proptest` (Dual-DB SQLite + PG 19) со взаимозачётами AP/AR, неоплаченным CapEx, переоценкой валюты, `ScopeMgmtOnly` и ПБУ 18/02: (1) `PnL_MGMT - PnL_RSBU_PreTax == Σ Bridge(3..9)` (`unexplained_residual_minor == 0`); (2) `Assets == Liabilities + Equity`; (3) `DirectCF == IndirectCF == ClosingCash - OpeningCash`. |
| `aifina-analytics/tests/drilldown_and_xlsx_export_test.rs` | `inv_drill_1_all_nonzero_cells_reconcile_to_zero`, `tampered_drilldown_token_or_org_returns_403`, `streaming_xlsx_120k_rows_under_32mib_ram_and_range_206`, `formula_injection_and_10e15_precision_barrier`, `rejects_tmpfs_scratch_dir` | Обход всех ненулевых ячеек ОСВ/P&L/ДДС: сумма раскрытых проводок === значению ячейки; подделка `org_id`/HMAC -> `403 aifina.analytics.drilldown_signature_invalid`; экспорт `120 000` строк: валидация через `calamine 0.39.0`, экранирование `=CMD|...` через `quote_prefix`, число `10^15` записано строкой, пик RSS `<= 32 MiB`, докачка `Range: bytes=0-65535` возвращает `206 Partial Content` и `ETag` без повторного обращения к БД. |

### 4.2 Команды приёмки

```bash
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"
test ! -e crates/aifina-rs/crates/aifina-render/src/xlsx_zip64_stream.rs
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-analytics -p aifina-render -p aifina-xml-xsd -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-render -p aifina-xml-xsd
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-analytics
bash tools/bin/aifina-gate.sh fast
```
