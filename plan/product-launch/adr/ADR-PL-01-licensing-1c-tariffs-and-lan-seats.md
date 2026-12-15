# ADR-PL-01: Линейка редакций 1С-класса, переходы тарифов, LAN Floating Seats и анти-клонирование

> **Статус:** `ACCEPTED` (Синтез `DR-01 + DR-02`, арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-01`, `DF-02`, `DF-03`, `DF-04`, `C-01`  
> **Связанные швы:** `DR-01 ↔ DR-02`, `DR-01 ↔ DR-06`, `DR-02 ↔ DR-17`  
> **Целевые вехи:** Слой 1 (`W1-M2`, `W1-M3`) · Слой 2 (`W2-01`)

---

## 1. Контекст и принятый вердикт

Ядро `aifina-licensing` / `axioma-licensing` уже реализует верификатор `.axlic` (Ed25519 + RFC 8785 JCS), 3 плоскости (`Plane A/B/C`), `hwBinding 3/5` и этический автомат `INV-BILL-2`, но не имеет коммерческой матрицы 1С-класса, механизма контроля конкурентных мест в локальной сети (LAN) и анти-клонирования; в живом коде `PgEntitlementStore::check_quota_for_org` (`crates/aifina-store-pg/src/licensing/credits_types.rs:80-94`) содержит заглушку `allowed: true, limit: i64::MAX` для `max_concurrent_seats` и хардкодит `used: 0` для `max_active_orgs`.

### Принятые решения
1. **Товарно-тарифная матрица и модель входа (`DF-01`):**
   - **Порог входа:** **30 дней Полный Триал** (уровень «Предприятие» + промо-кредиты ИИ; при 100% offline — локальный предварительный триал с последующей сверкой; глобальная уникальность «1× на ИНН» проверяется при онлайн-регистрации полного триала) + **Вечная локальная Демо-песочница** (отдельный файл `demo_gorizont.sqlite3mc`, фиктивный ИНН `0000000000`, без боевых деклараций и ТКС).
   - **4 чистые редакции + ортогональные слоты без двойного лицензирования СЛК и без лимитов ядер CPU:**
     - **AiFina Базовая (`standalone_solo`):** 1 место, 1 активное юрлицо, `SQLite3MC` (коробка) или Cloud Pod, базовые обновления `.atcp`, без `aifina-studio` и без докупки сетевых пакетов мест (для >1 места — апгрейд на ПРОФ). Ценовой якорь (под утверждение `B3`): `4 900 ₽` вечно / `990 ₽/мес` облако.
     - **AiFina ПРОФ / Команда (`smb_team`):** до `10` юрлиц (`maxActiveOrgs = 10`), `aifina-studio`, сетевые пакеты мест (`1 / 5 / 10 / 20 / 50 / 100 / 300` + единичный доп. слот `addon:seat_single` в Cloud/dev-стенде для теста `N=2`). Якорь: `29 900 ₽` вечно (+1 место) / `2 490 ₽/мес` облако (2 места).
     - **AiFina Предприятие (`onprem_enterprise` / `corp_holding`):** `conf:enterprise` (горизонтальные корпоративные процессы + торговля/склад + ЗУП + проекты/ЦФО + SDK), безлимит юрлиц одной группы, `0` лимитов CPU-ядер (`addon:cluster_ha` только при `>100` мест или Active-Active HA). Якорь: `99 900 ₽` вечно / `7 450 ₽/мес` облако (5 мест).
     - **AiFina Бухфирма (`partner_b2b2c`, Слой 2 `W2-01`):** оптовый пул L0/L1 с `PartnerDefaultBridge` (14 дн.).
   - **Единое место для всех клиентов:** один слот `maxConcurrentSeats` покрывает Flutter Desktop, Mobile и Web (Vue 3.5).
   - **Plane B (`.atcp`):** годовая подписка (аналог ИТС), **0% штрафа за перерыв**, уже установленные законы работают бессрочно (`INV-REGC-9`).
   - **Налоговый комплаенс РФ (ст. 149 НК РФ / 425-ФЗ / ФСБУ 9/2025):** общая ставка НДС 22% и освобождение от НДС по пп. 26 п. 2 ст. 149 НК РФ (Единый реестр российского ПО) являются **разными налоговыми режимами** — каждая строка заказа/каталога с Волны 1 несёт явные метаданные `tax_regime`, `tax_exemption_basis`, `revrec_policy` (`POINT_IN_TIME | OVER_TIME_DAILY | CONSUMPTION_BURNDOWN`) без смешивания в единые бандл-строки; в коде ядра Rust — 0 хардкода налоговых режимов РФ (только непрозрачные строки данных каталога).

2. **Детерминированный автомат смены тарифов и расчётов (`DF-04`):**
   - Апгрейды и докупка мест/модулей → `EffectiveImmediately`; даунгрейды и отключения → `PENDING_EOP` (выражается через битемпоральную модель `Tariffler` `valid tstzrange` / `known int8range`).
   - **Контракт котировки в `billium-rust` (арбитраж консилиума):** в живом `billium-rust` (`occurrence.rs:289`) нет публичного `preview_proration()`. Вводится явный 3-шаговый контракт **`Draft Quote → Accepted Quote → Booked Charge`**: `QuoteSnapshot` фиксирует исходную ревизию, период, числитель/знаменатель, валюту, `tax_regime`, `RoundingMode::HalfEven` (прорация, строчное округление, `i128` промежуточный числитель, 0 float) и `RoundingMode::Floor` (коробочный trade-in <=50%, 0 ₽ сборов, без УКД). Изменение исходной ревизии инвалидирует `QuoteSnapshot` независимо от TTL 24 ч.
   - **`ExecutionEntitlementLease` (start-gated):** `MonthCloseDAG` проверяет аренду при старте; начатое закрытие доходит до конца идемпотентно (прерывается только при `TAMPER_FAIL_CLOSED`).
   - **`INV-BILL-2`:** при истечении/даунгрейде сохраняется монотонный `slotPaidThrough[slot]` (и `orgPaidThroughOverride[org_id]`); чтение, печать ОСВ, экспорт и закрытие оплаченных периодов `<= paidThrough` не блокируются никогда. При даунгрейде `maxActiveOrgs` выбор активных орг опирается на явный `quota_rank` / `created_at` (исправляем живой баг `state_cp.rs:264`, где `updated_at` подставлялся вместо `created_at`).

3. **LAN Floating Seats и закрытие `C-01` (`DF-02`, `C-01`):**
   - **Топология:** 1 ПК = Solo `SQLite3MC` (`StorageSafetyGate` блокирует SMB/NFS/OneDrive); 2–500 ПК = **Office LAN Hub** (`aifina-server` + встроенный Managed Portable **PostgreSQL 19** под `NT SERVICE\AiFinaHubPg` / `systemd`, **НИКОГДА не `LocalSystem`**, так как `postgres.exe` отказывается стартовать с правами администратора!).
   - **Единица списания:** **`Per-Client-Slot` = `(principal_id, execution_context_id)`**, `slot_key = hex(HMAC-SHA256(tenant_seat_salt, "{tenant_id}:{principal_id}:{execution_context_id}"))`. В браузере — `browser_profile_id` в IndexedDB + `navigator.locks`/`BroadcastChannel` (10 вкладок = 1 место); в Windows RDP — `ProcessIdToSessionId` + хэш UserSID (25 бухгалтеров = 25 мест); 30 ПК на 1 логине = 30 мест.
   - **Жёсткий инвариант (арбитраж консилиума):** `count(write_admitted_slots) <= effective_seat_cap`. Статус `soft_evict_pending` разрешает только автосохранение черновика и чтение; право на новые бизнес-команды обрывается атомарно в момент выдачи замещающего места. Проверка аренды (`lease_id`, `fencing_seq`, `pool_epoch`, актуальный `placement_epoch`) входит в **транзакционный допуск `CommandBus`**, а не только в HTTP middleware. Bypass `INV-BILL-2` проверяется строго по идентичности маршрута (`MatchedPath` / enum `RouteId`), а не по сырой URL-строке!
   - **Согласованные таймеры (фикс формулы от Astra xH):** `heartbeat_interval_sec = 35 ± 5s` (макс. `40s`), `lease_ttl_sec = 150s` (`150 >= 3 * 40 + 15 = 135s` ✓!), `client_grace_window_sec = 900s` (только локальный read + draft outbox, коммиты без живой аренды запрещены!). Протухшие аренды отсекаются лениво по DB `now()` (`expires_at > now()`). `FOR UPDATE` на `lic_seat_pools` берётся только на `acquire`/`release`, а `heartbeat` обновляет 1 строку аренды без блокировки пула. Защита от флаппинга (клон клиентской ВМ): `> 3` takeover за 60с → `SLOT_CONTESTED`.
   - **Канонический Live-Code Alignment:** в `crates/aifina-store-pg/src/licensing/credits_types.rs` удаляется заглушка `i64::MAX` и чинится реальный подсчёт активных орг для `max_active_orgs` (в той же транзакции); в `diagnostics.rs` пробрасывается `max_concurrent_seats`; все PK — **Prefixed ULID `TEXT`** (`lse_`, `nod_`, `sau_`, `ten_`, `act_`, 0 `UUID`/`IDENTITY`); RLS GUC — живой **`axioma.tenant_id`**; enum `ClientKind` строго продукт- и фреймворк-агностичный (`FlutterDesktop | FlutterMobile | WebBrowser | KioskPos` — 0 `WebVue`/`AirestoPos` в ядре!).

4. **Анти-клонирование, LAN TLS и идентификаторы (`DF-03`):**
   - **Канонические префиксы (`P0-01`):** `.axlic.accountId` = **`ten_01J...`** (`TenantId`, совпадает с живым `state_cp.rs:339` и `authority.rs:288`); бухгалтерский счёт = `acc_01J...`; коммерческий аккаунт портала = `pac_01J...`; инстанс = `inst_01J...`.
   - **Одноразовая активация:** `ACT-XXXX-XXXX-XXXX-XXXX-XXXX` (100 бит Crockford Base32, 1× привязка, `409 KEY_ALREADY_BOUND`) → `.axlic` (`hwBinding 3/5` + `hubIdentityPubKey` Ed25519).
   - **LAN TLS без ада установки Root CA (арбитраж Opus 5.5 + Astra xH):**
     - **Волна 1 (нативные клиенты Flutter):** `HubTlsBinding` = SPKI-хэш листового TLS-сертификата Hub, подписанный `HubIdentityKey` (Ed25519) из `.axlic` → клиент проверяет подпись и пиннит SPKI (`SecurityContext(withTrustedRoots: false)`). Установка корня в ОС/Firefox/iOS не требуется, смена DHCP IP не ломает привязку! Спаривание: QR/SAS-отпечаток или PAKE (`spake2`/CPace, 5 попыток → ротация PIN).
     - **Волна 2 (Web-браузер в LAN):** паттерн `*.plex.direct` (`<hubid>.lan.aifina.ru` A → RFC1918 + публичный TLS через ACME DNS-01 с фоллбэком) вместо массовой установки `HubLanRootCA`.
   - **Идемпотентный `Online Check-In Nonce Ratchet` (фикс честного restore от Opus 5.5):** сервер идемпотентно возвращает `N_{k+1}` при повторе `N_k` (защита от краша до персиста); устаревший nonce при восстановлении бэкапа переводит в `RATCHET_REWIND` (отзыв старой ветки, лимит 3/30д, далее ручное подтверждение в ЛК); **`FORK_CLONE_DETECTED`** срабатывает только когда **обе ветки живы** (отозванная голова снова вышла на check-in)!
   - **Автономный LAN Hub Bootstrap (`P0-08` от Astra xH):** `aifina-server` получает локальный `LocalLanAuthorityAdapter` (без внешнего портала), локальный bootstrap организации/placement, локальный вход сотрудников при недоступности интернета и предсказуемое восстановление после отключения электричества и restore бэкапа.

### Отвергнутые альтернативы
- *Free Tier с потолком 100 документов* (рвёт закрытие квартала) и *Freemium Solo навсегда* (каннибализация и абуз бухфирмами).
- *Чистый P2P mDNS/Raft без Hub* (ломает `StorageSafetyGate`, тривиальный Firewall Split-Brain).
- *Установка `HubLanRootCA` в корневые сертификаты ОС/Firefox/iOS в Волне 1* (администрирование/UX провал, непортируемость `NameConstraints` по RFC 5280 §6.2).
- *Поштучное округление прорации `Q * round(unit)`* (дрейф копеек в 26 из 30 дней).
- *Блокировка VPN по RTT* (ломает филиалы и удалённого главбуха).
- *Запуск `postgres.exe` под `LocalSystem`* (технически невозможно на Windows).

---

## 2. Фиксированные контракты (DDL, Rust Port, JSON, Поток)

```mermaid
flowchart LR
    P["portal-kit + Tariffler"] -->|"QuoteSnapshot"| B["billium-rust"]
    P -->|"Signed .axlic (ten_, inst_, hubIdentityPubKey)"| H["Office LAN Hub / Cloud Pod"]
    H -->|"mDNS / QR + PAKE / SAS"| C["Flutter / Web Client"]
    C -->|"SPKI-pinned TLS + acquire_seat"| SL["SeatLeasePort (PG19 lic_seat_*)"]
    SL -->|"SeatLeaseGrant (fencing_seq, pool_epoch)"| CB["CommandBus Tx Admission"]
    H -->|"Periodic Check-In (Nonce Ratchet)"| P
```

### 2.1. PG19 DDL (`aifina-schema-gen` — Prefixed ULID + `axioma.tenant_id` `TEXT` + Paired `FORCE RLS`)
```sql
CREATE TABLE lic_seat_pools (
    tenant_id               TEXT        NOT NULL, -- ten_01J...
    instance_id             TEXT        NOT NULL, -- inst_01J... (в Cloud: 'cloud-global')
    product_code            TEXT        NOT NULL DEFAULT 'core',
    max_concurrent_seats    INTEGER     NOT NULL CHECK (max_concurrent_seats >= 1),
    reserved_priority_seats INTEGER     NOT NULL DEFAULT 0 CHECK (reserved_priority_seats >= 0),
    lease_ttl_sec           INTEGER     NOT NULL DEFAULT 150 CHECK (lease_ttl_sec BETWEEN 90 AND 600),
    heartbeat_interval_sec  INTEGER     NOT NULL DEFAULT 35 CHECK (heartbeat_interval_sec BETWEEN 15 AND 120),
    heartbeat_jitter_sec    INTEGER     NOT NULL DEFAULT 5 CHECK (heartbeat_jitter_sec BETWEEN 0 AND 15),
    multi_device_policy     TEXT        NOT NULL DEFAULT 'allocate_new'
                                        CHECK (multi_device_policy IN ('allocate_new', 'take_oldest_out', 'prohibited')),
    envelope_seq            BIGINT      NOT NULL DEFAULT 0,
    pool_epoch              BIGINT      NOT NULL DEFAULT 1,
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, instance_id, product_code),
    CHECK (reserved_priority_seats < max_concurrent_seats OR max_concurrent_seats = 1),
    CHECK (lease_ttl_sec >= (heartbeat_interval_sec + heartbeat_jitter_sec) * 3 + 15)
);

CREATE TABLE lic_seat_leases (
    lease_id                TEXT        PRIMARY KEY CHECK (lease_id ~ '^lse_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT        NOT NULL,
    instance_id             TEXT        NOT NULL,
    product_code            TEXT        NOT NULL DEFAULT 'core',
    principal_id            TEXT        NOT NULL, -- usr_01J... / act_01J...
    slot_key                TEXT        NOT NULL,
    execution_context_id    TEXT        NOT NULL,
    client_kind             TEXT        NOT NULL CHECK (client_kind IN ('flutter_desktop', 'flutter_mobile', 'web_browser', 'kiosk_pos')),
    slot_class              TEXT        NOT NULL DEFAULT 'standard' CHECK (slot_class IN ('standard', 'priority', 'kiosk_pos')),
    priority_tier           SMALLINT    NOT NULL DEFAULT 0,
    status                  TEXT        NOT NULL CHECK (status IN ('active', 'soft_evict_pending', 'released', 'expired', 'evicted')),
    lease_token_hash        BYTEA       NOT NULL,
    fencing_seq             BIGINT      NOT NULL DEFAULT 1,
    takeover_count_60s      SMALLINT    NOT NULL DEFAULT 0,
    acquired_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_heartbeat_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_user_activity_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at              TIMESTAMPTZ NOT NULL,
    released_at             TIMESTAMPTZ,
    eviction_reason         TEXT,
    FOREIGN KEY (tenant_id, instance_id, product_code)
        REFERENCES lic_seat_pools (tenant_id, instance_id, product_code) ON DELETE CASCADE
);

CREATE UNIQUE INDEX uq_lic_seat_leases_live_slot
    ON lic_seat_leases (tenant_id, instance_id, product_code, slot_key)
    WHERE status IN ('active', 'soft_evict_pending');

CREATE TABLE lic_seat_audit_log (
    audit_id                TEXT        PRIMARY KEY CHECK (audit_id ~ '^sau_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id               TEXT        NOT NULL,
    instance_id             TEXT        NOT NULL,
    product_code            TEXT        NOT NULL,
    event_type              TEXT        NOT NULL,
    lease_id                TEXT,
    principal_id            TEXT        NOT NULL,
    slot_key                TEXT        NOT NULL,
    active_seats_after      INTEGER     NOT NULL,
    max_seats_snapshot      INTEGER     NOT NULL,
    actor_principal_id      TEXT,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Paired FORCE RLS с InitPlan: tenant_id = (SELECT NULLIF(current_setting('axioma.tenant_id', true), ''))
```

### 2.2. Object-Safe Rust Port (`crates/aifina-ports/src/licensing/seat_lease.rs`, 0 `sqlx`/`tokio`/`axum`)
```rust
pub trait SeatLeasePort: Send + Sync {
    fn acquire_seat(&self, req: AcquireSeatRequest) -> BoxFuture<'_, Result<SeatLeaseGrant, SeatLeaseError>>;
    fn heartbeat_seat(&self, req: HeartbeatSeatRequest) -> BoxFuture<'_, Result<SeatLeaseGrant, SeatLeaseError>>;
    fn release_seat(&self, tenant_id: &TenantId, instance_id: &InstanceId, lease_id: &SeatLeaseId, principal_id: &ActorId) -> BoxFuture<'_, Result<(), SeatLeaseError>>;
    fn verify_write_admission(&self, tenant_id: &TenantId, instance_id: &InstanceId, lease_id: &SeatLeaseId, fencing_seq: i64, pool_epoch: i64, placement_epoch: i64) -> BoxFuture<'_, Result<(), SeatLeaseError>>;
    fn list_active_seats(&self, tenant_id: &TenantId, instance_id: &InstanceId) -> BoxFuture<'_, Result<Vec<SeatSummary>, SeatLeaseError>>;
    fn force_evict_seat(&self, req: ForceEvictRequest) -> BoxFuture<'_, Result<(), SeatLeaseError>>;
}
```

### 2.3. Фикс `cp_apply_entitlement_envelope` (`P0-02`) и расширения `.axlic`
- Сериализация первой записи: блокировать существующую родительскую строку аккаунта (`cp_tenant_account FOR UPDATE` — НЕ `FOR KEY SHARE`, т.к. `FOR KEY SHARE` совместимы между собой!) либо pre-created строку scope.
- Разделить **`account_policy_epoch`** и **`instance_envelope_seq`**; обновлять `(seq, sha256, payload_jcs, instance_id)` единым атомарным оператором (убрать `GREATEST` на отдельном поле!). Повтор `{scope, seq, digest}` → `IDEMPOTENT_NOOP`; совпадение `{scope, seq}` с иным digest → `ENVELOPE_CONFLICT_QUARANTINE`.
- **Единый версионированный контракт `.axlic` v1.1 (`AxiomaEntitlementEnvelopeV1` + аддитивные поля `v1.1`, общий JSON Schema в `packages/paritone` + `packages/erp-sdk/crates/axioma-licensing`, Rust verifier `erp-sdk::axioma_licensing` / `aifina-licensing` + pure-PHP верификатор `paritone`):** `schema: "axioma.entitlement.envelope.v1.1"`, **обязательный `productCode`** (`"aifina"`, `"airesto"`, `"flexcrm"`, ...; в `v1` без `productCode` только при явном legacy opt-in, чужой `productCode` → `403`), `edition?: Option<String>` (`"base"|"prof"|"enterprise"|"trial_30d"|"demo_forever"` или продуктовая строка), `accountId: "ten_01J..."`, `instanceId: "inst_01J..."`, `planeAInstance.{contour (+ venue_fleet, kiosk_pos), hubIdentityPubKey, onlineLeaseUntil, activationHoldUntil, rebindLineageParent}`, `planeCTariffler.{scopeKey, scopeAttrs, slotFundingSource, orgPaidThroughOverride}`, квоты `Option<u32>` (`null` = безлимит, `maxActiveVenues: Option<u32>`, `extraQuotas`/`productLimits`, 0 отрицательных `-1`), выровненный `TarifflerSignedSnapshotV1` (`snake_case` + `camelCase`). Примечание: в `AiFina` слот `conf:resto` включает только бухгалтерский приём моста общепита, отдельно от собственных продуктовых слотов `AiResto` (`app:resto_core`, `mod:resto_*`) при `productCode = "airesto"`. Подписанный Golden проходит сквозную цепочку `PHP issuer → Rust/PHP productCode verifier → CP → LAN/offline consumer`.

---

## 3. Критичные edge cases (детерминированные решения)
1. **Гонка 5 станций за 50-е место:** `SELECT ... FROM lic_seat_pools FOR UPDATE` + ленивый подсчёт `status = 'active' AND expires_at > now()` → строго `count <= effective_seat_cap`, 4 лишних получают `429 SEAT_POOL_EXHAUSTED` (`readOnlyArchiveAllowed: true`).
2. **Аварийное отключение электричества (15 ПК) / перезагрузка Hub:** возврат с тем же `slot_key` выполняет `Same-Slot Takeover` (`fencing_seq++`); на время простоя Hub клиенты работают в `client_grace_window = 900s` (read-only + локальный Outbox черновиков с `Idempotency-Key`, 0 коммитов без живой аренды).
3. **Честный restore бэкапа Hub vs клон ВМ:** идемпотентный повтор `N_k → N_{k+1}`; откат на старый nonce → `RATCHET_REWIND` (3/30д, отзыв старой ветки); `FORK_CLONE_DETECTED` только если обе ветки выходят на связь.
4. **Чарджбэк / отмена оплаты:** карточные Perpetual имеют `activationHoldUntil = +30d`; при `CHARGEBACK_LOST` → `RevokedReadOnly` (`envelopeSeq+1`), откат `paidThroughPeriod` до последнего реально оплаченного периода, 100% чтение и экспорт сохранены.
5. **Даунгрейд 10 орг → 1 орг при незакрытом прошлом годе:** `PENDING_EOP`, явный `quota_rank`, закрытие периодов `<= orgPaidThroughOverride[org_id]` разрешено бессрочно (`INV-BILL-2`).
6. **Потеря ответа после успешной активации (`J1`) / выдачи места (`J2`):** идемпотентный повтор по `(activation_key_id, instance_id)` / `(slot_key)` возвращает исходный `.axlic` / `SeatLeaseGrant` без `409 KEY_ALREADY_BOUND` и без двойного списания места.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M2`, `W1-M3`) | Слой 2 — Волна 2 (`W2-01`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| Редакции Базовая / ПРОФ / Предприятие + 30д триал + Демо-песочница; `Draft Quote → Accepted Quote → Booked Charge` в `billium-rust`; `tax_regime` + `revrec_policy` на строках | Оптовый пул Бухфирма B2B2C L0/L1 + `PartnerDefaultBridge` (14д), Light User, автопроводки ФСБУ 9/2025, партнёрские комиссии `NET_NEW_MONEY`, полноценный UI-мастер `ModeMigration` (72ч окно) | Поля `slotFundingSource`, `orgPaidThroughOverride`, `revrec_policy`, `tax_regime`, раздельные строки заказа |
| Закрытие `C-01` (`lic_seat_pools`/`leases`, `SeatLeasePort` в `CommandBus`, `max_active_orgs` подсчёт, `diagnostics.rs`), `ACT-*` 1×, `hwBinding 3/5`, идемпотентный `Nonce Ratchet`, `.axtomb` / 2 аварийных rebind/год | Суточный Non-Orderly `TPM 2.0 NV`, `axioma-hw-probe` (`VMGENID` / `/dev/vmclock0`), Hot-Standby LAN Hub (PG19 streaming + `WAIT FOR LSN`), USB PKCS#11 HSM для Air-Gap, `ML-DSA-65`, `BorrowSeat`, `KioskPos`, приоритетное вытеснение | Trait `HwProbePort`, enum `TlsTrustMode`, `slot_class`/`priority_tier`, незапрет 2-й подписи в `.axlic` |
| Автономный LAN Hub (`LocalLanAuthorityAdapter`, Portable PG19 под `NT SERVICE\AiFinaHubPg`, `aifina-server` TLS 1.3 + SPKI-пиннинг `HubTlsBinding`, локальный вход, 1-клик запуск) | Паттерн `*.plex.direct` для Web-в-LAN, TUF-зеркало LAN Hub, партиционирование `lic_seat_audit_log`, True-Up/Postpaid по `peakConcurrentSeats30d` | `HubTlsBinding` отделён от `HubIdentityKey`, поле `peakConcurrentSeats30d` в Check-In |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Стенд `postgres.exe` под `NT SERVICE\AiFinaHubPg` (`pg_ctl`) + 50 конкурентных `acquire_seat` на Windows 11 (8 GB RAM):** подтвердить старт службы без `LocalSystem`, `0` deadlocks и `p99 < 500 ms` (`W1-M3`).
2. **Flutter 3.47+ `SecurityContext(withTrustedRoots: false)` SPKI-пиннинг `HubTlsBinding` на Win/macOS/Linux:** подтвердить mTLS/TLS без установки Root CA в ОС и переживание смены DHCP IP (`W1-M3`).
3. **Юридическое заключение по налогообложению `addon:ai_subscription` + `addon:ai_metered` (ст. 149 НК РФ vs НДС 22%):** запрос в Минфин / налоговый аудит до коммерческого биллинга ИИ (`B3`/`W2-01`).
4. **Linux `/dev/vmclock0` на Proxmox 9 / ESXi / Hyper-V (только для `W2-01`):** подтвердить, что vMotion меняет только `disruption_marker`, а snapshot revert меняет `vm_generation_counter`.
