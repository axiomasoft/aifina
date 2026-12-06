# 05. Первичные документы РФ 2026+, ЮЗЭДО, ГОСТ УКЭП / МЧД 003, Архив 402-ФЗ и Банк-Казначейство (ADR-033 .. ADR-040)

> **Статус документа:** `Finalized Architecture Decisions (AiFina 2.0 — Unified Rust Core & Reuse First)`
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`specs/v2/02-universal-tax-engine-and-packs.md`](../specs/v2/02-universal-tax-engine-and-packs.md).
> **Кластер решений:** `ADR-033 .. ADR-040` (закрывает развилки `DF-02`, `DF-10`, `DF-11`, `DF-14` и коллизии `C-01`, `C-09`, `C-14`, `C-15`, `C-16`, `C-18`).

---

## ADR-033: Первичные документы РФ 2026+ (УПД 5.03 со строкой 5б, УКД 5.02/5.01, Счёт 5.01, ЭТрН и стык кварталов)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
С 1 января 2026 года регуляторный контур первичных учётных документов РФ прошёл радикальную унификацию (`C-14`, `DF-11`, `C-18`):
1. Приказом ФНС России от 20.01.2025 № ЕД-7-26/28@ с `2026-01-01` отменены старые электронные форматы ТОРГ-12 и акта (Приказы № 551@ и № 552@). Единственным формализованным электронным отгрузочным документом стал **УПД версии 5.03** (`ON_NSCHFDOPPR` + `ON_NSCHFDOPPOK`, КНД `1115132`, Приказ ФНС № ЕД-7-26/970@ в ред. № ЕД-7-26/1032@), тогда как бумажные ТОРГ-12 и акты сохранили силу.
2. Постановлением Правительства РФ от 23.01.2026 № 26 и Письмом ФНС № ЕА-4-26/11336@ с `2026-04-01` в отгрузочном СФ и УПД со статусом `1` (`СЧФДОП` / `СЧФ`) при зачёте предоплаты введена обязательная **строка 5б** (с переносом в графу `11а` Книги продаж), для ИП — `ОГРНИП` + `ДатаОГРНИП`, а графа `14` прослеживаемости (`СтТовБезНДСПрослеж`) заполняется в рублях и копейках. В XSD УПД 5.03 строка 5б маппится канонически в узел `СопрДокФХЖ`.
3. Федеральным законом № 425-ФЗ с `2026-01-01` базовая ставка НДС — **22%** (`22/122`), а при пороге УСН `20 млн ₽` (замороженном 228-ФЗ на 2026–2029 гг.) действуют спецставки **5%** (`5/105`) и **7%** (`7/107`) без вычета входного НДС.
4. Приказом ФНС № ЕД-1-26/29@ с `2026-04-19` введён **УКД версии 5.02** (`ON_NKORSCHFDOPPR`) с параллельным обращением `5.01` до `2027-03-31`; Приказом № ЕД-7-26/29@ — **Счёт на оплату 5.01** (`ON_CHETOP`, КНД `1110379`); Федеральным законом № 140-ФЗ с `2026-09-01` — обязательные **ЭТрН** (титулы `Т1–Т6`) через ГИС ЭПД.
5. На стыке кварталов (`30 марта` отгрузка vs `3 апреля` складская приёмка) требуется строгое разделение юридических дат для избежания ошибок НДС у продавца и покупателя.

### Decision
1. **Универсальная модель первички в `crates/aifina-docs` + РФ-форматы в `packs/ru` (`doc_primary_*`):**
   - Таблицы `doc_primary_header` (ID `doc_01J...`), `doc_primary_line`, `doc_advance_invoice_link` и `doc_line_marking_trace` покрывают 12+ видов документов (`INVOICE`, `UPD`, `INVOICE_VAT`, `ADVANCE_VAT`, `UKD`, `KSF`, `PAPER_TORG12`, `PAPER_ACT`, `RECONCILIATION_ACT`, `ETRN`, `CASH_PKO`, `CASH_RKO`, `CASH_BOOK`, `ADVANCE_REPORT`, `ACCOUNTING_MEMO`, `KS2_KS3`, `TOLLING_M15`).
   - Утверждение документа синхронно через `CommandBus` формирует неизменяемую запись в `fin_journal_entry` (`crates/aifina-ledger`) с разделением **трёх дат по п. 8 ФСБУ 27/2021**: `document_date`, `economic_date` и `posted_at`, одновременно двигая субкниги, `MGMT` и `crates/aifina-tax`.
   - Количества и цены первички хранятся в **`QtyScaled11` (`i128`, масштаб `10^11`, строкой на проводе)** (формат `N(26.11)` Таблицы ФНС № 970), а суммы `net_minor`, `vat_minor`, `gross_minor` — строго в `i64` минорных единицах (`Money`, строкой на проводе) с инвариантом `CHECK (net_minor + vat_minor = gross_minor)`. Для УСН `5%/7%` и освобождения ст. 145 НК РФ автоматически выставляется `vat_treatment = 'INCLUDED_IN_COST'` (без счёта `19`).

2. **Сериализация и XSD-валидация XML ФНС (`crates/aifina-xml-xsd` + `crates/aifina-parser-sandbox`, `packs/ru`):**
   - XML ФНС генерируются в `windows-1251` (через `encoding_rs 0.8` + `quick-xml >= 0.41.0`) с именем `R_T_A_O_GGGGMMDD_N1_N2_N3_N4_N5_N6_N7.xml` (`N2="1"` для РНПТ, `N3="1"` для Честный ЗНАК) и валидируются тонкой обёрткой **`<= 200 LOC` над `libxml2`** (`NONET`, 0 `NOENT`/`DTDLOAD`/`<!DOCTYPE>`) внутри **`aifina-parser-sandbox`** (+ shadow CI на **`uppsala >= 0.12.1`**).
   - **Строка 5б УПД 5.03:** для отгрузочных `UPD` статуса `1`, закрывающих аванс из `doc_advance_invoice_link`, каждый авансовый СФ выгружается в `СвСчФакт/ДопСвФХЖ1/СопрДокФХЖ/РеквДокТип` (`РеквНаимДок="АСЧФ"`, `РеквНомерДок`, `РеквДатаДок`, при исправлении — `РеквДопСведДок="ИспАСЧФ №... от ..."`). На статус `2`, УКД и авансовые СФ правило не распространяется; отсутствие строки 5б у продавца не блокирует вычет покупателя.
   - **Симметрия УКД `5.02` vs `5.01` и частичная приёмка:** при входящем УКД `5.01` до `2027-03-31` ответный титул генерируется в `5.01`; с `2027-04-01` — исключительно `5.02`. При частичной приёмке (92 из 100 шт.) покупатель подписывает `ON_NSCHFDOPPOK` с `КодИтога="2"` и ссылкой на `ТОРГ-2` в `РеквДокРасх`, проводит `92 шт.` (брак 8 шт. на забаланс `002`), а продавец формирует УКД `5.02` на `-8 шт.` (`Дт 68.02 Кт 90.03`).
   - **Счёт 5.01 (`ON_CHETOP`), ЭТрН и касса:** ГОСТ QR `ST00012|...|Sum={total_gross_minor}|...` + СБП `sbp_qrc_id`; в `ETRN` титулы `Т1–Т4` подтверждают перевозку (ст. 252, 172 НК РФ), финансовые `Т5` (`ON_TRNACLGROT`) и `Т6` проводят `Дт 44/26/10 Кт 60.01`; в `CASH_PKO`/`CASH_RKO` контролируется лимит `100 000 ₽` по договору между ЮЛ/ИП (Указание ЦБ № 3210-У).

3. **Четырёхдатовый алгоритм стыка кварталов (`30 марта` отгрузка vs `3 апреля` склад, п. 1 ст. 167 и п. 1.1 ст. 172 НК РФ):**
   - `doc_primary_header` хранит `document_date`, **`title_transfer_date`**, **`physical_receipt_date`** (`ДатаПрин`) и **`sf_received_at` / `buyer_consent_at`**.
   - У **Продавца** при отгрузке `2026-03-30` НДС 22% безусловно фиксируется в I квартале (при `title_transfer_date = 2026-04-03` на `30.03` проводятся `Дт 45 Кт 41` и `Дт 76.ОТ Кт 68.02`, а `62.01 / 90.01` — `03.04`). По УКД на уменьшение вычет продавца (КВО `18`, п. 10 ст. 172 НК РФ) открывается не ранее `buyer_consent_at`.
   - У **Покупателя**: при `title_transfer_date = 2026-03-30` и доезде `03.04` на `30.03` приходуются товары в пути **`Дт 41.ТП Кт 60.01`** (`03.04`: `Дт 41.01 Кт 41.ТП`); если же `title_transfer_date >= 2026-04-01` и `physical_receipt_date = 2026-04-03`, перенос вычета в I квартал аппаратно заблокирован; абз. 2 п. 1.1 ст. 172 НК РФ работает только при принятии на учёт до `31.03` **и** подтверждённом ЭДО получении УПД **`sf_received_at <= 25.04`**.

4. **Нативный рендеринг PDF/A и XLSX (`crates/aifina-render`, Reuse First):**
   - Печатные формы верстаются в `PDF/A-2u` / `PDF/A-3u` компилятором **`Typst = 0.15.1`** (`AifinaTypstWorld` в RAM, `ignore_system_fonts = true`, SLA `< 30 мс p99`, XMP-патчер `lopdf >= 0.35`, гейт `veraPDF`). `RenderSignaturePolicyGuard` блокирует факсимиле на всех налоговых и первичных документах (кроме коммерческого `INVOICE`).
   - Табличные выгрузки на `200 000+` строк формируются промышленным **`rust_xlsxwriter >= 0.105.0`** (`constant_memory`, `TMPDIR` на диск, `SUBTOTAL(9, ...)`, барьер `10^15 - 1`, экранирование формул `=+-@`) по `ADR-007`.

```mermaid
flowchart LR
    Doc["aifina-docs: doc_primary_header + line (QtyScaled11 i128, Money i64)"] --> Xml["aifina-xml-xsd + aifina-parser-sandbox (libxml2, windows-1251, УПД 5.03 стр. 5б)"]
    Doc --> Pdf["aifina-render (Typst 0.15.1 + lopdf XMP + rust_xlsxwriter >= 0.105)"]
    Doc --> Rec["Recorder: 3 даты ФСБУ 27/2021 + 4 даты стыка кварталов"]
    Rec --> GL["aifina-ledger: fin_journal_entry + fin_journal_line"]
    Rec --> Tax["aifina-tax + packs/ru: Книги НДС (гр. 11а / 7а) + КУДиР"]
```

### Real-Code Verification / Constraints
- Все ставки НДС (`22/100`, `5/100`, `7/100`, `22/122`) и шаблоны `.typ` поставляются строго в `packs/ru/atcp/ru.atcp`; счета из `<aifina-deal-invoices>` (`FlexCRM`) и закрывающие факты `Billium` проходят через `crates/aifina-bridges` и `cmd_receipt`.

### Rejected Alternatives
- **LibreOffice / Puppeteer / Syncfusion / самописный ZIP64 writer:** отвергнуты по `ADR-002` и `ADR-007`.
- **Количества в `f64` или только `10^9`:** отвергнуты — `QtyScaled11` (`i128`, `10^11`) точно покрывает `N(26.11)` Таблицы ФНС № 970.

### Affected Modules & Phases
- `crates/aifina-docs`, `crates/aifina-render`, `crates/aifina-xml-xsd`, `crates/aifina-parser-sandbox`, `crates/aifina-ports` (`DocumentRenderPort`, `XsdValidator`), `packs/ru`.
- Фазы: `P1.5` (`aifina-render`, `aifina-xml-xsd`, `aifina-parser-sandbox`), `P4` (Книги НДС), `P6` (первичка и рендеринг), `P9` (`FlexCRM`/`Billium`), `P12` (`KS2_KS3`).

---

## ADR-034: Мультиоператорный шлюз EdoProviderPort (`packs/ru/connector`: Диадок v3/v4/v8, СБИС 4-компонентный курсор, роуминг и переход на УС 2027-01-11)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Ведущие операторы ЭДО РФ — Контур.Диадок и СБИС/Saby — используют несовместимые API (иммутабельные события `GetNewEvents V8` vs мутабельные редакции и этапы JSON-RPC с протуханием `Файл.Ссылка` через 1 месяц), разные правила роуминга и поэтапный переход с ИоП/УоУ на безподписные **Универсальные сообщения (УС)** с окончательным отключением старых извещений **`2027-01-11`**.

### Decision
1. **Унифицированный порт `EdoProviderPort` (`crates/aifina-ports`) + async Outbox адаптеры в `packs/ru/connector`:**
   - Метод `send_signed_upd` требует **`HumanActorProof`** (`0` авто-отправки и `0` I/O внутри транзакций БД). Вся специфика операторов инкапсулируется в `DiadocAdapter`, `SabyAdapter`, `EpdAdapter` (ГИС ЭПД для ЭТрН) и `OfflinePackageEdoAdapter` (Air-Gap ZIP `XML + .sig + EMCHD_1.xml`). Ядро `aifina-docs` оперирует иммутабельными конвертами `doc_edo_envelope` и курсорами `doc_edo_sync_cursor`.
   - Ключ идемпотентности команды (`cmd_01J...`) передаётся в `operationId` Диадока и `Документ.Идентификатор` / `Редакция.Идентификатор` СБИС. В Cloud SaaS трафик идёт через `EgressPort` (`Proxyma`: ГОСТ TLS/mTLS, GCRA, circuit breaker, SSRF IP-pinning); в On-Prem/Standalone — через `PinnedDirectEgressAdapter` с пиннингом НУЦ Минцифры РФ.
2. **Безпотерьные курсоры Диадок V8 и 4-компонентный курсор СБИС:**
   - **`DiadocAdapter`:** `GET /V8/GetNewEvents?boxId=...&limit=250&afterIndexKey=...`, `GetDocflows_V4` (`DocflowV5`), `GetEntityContent V4` (`Shelf` для `> 500 КБ`). При `HTTP 410 Gone` с `X-Diadoc-ErrorCode` (карантин антивируса) конверт получает статус `QUARANTINED_BY_OPERATOR` без остановки курсора.
   - **`SabyAdapter`:** `СБИС.СписокИзменений` (`РазмерСтраницы = "50"`), **4-компонентный курсор** `(ИдентификаторСобытия, ИдентификаторДокумента, ДатаВремяС, НашаОрганизация{ИНН, КПП, КодФилиала})`, перекрытие **60 с** и дедупликация `UNIQUE (tenant_id, provider, box_id, external_message_id, external_entity_id)`. Все файлы XML и `.sgn` реплицируются через `FileCustodyPort` (`Vaulter`) **синхронно до сдвига курсора**, устраняя риск истечения `Файл.Ссылка` через 30 дней.
3. **Изоляция роуминга и политика `DualReceiptUntilCutoff` (`2027-01-11`):**
   - Префлайт `checkCounterpartyRouting`; при `is_roaming = true` строго **`1 юридический комплект (УПД/УКД) = 1 транспортное сообщение`**.
   - До `universal_msg_cutoff` (`2027-01-11` или `UniversalMessagesStartDate` оператора) отправляется пара `ИоП/УоУ + УС`, после `2027-01-11` — исключительно безподписной XML УС с кодами `1999`, `2007`, `2999`, `3999` (`BLRAPN` для трансграничного ТЭДО с РБ), `4002`, `4003`.

```mermaid
stateDiagram-v2
    state "IN_RECEIVED_RAW (Чтение курсора Диадок V8 / СБИС 4-tuple)" as Raw
    state "IN_ACK_1999 (Автоотправка УС 1999 + запись XML/sig в FileCustodyPort)" as Ack
    state "IN_CRYPTO_MCHD (CryptoProvider CAdES-X Long + МЧД 003 в ЦПРР)" as Check
    state "IN_HOLD_2007 (Карантин МЧД -> отправка УС 2007)" as Hold2007
    state "IN_CLARIFY_2999 (Расхождение цены/реквизитов -> УС 2999)" as Clarify2999
    state "IN_REJECT_3999 (Отказ приёмки -> УС 3999 / КодИтога=3)" as Reject3999
    state "IN_POSTED_LEDGER (Титул покупателя КодИтога 1 или 2 -> aifina-ledger)" as Posted

    [*] --> Raw
    Raw --> Ack
    Ack --> Check
    Check --> Hold2007
    Check --> Clarify2999
    Check --> Reject3999
    Check --> Posted
```

### Real-Code Verification / Constraints
- Фоновые воркеры опроса `EdoSyncWorker` работают поверх `Outbox` + `RuntimeAuthority` (`aifina-store-pg` / `aifina-store-sqlite`); идентификаторы ЭДО-ящиков (`2BM-...`, `2BE-...`) хранятся в `party_identifier` (`crates/aifina-parties`, `edo.participant_id`).

### Rejected Alternatives
- **Привязка к одному оператору ЭДО:** отвергнуто из-за рисков отказов и платного роуминга.
- **Хранение ссылок `Файл.Ссылка` СБИС без немедленной репликации в `FileCustodyPort`/`Vaulter`:** отвергнуто — потеря оригиналов через 30 дней.

### Affected Modules & Phases
- `crates/aifina-ports` (`EdoProviderPort`, `EgressPort`), `crates/aifina-docs`, `packs/ru/connector` (`DiadocAdapter`, `SabyAdapter`, `EpdAdapter`, `OfflinePackageEdoAdapter`), `crates/aifina-xml-xsd`.
- Фазы: `P6` (шлюз ЮЗЭДО и двусторонние титулы).

---

## ADR-035: Двухступенчатая ГОСТ УКЭП (`CryptoProvider` + `cryptoki >= 0.12.1` + `CAdES-A` `CryptCP 5.0` Cross-Test) и 7-шаговый валидатор МЧД 003 (`<= 250 LOC`)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0 — Reuse First)

### Context
Развилка `DF-10` и конфликт `C-14` требуют кроссплатформенного подписания УКЭП по 63-ФЗ (ГОСТ Р 34.10-2012 / 34.11-2012 «Стрибог», OID ТК26 RFC 9215) в браузере (`apps/aifina-web` React 19), на десктопе и мобильных (`apps/aifina-client` Thin Flutter Native) с проверкой **МЧД 003 (`EMCHD_1`)** через ЦПРР ФНС (3-кортеж `(GUID, ИНН доверителя, ИНН представителя)` + Приказ Минцифры № 1001). При этом по Манифесту Reuse First **категорически запрещено** писать самописные реализации ГОСТ/ASN.1/CAdES (`gost_verify.rs`, `cades_enhancer.rs`, `gost3410`, риск **RUSTSEC-2026-0387** и несоответствие 63-ФЗ).

### Decision
1. **Промышленный трейт `CryptoProvider` (`crates/aifina-ports` + `crates/aifina-crypto-gost`, Reuse First):**
   - Самописные `gost_verify.rs` / `cades_enhancer.rs` (`-4 731 LOC`) и `gost3410` **удалены**; `crates/aifina-crypto-gost` реализует **`CryptoProvider`** (`sign_detached` с `HumanActorProof`, `verify_detached`, `enhance_cades`, `inspect_cms_metadata`):
     - **Продакшн 63-ФЗ:** строго сертифицированные СКЗИ — **КриптоПро CSP 5.0 R3 (`libcades`) / КриптоПро DSS** (учитываются серверные лицензии КриптоПро TSP/OCSP Client; при использовании ViPNet 4.4.8 контролируется продление сертификата) + аппаратные токены через **`cryptoki >= 0.12.1`** (закрывает **RUSTSEC-2026-0286**, `pkcs11_bridge.rs`).
     - **Парсинг и инспекция CMS/X.509 (`#![forbid(unsafe_code)]`):** зрелые крейты RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`, `sha1 >= 0.11`, `sha2`, `ed25519-dalek`, `zeroize`).
     - **CI / превью без сертифицированного СКЗИ:** OpenSSL 3.5 LTS + **`gost-provider v3.0.5`** (0 `openssl` ENGINE).
   - **Двухфазная схема `Split CAdES Enhancement`:**
     - **Ступень 1 (Клиент — `CAdES-BES` без сети и клиентских TSP/OCSP лицензий):**
       - *Web (`apps/aifina-web` React 19):* нативный TS-вызов `cadesplugin_api.js` (Chromium Manifest V3 `nmcades`) + резервный локальный демон `aifina-crypto-bridge` (`127.0.0.1`, whitelist `Origin`, одноразовый JWS `TTL = 60 с` с хэшем Стрибог-256, ввод PIN вне DOM).
       - *Desktop (`apps/aifina-client` через FRB v2 Native):* прямой вызов `crates/aifina-crypto-gost` (`pkcs11_bridge.rs`, `cryptoki >= 0.12.1` для Рутокен ЭЦП 3.0 `CKA_TOKEN = TRUE` и КриптоПро CSP 5.0 R3). В офлайн Standalone подпись ставится в `local_cades_enhance_queue` (`CADES_BES_STAGED`) и автоматически дообогащается при появлении сети до `cert_not_after` (предупреждение за 14 суток).
       - *Mobile (`apps/aifina-client` iOS/Android):* нативный `RtPcsc` + `rtpkcs11ecp` по NFC (Рутокен ЭЦП 3.0 NFC / VCR, затирание PIN в `finally`), а также **Госключ REST API** ЕПГУ и облачный **КриптоПро DSS** с 2FA.
     - **Ступень 2 (Сервер — `CryptoProvider::enhance_cades` через `libcades`/DSS):** верификация ГОСТ, запросы через `EgressPort` к аккредитованному **TSP** (RFC 3161) и **OCSP/CRL** УЦ, сборка AIA (до 8 звеньев) и выпуск архивного **`CAdES-X Long Type 1`** (частичные профили без `.25` жёстко отклоняются, без тихого понижения до `CAdES-T`).
     - **Продление до `CAdES-A` (`ArchivalRestamperJob`) + обязательный `CryptCP 5.0` Cross-Test:** за 90 дней до `tsp_cert_expires_at` накладывается `archive-time-stamp-v3` (`ATSHashIndexV3`). В `P6.3/P6.5` обязателен живой кросс-тест совместимости `CAdES-X Long Type 1` и `CAdES-A` эталонной утилитой **`cryptcp 5.0 -verify -xlongtype1 / -cadesa`**.

2. **7-шаговый детерминированный валидатор МЧД 003 (`packs/ru`, сжатый `mchd_003 <= 250 LOC` поверх `quick-xml >= 0.41` + `libxml2`):**
   1. Проверка `CAdES-X Long Type 1` через `CryptoProvider`, извлечение `T_sig` (`signature-time-stamp`), `ИННФЛ`, `СНИЛС`, `ИННЮЛ`.
   2. Разрешение роли: ЕИО по ЕГРЮЛ / сам ИП без МЧД; любое иное физлицо — МЧД `003` (`EMCHD_1`) обязательна.
   3. Онлайн-запрос в **ЦПРР ФНС** по **3-кортежу `(mchd_guid, issuer_inn, representative_inn)`** с **`TTL = 0` для `ACTIVE`**. При недоступности ЦПРР (`503`/таймаут) входящий ЭДО идёт в ретрай **`IN_PENDING_CPRR_RETRY`** (без ложного `2007`/`3999`), исходящее подписание — `fail-closed`.
   4. Проверка УКЭП доверителя (или нотариуса) под `EMCHD_1.xml` (`XsdValidator` `libxml2` в `aifina-parser-sandbox`).
   5. Сверка `ИННФЛ`, `СНИЛС` представителя и `ИННЮЛ` доверителя (с допуском смены КПП).
   6. **Точный темпоральный предикат и интервал `[t_precheck, T_tsp]`:** действительна тогда и только тогда, когда **`valid_from <= T_sig <= valid_to AND (revoked_effective_at IS NULL OR NOT (revoked_effective_at <= T_sig))`**. При попадании `revoked_effective_at` в окно `(t_precheck, T_tsp]` (или `T_tsp > valid_to`) доусиление блокируется **`HOLD / MCHD_INTERVAL_AMBIGUOUS`**; при `revoked_effective_at <= T_sig` — `MchdRevokedError` / карантин `IN_HOLD_MCHD_2007` + УС `2007` (`0` проводок).
   7. Сверка кодов полномочий ЕСНСИ (`03, 21, 22` для ИФНС) и лимита `max_amount_minor >= total_gross_minor`.

```mermaid
flowchart LR
    Client["apps/aifina-web (MV3 cadesplugin) / apps/aifina-client (FRB v2 cryptoki / NFC / Госключ)"] -->|"CAdES-BES (0 сети)"| Crypto["aifina-crypto-gost: CryptoProvider (КриптоПро libcades/DSS)"]
    Crypto -->|"RFC 3161 TSP + OCSP + AIA"| Xlt1["CAdES-X Long Type 1"]
    Crypto -->|"packs/ru mchd_003 (<=250 LOC) + ЦПРР TTL=0"| Cprr["ЦПРР ФНС: 7-шаговая проверка МЧД 003"]
    Xlt1 -->|"За 90 дн. до TSP + CryptCP 5.0 Cross-Test"| CadesA["ArchivalRestamperJob: CAdES-A (ATSHashIndexV3)"]
```

### Real-Code Verification / Constraints
- Персональные данные представителя из `EMCHD_1` (Приказ Минцифры № 1001) не пишутся открытым текстом в `doc_mchd_registry`/`doc_edo_signature`, а связываются по `representative_pii_id` / `signer_pii_id` с `pii_vault_subject` (`crates/aifina-org`, `ADR-013`).

### Rejected Alternatives
- **Самописные `gost_verify.rs` / `cades_enhancer.rs` (`4 731 LOC`) и `gost3410`:** отвергнуты — нарушение 63-ФЗ, Манифеста Reuse First и **RUSTSEC-2026-0387**.
- **Кэширование `ACTIVE` статуса МЧД 003 на 24 часа:** отвергнуто — окно приёма отозванных доверенностей.

### Affected Modules & Phases
- `crates/aifina-ports` (`CryptoProvider`, `GostSignerPort`), `crates/aifina-crypto-gost` (`pkcs11_bridge.rs`, `cryptoki >= 0.12.1`, RustCrypto metadata), `packs/ru/connector` (`mchd_003 <= 250 LOC`), `apps/aifina-web`, `apps/aifina-client`.
- Фазы: `P1.5` (Wave 0 снос велосипедов + `CryptoProvider` + сжатие `mchd_003`), `P6.3/P6.5` (живой cross-test `CAdES-A` с `CryptCP 5.0` и МЧД 003).

---

## ADR-036: Юридически значимый архив 402-ФЗ (`FileCustodyPort` / Vaulter, 5–75 лет Legal Hold HTTP 423) и автоответчик по ст. 93 НК РФ (`ON_DOCNPNO 5.03`)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Хранение первички, кадровых актов и регистров порождает коллизию `DF-14 / C-16`: ч. 1 ст. 29 402-ФЗ и п. 24 ФСБУ 27/2021 требуют хранить XML+УКЭП не менее **5 лет** (ст. 23 НК РФ — **6 лет** страховые взносы; ст. 283/346.18 НК — срок переноса убытка + 5 лет; ОС — **5 лет после выбытия**; ст. 22.1 125-ФЗ и № 236 — **50/75 лет** по личному составу), тогда как ст. 21 152-ФЗ требует уничтожения ПДн при отзыве согласия. При проверках по ст. 93 / 93.1 НК РФ действует обязательная XML-опись **`ON_DOCNPNO 5.03` (КНД `1165086`, Приказ № ЕД-7-26/535@)** и транспортный контейнер **КНД `1184076`** (Приказ № ЕА-7-26/1024@, до 10 ГБ).

### Decision
1. **Неизменяемый архив 402-ФЗ через `FileCustodyPort` (`Vaulter` / On-Prem CAS / `LocalVaultCasAdapter`), append-only `doc_archive_evidence` (`.sig.vN`) и `HTTP 423 Locked`:**
   - Каждый закрытый документ комплектуется неизменяемой записью `doc_archive_manifest` (`manifest_blake3`) и append-only цепочкой криптодоказательств **`doc_archive_evidence`** (`evidence_seq = 1..N`: `.sig.v1` `CAdES-X Long Type 1` -> `.sig.vN` `CAdES-A`, ссылка `prev_evidence_id`, монитор `ARCHIVE_CHAIN_GAP` за 30 суток до TSP) с защитой от удаления **`HTTP 423 Locked`** (`NodeDeletionGuard` в `Vaulter` / `BEFORE DELETE` триггеры в On-Prem и `aifina-store-sqlite`).
   - `RetentionPolicyCalculator` синхронизирован с `pii_vault_retention_hold` (`ADR-013`) и монотонно вычисляет сроки без магических дат (`open_ended_until_event = true` для `FIXED_ASSET_5Y_POST_EXIT` и `TAX_LOSS_CARRY_5Y` по ст. 283/346.18; `STD_5Y`; `INSURANCE_6Y`; `HR_50Y/75Y`; `TAX_AUDIT_89_93`; `litigation_hold`).
2. **6-табличный суррогатный `PII Vault` (`crates/aifina-org`, `ADR-013`):**
   - В `party_party`, `doc_primary_header`, `fin_journal_entry`, `fin_journal_line` и `sys_audit_record` хранятся только суррогатные префиксные ID (`pty_01J...`). ПДн изолированы в 6 таблицах `pii_vault_*` (`ACTIVE -> RESTRICTED_LEGAL_HOLD -> CRYPTO_SHREDDED`), каждое чтение в `RESTRICTED_LEGAL_HOLD` фиксируется в `authz_read_audit` (`crates/aifina-authz`).
3. **Автоответчик на требования ИФНС ст. 93 / 93.1 НК РФ (`packs/ru/connector::TaxDemandResponder`):**
   - Контролирует **6 рабочих дней** на квитанцию о приёме (п. 5.1 ст. 23 НК РФ) и дифференцирует срок исполнения: **10 рабочих дней** по **п. 3 ст. 93 НК РФ** (и встречной проверке, с `КНД 1125045` на продление) против **5 рабочих дней** по конкретной сделке вне проверки (**п. 5 ст. 93.1 НК РФ**).
   - Пообъектный реестр `doc_fns_submission_item` по **`artifact_sha256`** исключает повторную пересылку по **п. 5 ст. 93 НК РФ** только побайтово совпадающих файлов (выгружая новые ИСФ/УКД) и автоматически прикладывает `EMCHD_1.xml + .sig`.
   - Формализованные ЭДО выгружаются нативно `XML + .sig`; бумажные сканы нормализуются в `crates/aifina-render`: **8-bit grayscale (256 градаций)**, **150–300 DPI**, имя `<= 100` симв., авторазбиение свыше **60 МБ** (Приказ № ММВ-7-6/535@). Опись **`ON_DOCNPNO 5.03` (`КНД 1165086`)** собирается и валидируется `libxml2` в `aifina-parser-sandbox` и упаковывается в контейнер **КНД `1184076`** под пакетную УКЭП + МЧД `003` (`03, 21, 22`).

```mermaid
stateDiagram-v2
    state "ACTIVE (Штатный доступ + authz_read_audit)" as Active
    state "RESTRICTED_LEGAL_HOLD (п.2 ч.1 ст.6 и ч.5 ст.21 152-ФЗ: opt DEK стёрт, ИИ/CRM закрыт)" as Hold
    state "CRYPTO_SHREDDED (Все DEK DESTROYED после retention_until, ГК 100% неизменна)" as Shredded

    [*] --> Active
    Active --> Hold : "Отзыв согласия ПДн до истечения 5-75 лет 402-ФЗ/НК/125-ФЗ"
    Active --> Shredded : "Истечение срока хранения и 0 законных удержаний"
    Hold --> Shredded : "Закрытие всех холдов + истечение effective_retain_until"
```

### Real-Code Verification / Constraints
- `FileCustodyPort` (`crates/aifina-ports`) гарантирует единый контракт `put_immutable_blob`, `get_blob_stream`, `apply_retention_hold`, `verify_custody_integrity` и guarded `delete_blob -> 423 Locked` на всех 3 контурах.

### Rejected Alternatives
- **Перезапись ФИО в `party_party` или удаление файлов сразу по заявлению физлица:** отвергнуто — нарушение 402-ФЗ и ст. 23/120 НК РФ.
- **Устаревшие форматы описей ММВ-7-6/16@ / ЕД-7-26/263@:** отвергнуты — недействительны с `2025-09-22`.

### Affected Modules & Phases
- `crates/aifina-ports` (`FileCustodyPort`), `crates/aifina-org` (`PII Vault`), `crates/aifina-docs`, `crates/aifina-render`, `crates/aifina-xml-xsd`, `packs/ru/connector` (`TaxDemandResponder`).
- Фазы: `P1.6` (`LocalVaultCasAdapter`), `P2.5` (`PII Vault`), `P6` (архив 402-ФЗ и `ON_DOCNPNO 5.03`).

---

## ADR-037: Защищённый от инъекций AI-OCR конвейер (`OcrPort` / KnowKit + `aifina-parser-sandbox`) и детерминированный антифрод BEC

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Входящие неформализованные сканы, PDF-счета и прайсы `.xlsx/.xls/.xlsb` являются недоверенным вводом (`UntrustedData`) с 4 рисками: (1) Prompt Injection (белый-по-белому текст в PDF), (2) ошибки OCR под синими круглыми печатями и галлюцинации НДС (`20%` вместо `22%` в 2026), (3) BEC-подмена расчётного счёта поставщика, (4) двойное оприходование `Скан ↔ ЭДО`.

### Decision
1. **Эшелонированная изоляция до чтения файла (`crates/aifina-authz` + `OcrPort` + `aifina-parser-sandbox`):**
   - После антивирусной проверки (ClamAV `>= 1.5.5` в `Vaulter`) и **строго до передачи байтов** `crates/aifina-authz` замораживает мандат сессии `FrozenPlanBounds` (`write_scope = {doc_draft_entry:create}`, `tools = []`, маркировка `UntrustedData` + `SpotlightingEncoder`): физически отсутствуют инструменты изменения `party_party`, банковских реквизитов и платежей.
   - **Маршрутизация:**
     - *QR-детектор:* QR чека ККТ или ГОСТ `ST00012` читается детерминированно без OCR.
     - *Сканы и PDF через `OcrPort` (`KnowKit` Docling):* санитайзер PDF вырезает скрытые спаны (нулевой контраст, `opacity = 0`, `< 3pt`, вне `CropBox`) с записью `PROMPT_INJECTION_ATTEMPT` в `sys_audit_record`; HSV-фильтр подавляет синие/фиолетовые печати (`H ∈ [195°, 265°], S > 0.28, V > 0.25`) при сохранении тёмного текста (`V <= 0.25`); `Docling` + `Tesseract 5 RU/EN` извлекают таблицы с `ocr_bbox_json`.
     - *Таблицы `.xlsx/.xls/.xlsb/.xml` через `TabularParserPort`:* разбор строго в **`crates/aifina-parser-sandbox`** (`bwrap` / `sandbox-exec` / `JobObject`, 0 сети) на **`calamine >= 0.39.0`** (закрывает **RUSTSEC-2026-0628**) и **`quick-xml >= 0.41.0`** / `libxml2` с анти-Zip-bomb лимитом `128 MiB` и `500 000` строк.
2. **Четыре детерминированных Rust пост-фильтра (`crates/aifina-docs` + `packs/ru`, вне LLM):**
   - **`ArithmeticIntegrityChecker` (`i128` масштаба `10^11`):** проверяет `calc_net = (qty_scaled_11 * price_scaled_11 + 5 * 10^19) / 10^20` (`RoundingMode::HalfUp`, допуск строки `<= ±1 коп.`) и вертикаль `Σ net_minor + Σ vat_minor == Σ gross_minor == Total` с точностью **0 копеек**. Для документов `>= 2026-01-01` со ставкой `20%` выставляется блокирующий флаг **`LEGACY_VAT_20_IN_2026`**.
   - **`AntiFraudEngine` (BEC-барьер):** проверяет ключ 20-значного р/с по БИК ЦБ (Письмо № 515) и сверяет `(БИК, р/с)` с верифицированными счетами `crates/aifina-parties` и историей оплат `Дт 60 Кт 51` в `aifina-ledger`. Новый р/с из скана/email без УКЭП переводится в карантин **`BEC_BANK_ACCOUNT_MISMATCH`** (блокировка платёжки до письма УКЭП в ЭДО или 2FA CFO/казначея).
   - **`SupplierItemMatcher` (`doc_supplier_item_map`):** 3-шаговый каскад (`(supplier_party_id, sku/GTIN)` -> `BLAKE3(lower_trim(raw_name))` -> `pgvector` в `KnowKit` внутри группы ОКЕИ); утверждение человеком скрепляется крипто-токеном подтверждения (`BoundConfirmationToken(facts_hash)`).
   - **`DedupEngine` (склейка `Скан ↔ ЭДО`):** ключ `deal_fingerprint = SHA256(tenant_id|seller_inn|buyer_inn|norm_doc_number|document_date|total_gross_minor)` и уникальность Книги покупок по `(org_id, seller_inn, seller_kpp, norm_sf_no, sf_date)`. Точное совпадение открывает `AttachEdoOriginalToExistingRecord` (`RECONCILED_WITH_EDO`, 0 дублей в ГК); нечёткое в окне `±3 дня` / `±1%` — жёсткий карантин **`POSSIBLE_DUPLICATE_HARD_BLOCK`**.

```mermaid
sequenceDiagram
    autonumber
    participant V as "FileCustodyPort (Vaulter + ClamAV)"
    participant G as "aifina-authz (FrozenPlanBounds + Spotlighting)"
    participant K as "OcrPort (KnowKit HSV+Docling) / aifina-parser-sandbox (calamine >= 0.39)"
    participant B as "aifina-docs Rust Verifier (i128 10^11 + BEC AntiFraud + Dedup)"
    participant D as "doc_draft_entry + BoundConfirmationToken(facts_hash)"

    V->>G: "Входящий скан PDF или XLSX (до чтения контента)"
    G->>G: "Заморозка write_scope = {doc_draft_entry:create}, tools = []"
    G->>K: "Санитайзер скрытых спанов + HSV снятие синих штампов + табличный разбор"
    K-->>B: "Строгий JSON (строки + bbox)"
    B->>B: "Проверка i128 10^11 (0 коп.), сверка р/с с 60/51, deal_fingerprint"
    B->>D: "Запись черновика (или склейка со сканом без дубля ГК) под подпись человека"
```

### Real-Code Verification / Constraints
- Все 4 пост-фильтра исполняются в чистом Rust (`crates/aifina-docs`, `#![forbid(unsafe_code)]`, 0 `float`), а `TabularParserPort` всегда проходит через `crates/aifina-parser-sandbox`.

### Rejected Alternatives
- **Подача PDF/XLSX в LLM с открытыми инструментами записи платежей/справочников:** отвергнуто (уязвимость к Prompt Injection).
- **Бинаризация Оцу вместо HSV-фильтрации синих печатей:** отвергнуто — уничтожает цифры под печатью.

### Affected Modules & Phases
- `crates/aifina-ports` (`OcrPort`, `TabularParserPort`), `crates/aifina-authz`, `crates/aifina-parser-sandbox`, `crates/aifina-docs`, `packs/ru`.
- Фазы: `P1.5` (`aifina-parser-sandbox` + `calamine >= 0.39`), `P6` (OCR-инбокс, BEC и дедуп), `P8` (AI-матчинг).

---

## ADR-038: Прямые OpenAPI коннекторы Топ-6 банков РФ поверх Proxyma, устойчивый StatementDedup и валидатор Приказа Минфина № 58н

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Подсистема банка (`crates/aifina-treasury` + `packs/ru/connector`, `DF-02`) должна работать на всех 3 контурах без хранения банковских ключей списания (ст. 26 ФЗ № 395-1), поддерживая OpenAPI Топ-6 банков РФ (вкл. ГОСТ mTLS и ФАПИ ЦБ), безошибочную дедупликацию выписок (в т.ч. мутирующий ночной `operationId` Т-Банка и «близнецов» одного дня) и новые бюджетные реквизиты **Приказа Минфина России от 16.05.2025 № 58н** (с `2026-04-01`, взамен № 107н).

### Decision
1. **Единый порт `BankConnectorPort` (`crates/aifina-ports`, 0 auto-debit методов!) + адаптеры в `packs/ru/connector`:**
   - Сетевые вызовы идут строго вне DB-транзакций через `EgressPort` (`Proxyma`: двусторонний mTLS ГОСТ/RSA на сертификатах НУЦ Минцифры, OAuth2 в `SecretRef` AES-256-GCM, GCRA, SSRF IP-pinning, верификация JWS/JWT вебхуков):
     - **Т-Банк (`TBANK`):** `/api/v1/statement` (`20 RPS`), черновик `/api/v1/payment/create` (`10 RPS`), реестр (`1 RPS`); ночные вебхуки `22:00–03:00` -> `provider_tx_id_mutable = true`.
     - **СберБизнес (`SBER`):** `mc.api.sberbank.ru:443` **mTLS ГОСТ Р 34.10-2012**, OIDC, `statement/increment` и `statement/transactions`, вебхуки JWS `gost34.10-2012`, черновик `PAY_DOC_RU` без `digestSignatures`.
     - **Альфа-Банк (`ALFA`):** mTLS ГОСТ/RSA, `transactions/statement/v1` (вкл. цифровой рубль), только черновики.
     - **Точка v2 (`TOCHKA`):** OAuth2, `Init -> Get Statement`, вебхуки `JWT RS256`, черновик `/payment/v1.0/for-sign`, СБП (`32` симв.) / Цифровой рубль (`36` симв.).
     - **ВТБ (`VTB`)** и **Модульбанк (`MODULBANK`):** OAuth2 REST API с блокировкой `/sign` в `Proxyma` + **`CbrOpenApiFapiAdapter`** (`СТО БР ФАПИ.ПАОК-1.0-2024`, `ФАПИ.СЕК-1.6-2024`). Все 6 банков поддерживают разметку **АУСН до 7-го числа**.
   - **Офлайн-контур (`aifina-xml-xsd` в `aifina-parser-sandbox`):**
     - Парсер **`1CClientBankExchange v1.02/v1.03`** с байтовой автодетекцией кодировки (`BOM -> строгий UTF-8 -> гистограмма CP1251/CP866` поверх ложного тега `Кодировка=`), разбор многосчётных файлов, парсинг сумм напрямую в `i64` копеек, изоляция записей без `ДатаСписано`/`ДатаПоступило` в `PENDING_HOLD`.
     - Кодек **`ISO 20022`**: импорт `camt.053` (`BOOK` + сверка `OPBD`/`CLBD`) и `camt.054` (`PDNG`), экспорт `pain.001.001.09` (`EndToEndId = pay_01J...`). `.csv/.xlsx` — через `calamine >= 0.39` в `aifina-parser-sandbox`.

2. **Четырёхуровневый `StatementDedup`, транзакционный замок `occurrence_seq` и `ClosedDayAuthoritativeReconcile` (`crates/aifina-treasury`):**
   - Под `pg_advisory_xact_lock(hashtextextended(org_id || ':' || acct_20 || ':' || value_date, 0))` (`BEGIN IMMEDIATE` в SQLite) вычисляются `econ_fp = SHA256(acct_20|value_date|dir|amount_minor|cp_acc:cp_inn|lstripZeros(doc_no))` и `dedup_slot_key = SHA256(econ_fp|occurrence_seq)` с учётом уже сохранённых строк `bnk_transaction` дня:
     - **`L1`:** неизменяемый `provider_tx_id` -> `NOOP` или `PENDING_HOLD -> POSTED_SETTLED`;
     - **`L2` (`Upsert-Enrich`):** обогащает только незанятый файловый или `provider_tx_id_mutable = true` слот без перезаписи подтверждённого ID и без сброса проводки ГК;
     - **`L3`:** погашение 5-дн. `PENDING_HOLD` по `RRN`/`AuthCode` или `INSERT`;
     - **`L4` (`ClosedDayAuthoritativeReconcile`):** иерархия `camt.053 (BOOK) / OpenAPI Closed > 1C .txt закрытого дня > Intraday Webhook`; при `OPBD + Σin - Σout == CLBD` зависшие холды/мутабельные вебхуки переводятся в `SUPERSEDED_BY_CLOSED_DAY`, сверяется `closing == gl_closing_51`. Для транзитного валютного **`52.тр`** перед конвертацией (`57.22`) или зачислением на `52.тек` принудительно исполняется спот-переоценка (`cur_balance = 0 => rub_balance = 0`).

3. **Валидатор исходящих поручений 762-П и Приказа Минфина № 58н (`packs/ru`) + 2-ступенчатая категоризация:**
   - Математический `HARD_BLOCK`: ключ р/с по БИК ЦБ № 515 (с исключением ТОФК `03100.../03200...` из `ru.atcp`), ИНН 10/12, УИН 20/25 по модулю 11 (пустое поле `22` запрещено -> `"0"`), коды дохода поля `20` (`1..5`) с `//ВЗС//{руб}-{коп}//`, `(ИП)`.
   - **Приказ Минфина № 58н (из `ru.atcp`):** для ЕНП за себя `101 = "01"`, **`102 = "0"`** (вкл. российские ЮЛ!), `105 = "0"`, Получатель `Казначейство России (ФНС России)` ИНН `7727406020` КПП **`770701001`**, БИК `017003983`, ЕКС `40102810445370000059`, казначейский счёт `03100643000000018500`, КБК `18201061201010000510`, назначение `"ЕНП"`; за третье лицо — блок `Фактический плательщик` (`thirdParty`); для взносов СФР на травматизм — `101 = "08"`, реальные КПП и ОКТМО страхователя и КБК `79710212000061000160`.
   - Пре-флайт через `Proxyma`: блокировки ст. 76 НК РФ (`service.nalog.ru/bi.do`), ЗСК ЦБ РФ, статус НПД самозанятых (`statusnpd.nalog.ru`) и чек `lknpd.nalog.ru`.
   - Разметка выписки в 2 ступени: `L2RuleEngine` (`57.01/55.04/55.03/57.02`, `qrc_id`/`57.03`, `68.90`, `60.02/62.02`, `bank_cat_rule`) -> карантинный AI-классификатор (`[[UNTRUSTED_BANK_MEMO]]`, `tools = []`, сумма и направление копируются детерминированным Rust-кодом).

```mermaid
flowchart TD
    InTx["Входящая операция (OpenAPI / Webhook / 1C .txt / camt.053)"] --> HoldQ{"Статус Hold или Settled?"}
    HoldQ -->|"Hold / PDNG / Без ДатаСписано"| SaveHold["Upsert PENDING_HOLD (0 проводок в ГК 51/52)"]
    HoldQ -->|"Settled / BOOK"| L1{"L1: Найден неизменяемый provider_tx_id?"}
    L1 -->|"Да"| SkipOrPromote["NOOP или перевод PENDING_HOLD -> POSTED_SETTLED"]
    L1 -->|"Нет"| Slot["Расчёт econ_fp (lstripZeros) и слота близнеца dedup_slot_key"]
    Slot --> L2{"L2: Слот занят файлом .txt или mutable ID Т-Банка?"}
    L2 -->|"Да"| Enrich["Upsert-Enrich на месте (0 дублей, проводка ГК сохранена)"]
    L2 -->|"Свободен"| L3["L3: Погашение 5-дн. холда по RRN/карте или INSERT + L4 сверка 51"]
```

### Real-Code Verification / Constraints
- Ядро `crates/aifina-treasury` универсально; российские банковские коннекторы, `PaymentOrderValidator` (58н) и парсер `1CClientBankExchange` живут в `packs/ru/connector` и `crates/aifina-xml-xsd` (`aifina-parser-sandbox`).

### Rejected Alternatives
- **`1С:ДиректБанк` как основной транспорт или хранение паролей ДБО:** отвергнуто.
- **Дедупликация только по `operationId` или только по `SHA256(дата+сумма+ИНН)`:** отвергнуто (дубли Т-Банка / потеря близнецов).

### Affected Modules & Phases
- `crates/aifina-ports` (`BankConnectorPort`), `crates/aifina-treasury`, `crates/aifina-xml-xsd`, `crates/aifina-parser-sandbox`, `packs/ru/connector`, `Proxyma` (`pxm_webhook_verifier`).
- Фазы: `P5` (банк-клиент OpenAPI, офлайн-парсеры, `StatementDedup`, валидатор 58н).

---

## ADR-039: Двухступенчатая автосверка эквайринга и СБП на счёте 57.03 и реформа НДС эквайринга 2026 (425-ФЗ)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
На стыке `AiResto`, `Billium`, `FlexCRM` и налоговой реформы 2026 года (`C-01`, `C-09`): (1) учёт нетто-выплаты без `57.03` занижает доход УСН на комиссию (нарушая п. 1 ст. 346.15 НК РФ) и рвёт сверку с ОФД; (2) консолидированные выплаты за выходные и стык кварталов требуют точного послипового матчинга; (3) с **`2026-01-01`** Закон № 425-ФЗ отменил льготу пп. 3.1 и 4 п. 3 ст. 149 НК РФ — **карточный эквайринг и процессинг облагаются НДС 22%**, тогда как **комиссия СБП (пп. 3 п. 3 ст. 149 НК РФ) остаётся без НДС**.

### Decision
1. **Двухступенчатая автосверка на `57.03` (`crates/aifina-treasury::AcquiringReconciliationEngine`):**
   - Три потока сводятся в разрезе `(merchant_id, terminal_id, shift_ref)`: `S1` (чеки/смены `AiResto`, `Billium`, ОФД на `T_sale` -> `Дт 57.03 Кт 90.01.1 / 62`), `S2` (послиповые реестры `bank_acquiring_registry` + `bank_acquiring_slip`) и `S3` (выплаты на `51` на `T_settle`).
   - **Ступень 1 (`S1 ↔ S2`):** (1) `qrc_id` / `sbp_trx_id` (`32` симв. СБП / `36` симв. Цифровой рубль); (2) `(terminal_id, rrn, op_type, gross_minor)`; (3) `(terminal_id, auth_code, gross_minor, op_timestamp ± 120s)`.
   - **Ступень 2 (`S2/S1 ↔ S3`, `CARRY_FORWARD` и барьер однозначности `subset-sum`):** полное знаковое уравнение **`net_payout_minor == Σ gross_sales_minor - Σ gross_refunds_minor - Σ chargebacks_minor + Σ representments_minor - Σ fee_withheld_minor - prior_negative_carry_in_minor + negative_carry_out_minor`** (при превышении возвратов/чарджбэков `net_payout_minor = 0`, долг `CARRY_FORWARD` переносится на следующую выплату). При приходе выплаты раньше `S2` проверяется FIFO-префикс, а при `>= 2` комбинаций `bounded exact subset-sum` автозакрытие блокируется **`AMBIGUOUS_SUBSET_HOLD`**.
2. **Раздельный налоговый режим комиссий 2026+ (`packs/ru` + `aifina-tax`):**
   - **`VAT_22_425FZ` (карточный эквайринг/процессинг):** для ОСНО и УСН 22% расход `F_net` начисляется по `op_date` (`Дт 91.02 / 44 Кт 76.09.ЭКВ`), удержание закрывает `Дт 76.09.ЭКВ Кт 57.03 = F_total`, а **вычет НДС 22%** (`19.04 -> 68.02`) регистрируется по месячному УПД 5.03 банка с выверкой `F_upd - Σ F_withheld`. Для УСН без вычета (`<= 20M` или `5%/7%`) — `Дт 91.02 Кт 57.03 = F_total`.
   - **`EXEMPT_ART149_SBP` (комиссия СБП):** `Дт 91.02 Кт 57.03 (51) = F_sbp` без `19.04` и без НДС; сборы сторонних PSP и аренда POS — через `60.01` с НДС 22%.
3. **Защита брутто-дохода КУДиР УСН и бизнес-карты (`55.04` vs `51`):**
   - На `T_sale` сальдо `57.03` даёт `0,00 ₽` в КУДиР УСН. Строго на дату зачисления на `51` (`T_settle`, п. 1 ст. 346.17 НК РФ) эмитируется `CashBasisSplitEvent`, записывающий в Графу 4 КУДиР **полную брутто-сумму** `(G - R) = net_payout + fee_total` (и на УСН 15% — `fee_total` в Графу 5).
   - Корпоративные карты на спецсчёте — `55.04`, привязанные к р/с — `51`; списание -> `Дт 71.01 Кт 55.04 (51)` с блокировкой налогового расхода до чека ККТ в `АО-1` или УПД ЭДО.

```mermaid
flowchart LR
    Pos["Поток S1: Чеки AiResto / Billium / ОФД (T_sale)"] -->|"Дт 57.03 Кт 90.01.1"| Acc57["Счёт 57.03 (Переводы в пути)"]
    Reg["Поток S2: Реестр эквайера / НСПК (RRN, QRC)"] --> Rec["aifina-treasury: AcquiringReconciliationEngine"]
    Bank["Поток S3: Выписка 51 (Нетто-выплата T_settle)"] --> Rec
    Acc57 --> Rec
    Rec -->|"Карты 425-ФЗ: 76.09 -> 91.02 + 19.04 (НДС 22%)"| Vat22["Вычет НДС 22% по УПД банка"]
    Rec -->|"СБП пп.3 п.3 ст.149 НК: 91.02 без НДС"| Sbp["Расход без НДС"]
    Rec -->|"CashBasisSplitEvent на T_settle"| Kudir["packs/ru КУДиР УСН: Доход = Нетто + Комиссия"]
```

### Real-Code Verification / Constraints
- Поток `S1` принимает события `AiResto`, `Billium` и `FlexCRM` через `crates/aifina-bridges`, а `CashBasisSplitEvent` передаётся в `crates/aifina-tax` через универсальный `TaxContext` + правила `packs/ru`.

### Rejected Alternatives
- **Отражение выручки нетто без `57.03`:** отвергнуто (искажение РСБУ, занижение УСН, разрыв с ОФД).
- **Единый шаблон «без НДС» для всех банковских комиссий в 2026 г.:** отвергнуто (нарушение 425-ФЗ).

### Affected Modules & Phases
- `crates/aifina-treasury`, `crates/aifina-bridges`, `crates/aifina-tax`, `packs/ru`.
- Фазы: `P5` (эквайринг `57.03`, СБП, бизнес-карты `55.04`), `P9` (стыковка с `AiResto`, `Billium`, `FlexCRM`).

---

## ADR-040: Казначейство (Платёжный календарь, лимиты ЦФО, 3-барьерный запрет исполнения платежей ИИ `HumanActorProof` / 0 auto-debit) и квантильный 30/90-дневный прогноз кассовых разрывов

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Подсистема казначейства (`crates/aifina-treasury`, `C-09`, `C-15`) должна быть мгновенной для микро-ИП и обеспечивать строгий финансовый контроль для МСБ/холдинга, соблюдая незыблемый **`Money Execution Ban`** (0 auto-debit, абсолютный запрет списания денег ИИ) и устраняя иллюзию платёжеспособности перед датами списания ЕНС **25/28 числа**.

### Decision
1. **Двурежимное казначейство (`trs_payment_request`, `trs_bdds_limit`, `trs_financial_contract`):**
   - **`SOLO_FASTTRACK`** (ИП / малые ООО): клик «В оплату» сразу создаёт `SCHEDULED` заявку и черновик `bank_payment_order`.
   - **`CONTROLLED_MATRIX`** (МСБ / холдинг): проверка бюджета ЦФО `trs_bdds_limit` (`projected_minor = consumed_minor + reserved_minor + request_minor`, `SIGNAL` / `BLOCKING_ESCALATE`), `SoD` (`aifina-authz`), 4-глаз `dualControl` (`authz_approval`) и **автоэскалация заместителю через 24 часа** (`deputy_escalate_at`).
   - **Матричный Платёжный календарь (`Дни × Юрлица × Банковские счета`):** детектирует `LOCAL_ACCOUNT_GAP` (генерация перевода через `57.01`), сортирует платежи по **ст. 855 ГК РФ (`1..5`)** и приоритетам `P1_TAX_STATUTORY → P4_DEFERRABLE`. Внутренние переводы (`57.01`), депозиты (`55.03`; с учётом освобождения % по вкладам ИП от УСН с 2026 г.) и займы ВГО (`58.03 ↔ 66.03`) исключаются из КУДиР и элиминируются в CF холдинга. Графики кредитов/лизинга ФСБУ 25 (`76.07.1/5`) и валютный спред (`57.02 → 91.01/91.02`) считаются строго в `i128` / `rate_nano`.

2. **3-барьерный запрет исполнения платежей ИИ (`Money Execution Ban`, `0` auto-debit):**
   - **Барьер 1 (`crates/aifina-authz` + `crates/aifina-ports`):** способности `bank.draft.push`, `payment.execute`, `payment.settle`, `bank.payroll.push` имеют `ai_forbidden = true` (`actor_kind != 'ai' && delegated_by_ai == false`), а метод **`BankConnectorPort::push_payment_order_draft`** требует криптографически связанный **`HumanActorProof`** — в трейте физически **0 auto-debit методов**.
   - **Барьер 2 (`Proxyma` `DraftOnlyPayloadGuard`):** вырезает любые блоки подписей (`digestSignatures`), блокирует `/sign` и пропускает только черновики на подпись (`for-sign` / `payment/create`). Ключи подписи платёжек в AiFina физически не хранятся.
   - **Барьер 3 (ДБО Банка):** фактическое списание только после личной авторизации человека в ДБО с MFA.

3. **Шестислойный квантильный прогноз кассовых разрывов на 30/90 дней (`CashGapForecastEngine`: `P10 / P50 / P90`):**
   - Расчёт в `i64` минорных единицах с трассировкой до первичного документа `doc_01J...`:
     - **Слой 1 (`B_0^free` и единый `fin_cash_scope` для `1250 == 4500 ОДДС`):** Баланс (стр. `1250`), ОДДС (стр. `4500`) и Казначейство используют единый **`fin_cash_scope`** (`50`, `51`, `52`, `55.04`, `55.09`, `57` и краткосрочные вклады `<= 3 мес.` на `55.03`; `> 3 мес.` -> `1240`). Для `B_0^free` дополнительно исключаются срочные депозиты с `d_unlock > t_0`, валюта на **`52.тр`** до валютного контроля 181-И, спецсчета ГОЗ **`55.ИГК`**/эскроу, исходящие холды `H_out`, неснижаемые остатки, аресты ст. 76 НК РФ и отложенные камеральные суммы на **`68.90.P`** (`ACCEPTED_CAMERAL_PENDING`). Овердрафт выводится отдельно в `available_overdraft_headroom_minor`.
     - **Слой 2 (`TaxPiggyBank` и резерв ЕНС 25/28):** чтение обязательств из `crates/aifina-tax` / `packs/ru` за вычетом свободного сальдо `68.90` и расстановка по календарю (п. 7 ст. 6.1 НК РФ): уведомление **25-го**, ЕНП **28-го**, НДФЛ **3/5-го** (в декабре — последний рабочий день года), СФР травматизм **15-го**, АУСН **25-го**.
     - **Слой 3 (Обязательные оттоки):** заявки календаря, `trs_contract_schedule`, ФОТ, аренда.
     - **Слой 4 (`ARCollectionScorer`):** байесовская инкассация по 365-дневной истории (`w_c = N_c / (N_c + 5)`), медиана `δ_med`, `δ_80` и ступенчатое дожитие `S_aging(age)`: при **`age > 45 дней`** (или аресте ст. 76 НК / красном ЗСК ЦБ) **`S_aging = 0`**.
     - **Слой 5 (Сезонный B2C приток):** 8-недельные квантили по дням недели + сдвиг карточного эквайринга пт–вс на пн + сальдо `57.03` в дни `t = 1..3`.
     - **Слой 6 (Ряд `t = 1..90` и рекомендации):** `P10 / P50 / P90` в `trs_cash_forecast_snapshot` + ранжированные меры покрытия (оплата ЕНП с арестованного счёта, B2B QR СБП дебитору, овердрафтный мост до разблокировки `55.03`).

```mermaid
flowchart TB
    B0["Слой 1: Свободный остаток B0 (минус 55.03, 52.тр, 55.ИГК, 68.90.P, аресты ст. 76)"] --> Engine["aifina-treasury: CashGapForecastEngine (t = 1..90 дн., i64 minor)"]
    Tax["Слой 2: Налоговая копилка (aifina-tax / packs/ru - 68.90) -> ЕНС 25/28, НДФЛ 5, СФР 15"] --> Engine
    Sched["Слой 3: Заявки ЦФО, графики кредитов/лизинга и ФОТ (ст. 855 ГК)"] --> Engine
    Ar["Слой 4: Байесовский скоринг AR (отсечка просрочки > 45 дн. и ст. 76 НК)"] --> Engine
    B2c["Слой 5: B2C профиль 8 нед. + сдвиг эквайринга пт-вс на пн + сальдо 57.03"] --> Engine
    Engine --> Out["Траектории P10 / P50 / P90 + Drill-Down до doc_01J... + меры покрытия"]
```

### Real-Code Verification / Constraints
- `aifina-treasury` реализует весь расчёт в `#![forbid(unsafe_code)]` Rust без `float`, интегрируется с `aifina-authz` (`ai_forbidden`), `aifina-ports` (`BankConnectorPort` + `HumanActorProof`) и `aifina-studio` (виджеты Кокпита Владельца в Flutter и React 19).

### Rejected Alternatives
- **Передача ключей списания на сервер для автооплаты ИИ-агентом:** категорически отвергнуто (`Money Execution Ban`).
- **Наивная экстраполяция остатков счёта 51 (ARIMA/Prophet) вместо bottom-up 6 слоёв:** отвергнуто — слепа к ступенчатым списаниям ЕНС 28-го, датам депозитов `55.03` и арестам ст. 76 НК РФ.

### Affected Modules & Phases
- `crates/aifina-treasury`, `crates/aifina-authz`, `crates/aifina-ports` (`BankConnectorPort`), `crates/aifina-ledger` (`FxRevaluation`), `Proxyma` (`DraftOnlyPayloadGuard`).
- Фазы: `P5` (Казначейство, Платёжный календарь, 30/90-дневный прогноз), `P7` (виджеты Кокпита Владельца и Налоговой копилки).
