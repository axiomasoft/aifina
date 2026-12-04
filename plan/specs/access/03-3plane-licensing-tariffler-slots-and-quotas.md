# 03. Трёхплоскостное Лицензирование `.axlic`, Слоты `Tariffler`, AI-Квоты `ControLLM` и Этика Деградации

> **Родительский хаб:** [S04 Безопасность, персоны, SoD и лицензирование](../S04-access-personas-sod-and-3plane-licensing.md)
> **Базовые решения:** [DECISIONS.md](../../DECISIONS.md), [ADR-003, ADR-005, ADR-006](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-011, ADR-014..ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-029..ADR-031](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-047](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-066..ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Единый криптографический стандарт `AxiomaEntitlementEnvelope v1` (`.axlic`)

Для ликвидации зоопарка несовместимых лицензионных форматов (`C-21` — упразднение `RS256 JWT` и онлайн-пингов активации) все три контура развёртывания (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`) используют единый самодостаточный конверт **`AxiomaEntitlementEnvelope v1` (`.axlic`)** ([ADR-014](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), эталонная схема [`examples/schemas/axioma-entitlement-envelope.v1.schema.json`](../../examples/schemas/axioma-entitlement-envelope.v1.schema.json)):

- **Единственный эмитент и подписант `.axlic`:** компиляция трёх плоскостей и наложение подписи `PureEdDSA Ed25519` выполняются **исключительно в `apps/control-plane` (`AxlicIssuerService`)**, который потребляет подписанный срез Плоскости C `SignedSnapshot` (`entitlement.snapshot.v1` с коммерческим `policy_epoch`) из `Tariffler` (`SignedSnapshotExporter`), соединяя его с привязкой экземпляра Плоскости A (`instanceId`, `3/5` `hwBinding`) и подпиской Плоскости B (`regc_channel_subscription`). Сам сервис `Tariffler` остаётся продуктово-нейтральным и не выпускает файлы `.axlic` напрямую.
- **Канонизация и подпись:** полезная нагрузка `payload` сериализуется строго по **RFC 8785 JCS (`Rfc8785Jcs`, [ADR-003](../../decisions/01-platform-stack-rust-and-3-contours.md))** (сортировка ключей по кодовым единицам UTF-16BE, запрет `float`, целые свыше `2^53 - 1` передаются точными десятичными строками) и подписывается **`PureEdDSA Ed25519`** (тестовый открытый ключ `keyId = "axioma-lic-ed25519-2026-q4"` в Base64: `F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=`).
- **Монотонный анти-откат `envelopeSeq` (порядок `7 -> 8 -> 7`):** каждое обновление прав инкрементирует `payload.envelopeSeq >= 1` для пары `(accountId, planeAInstance.instanceId)`, а верификатор хранит `last_accepted_envelope_seq` (в `cp_entitlement_cache` и `lic_state`):
  1. Сверяется подпись Ed25519 над `Rfc8785Jcs(payload)` и совпадение `planeAInstance.instanceId` с локальным идентификатором инстанса (блокирует перенос `.axlic` между серверами);
  2. Сценарий `7 -> 8 -> 7`: после приёма `envelopeSeq = 7` и затем обновлённого конверта `envelopeSeq = 8` (например, с отзывом слота или снижением квоты) попытка повторно загрузить старый валидно подписанный файл с `envelopeSeq = 7 < 8` **детерминированно отклоняется** (`ERR_AXLIC_SEQ_ROLLBACK` / `403`) независимо от системных часов и поля `issuedAt`; повторная подача `envelopeSeq == 8` с тем же `SHA-256(JCS(payload))` обрабатывается как идемпотентный `NOOP`, а с иным хешем — переводит узел в `TAMPER_FAIL_CLOSED`.
- **Опора на живое ядро `packages/erp-sdk`:** верификация и хранение работают напрямую поверх классов `LicenseVerifier`, `Ed25519LicenseVerifier` (`packages/axioma_core/lib/src/licensing/license_verifier.dart`), `OfflineLease` (`offline_lease.dart`), `EntitlementStateMachine` (`entitlement_state_machine.dart`), `EntitlementGate` (`packages/axioma_plugins`), а также таблиц `lic_state` (`sys_schema.dart`), `cp_entitlement_cache` и `regc_channel_subscription` (`regc_schema.dart`).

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
| **`standalone_solo`** | Локальный файл `<name>.aifina` (`sqlite3mc 2.7.1`, `ChaCha20-Poly1305` + `Argon2id` 64 MiB + `StorageSafetyGate`) | `SOLO_FASTTRACK` (`advisory`) | `perpetual` или `annual_subscription`, `3/5` HW fingerprint | 1 рабочее место без сервера и Docker; онлайн-бэкап `VACUUM INTO`, TUF `Slot A / Slot B` ([ADR-005, ADR-006](../../decisions/01-platform-stack-rust-and-3-contours.md)). |
| **`smb_team`** | Cloud Shared PG 19 Pod (`aifina_pod_0001..N`) либо малый локальный сервер On-Prem | `CONTROLLED_MATRIX` (`strict` от 2 ролей) | Облачная подписка `Tariffler` / офлайн `.axlic` | До `5` ЮЛ/ИП, `FORCE RLS`, переключение 8 персон за `< 50 мс`. |
| **`corp_holding`** | Dedicated PG 19 DB (`aifina_acc_<hex>`, правило `Holding Affinity`) | `CONTROLLED_MATRIX` (`strict` + `dualControl`) | Годовой контракт / `Tariffler` Enterprise | Индивидуальный per-tenant PITR, виртуальная `Elimination_Entity` (`MGMT_ELIM`) в памяти одного узла PG 19 ([ADR-009, ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)). |
| **`partner_b2b2c`** | Control Plane `aifina_cp` + колокация пула в 1–2 Shared PG 19 Pods (`Partner Affinity`) | Конвейер 4 участков + `strict` | Оптовый пул слотов партнёра `L0` (`funding_mode = 'direct'`) | «Радар 500 клиентов» (`p95 < 80 мс`), отзыв `< 1 с` по `staff_epoch`, `oklch` White-Label, 1-клик `Handover` ([ADR-011](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)). |
| **`onprem_enterprise`** | Собственный кластер PostgreSQL 19 заказчика + `aifina-server` (включая **100% Air-Gap**) | `CONTROLLED_MATRIX` (`strict` + корпоративный SSO) | Офлайн-конверт `.axlic` (`3/5` HW + Shamir `3/5` для AI-пакета) | Работа при `0` пакетов в Интернет: загрузка релизов `.aup`, пакетов `.atcp-bundle` и ключей `.axlic` с доверенного носителя. |

### 2.2 Толерантная аппаратная привязка `K-of-N = 3/5` и схема Шамира для Air-Gap

1. **Толерантный кворум железа `3/5` для ядра On-Prem / Standalone:**
   - При первичной активации формируется вектор из `N = 5` солёных дайджестов `HMAC-SHA256(install_salt, canonical_trait)`: (1) `OS Machine ID / TPM EK`, (2) `SMBIOS Motherboard UUID`, (3) `CPU Model & Core Topology`, (4) `Boot Volume UUID`, (5) `Primary NIC MAC / PCIe Topology`.
   - Проверка успешна при совпадении минимум **`K = 3` из `5`** признаков: плановая замена сгоревшего NVMe-диска и сетевой карты (`3/5` совпадают) проходит абсолютно бесшовно без слёта активации. Падение ниже `3/5` переводит инстанс в мягкий режим `DRIFT_READ_ONLY` до загрузки перепривязанного `.axlic`.
2. **Криптографическое разделение секрета Шамира `3/5` над `GF(2^256 + 297)` для `addon:local_ai_airgap`:**
   - В автономном Air-Gap AI пакете ([ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md)) токен `AxiomaOfflineLeaseToken` (подписанный ключом `airgapLocalAiEd25519Pub` из Плоскости C) хранит 5 долей Шамира, зашифрованных на 5 аппаратных признаках узла (`CPU`, `DMI_BOARD`, `TPM_OR_OSGUID`, `BOOT_DISK`, `GPU_OR_NIC`).
   - Любые `>= 3` совпавших признака восстанавливают в невыгружаемой `mlock()`-памяти ключ `DEK_rag`, расшифровывающий на лету 4 КБ страницы локальной базы НК РФ/ФСБУ (`KnowKit`).
3. **Защита от открутки системных часов (`MonotonicClockGuard`) и клонирования БД (`RuntimeAuthority`):**
   - Текущее время проверяется неравенством `os_now >= max(tpm_nv_counter, fin_journal_entry.max_posted_at, lic_state.updated_at, signed_hwm) - 300s`: перевод часов сервера назад на год для обхода `expiresAt` мгновенно переводит систему в `READ_ONLY_DETERMINISTIC`.
   - Скопированный на другой ПК файл `.aifina` без совпадающего анкера `lineage_id` в системном сейфе ОС (`DPAPI / Keychain / libsecret`) открывается строго в `CLONED_INSTANCE_READ_ONLY` без запуска банковских и фискальных воркеров ([ADR-015](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)).

---

## 3. Плоскость B (`plane_b_regcontent`): Подписка `Regulatory Cloud` (`.atcp` v2) и шлюзы ТКС

Плоскость B заменяет концепцию «1С:ИТС» чистой моделью `Rules-as-Data` поверх верификатора 4-ролевого Ed25519 TUF `RegulatoryClient` (`packages/axioma_regcontent`, таблица `regc_channel_subscription`):

1. **Контент активной подписки (`updatesUntil >= package.publishedAt`):**
   - федеральный базовый канал **`ru-federal-2026+`** (ставки НДС **22%** / `22/122` по 425-ФЗ, строка `5б` СФ/УПД `5.03` по ПП № 26, порог УСН **20 млн ₽** по 425-ФЗ / 176-ФЗ с 2026 г. с пролонгацией на 2027–2029 гг. по 228-ФЗ и ставки `5%/7%`, 5-ступенчатый НДФЛ `13–22%` + северная база код `2006`, тарифы взносов МСП № 4125-р, производственные календари, XSD-маппинги и полный AST контрольных соотношений ФНС `KsRuleAst`, [ADR-029](../../decisions/04-tax-fsbu-regcloud-and-ens.md));
   - региональные оверлеи **`ru-regional-<code_77..>`** (пониженные ставки УСН субъектов РФ, стоимость патентов ПСН, региональные прожиточные минимумы для удержаний ФССП по 229-ФЗ и коэффициенты РК/СН);
   - оперативные Clean-Room дельты **`Law Watch Agent`** (проверенные на `500-Profile Shadow Polygon` и подписанные аппаратным `YubiKey Ed25519`, [ADR-030](../../decisions/04-tax-fsbu-regcloud-and-ens.md));
   - облачный канал сдачи отчётности **`TaxSubmissionPort`** (квота подключённых ИНН `tksSubmissionOrgsQuota` через OEM `Astral.Platform` и резервный `Контур.Экстерн` со сторожевыми таймерами `6 + 5` р.д., [ADR-031](../../decisions/04-tax-fsbu-regcloud-and-ens.md)).
2. **Незыблемый закон `INV-REGC-9` при окончании подписки Плоскости B:**
   - При наступлении `now > updatesUntil` останавливается скачивание/импорт **новых** пакетов `.atcp` (чьё `published_at > updatesUntil`) и прямая отправка через платный ТКС-шлюз ОЭД, а в интерфейсе загорается честный индикатор `ContentStaleness`.
   - **100% уже установленных в БД `regc_package` налоговых ставок, формул, печатных бланков `Typst`, офлайн XSD-схем и выгрузка готовых файлов XML ФНС/СФР с двумерным штрихкодом `PDF417` для самостоятельной сдачи через ЛК ФНС продолжают работать бессрочно.**

---

## 4. Плоскость C (`plane_c_tariffler`): Ортогональные слоты `Tariffler`, конфигурации `RegHub` и биллинг `ControLLM`

Коммерческая матрица в облаке управляется битемпоральным ядром `packages/tariffler` (репозиторий из `37` таблиц `trf_*` на диапазонах `tstzrange` + `int8range`, ревизии назначений `trf_assignment_revisions`, счётчики `SeatOccupancy` и `StorageGauge`, конечные гранты `FiniteGrants`), экспортирующим канонический срез `SignedSnapshotExporter` (`entitlement.snapshot.v1` с монотонным `policy_epoch`), который сервис `AxlicIssuerService` в `apps/control-plane` компилирует в блок `planeCTariffler` (`tarifflerPolicyEpoch`) подписанного конверта `.axlic`.

### 4.1 Полная матрица ортогональных слотов `Tariffler`

| Идентификатор слота | Класс модуля | Что включает активация слота | Поведение при отключении / даунгрейде слота (`INV-BILL-2`) |
| :--- | :--- | :--- | :--- |
| **`app:accounting`** | Базовое ядро (`first_party_sibling`) | Главная книга `RSBU` + `MGMT`, План счетов 94н, Банк и Казначейство, Первичка (УПД `5.03`, УКД `5.02`) и ЮЗЭДО, Налоги (ОСНО, УСН, АУСН, ПСН, ЕНС `68.90`), ОС/НМА/ППА ФСБУ 6/14/25, Зарплата Stage 1 Lite (`<= 30` чел.), СКД 2.0, `AiFina Studio` (`cst_*`) и бесшовная связка с вкладкой сделок **`FlexCRM`** ([ADR-067](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)). | Перевод организации в `READ_ONLY_DETERMINISTIC`: чтение, печать ОСВ/БФО и выгрузка архива открыты навсегда. |
| **`conf:trade_warehouse`** | Отраслевая конфигурация | Партионный учёт `FIFO / AVCO` (`inv_lot_lineage`), дефицитный мост `inv_short_position`, неотфактурованные поставки, распределение опоздавших ТЗР без перепроведения, автомат Честный ЗНАК и прослеживаемость РНПТ. | Чтение исторических партий и отчётов остатков открыто; проведение новых складских ордеров блокируется. |
| **`conf:marketplace_sellers`** | Отраслевая конфигурация | Потоковый инжест отчётов WB, Ozon и Яндекс.Маркет (`calamine` в `bwrap`), математика СПП ст. 162 НК и баллов Ozon 2026+, замок нулевой дельты выплаты и двухтрековый учёт ЕАЭС (статформы ФТС). | Ранее загруженные отчёты комиссионеров и Книги продаж доступны read-only; загрузка новых отчётов паузится. |
| **`conf:payroll_zup`** | Отраслевая конфигурация | **Включение Stage 2 Полного ЗУП за `0` DDL-миграций** поверх таблиц M1 ([ADR-047](../../decisions/07-payroll-hr-zup-and-ndfl.md)): матрица вытеснения времени, `RetroCalculationEngine` (гейт ст. 137 ТК РФ), сменные/вахтовые графики, авторасчёт среднего заработка ПП № 540 (с долей РК/СН `2006`), полный автомат СЭДО СФР, резерв отпусков `96.01` и многоочередной водопад ФССП. | Без потери ни одной строки `pay_calc_register` система мягко возвращается к расчёту Stage 1 Lite (оклад/аванс/ГПХ) с полным чтением архива. |
| **`conf:construction`** | Отраслевая конфигурация | Долгосрочные договоры подряда ПБУ 2/2008 (`46.02` + ОНО/ОНА `25%`), приём КС-2/КС-3 из `FlexCRM vert_construction` (НДС `22%`), гарантийные удержания `62.ГУ / 60.ГУ`, давальческое сырьё `М-15` (`003 / 10.07`) и СММ (`ЭСМ-7`). | Исторические КС-2/КС-3 и регистры `46.02` открыты на чтение и сверку; новые закрытия этапов замораживаются. |
| **`conf:holding_vgo`** | Отраслевая конфигурация | Канонический контур консолидации группы (`conf-holding-vgo` / `conf-holding-vgo`, [ADR-016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)): межфирменная зеркализация УПД, матрица `ICMR` и автоэлиминация 5 классов ВГО (вкл. `91.02.VGO_VAT` и НПЗ FIFO) в `MGMT_ELIM`. | **Ретроспективная сборка консолидированной отчётности за уже закрытые периоды остаётся доступной**; блокируется прогон новых открытых месяцев. |
| **`conf:resto` / `reghub:plg_*`** | Экосистема и `RegHub` | Монитор льготы общепита ст. 149 НК РФ (`<= 3 млрд ₽`) и фудкост ТТК `AiResto`, плюс сторонние модули `RegHub` в песочницах `WASI 0.2` / `bwrap` (модель MoR: **`0%` комиссии до `1 млн ₽`** выручки партнёра и `15%` свыше; 4-барьерный Kill-Switch `< 5 мс` `PARKED_BY_KILL_SWITCH`, [ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md)). | Изолированное отключение плагина `EntitlementGate` без падения ядра и со 100% сохранением таблиц `plg_*`. |
| **`addon:ai_autopilot`** | Облачный AI-пакет | 5 автономных AI-агентов учёта, 9-гейтовый автопилот `Tier 3`, правовой RAG `KnowKit R0/R1/R2`, голос `Loqum` и пакетный OCR `Docling` в пределах пула кредитов `monthlyAiCreditsMinor`. | Мгновенный бесшовный переход в `AssistantRoute.deterministic`: все 100% детерминированных функций учёта и 36 проверок закрытия месяца продолжают работать. |
| **`addon:local_ai_airgap`** | Локальный AI-пакет (On-Prem) | Автономный TUF/OCI-бандл `aifina-airgap-ai` (`Ollama/vLLM` с `Qwen3.5-4B/9B/35B-A3B` + `Qwen3-Embedding` + локальный `Loqum` STT/TTS + `Docling` OCR через `/run/aifina/llm.sock` при `PrivateNetwork=yes`), активируемый ключом `airgapLocalAiEd25519Pub`. | По истечении AI-лицензии (`7d Grace -> Deterministic`) ключ `DEK_rag` зануляется в RAM; **ядро учёта остаётся в полном режиме чтения и записи!** |

### 4.2 Биллинг токенов `ControLLM` и гибридное спонсирование квот

1. **Двухфазный скользящий биллинг `ControLLM` (`ControLlmBillingModelTransport`, [ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md)):**
   - Тарификация вызовов облачных LLM, STT `Loqum` (`ceilMs(durationMs)`) и пакетного OCR `KnowKit` (слайсами по `20` страниц) ведётся в `ControLLM` по Ed25519 тарифным картам строго в целочисленной арифметике (`BCMath` / `BigInt`, **`0` `float`**).
   - Вместо заморозки лимита на все 8 итераций агента сразу, декоратор резервирует кредиты из `Tariffler FiniteGrants` скользящими окнами по **2 раунда** (`reserve_v2` с `OutputClampingCalculator`), по завершении стрима списывает точный факт с разделением `cached / uncached` токенов (`capture_v2`) и мгновенно разблокирует неиспользованный остаток окна (`release_v2`).
   - Перед предложением платного `overage` сверх включённого пакета вызывается `CapabilitiesNegotiator.checkTokenOverage` из `billium_contracts` (`specRevision = '2026-12'`, стратегия `per_unit@2`, проверка целочисленности токенов `BC-ENV-45`). При обрыве сети `AssistantRecoveryReconciler` сверяет `cmd_receipt` и `cllm_metering_records` по `UUIDv5(planId, step)`, исключая зависшие холды.
2. **Гибридное финансирование (`direct` + `self_pay`):** в канале B2B2C бухфирма `L0` оплачивает базовый `app:accounting` из оптового пакета (`fundingMode = 'direct'`), тогда как сам клиент `L1` может независимо докупить со своей карты `conf:marketplace_sellers` или пакет токенов `addon:ai_autopilot` (`fundingMode = 'self_pay'`).

---

## 5. Честная машина состояний деградации `EntitlementStateMachine` (`INV-BILL-2`)

В `AiFina 2.0` действует абсолютный этический запрет на захват бухгалтерских данных клиента в заложники при окончании подписки (**`INV-BILL-2`**):

```mermaid
stateDiagram-v2
    [*] --> VALID: "Подпись Ed25519 валидна, кворум железа >= 3/5, срок активен"
    VALID --> EXPIRING_WARN: "До истечения срока <= 14 суток (ненавязчивый баннер продления)"
    EXPIRING_WARN --> VALID: "Автопродление в Tariffler или импорт свежего .axlic"
    EXPIRING_WARN --> GRACE_14D: "Наступило expiresAt (либо выполнен 1-клик Client Handover)"
    GRACE_14D --> VALID: "Оплата подписки или привязка нового .axlic"
    GRACE_14D --> READ_ONLY_DETERMINISTIC: "Истекли 14 календарных дней полного RW-доступа"
    READ_ONLY_DETERMINISTIC --> VALID: "Возобновление подписки в любой момент без потери данных"

    VALID --> DRIFT_READ_ONLY: "Аппаратный дрейф < 3/5 признаков железа на On-Prem / Desktop"
    DRIFT_READ_ONLY --> VALID: "Импорт перепривязанного .axlic от поддержки / кабинета"

    VALID --> READ_ONLY_OVER_QUOTA: "Даунгрейд квоты maxActiveOrgs (только для сверхлимитных org_id)"
    READ_ONLY_OVER_QUOTA --> VALID: "Расширение тарифа или архивация лишних баз"

    VALID --> TAMPER_FAIL_CLOSED: "Подделка подписи Ed25519 конверта .axlic или патч бинарного кода"
```

### Нормативная матрица доступности операций по состояниям `EntitlementStateMachine`

| Операционный контур | `VALID` / `EXPIRING_WARN` | `GRACE_14D` (`14` сут.) | `READ_ONLY_DETERMINISTIC` / `DRIFT_READ_ONLY` / `OVER_QUOTA` | `TAMPER_FAIL_CLOSED` (взлом) |
| :--- | :---: | :---: | :---: | :---: |
| **Просмотр 100% исторических проводок, карточек счетов и первички** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** | Заблокировано |
| **Формирование и печать ОСВ, БФО ФСБУ 4/2023, Книг НДС и КУДиР** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** (`PDF/A` и `ZIP64 .xlsx`) | Заблокировано |
| **Ретроспективная консолидация Холдинга за закрытые периоды** | Разрешено | Разрешено | **Разрешено НАВСЕГДА** | Заблокировано |
| **Полная выгрузка архива (`ModeMigration`, XML ЮЗЭДО `Vaulter`, `1C EnterpriseData`)** | Разрешено | Разрешено | **Разрешено НАВСЕГДА (`0` ограничений offboarding)** | Только CLI-экспорт сырой БД с ключом владельца |
| **Запись новых документов и проводок в открытые периоды** | Разрешено | **Разрешено (100% RW)** | Заблокировано (`HTTP 402 lic.read_only_expired`) | Заблокировано |
| **Облачный AI-ассистент (`ControLLM`) и загрузка свежих `.atcp` дельт** | Разрешено | Разрешено (в рамках остатка квот) | Отключено (работают установленные `.atcp` правила) | Заблокировано |
