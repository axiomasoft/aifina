# P7.7 · Материал #25 — Потоковый распаковщик `.afmig`, парсер `EnterpriseData 1.18+` / `CommerceML` и `calamine >= 0.39` внутри `aifina-parser-sandbox`, карта маппинга 1С:БП 3.0 / УТ 11 / УНФ 3.0 / ЗУП 3.1

> **Карточка задачи:** [`P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md`](../../P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§3.2, §4.1) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `0 DuckDB`, `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()`, `0` открытых ПДн в `imp_row` (строго `pii/06_hr_pii_subjects.jsonl` -> `pii_vault_*`), все парсеры (`.afmig`, `EnterpriseData`, `.xlsx`) исполняются строго внутри `aifina-parser-sandbox`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P7.7`
| Файл | Назначение | Инвариант / пин |
|---|---|---|
| `tools/1c-extractor/AiFina_Extractor/Ext/ObjectModule.bsl` | Открытая read-only BSL-обработка (`1С >= 8.3.10`, `БезопасныйРежим = Истина`): Фаза 0 `profile.json` (`<= 15 s`), курсоры `ПЕРВЫЕ 2000`, срез `23:59:59 Включая`, листовые счета `НЕ Сч.ЗапретитьИспользоватьВПроводках`, нативный `ПолучитьHexСтрокуИзДвоичныхДанных`, вынос ПДн в `pii/06_hr_pii_subjects.jsonl` | `0` `Выполнить(`, `Вычислить(`, `COMОбъект`, `ЗапуститьПриложение`, `HTTPСоединение` |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/afmig_unpacker.rs` | Потоковый распаковщик `.afmig` (`O(1)` `<= 16 MiB` RAM): поддержка 16-байтного фреймированного `.afmig` v1 (`AFMG` + Zstd/NDJSON + `BLAKE3`) и ZIP-контейнера (`manifest.jcs.json` Ed25519/SHA-256 + `extraction-manifest.v1.schema.json`), анти-Zip-Slip и анти-Zip-Bomb (`<= 50x`, `<= 4 GiB`) | `#![forbid(unsafe_code)]`; `blake3 = "1.5"`, `ed25519-dalek = "2.1"`, `jsonschema = "0.28"` |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/enterprise_data_stream.rs` | Потоковый pull-парсер `EnterpriseData 1.5..1.20` (`1.18+`/`1.19` со ставками УСН `5%`/`7%`) и `CommerceML` с конечным автоматом автодетекта ложной `UTF-8`/`WINDOWS_1251` и санитайзером управляющих байтов XML 1.0 | `quick-xml = "0.41.0"` (RUSTSEC-2026-0194), `encoding_rs = "0.8"`, `O(1)` RAM |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/onec_osv_xlsx_normalizer.rs` | Парсер Excel-ОСВ 1С на **`calamine >= 0.39.0`** (RUSTSEC-2026-0628) с раскрытием `merge_cells()` и переводом в `i64` копейки через `rust_decimal` (`<= 128 MiB`) | `0` `f32`/`f64` |
| `crates/aifina-rs/crates/aifina-parser-sandbox/src/worker.rs` | OS-изоляция всех 3 парсеров (`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`, Seatbelt `(deny default)`, Win AppContainer+JobObject) | `1 doc = 1 fresh worker` |
| `crates/aifina-rs/crates/aifina-migration/src/ingest/{source_adapter,afmig_adapter,enterprise_data_adapter,zero_epf_bundle_adapter,operational_first_synthesizer}.rs` | Трёхканальный приёмник (`Afmig`, `EnterpriseData`, `ZeroEpf`), архивация оригинала в `FileCustodyPort` (`Vaulter`) ДО парсинга, батчи `<= 500` строк по `T07`, дедуп `(org_id, dedup_hash)` | `#![forbid(unsafe_code)]`; `0` открытых ПДн в `imp_row` |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Спецификация `.afmig` v1 (16-байтный потоковый фрейм `AFMG` + ZIP-обёртка с Ed25519/SHA-256)
Почему `.epf -> .afmig` является основным каналом миграции (10–15 минут на 500k строк): штатный `EnterpriseData 1.17–1.20` передаёт первичку, но **не выгружает** движения регистра бухгалтерии `Хозрасчетный` (вкл. НУ/ПР/ВР по ПБУ 18/02), начальные остатки, ручные `ОперацияБух`, параметры ФСБУ 6/2020 и налоговые регистры (`76.АВ`, КУДиР, ЕНС). Поэтому `.epf -> .afmig` — Канал 1 (основной), `EnterpriseData` — Канал 2 (справочники и регулярная первичка УТ/УНФ), `Zero-EPF` (`EnterpriseData` + `.xlsx` ОСВ через `calamine`) — Канал 3 для `1С:Фреш Базовый`.

```rust
// crates/aifina-rs/crates/aifina-xml-xsd/src/afmig_unpacker.rs (#![forbid(unsafe_code)])
use std::io::{self, Read};
use aifina_core::Failure;
use blake3::Hasher as Blake3;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

pub const AFMG_MAGIC: [u8; 4] = *b"AFMG";
pub const AFMG_VERSION_1: u16 = 1;
pub const AFMG_FLAG_ZSTD: u16 = 0x0001;
pub const AFMG_MAX_ZIP_RATIO: u64 = 50;
pub const AFMG_MAX_UNCOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
pub const AFMG_STREAM_BUF_BYTES: usize = 64 * 1024;                  // O(1) <= 16 MiB total RAM

/// 16-байтный бинарный заголовок потокового фрейма .afmig v1 (specs/v2/06 §4.1):
/// [0..4] magic "AFMG" | [4..6] version=1 LE | [6..8] flags (bit0=zstd) LE | [8..16] payload_len u64 LE
#[derive(Debug, Clone, Copy)]
pub struct AfmigFrameHeader {
    pub version: u16,
    pub flags: u16,
    pub payload_len: u64,
}

impl AfmigFrameHeader {
    pub fn read_from<R: Read>(r: &mut R) -> io::Result<Option<Self>> {
        let mut hdr = [0u8; 16];
        match r.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        if hdr[0..4] != AFMG_MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad AFMG magic"));
        }
        let version = u16::from_le_bytes([hdr[4], hdr[5]]);
        if version != AFMG_VERSION_1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported AFMG version"));
        }
        let flags = u16::from_le_bytes([hdr[6], hdr[7]]);
        let payload_len = u64::from_le_bytes([
            hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
        ]);
        Ok(Some(Self { version, flags, payload_len }))
    }

    pub fn is_zstd(&self) -> bool { (self.flags & AFMG_FLAG_ZSTD) != 0 }
}

/// Защита от Zip-Slip, симлинков и абсолютных путей внутри ZIP-обёртки .afmig.
pub fn validate_archive_entry_path(raw_name: &str, unix_mode: Option<u32>) -> Result<(), Failure> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains("..")
        || raw_name.contains('\0')
        || raw_name.contains(':')
    {
        return Err(sec_err(&format!("Zip-Slip путь отклонён: {raw_name}")));
    }
    // Проверка S_IFLNK (0o120000) на симлинки
    if let Some(mode) = unix_mode {
        if (mode & 0o170000) == 0o120000 {
            return Err(sec_err(&format!("Симлинк внутри .afmig запрещён: {raw_name}")));
        }
    }
    Ok(())
}

/// Ограничивающий потоковый ридер: контролирует ratio <= 50x и суммарный потолок <= 4 GiB в O(1) RAM,
/// одновременно считая BLAKE3 и SHA-256 без буферизации всего файла.
pub fn stream_verify_entry<R: Read, F: FnMut(&[u8]) -> Result<(), Failure>>(
    mut reader: R,
    compressed_size: u64,
    total_uncompressed_so_far: &mut u64,
    mut on_chunk: F,
) -> Result<([u8; 32], [u8; 32], u64), Failure> {
    let mut blake3 = Blake3::new();
    let mut sha256 = Sha256::new();
    let mut buf = [0u8; AFMG_STREAM_BUF_BYTES];
    let mut entry_bytes: u64 = 0;
    let denom = compressed_size.max(1);

    loop {
        let n = reader.read(&mut buf).map_err(|e| sec_err(&format!("io read: {e}")))?;
        if n == 0 { break; }
        entry_bytes = entry_bytes.checked_add(n as u64).ok_or_else(|| sec_err("u64 overflow"))?;
        *total_uncompressed_so_far = total_uncompressed_so_far
            .checked_add(n as u64)
            .ok_or_else(|| sec_err("total u64 overflow"))?;

        if *total_uncompressed_so_far > AFMG_MAX_UNCOMPRESSED_BYTES {
            return Err(sec_err("Превышен суммарный лимит распаковки .afmig 4 GiB"));
        }
        if entry_bytes > 1_048_576 && (entry_bytes / denom) > AFMG_MAX_ZIP_RATIO {
            return Err(sec_err("Zip-bomb: коэффициент сжатия .afmig превышает 50x"));
        }
        blake3.update(&buf[..n]);
        sha256.update(&buf[..n]);
        on_chunk(&buf[..n])?;
    }

    let b3: [u8; 32] = *blake3.finalize().as_bytes();
    let s256: [u8; 32] = sha256.finalize().into();
    Ok((b3, s256, entry_bytes))
}

/// Проверка подписи Ed25519 над каноническим RFC 8785 JCS manifest.jcs.json (если подписан экстрактором/шлюзом).
pub fn verify_manifest_ed25519(
    manifest_jcs_bytes: &[u8],
    sig_bytes: &[u8; 64],
    pub_key_bytes: &[u8; 32],
) -> Result<(), Failure> {
    let vk = VerifyingKey::from_bytes(pub_key_bytes)
        .map_err(|_| sec_err("Некорректный публичный ключ Ed25519 манифеста"))?;
    let sig = Signature::from_bytes(sig_bytes);
    vk.verify(manifest_jcs_bytes, &sig)
        .map_err(|_| sec_err("Нарушена подпись Ed25519 manifest.jcs.json"))
}

fn sec_err(msg: &str) -> Failure {
    Failure::unprocessable(
        "aifina.migration.archive_security_error",
        msg,
        Some("Проверьте целостность контейнера .afmig и пересоздайте выгрузку штатным AiFina_Extractor.epf."),
    )
}
```

### 2.2. Потоковый pull-парсер `EnterpriseData 1.5..1.20` (`quick-xml >= 0.41.0` + CP1251 FSM + `i64`/`i128` десятичные строки)
```rust
// crates/aifina-rs/crates/aifina-xml-xsd/src/enterprise_data_stream.rs (#![forbid(unsafe_code)])
use aifina_core::{Failure, Money, QtyScaled11};
use encoding_rs::WINDOWS_1251;
use rust_decimal::Decimal;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEncodingState {
    Utf8Clean,
    FallbackWindows1251Warned, // ENC_DECLARED_UTF8_ACTUAL_CP1251
}

/// Декодирует чанк EnterpriseData / CommerceML:
/// - При невалидной UTF-8 с кириллическими биграммами 0xC0..0xFF прозрачно переключается на WINDOWS_1251;
/// - Вырезает запрещённые управляющие символы XML 1.0 (0x00..0x08, 0x0B, 0x0C, 0x0E..0x1F).
pub fn decode_and_sanitize_xml_chunk(
    raw: &[u8],
    state: &mut StreamEncodingState,
) -> Result<String, Failure> {
    let decoded = match *state {
        StreamEncodingState::Utf8Clean => match std::str::from_utf8(raw) {
            Ok(s) => s.to_owned(),
            Err(_) => {
                let has_cp1251_cyrillic = raw.windows(2).any(|w| w[0] >= 0xC0 && w[1] >= 0xC0);
                if !has_cp1251_cyrillic {
                    return Err(Failure::unprocessable("aifina.migration.bad_xml_encoding", "Невалидная кодировка XML потока", None));
                }
                *state = StreamEncodingState::FallbackWindows1251Warned;
                let (cow, _, _) = WINDOWS_1251.decode_without_bom_handling(raw);
                cow.into_owned()
            }
        },
        StreamEncodingState::FallbackWindows1251Warned => {
            let (cow, _, _) = WINDOWS_1251.decode_without_bom_handling(raw);
            cow.into_owned()
        }
    };

    // Санитизация запрещённых управляющих байтов XML 1.0 без потери текста
    let clean: String = decoded
        .chars()
        .filter(|&c| {
            let u = c as u32;
            u == 0x09 || u == 0x0A || u == 0x0D || u >= 0x20
        })
        .collect();
    Ok(clean)
}

/// Строгий парсинг денежной строки EnterpriseData ("12500.50") в i64 копейки (0 f32/f64!).
pub fn parse_decimal_money_minor(raw: &str, currency: &str) -> Result<Money, Failure> {
    let dec = Decimal::from_str(raw.trim()).map_err(|_| {
        Failure::unprocessable("aifina.migration.invalid_money_decimal", &format!("Невалидная сумма: {raw}"), None)
    })?;
    let scaled = dec
        .checked_mul(Decimal::from(100))
        .ok_or_else(|| Failure::unprocessable("aifina.migration.money_overflow", "Переполнение копеек", None))?;
    if !scaled.fract().is_zero() {
        return Err(Failure::unprocessable("aifina.migration.sub_kopek_precision", &format!("Дробные копейки в {raw}"), None));
    }
    let minor: i64 = scaled.trunc().try_into().map_err(|_| {
        Failure::unprocessable("aifina.migration.money_i64_range", "Сумма вне диапазона i64", None)
    })?;
    Money::new(minor, currency)
}

/// Строгий парсинг количества первички в QtyScaled11 (i128, масштаб 10^11) без f64.
pub fn parse_decimal_qty_scaled11(raw: &str) -> Result<QtyScaled11, Failure> {
    let dec = Decimal::from_str(raw.trim()).map_err(|_| {
        Failure::unprocessable("aifina.migration.invalid_qty_decimal", &format!("Невалидное количество: {raw}"), None)
    })?;
    let scaled = dec
        .checked_mul(Decimal::from(100_000_000_000_i64))
        .ok_or_else(|| Failure::unprocessable("aifina.migration.qty_overflow", "Переполнение 10^11", None))?;
    let val: i128 = scaled.trunc().try_into().map_err(|_| {
        Failure::unprocessable("aifina.migration.qty_i128_range", "Количество вне i128", None)
    })?;
    Ok(QtyScaled11(val))
}
```

### 2.3. Таблица маппинга объектов 1С:БП 3.0 / УТ 11 / УНФ 3.0 / ЗУП 3.1 -> AiFina 2.0
| Конфигурация 1С | Источники в `.epf` / `EnterpriseData` | Потоки контейнера `.afmig` | Целевой модуль и сущности AiFina 2.0 |
|---|---|---|---|
| **1С:БП 3.0** | `Хозрасчетный.Остатки` (листовые `НЕ ЗапретитьИспользоватьВПроводках`), `НДСПредъявленный`, `НДСПродажи`/`НДСПокупки`, `КнигаУчетаДоходовИРасходов`, `РасчетыПоНалогамНаЕдиномНалоговомСчете`, параметры ОС ФСБУ 6, `ОперацияБух` | `00_manifest.json`, `01_chart_of_accounts`, `02_catalogs`, `03_opening_balances` (БУ/НУ/ПР/ВР, валюта, `qty_micro`), `04_journal_postings`, `05_osv_checkpoint`, `06_tax_registers`, `pii/06_hr_pii_subjects.jsonl` | `aifina-org`, `aifina-parties` (`pty_*`), `aifina-ledger` (`Dual-000` `jrn_*`), `aifina-tax` (`76.АВ/ВА`, КУДиР, ЕНС `68.90`), `aifina-assets` (ОС ФСБУ 6/25), `pii_vault_*` |
| **1С:УТ 11** | `ТоварыНаСкладах`, `СебестоимостьТоваров`, `РасчетыСКлиентамиПоДокументам`, `РасчетыСПоставщикамиПоДокументам`, `ДенежныеСредства` | `catalogs/{orgs,counterparties,contracts,nomenclature,warehouses}`, `registers/{stock_batches,open_settlements}` + `EnterpriseData 1.18..1.20` | `aifina-stock` (`stk_*`, партии FIFO/AVCO), `aifina-parties`, `aifina-treasury`, `OperationalFirstSynthesizer` -> счета `41`/`60`/`62`/`51` |
| **1С:УНФ 3.0** | `Управленческий` (опц.), `ЗапасыНаСкладах`, `РасчетыСПокупателями`/`Поставщиками`, `Деньги`, `ДоходыИРасходы` | `catalogs/*`, `balances/gl_osv_cutoff` (опц.), `registers/{stock_batches,open_settlements,kudir}` | `OperationalFirstSynthesizer` (синтез ОСВ 94н) + `aifina-tax` (КУДиР УСН) |
| **1С:ЗУП 3.1** | `КадроваяИсторияСотрудников`, `ВзаиморасчетыССотрудниками`, `РасчетыНалогоплательщиковСБюджетомПоНДФЛ`, `УчетДоходовДляИсчисленияСтраховыхВзносов`, резервы отпусков `96.01` | `catalogs/{orgs}`, **`pii/06_hr_pii_subjects.jsonl`**, `registers/{payroll_balances,ndfl_ytd,insurance_ytd,vacation_reserves,hr_avg_earnings_12m}` | `pii_vault_*` (`0` ФИО/СНИЛС в `imp_row`!), `aifina-ledger` (`70`/`68.01`/`69`/`96.01`), `tax_payer_state` (YTD базы 6-НДФЛ и ЕФС-1) |

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Бюджет 15-минутной миграции (500 000 строк остатков и справочников)
1. Выгрузка `AiFina_Extractor.epf` пакетными курсорами `ПЕРВЫЕ 2000` (без `ПолучитьОбъект()`): **2–4 мин**.
2. Сохранение оригинала в `FileCustodyPort` (`Vaulter`), проверка `BLAKE3`/`SHA-256`/Ed25519 и стриминговый разбор в `aifina-parser-sandbox`: **0.5–1 мин**.
3. Детерминированный + AI-маппинг (`ToolTier <= 1`) с акцептом главбуха: **3–5 мин**.
4. Генерация `Dual-000`, загрузка чанками `<= 500` строк (`T07`) и прогон `mig_3gate_recon` (`< 1 s`, `~80 MiB` RAM): **1–2 мин**.
5. Разбор протокола аномалий и акцепт акта начальных остатков: **3–4 мин** (итого **10–15 мин**).

### 3.2. Жёсткие правила BSL-экстрактора (`1С:Фреш`, 152-ФЗ) и песочницы
- **Запрещённые вызовы в `tools/1c-extractor/**/*.bsl`:** `Выполнить(`, `Вычислить(`, `COMОбъект`, `ПолучитьCOMОбъект`, `ЗапуститьПриложение`, `HTTPСоединение`, голый `.Выполнить().Выгрузить()` на регистрах/справочниках.
- **Обязательные маркеры в `ObjectModule.bsl`:** `ВыполнитьПредварительныйПрофильAfmig`, `ПЕРВЫЕ 2000`, `Новый Граница(КонецДня(НачалоДня(ДатаПерехода) - 86400), ВидГраницы.Включая)`, `НЕ Сч.ЗапретитьИспользоватьВПроводках`, `СуммаРазвернутыйОстатокДт`, `ПолучитьHexСтрокуИзДвоичныхДанных`, `adapter_status` (`EXTRACTED | NOT_APPLICABLE | UNIMPLEMENTED_ADAPTER`), вынос ПДн в `pii/06_hr_pii_subjects.jsonl`.
- **Квоты `aifina-parser-sandbox`:** `.afmig` `RLIMIT_AS = 1 GiB`, `RLIMIT_CPU = 30 s`, распаковка `<= 4 GiB`, zip-ratio `<= 50x`, `O(1)` буфер `<= 16 MiB` RAM; `.xlsx` `calamine >= 0.39.0` `<= 128 MiB` / `<= 500_000` ячеек.

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_bsl_safe_mode_static_audit` | `aifina-migration` | `0` запрещённых вызовов 1С; присутствуют `ПЕРВЫЕ 2000`, `ВидГраницы.Включая`, `ЗапретитьИспользоватьВПроводках`, `СуммаРазвернутыйОстатокДт`, `ПолучитьHexСтрокуИзДвоичныхДанных`, обе формы УФ/ОФ и `pii/06_hr_pii_subjects.jsonl` |
| `test_afmig_v1_framed_and_zip_streaming_o1_ram` | `aifina-xml-xsd` | Потоковый разбор 16-байтных фреймов `AFMG` и ZIP `.afmig` сверяет `BLAKE3`/`SHA-256`/Ed25519 при пике RAM `<= 16 MiB` |
| `test_afmig_zipbomb_50x_zipslip_and_symlink_rejected` | `aifina-xml-xsd` | Бомба `100 KiB -> 10 MiB` (`100x > 50x`), `../../etc/passwd`, симлинк `0o120000` и `.xlsx` `> 128 MiB` отклоняются `aifina.migration.archive_security_error` |
| `test_enterprisedata_120_false_utf8_cp1251_fsm_and_ctrl_chars` | `aifina-xml-xsd` | XML с `encoding="UTF-8"` и фактическим CP1251 («ООО Ромашка») + байт `0x1F` декодируется на 100% с предупреждением `ENC_DECLARED_UTF8_ACTUAL_CP1251`, суммы в `Money(i64)` и `QtyScaled11(i128)` |
| `test_onec_osv_xlsx_calamine_039_merge_cells` | `aifina-xml-xsd` | Многоэтажная шапка ОСВ 1С по счёту `62` с `merge_cells` нормализуется без `f64` |
| `test_three_channel_ingest_sandbox_vaulter_and_zero_pii` | `aifina-migration` | Оригинал записан в `Vaulter` ДО парсинга; `0` открытых ПДн в `imp_row`; дедуп `(org_id, dedup_hash)` даёт `0` дублей; паритет SQLite === PG 19 |

```bash
# Команды верификации P7.7
MANIFEST="crates/aifina-rs/Cargo.toml"
cargo clippy --manifest-path "$MANIFEST" -p aifina-xml-xsd -p aifina-parser-sandbox -p aifina-migration --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd -p aifina-parser-sandbox
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-migration
```
