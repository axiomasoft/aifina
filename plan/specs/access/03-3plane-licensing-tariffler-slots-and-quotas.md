# 03. Трёхплоскостное Лицензирование `.axlic`, Слоты `Tariffler`, AI-Квоты `ControLLM` и Этика Деградации

> **Родительский хаб:** [S04 Безопасность, персоны, SoD и лицензирование](../S04-access-personas-sod-and-3plane-licensing.md)
> **Архитектура AiFina 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../../00-ARCHITECTURE-OVERRIDE.md), [v2/01 Rust ERP SDK & Pins](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [v2/02 Universal Tax Engine](../v2/02-universal-tax-engine-and-packs.md).
> **Базовые решения:** [DECISIONS.md](../../DECISIONS.md), [ADR-003, ADR-005, ADR-006](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-011, ADR-014..ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-029..ADR-031](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-047](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Единый криптографический стандарт `AxiomaEntitlementEnvelope v1` (`.axlic`)

Для ликвидации зоопарка несовместимых лицензионных форматов (`C-21` — упразднение `RS256 JWT` и онлайн-пингов активации) все три контура развёртывания (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`) используют единый самодостаточный конверт **`AxiomaEntitlementEnvelope v1` (`.axlic`)** ([ADR-014](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), эталонная схема [`examples/schemas/axioma-entitlement-envelope.v1.schema.json`](../../examples/schemas/axioma-entitlement-envelope.v1.schema.json)):

- **Единственный эмитент и подписант `.axlic`:** компиляция трёх плоскостей и наложение подписи `PureEdDSA Ed25519` выполняются **исключительно в `apps/control-plane` (`AxlicIssuerService`)**, который потребляет подписанный срез Плоскости C `SignedSnapshot` (`entitlement.snapshot.v1` с коммерческим `policy_epoch`) из `Tariffler` (`SignedSnapshotExporter`), соединяя его с привязкой экземпляра Плоскости A (`instanceId`, `3/5` `hwBinding`) и подпиской Плоскости B (`tax_pack_install` / `regc_channel_subscription`). Сам сервис `Tariffler` остаётся продуктово-нейтральным и не выпускает файлы `.axlic` напрямую.
- **Канонизация и подпись:** полезная нагрузка `payload` сериализуется строго по **RFC 8785 JCS (`crates/aifina-core`, верифицированный на 440 тест-векторах; `serde_jcs 0.1` запрещён, [ADR-003](../../decisions/01-platform-stack-rust-and-3-contours.md))** (сортировка ключей по кодовым единицам UTF-16BE, запрет `float`, целые свыше `2^53 - 1` передаются точными десятичными строками) и подписывается **`PureEdDSA Ed25519`** (`ed25519-dalek`, тестовый открытый ключ `keyId = "axioma-lic-ed25519-2026-q4"` в Base64: `F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=`). Канонические идентификаторы AiFina 2.0 используют **Prefixed ULID** (`ten_01J...`, `org_01J...`, `ext_01J...`); для обратной совместимости подписанных тестовых векторов v1 схема `.axlic` также принимает исторические 26-символьные ULID без префикса.
- **Монотонный анти-откат `envelopeSeq` на уровне аккаунта (`cp_account_entitlement`) и защита `maxActiveOrgs`:** каждое обновление прав инкрементирует `payload.envelopeSeq >= 1` для пары `(accountId, planeAInstance.instanceId)`, а верификатор хранит `last_accepted_envelope_seq` на уровне аккаунта в таблице **`cp_account_entitlement (account_id, instance_id)`** (и в `lic_state` на On-Prem/Desktop, исключая рассинхрон кэшей отдельных `org_id`):
  1. Сверяется подпись Ed25519 над `JCS(payload)` (при неверной подписи — жёсткий отказ **`403 INVALID_SIGNATURE`** и переход в `TAMPER_FAIL_CLOSED`) и совпадение `planeAInstance.instanceId` с локальным идентификатором инстанса;
  2. Сценарий `7 -> 8 -> 7`: после приёма `envelopeSeq = 8` запоздавший сетевой ретрай или повторная подача валидно подписанного старого конверта `envelopeSeq = 7 < 8` отклоняется со статусом **`409 STALE_ENVELOPE_SEQ`** (без ложного обвинения клиента во взломе `TAMPER`!); повтор `envelopeSeq == 8` с тем же `SHA-256(JCS(payload))` возвращает идемпотентный `200 NOOP`, а мутация полезной нагрузки под тем же `envelopeSeq == 8` блокируется как `403 INVALID_SIGNATURE` (`TAMPER_FAIL_CLOSED`).
  3. **Бесконфликтный контроль квоты `maxActiveOrgs`:** создание и активация организаций выполняются под рядным замком `SELECT ... FOR UPDATE` строки `cp_account_entitlement` (через `TenantTx` в `crates/aifina-store-pg`); при снижении тарифа активными детерминированно остаются первые `maxActiveOrgs` организаций по явному рангу владельца `(license_priority_rank ASC, created_at ASC, id ASC)`, а сверхлимитные базы переходят в `LEGACY_STATUTORY_COMPLETION` / `EXPIRED_READ_EXPORT_ONLY`.
- **Реализация в Unified Rust Core (`crates/aifina-licensing` + `crates/aifina-ports`):** верификация, квоты и машина состояний реализованы в платформенном крейте **`crates/aifina-licensing`** (Уровень 7 DAG, `#![forbid(unsafe_code)]`) за портом **`EntitlementPort`** (`crates/aifina-ports`): `LicenseVerifier`, `Ed25519LicenseVerifier` (`ed25519-dalek`), `OfflineLease`, `EntitlementStateMachine` и `EntitlementGate` (без runtime-зависимости от архивного Dart `packages/erp-sdk`, см. [`v2/01 §3`](../v2/01-rust-erp-sdk-structure-naming-and-pins.md)), поверх таблиц `lic_state`, `cp_entitlement_cache`, `tax_pack_install` и `regc_channel_subscription`.

### Каноническая JSON-структура конверта `.axlic`

```json
{
  "envelopeVersion": 1,
  "keyId": "axioma-lic-ed25519-2026-q4",
  "payload": {
    "schema": "axioma.entitlement.envelope.v1",
    "envelopeId": "01JEC9P0A4B8C2D6E1F5G9H3JK",
    "envelopeSeq": 5,
    "accountId": "01JEC9Q7K1M4N8P2R6S9T3V5WX",
    "issuedAt": "2026-12-03T18:00:00Z",
    "planeAInstance": {
      "contour": "onprem_enterprise",
      "instanceId": "inst_01JEC9Q7K1M4N8P2R6S9T3V5WX",
      "leaseMode": "annual_subscription",
      "expiresAt": "2027-12-03T23:59:59Z",
      "paidThroughPeriod": "2027-12",
      "graceDays": 14,
      "warnBeforeDays": 14,
      "monotonicClockAnchorEpochSec": 1796320800,
      "hwBinding": {
        "installSaltHex": "9f86d081884c7d659a2feaa0c55ad015",
        "thresholdK": 3,
        "totalN": 5,
        "traitDigests": [
          "os_machine_id:sha256:9f867d75b99dac5910637772fe33ab4eb9936501a28f7363a5a8f2257e8aa053",
          "smbios_uuid:sha256:fa224747238eaed025103740eaf82a51d3da4e6c4c8c54553c3f2058ac407963",
          "cpu_topology:sha256:3a5e55179105221b1d016bf92d5f32f54b1f3e8fa70a4f1f1d926b009c5b3f3d",
          "boot_volume_uuid:sha256:764be05e143f104258aa97ae67a90d06664721afb3bcca82fdb971b0b79a95b1",
          "primary_nic_pcie:sha256:47a1169885a6bb27ec2b6fb556bf9078dd3060c07a9dd6f5de36afb1e76054f5"
        ]
      }
    },
    "planeBRegcontent": {
      "channels": [
        "ru-federal-2026+",
        "ru-regional-77",
        "fsbu-pack-2025-2027",
        "edo-fns-5-03",
        "cbr-classifiers"
      ],
      "updatesUntil": "2027-12-03T23:59:59Z",
      "lawWatchDeltasEnabled": true,
      "tksSubmissionProvider": "offline_xml_pdf417_only",
      "tksSubmissionOrgsQuota": 10,
      "stalePackReadWriteAllowed": true
    },
    "planeCTariffler": {
      "assignmentRevisionId": "trf_rev_01JEC9R2T5V8W1X4Y7Z0A3B6C9",
      "tarifflerPolicyEpoch": 4,
      "fundingMode": "direct",
      "activeSlots": [
        "app:accounting",
        "conf:trade_warehouse",
        "conf:payroll_zup",
        "conf:construction",
        "conf:holding_vgo",
        "addon:local_ai_airgap"
      ],
      "slotPaidThrough": {
        "app:accounting": "2027-12",
        "conf:trade_warehouse": "2027-12",
        "conf:payroll_zup": "2027-12",
        "conf:construction": "2027-12",
        "conf:holding_vgo": "2027-12"
      },
      "airgapLocalAiEd25519Pub": "F+f/1VMF/CdnWY6flYpC7QEVLwKNaEO6vS8RIaugFV0=",
      "quotas": {
        "maxActiveOrgs": 10,
        "maxConcurrentSeats": 25,
        "maxStorageBytes": "107374182400",
        "monthlyAiCreditsMinor": "0"
      }
    }
  },
  "signatureEd25519": "npkqnnIeUF0TJSK0uMoliQm5HsHls0FiWUk6JdnN4BF7moezgsvWZCyJiFqIBAUlJtIOFz6UknzoMCNqM9XrBg=="
}
```

---

## 2. Плоскость A (`plane_a_instance`): Ядро, 5 профилей контуров и привязка `3/5` HW / Shamir

Плоскость A управляет правом исполнения самого экземпляра ядра и защитой от клонирования инсталляций:

### 2.1 Пять канонических профилей поставки `Plane A`

| Профиль `contour` | Среда СУБД и развёртывания | Режим `SoD` по дефолту | Режим лицензии и привязки | Особенности изоляции и эксплуатации |
| :--- | :--- | :--- | :--- | :--- |
| **`standalone_solo`** | Локальный файл `<name>.aifina` (`crates/aifina-store-sqlite`: `rusqlite` + `sqlite3mc 2.7.1` поверх SQLite `>= 3.54`, резерв `sqlcipher-src v421`, `ChaCha20-Poly1305` + `Argon2id` 64 MiB + `StorageSafetyGate`) + тонкий нативный Flutter `apps/aifina-client` (`flutter_rust_bridge >= 2.13.0`) | `SOLO_FASTTRACK` (`advisory`) | `perpetual` или `annual_subscription`, `3/5` HW fingerprint | 1 рабочее место без сервера и Docker; онлайн-бэкап `VACUUM INTO`, нативный Rust `crates/aifina-launcher` TUF `Slot A / Slot B` ([ADR-005, ADR-006](../../decisions/01-platform-stack-rust-and-3-contours.md)). |
| **`smb_team`** | Cloud Shared PG 19 Pod (`aifina_pod_0001..N`, `crates/aifina-store-pg` + `sqlx 0.9` + `TenantTx`) либо малый локальный сервер On-Prem (`crates/aifina-server` + `aifina-api`), тонкие UI `apps/aifina-client` и `apps/aifina-web` | `CONTROLLED_MATRIX` (`strict` от 2 ролей) | Облачная подписка `Tariffler` / офлайн `.axlic` | До `5` ЮЛ/ИП, `FORCE RLS`, переключение 8 персон за `< 50 мс`. |
| **`corp_holding`** | Dedicated PG 19 DB (`aifina_acc_<hex>`, правило `Holding Affinity`) | `CONTROLLED_MATRIX` (`strict` + `dualControl`) | Годовой контракт / `Tariffler` Enterprise | Индивидуальный per-tenant PITR, виртуальная `Elimination_Entity` (`MGMT_ELIM`) в памяти одного узла PG 19 ([ADR-009, ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)). |
| **`partner_b2b2c`** | Control Plane `aifina_cp` (`crates/aifina-partners`) + колокация пула в 1–2 Shared PG 19 Pods (`Partner Affinity`) | Конвейер 4 участков + `strict` | Оптовый пул слотов партнёра `L0` (`funding_mode = 'direct'`) | «Радар 500 клиентов» (`p95 < 80 мс`), отзыв `< 1 с` по `staff_epoch`, `oklch` White-Label, 1-клик `Handover` ([ADR-011](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)). |
| **`onprem_enterprise`** | Собственный кластер PostgreSQL 19 заказчика + единый Rust-бинарник `crates/aifina-server` + `apps/aifina-web` / `apps/aifina-client` (включая **100% Air-Gap**) | `CONTROLLED_MATRIX` (`strict` + корпоративный SSO) | Офлайн-конверт `.axlic` (`3/5` HW + Shamir `3/5` для AI-пакета) | Работа при `0` пакетов в Интернет: загрузка релизов `.aup`, пакетов `.atcp-bundle` и ключей `.axlic` с доверенного носителя. |

### 2.2 Толерантная аппаратная привязка `K-of-N = 3/5` и схема Шамира для Air-Gap

1. **Толерантный кворум железа `3/5` для ядра On-Prem / Standalone:**
   - При первичной активации формируется вектор из `N = 5` солёных дайджестов `HMAC-SHA256(install_salt, canonical_trait)`: (1) `OS Machine ID / TPM EK`, (2) `SMBIOS Motherboard UUID`, (3) `CPU Model & Core Topology`, (4) `Boot Volume UUID`, (5) `Primary NIC MAC / PCIe Topology`.
   - Проверка успешна при совпадении минимум **`K = 3` из `5`** признаков: плановая замена сгоревшего NVMe-диска и сетевой карты (`3/5` совпадают) проходит абсолютно бесшовно без слёта активации. При капитальной замене сервера/материнской платы (`< 3/5` совпадений) инстанс переходит в безопасный режим чтения/экспорта (`EXPIRED_READ_EXPORT_ONLY` с причиной `HW_DRIFT`), администратор выгружает подписанный `HwRebindRequest` (`instanceId`, `lastAcceptedEnvelopeSeq`) и импортирует перепривязанный конверт `.axlic` (`envelopeSeq + 1`) из ЛК или техподдержки без потери данных.
2. **Криптографическое разделение секрета Шамира `3/5` над `GF(2^256 + 297)` для `addon:local_ai_airgap`:**
   - В автономном Air-Gap AI пакете ([ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md)) токен `AxiomaOfflineLeaseToken` (подписанный ключом `airgapLocalAiEd25519Pub` из Плоскости C) хранит 5 долей Шамира, зашифрованных на 5 аппаратных признаках узла (`CPU`, `DMI_BOARD`, `TPM_OR_OSGUID`, `BOOT_DISK`, `GPU_OR_NIC`).
   - Любые `>= 3` совпавших признака восстанавливают в невыгружаемой `mlock()`-памяти ключ `DEK_rag`, расшифровывающий на лету 4 КБ страницы локальной базы НК РФ/ФСБУ (`KnowKit`) *(модель угроз: защита базы знаний at-rest от офлайн-копирования диска/контейнера на чужое железо, без ложных обещаний защиты от `root`-атаки `ptrace` в живой ОЗУ хоста заказчика)*.
3. **Защита от открутки системных часов (`MonotonicClockGuard`) и клонирования БД (`RuntimeAuthority`):**
   - Текущее время проверяется неравенством `os_now >= max(tpm_nv_counter, fin_journal_entry.max_posted_at, lic_state.updated_at, signed_hwm) - 300s`: перевод часов сервера назад на год для обхода `expiresAt` мгновенно блокирует мутации с `403 aifina.license.clock_rollback_detected`.
   - Скопированный на другой ПК файл `.aifina` без совпадающего анкера `lineage_id` в системном сейфе ОС (`DPAPI / Keychain / libsecret`) открывается строго в `EXPIRED_READ_EXPORT_ONLY` (`CLONED_INSTANCE`) без запуска банковских и фискальных воркеров ([ADR-015](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)).

---

## 3. Плоскость B (`plane_b_regcontent`): Подписка `Regulatory Cloud` (`.atcp` v2) и шлюзы ТКС

Плоскость B заменяет концепцию «1С:ИТС» чистой моделью `Rules-as-Data` поверх верификатора 4-ролевого Ed25519 TUF **`AtcpLoader`** (`crates/aifina-tax` + `crates/aifina-launcher`, таблицы `tax_pack_install` и `regc_channel_subscription`):

1. **Контент активной подписки (`updatesUntil >= package.publishedAt`):**
   - федеральный базовый канал **`ru-federal-2026+`** (`packs/ru`: `ru.atcp` + `packs/ru.wasm`; ставки НДС **22%** / `22/122` по 425-ФЗ, строка `5б` СФ/УПД `5.03` по ПП № 26, порог УСН **20 млн ₽** по 425-ФЗ / 176-ФЗ с 2026 г. с пролонгацией на 2027–2029 гг. по 228-ФЗ и ставки `5%/7%`, 5-ступенчатый НДФЛ `13–22%` + северная база код `2006`, тарифы взносов МСП № 4125-р, производственные календари, XSD-маппинги и контрольные соотношения ФНС на **Google CEL** `control_ratios.json`, [ADR-029](../../decisions/04-tax-fsbu-regcloud-and-ens.md));
   - региональные оверлеи **`ru-regional-<code_77..>`** (пониженные ставки УСН субъектов РФ, стоимость патентов ПСН, региональные прожиточные минимумы для удержаний ФССП по 229-ФЗ и коэффициенты РК/СН);
   - оперативные Clean-Room дельты **`Law Watch Agent`** (проверенные на `500-Profile Shadow Polygon` и подписанные аппаратным `YubiKey Ed25519`, [ADR-030](../../decisions/04-tax-fsbu-regcloud-and-ens.md));
   - облачный канал сдачи отчётности **`TaxSubmissionPort`** (`crates/aifina-ports` + `packs/ru/connector`: квота подключённых ИНН `tksSubmissionOrgsQuota` через OEM `Astral.Platform` и резервный `Контур.Экстерн` со сторожевыми таймерами `6 + 5` р.д., [ADR-031](../../decisions/04-tax-fsbu-regcloud-and-ens.md)).
2. **Незыблемый закон `INV-REGC-9` при окончании подписки Плоскости B:**
   - При наступлении `now > updatesUntil` останавливается скачивание/импорт **новых** пакетов `.atcp` (чьё `published_at > updatesUntil`) и прямая отправка через платный ТКС-шлюз ОЭД, а в интерфейсе загорается честный индикатор `ContentStaleness`.
   - **100% уже установленных в БД `tax_pack_install` / `regc_package` налоговых ставок, формул CEL, печатных бланков `Typst 0.15.1`, офлайн XSD-схем (`libxml2` в `aifina-parser-sandbox`) и выгрузка готовых файлов XML ФНС/СФР с двумерным штрихкодом `PDF417` для самостоятельной сдачи через ЛК ФНС продолжают работать бессрочно.**

---

## 4. Плоскость C (`plane_c_tariffler`): Ортогональные слоты `Tariffler`, конфигурации `RegHub` и биллинг `ControLLM`

Коммерческая матрица в облаке управляется битемпоральным ядром `packages/tariffler` (репозиторий из `37` таблиц `trf_*` на диапазонах `tstzrange` + `int8range`, ревизии назначений `trf_assignment_revisions`, счётчики `SeatOccupancy` и `StorageGauge`, конечные гранты `FiniteGrants`), экспортирующим канонический срез `SignedSnapshotExporter` (`entitlement.snapshot.v1` с монотонным `policy_epoch`), который сервис `AxlicIssuerService` в `apps/control-plane` компилирует в блок `planeCTariffler` (`tarifflerPolicyEpoch`) подписанного конверта `.axlic`.

### 4.1 Полная матрица ортогональных слотов `Tariffler`

| Идентификатор слота | Класс модуля | Что включает активация слота | Поведение при отключении / даунгрейде слота (`INV-BILL-2`) |
| :--- | :--- | :--- | :--- |
| **`app:accounting`** | Базовое ядро (`first_party_sibling`) | Главная книга `RSBU` + `MGMT` (`aifina-ledger`), План счетов 94н, Банк и Казначейство (`aifina-treasury`), Первичка (УПД `5.03`, УКД `5.02`, `aifina-docs`) и ЮЗЭДО (`packs/ru/connector`), Налоги (универсальный `aifina-tax` + `packs/ru`: ОСНО, УСН, АУСН, ПСН, ЕНС `68.90`), ОС/НМА/ППА ФСБУ 6/14/25 (`aifina-assets`), Зарплата Stage 1 Lite (`<= 30` чел.), СКД 2.0 (`aifina-analytics` на PG 19 `ROLLUP/CUBE`), `AiFina Studio 2.0` (`aifina-studio`, `cst_*`) и бесшовная связка с вкладкой сделок **`FlexCRM`** (`aifina-bridges` + `<aifina-deal-invoices>` Web Component из `apps/aifina-web`, [ADR-067](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)). | Перевод организации в `READ_ONLY_DETERMINISTIC`: чтение, печать ОСВ/БФО и выгрузка архива открыты навсегда. |
| **`conf:trade_warehouse`** | Отраслевая конфигурация (`configs/trade` поверх `crates/aifina-stock`) | Партионный учёт `FIFO / AVCO` (`inv_lot_lineage`), дефицитный мост `inv_short_position`, неотфактурованные поставки, распределение опоздавших ТЗР без перепроведения, автомат Честный ЗНАК и прослеживаемость РНПТ. | Чтение исторических партий и отчётов остатков открыто; проведение новых складских ордеров блокируется. |
| **`conf:marketplace_sellers`** | Отраслевая конфигурация (`configs/marketplaces`) | Потоковый инжест отчётов WB, Ozon и Яндекс.Маркет (`calamine >= 0.39` в `crates/aifina-parser-sandbox`), математика СПП ст. 162 НК и баллов Ozon 2026+, замок нулевой дельты выплаты и двухтрековый учёт ЕАЭС (статформы ФТС). | Ранее загруженные отчёты комиссионеров и Книги продаж доступны read-only; загрузка новых отчётов паузится. |
| **`conf:payroll_zup`** | Отраслевая конфигурация (`configs/payroll`) | **Включение Stage 2 Полного ЗУП за `0` DDL-миграций** поверх таблиц M1 ([ADR-047](../../decisions/07-payroll-hr-zup-and-ndfl.md)): матрица вытеснения времени, `RetroCalculationEngine` (гейт ст. 137 ТК РФ), сменные/вахтовые графики, авторасчёт среднего заработка ПП № 540 (с долей РК/СН `2006`), полный автомат СЭДО СФР, резерв отпусков `96.01` и многоочередной водопад ФССП. | Без потери ни одной строки `pay_calc_register` система мягко возвращается к расчёту Stage 1 Lite (оклад/аванс/ГПХ) с полным чтением архива. |
| **`conf:construction`** | Отраслевая конфигурация (`configs/construction` поверх `crates/aifina-stock`) | Долгосрочные договоры подряда ПБУ 2/2008 (`46.02` + ОНО/ОНА `25%`), приём КС-2/КС-3 из `FlexCRM vert_construction` (НДС `22%`), гарантийные удержания `62.ГУ / 60.ГУ`, давальческое сырьё `М-15` (`003 / 10.07`) и СММ (`ЭСМ-7`). | Исторические КС-2/КС-3 и регистры `46.02` открыты на чтение и сверку; новые закрытия этапов замораживаются. |
| **`conf:holding_vgo`** | Отраслевая конфигурация (`configs/holding`) | Канонический контур консолидации группы ([ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)): межфирменная зеркализация УПД, матрица `ICMR` и автоэлиминация 5 классов ВГО (вкл. `91.02.VGO_VAT` и НПЗ FIFO) в `MGMT_ELIM`. | **Ретроспективная сборка консолидированной отчётности за уже закрытые периоды остаётся доступной**; блокируется прогон новых открытых месяцев. |
| **`conf:resto` / `reghub:plg_*`** | Экосистема и `RegHub` | Монитор льготы общепита ст. 149 НК РФ (`<= 3 млрд ₽`) и фудкост ТТК `AiResto` (`aifina-bridges`), плюс сторонние модули `RegHub` в песочницах `aifina-wasm-host` (`Wasmtime >= 49.0.3/51.x`, WASI 0.2) / `aifina-parser-sandbox` (модель MoR: **`0%` комиссии до `1 млн ₽`** выручки партнёра и `15%` свыше; 4-барьерный Kill-Switch `< 5 мс` `PARKED_BY_KILL_SWITCH`, [ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)). | Изолированное отключение плагина `EntitlementGate` без падения ядра и со 100% сохранением таблиц `plg_*`. |
| **`addon:ai_autopilot`** | Облачный AI-пакет | 5 автономных AI-агентов учёта, 9-гейтовый автопилот `Tier 3`, правовой RAG `KnowKit R0/R1/R2`, голос `Loqum` и пакетный OCR `Docling` в пределах пула кредитов `monthlyAiCreditsMinor`. | Мгновенный бесшовный переход в `AssistantRoute.deterministic`: все 100% детерминированных функций учёта и 36 проверок закрытия месяца продолжают работать. |
| **`addon:local_ai_airgap`** | Локальный AI-пакет (On-Prem) | Автономный TUF/OCI-бандл `aifina-airgap-ai` (`Ollama/vLLM` с `Qwen3.5-4B/9B/35B-A3B` + `Qwen3-Embedding` + локальный `Loqum` STT/TTS + `Docling` OCR через `/run/aifina/llm.sock` при `PrivateNetwork=yes`), активируемый ключом `airgapLocalAiEd25519Pub`. | По истечении AI-лицензии (`7d Grace -> Deterministic`) ключ `DEK_rag` зануляется в RAM; **ядро учёта остаётся в полном режиме чтения и записи!** |

### 4.2 Биллинг токенов `ControLLM` и гибридное спонсирование квот

1. **Двухфазный crash-safe журнал квот `ControLLM` (`RESERVE -> SETTLE | EXPIRE_RELEASE`, [ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md)):**
   - Тарификация вызовов облачных LLM, STT `Loqum` (`ceil_ms(duration_ms)`) и пакетного OCR `KnowKit` (слайсами по `20` страниц) ведётся в `ControLLM` по Ed25519 тарифным картам строго в целочисленной арифметике (`i64` / `i128` в `crates/aifina-licensing` и `BCMath` в PHP-сервисе `ControLLM`, **`0` `float`**).
   - Учёт баланса в `cllm_quota_ledger` строится как неизменяемый двухфазный журнал переходов **`RESERVE -> SETTLE | EXPIRE_RELEASE`** под рядным замком `SELECT ... FOR UPDATE` гранта `FiniteGrants` (исключающим параллельный увод остатка кредитов ниже `0`): скользящее окно на **2 раунда** агента создаёт запись `RESERVE` (`OutputClampingCalculator`), по завершении стрима фиксирует точный факт с разделением `cached / uncached` токенов (`SETTLE`) и возвращает остаток, а при крэше воркера или обрыве сети просроченные холды детерминированно освобождаются задачей `AssistantRecoveryReconciler` со статусом **`EXPIRE_RELEASE`** по ключу `UUIDv5(planId, step)`.
   - Перед предложением платного `overage` сверх включённого пакета вызывается `CapabilitiesNegotiator.checkTokenOverage` из `billium_contracts` (`specRevision = '2026-12'`, стратегия `per_unit@2`, проверка целочисленности токенов `BC-ENV-45`).
2. **Гибридное финансирование (`direct` + `self_pay`):** в канале B2B2C бухфирма `L0` оплачивает базовый `app:accounting` из оптового пакета (`fundingMode = 'direct'`), тогда как сам клиент `L1` может независимо докупить со своей карты `conf:marketplace_sellers` или пакет токенов `addon:ai_autopilot` (`fundingMode = 'self_pay'`).

---

## 5. Пятифазная машина состояний `EntitlementStateMachine` (`INV-BILL-2` и `LEGACY_STATUTORY_COMPLETION`)

В `AiFina 2.0` действует абсолютный этический запрет на захват бухгалтерских данных клиента в заложники и на блокировку сдачи отчётности за уже оплаченные налоговые периоды (**`INV-BILL-2`**). Лицензионный допуск длительных регламентных процедур (`MonthCloseDAG`) пиннингуется на момент старта `close_run_id`, чтобы истечение срока подписки посреди расчёта никогда не оборвало закрытие месяца на полпути:

```mermaid
stateDiagram-v2
    [*] --> ACTIVE: "Подпись Ed25519 валидна, кворум железа >= 3/5, срок активен"
    ACTIVE --> WARN_EXPIRING: "До истечения срока <= 14 суток (ненавязчивый баннер продления)"
    WARN_EXPIRING --> ACTIVE: "Автопродление в Tariffler или импорт свежего .axlic"
    WARN_EXPIRING --> GRACE_FULL_ACCESS: "Наступило expiresAt (либо выполнен 1-клик Client Handover)"
    GRACE_FULL_ACCESS --> ACTIVE: "Оплата подписки или привязка нового .axlic"
    GRACE_FULL_ACCESS --> LEGACY_STATUTORY_COMPLETION: "Истекли 14 дней грейса (или отозван слот conf:* при paidThroughPeriod)"
    LEGACY_STATUTORY_COMPLETION --> EXPIRED_READ_EXPORT_ONLY: "Все периоды <= paidThroughPeriod закрыты и сданы (либо дрейф < 3/5 HW)"
    LEGACY_STATUTORY_COMPLETION --> ACTIVE: "Возобновление подписки"
    EXPIRED_READ_EXPORT_ONLY --> ACTIVE: "Возобновление подписки или импорт перепривязанного .axlic"

    ACTIVE --> TAMPER_FAIL_CLOSED: "Подделка подписи Ed25519 (403 INVALID_SIGNATURE) или откат часов"
```

### Нормативная матрица доступности операций по 5 фазам `EntitlementStateMachine`

| Операционный контур | `ACTIVE` / `WARN_EXPIRING` | `GRACE_FULL_ACCESS` (`14` сут.) | `LEGACY_STATUTORY_COMPLETION` (`period <= paidThroughPeriod`) | `EXPIRED_READ_EXPORT_ONLY` (вкл. `< 3/5` HW и `OVER_QUOTA`) | `TAMPER_FAIL_CLOSED` (`403`) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Просмотр 100% исторических проводок, карточек счетов и первички** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** | **Разрешено НАВСЕГДА** | Заблокировано |
| **Формирование и печать ОСВ, БФО ФСБУ 4/2023, Книг НДС и КУДиР** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** | **Разрешено НАВСЕГДА** (`PDF/A`, `.xlsx`) | Заблокировано |
| **Закрытие месяца `MonthCloseDAG`, исправительные проводки и сдача деклараций/РСВ/6-НДФЛ/БФО за уже оплаченные периоды (`<= paidThroughPeriod` / `slotPaidThrough`)** | Разрешено | Разрешено | **Разрешено (завершение отчётности оплаченного квартала/года!)** | Только экспорт готовых XML/PDF417 | Заблокировано |
| **Полная выгрузка архива (`ModeMigration`, XML ЮЗЭДО `Vaulter`, `1C EnterpriseData`)** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** | **Разрешено НАВСЕГДА (`0` ограничений)** | Только CLI-экспорт сырой БД с ключом владельца |
| **Запись новой первички и проводок в неоплаченные будущие периоды (`> paidThroughPeriod`)** | Разрешено | **Разрешено (100% RW)** | Заблокировано (`HTTP 402 aifina.license.read_only_grace_expired`) | Заблокировано (`HTTP 402`) | Заблокировано (`HTTP 403`) |
| **Облачный AI-ассистент (`ControLLM`) и загрузка свежих `.atcp` дельт** | Разрешено | Разрешено (в пределах остатка квот) | Отключено (работают установленные `.atcp` правила) | Отключено (работают установленные `.atcp`) | Заблокировано |
