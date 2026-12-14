# ADR-PL-07: Конвейер порталов `axiomasoft/portal-kit`, Облачный Provisioning, OIDC Ed25519 SSO и единый `PubHub`

> **Статус:** `ACCEPTED` (Синтез `DR-14 + DR-15 + DR-16`, глубокий арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-22`, `DF-23`, `DF-24`, `C-05`, `C-06`  
> **Связанные швы:** `DR-05 ↔ DR-14`, `DR-14 ↔ DR-15 ↔ DR-16`  
> **Целевые вехи:** Слой 1 (`W1-M2`, `W1-M8`) · Слой 2 (`W2-07`, `W2-08`, `W2-09`)

---

## 1. Контекст и принятый вердикт

Нужен переиспользуемый конвейер порталов для **AiFina**, **FlexCRM** (PHP 8.6 без Laravel, `conflict: { laravel/framework: * }`, правило `S21`, read-only сейчас) и **AiResto**, который заменит пустые legacy-папки (`apps/control-plane`, `apps/regcloud-publisher`) и тестовый in-memory `bearer_sessions` в `aifina-api/src/middleware/authentication.rs:55`, не создавая split-brain с живым **21-табличным** `aifina_cp` и не дублируя единый кросс-продуктовый `PubHub`.

### Принятые решения
1. **Четырёхпакетный разрез `axiomasoft/portal-kit` без конфликта с FlexCRM (`DF-22`, `C-05`):**
   - Отдельные брендовые порталы (`portal.aifina.ru`, `flex1.ru`, `portal.airesto.ru`) на общем коде + единый Axioma ID SSO + 152-ФЗ JIT Consent Gate (`prt_consent_artifacts` с `operator_inn`).
   - 4 независимых пакета по 4-слойному DAG `packman`:
     1. **`axiomasoft/portal-kit-core`** (Layer 1, PHP `>=8.4 <8.7`, `0%` Laravel/Illuminate, SPI `ProductPortalProfile`, 9 коммерческих доменов, 5 инвариантов FlexCRM: мультистрочная корзина, pre-reserved immutable `instance_id`, `UNIQUE (origin_order_line_id)`, смена поддомена без смены `instance_id`, `S21: Load zero vendor migrations` через `paritone-migrations.v1`).
     2. **`axiomasoft/portal-kit-oidc`** (Layer 1.5, чистый PHP, 0 Laravel): Auth Code + PKCE S256 + `id_token` EdDSA (`lcobucci/jwt ^5.7` + `ext-sodium`) + JWKS + discovery. **Арбитраж Opus 5.5:** `league/oauth2-server` реализует только OAuth 2 (без OIDC `id_token`/`nonce`/discovery) и ожидает OpenSSL PEM в `CryptKey` vs raw sodium для EdDSA → оформить минимальный ADR-блок на OIDC-надстройку (в W1 без `webauthn-lib`), а `ZeroLaravelGate` обязан проверять **весь транзитивный `composer.lock` (`composer why illuminate/*`)**!
     3. **`axiomasoft/portal-kit-laravel`** (Layer 2, Laravel `^13.44`, 4 `ServiceProvider <= 80 LOC` каждый, `0` вызовов `loadMigrationsFrom`; Filament 5 админка перенесена в W2!).
     4. **`@axiomasoft/portal-kit-ui`** (Vue 3.5 + Nuxt UI v4 + Tailwind v4 + `Themeply` `[data-brand]`, OpenAPI 3.1 + RFC 9457).
   - **Канонические идентификаторы (`identifier-registry.v1`, закрытие `P0-01`):** `ten_` = Tenant / `.axlic.accountId` (живой `state_cp.rs:339`), `acc_` = Бухгалтерский счёт (`ulid.rs:15`), `pac_` = Портальный коммерческий аккаунт, `inst_` = Инстанс, `org_` = Организация, `usr_` = Пользователь, `dom_` = Домен (`prt_domains`, унифицировано!), `op_` = Операция деплоя. (`acc_<16hex>` допустим строго внутри `FlexCrmProfile`!)

2. **Реальная матрица владения `portal-kit` ↔ 21-табличный `aifina_cp` (`C-05`, закрытие `P0-02` и `P0-03`!):**
   - Вместо ложного упрощения «5 RO-проекций» фиксируется **Матрица владения полями и командами** для всех 21 живых таблиц `aifina_cp` (включая 4 таблицы `0005_cp_partners.sql`: `cp_partner_staff_revocation_log`, `cp_partner_handover_outbox`, `cp_handover_tariffler_snapshot`, `cp_partner_delegation`):
     - **Портал (`portal-kit`)** владеет коммерческими намерениями (заказы, тарифные ревизии, подписки, инстансы, поддомены, выпуск `.axlic`).
     - **`aifina_cp` (Rust/PG)** владеет применёнными правами (`cp_account_entitlement`), runtime-состоянием, резервами/списаниями ИИ, размещением (`cp_tenant_placement`), `RuntimeAuthority` (`cp_runtime_authority_ledger`) и партнёрским handover (`cp_partner_handover_outbox`).
   - **Фикс `cp_apply_entitlement_envelope` (живая 26-парам. функция `0004_cp_licensing.sql:159-185`):** вызывать строго с **named notation по точным именам аргументов (`p_account_id => $1, p_scope_key => $2, p_instance_id => $3, ..., p_envelope_seq => ..., p_tariffler_policy_epoch => ...` — НЕ выдуманный `p_tenant_id`!)** из PHP и Rust; добавить миграцию создания роли `cp_entitlement_applier` с переносом `EXECUTE` (вместо живого `aifina_cp_runtime`); закрыть гонку первой вставки через `FOR UPDATE` строки аккаунта/scope и развести `account_policy_epoch` / `instance_envelope_seq` (`ADR-PL-01`); `CursorReconciler` использует watermark по **`pg_snapshot_xmin(pg_current_snapshot())` (`xid8`)** с тестом перестановки конкурентных коммитов!

3. **Облачный Provisioning и строгий порядок Саги (`DF-23`, закрытие `P0-07` + анти-водопад W1!):**
   - **Строгий порядок Саги (закрывает потерю outbox при `0004_cp_licensing.sql:321`!):**
     `PAYMENT_CONFIRMED → INSTANCE_RESERVED → DATABASE_READY → PLACEMENT_COMMITTED → ENTITLEMENT_APPLIED → RUNTIME_ADMITTED → ROUTE_READY → READY`.
     Обязательная повторная доставка актуального snapshot при появлении нового placement; кнопка «Открыть AiFina» появляется **только после реального read/write admission** (а не просто `200 /healthz`).
   - **Слой 1 (Волна 1 MVP `W1-M2`) — Лёгкий рабочий Dedicated Stack (арбитраж Astra xH + Opus 5.5):**
     - На 1 сервере `64 GiB / 16 vCPU` РФ запускаем **1 рабочий `dedicated_stack` профиль** (`tenant-postgres` выделенная PG19 БД + Docker-контейнер `aifina-server` [1–2 реплики] + подписанный Rust `Host Deployer Agent` с продукт-агностичными лейблами `axioma.*` + `Caddy >= 2.11.9` wildcard DNS-01 `*.aifina.ru` + `pgBackRest >= 2.60.1` с проверенным **PITR E2E-тестом**!). Это на 100% доказывает `J3.1..J3.3` без тройной перегрузки `W1-M2`!
     - **Обязательные несущие швы в W1:** таблица `org_placement` с проверкой `placement_epoch` в `CommandBus` (на каждой записи!), строгая дисциплина `set_config('axioma.*', $v, true)` внутри транзакции (+ CI-линтер запрета `SET axioma.` без `LOCAL`), `prt_hosts` (1 запись `host-01`), `prt_domains`, контейнерный `aifina-parser-sandbox` на **`--network=none` + Landlock LSM + seccomp** (без вложенного `bwrap`).
   - **Слой 2 (Волна 2 `W2-09`):** промышленный **2-ярусный гибрид** (Ярус 1 `shared_pod` 450–600 SMB на 6 репликах + Yandex Odyssey `1.5.2+` с 2 пулами OLTP/отчёты + изоляция сбойной орг при старте; Ярус 2 `dedicated_stack` из `prt_db_pool` `<5ms` + `OnlineOrgMover` 4с + единый edge-роутер за Caddy + On-Demand TLS для кастомных доменов + 2..N узлов по WireGuard).

4. **Production OIDC/Ed25519 SSO (`C-06`, закрытие распределённых эпох `sessions.rs:217`!):**
   - `bearer_sessions` в `authentication.rs` выносится строго под `#[cfg(test)]`. В prod — `Ed25519JwksVerifier` (`ArcSwap<JwksKeyRing>`, переиспользуем `ed25519-dalek` без лишних crate-конфликтов, single-flight refresh с rate-limit против kid-flood, пропуск неизвестных `kty` для PQC).
   - **Распределённые `policy_epoch` / `staff_epoch` (арбитраж Opus 5.5 + Astra xH):** выносим из локального `sessions.rs` в общий PG/Redis + **отдельное direct-подключение `LISTEN`** на каждую реплику (в обход transaction pooler!). Храним эпоху как пару **`(generation, counter)`** (`generation` инкрементируется при каждом restore БД — исключает «воскрешение» уволенных!). Правило проверки: `token.epoch < cached` → `401`; `token.epoch > cached` → single-flight refresh (fail-closed `503`), затем принять если `token.epoch >= current` (устраняет шторм ложных 401 от live `!=`!).
   - **3 протокола входа:**
     - *Web Cloud:* строго **BFF (RFC 10017)** (`__Host-af_sess`, 0 токенов в JS, ASCII-парсер `Cookie`, при **двух** `__Host-af_sess` → сразу `400`, на мутациях строго **`Sec-Fetch-Site: same-origin` + точный `Origin` + `X-Axioma-CSRF`**; НЕ подавать `aifina.ru` в PSL!).
     - *Flutter Desktop:* строго **RFC 8252 loopback PKCE** (`http://127.0.0.1:<port>/callback`, проверка redirect с игнорированием порта только для loopback, **0 `aifina://` на Desktop!**), криптографическая развязка OIDC от ключа `SQLite3MC` (`vault_dek`).
     - *Step-Up `HumanActorProof`:* RFC 9470 + явная бизнес-привязка к `(action_command, document_digest, principal, org_id, WireMoney { minor, currency })` через **`serde_json_canonicalizer =0.4.1`** (**0 `serde_jcs`!**) + одноразовый `jti` в `auth_jti_seen`. В W1 — `max_age=0` + `acr` повторная аутентификация/OTP; WebAuthn/Passkeys — в W2 (запрет SMS OTP для выплат и крупных платёжек!).

5. **Единый `PubHub` vs `aifina-reghub` Host Runtime (`DF-24`):**
   - Единый `principal_id` с изолированными контекстами `AzGuard` (`buyer`, `vendor`, `moderator`, `partner`), SQL SoD против self-approve, `0` buyer PII у разработчиков.
   - **Слой 1 (`W1-M8`):** минимальный кросс-продуктовый `PubHub` (загрузка `.afpkg`, автопроверка `aifina check`, модерация, подписанный релиз + `grant`, установка в AiFina с `install_receipt` и отзывом). Существующий `aifina-reghub` **не перестраивается массово в W1** — добавляется персистентная таблица `reghub_capability_tokens` взамен in-memory `Mutex<Vec>` и интеграция приёма релизов от `PubHub` (вывод 7 коммерческих таблиц и перенос `axioma-mor-core` LIFO / Smart Dual-Track сублицензия vs агент ФФД 1.2 / запрет НПД в агентской рефералке Потока 2 — в `W2-07`!).

### Отвергнутые альтернативы
- *Единый мега-портал `axioma.ru` со слиянием БД ПДн* (риск 152-ФЗ/420-ФЗ, конфликт с FlexCRM).
- *Монолитный `portal-kit` с зависимостью от `laravel/framework`* (UNSAT в Composer FlexCRM).
- *Внешние IdP (Keycloak / Zitadel)* в Волне 1–2 (1.25–2 GiB RAM, AGPL, CVE alg confusion).
- *Запрещённый `serde_jcs`* в `HumanActorProof` и *SMS OTP* для выплат.
- *Включение в `W1-M2` одновременно 6 реплик Shared Pod + Odyssey + `OnlineOrgMover` + WebAuthn + Filament + SSF/CAEP* (тройная перегрузка MVP).

---

## 2. Фиксированные контракты

```mermaid
flowchart LR
    U["Buyer / Dev"] -->|"Vue 3.5 SPA"| PK["portal-kit (core + oidc + laravel)"]
    PK -->|"Draft/Accept Quote"| BIL["billium-rust"]
    PK -->|"HostDeployCommandV1 (Ed25519)"| HD["Host Deployer Agent"]
    HD -->|"1. DB + 2. Placement + 3. Entitlement + 4. Route"| AF["Dedicated AiFina Stack (PG19 + Caddy)"]
    PK -->|"26-param cp_apply_entitlement_envelope (p_x =>)"| CP["aifina_cp (21 live tables)"]
    AF -->|"JWKS + (gen, ctr) epoch + Direct LISTEN"| PK
    PK -->|"Vendor / Catalog"| PUB["PubHub (W1 MVP -> W2 MoR)"]
```

- **`prt_domains` (единая таблица):** `domain_id` (`dom_01J...`), `fqdn CITEXT UNIQUE`, `tenant_id` (`ten_01J...`), `instance_id` (`inst_01J...`), `product_code`, `domain_type ('managed_subdomain'|'custom_whitelabel')`, `status ('reserved'|'active'|'alias'|'quarantined')`, `route_revision`, `target_host_id`, `alias_expires_at`, `quarantine_until`, `dns_verified_at`.
- **Инвариант `HostDeployCommandV1`:** образ строго по SHA-256 + `release_allowlist.json`, `65532:65532`, `read_only`, `cap_drop ALL`, `no-new-privileges`, SQLite WAL журнал `(operation_id, payload_sha256)` для идемпотентного реплея при потере ответа (`J3`).

---

## 3. Критичные edge cases (детерминированные решения)
1. **Повтор вебхука оплаты или потеря ответа после `CREATE DATABASE` (`J3`):** `UNIQUE (order_line_id)` + идемпотентный повтор `HostDeployCommandV1` с тем же `operation_id` возвращает `HostDeployReceiptV1 (idempotent_replay: true)` без 2-й БД.
2. **Применение `.axlic` раньше `cp_tenant_placement` (`P0-07`):** исключено строгим порядком саги (`PLACEMENT_COMMITTED → ENTITLEMENT_APPLIED`) + триггер повторной доставки при новом placement.
3. **XSS / Cookie Tossing между поддоменами `*.aifina.ru`:** `__Host-af_sess` + `400` на 2 одноимённых куки + `Sec-Fetch-Site: same-origin` + `Origin` + `X-Axioma-CSRF` + Step-Up `HumanActorProof`.
4. **Restore БД `aifina_cp` из бэкапа (`PITR E2E` — полный 5-шаговый критерий выхода из `fenced_pitr_quarantine` поверх `0003_cp_migration_cutover_cas_and_authority.sql:235-265`):** (1) получение подтверждённого watermark из внешнего источника, пережившего restore; (2) bump `expected_writer_epoch` (`cp_bump_writer_epoch_for_pitr`) и `generation` в `(generation, counter)` для `policy_epoch`/`staff_epoch`; (3) сверка платежей, активаций, AI settlement, доставок и grants; (4) подтверждение `401` на отозванных сессиях и `0` повторных финансовых/банковских эффектов; (5) явное условие снятия `fenced_pitr_quarantine` только после зелёной сверки! (`W1-M2d` доказывает платежи/сессии, `W1-M8c` — полный цикл с AI `SETTLE`!).
5. **Простой `portal.aifina.ru` на 2 ч:** кэш JWKS `>= 24 ч` и локальный `cp_account_entitlement` позволяют работающим инстансам обслуживать клиентов без синхронных вызовов в портал.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M2`, `W1-M8`) | Слой 2 — Волна 2 (`W2-07`, `W2-08`, `W2-09`) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| `portal-kit-core` + минимальный `portal-kit-oidc` + `portal-kit-laravel` (без Filament) + Vue 3.5 базовый ЛК (6 экранов, 152-ФЗ JIT Consent) | Filament 5 админка, `WebAuthn`/Passkeys, OpenID SSF/CAEP, `FlexCrmProfile` (`flex1.ru`), `AiRestoProfile`, White-Label порталы бухфирм, хаб `my.axioma.ru` | `ProductPortalProfile` SPI, `ZeroLaravelGate` (транзитивный `composer.lock`), `prt_consent_artifacts` |
| Dedicated Cloud Stack (1 сервер, 1–2 реплики `aifina-server`, `Host Deployer`, Caddy wildcard DNS-01, `pgBackRest` + PITR E2E), распределённый `(gen, ctr)` epoch + direct `LISTEN`, BFF + Loopback PKCE + Step-Up `max_age=0` | 2-ярусный гибрид (`shared_pod` 6 реплик + Odyssey 2 пула + `prt_db_pool` + `OnlineOrgMover`), On-Demand TLS кастомных доменов, Multi-Node WireGuard + HA Caddy, `*.aifina.cloud` | `org_placement` + `placement_epoch` в `CommandBus`, `SET LOCAL` lint, `prt_hosts`, `prt_domains`, пропуск неизвестных `kty` |
| `PubHub` MVP (публикация, модерация, SoD, TUF, установка с `install_receipt` и отзывом) + `reghub_capability_tokens` в БД | Платный MoR (`axioma-mor-core`, Smart Dual-Track, LIFO clawback, НПД шлюз, партнёрка Поток 2 только ООО/ИП), вывод 7 таблиц из `aifina-reghub`, 289-ФЗ ПЦП | Контракты `deliveries`/`install_receipts`, журнал оснований модерации 289-ФЗ |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Composer SAT + транзитивный `ZeroLaravelGate` (`composer why illuminate/*`) для `portal-kit-core` + `portal-kit-oidc` под PHP 8.6 + `conflict: { laravel/framework: "*" }` (`W1-M2`).**
2. **Кросс-тест PHP `lcobucci/jwt ^5.7` EdDSA ↔ Rust `Ed25519JwksVerifier` + негативные тесты HS256/RS256/none/неизвестный `kty` (`W1-M2`).**
3. **PITR E2E репетиция `pgBackRest` (`W1-M2`):** восстановить снимок до оплаты/settlement и подтвердить `0` повторных финансовых эффектов и `0` воскрешения отозванных сессий.
4. **Аудит прямых записей в 21 таблицу `aifina_cp` и `Odyssey 1.5.2 + sqlx 0.9` стресс-тест (`W2-09` перед включением Shared Pod).**
