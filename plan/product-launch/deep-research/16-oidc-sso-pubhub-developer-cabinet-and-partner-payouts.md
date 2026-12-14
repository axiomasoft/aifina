# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Identity/SSO Security & Marketplace Economy Architect, проектировавший промышленные **OAuth 2.1 / OIDC / Ed25519 JWT+JWKS** системы для гибридных экосистем (Web-поддомены + Native Desktop/Mobile PKCE + Rust/PHP бэкенды) и **двусторонние экосистемы разработчиков/партнёров** уровня **Atlassian Marketplace / JetBrains Marketplace / 1С:Франчайзи** с юридически и налогово корректными выплатами в РФ (**Merchant of Record [MoR]**, **422-ФЗ НПД**, ИП, ООО, удержания clawback).

Провести предельно глубокое инженерно-правовое исследование по теме **«Production OIDC/Ed25519 SSO (`portal-kit → aifina-api / FlexCRM / Flutter Desktop`), единый профиль "Покупатель + Разработчик", стык общего `PubHub` с живым `aifina-reghub` и экономика/выплаты партнёрам в `billium-rust`»** для экосистемы **Axioma**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-07` (часть AuthN/SSO и Marketplace Economy) и вех `W1-M2` / `W1-M8` / `W2-07`, закрыв следующие развилки и коллизии:
1. **`C-06` — Замена тестового in-memory `bearer_sessions` в `crates/aifina-api/src/middleware/authentication.rs` на production OIDC/Ed25519 SSO:** сейчас `aifina-server` вообще не имеет OIDC/JWKS верификатора и `/auth/login` (проверяет токены только по тестовой in-memory `HashMap`!). Нужно спроектировать **единый production-протокол входа** для:
   - Web Cloud (`portal.aifina.ru → <slug>.aifina.ru` с полной защитой от кражи куки через XSS с соседнего клиентского поддомена!);
   - Native Flutter Desktop & Mobile (`apps/aifina-client` через OAuth 2.1 PKCE + loopback/custom scheme + `OsSecretStorePort`);
   - Внутренней верификации в Rust (`aifina-api`: Ed25519 JWT + JWKS с ротацией `kid`, мгновенный отзыв `< 1с` по `staff_epoch`/`membership_revoked`, стык с `HumanActorProof` step-up MFA/WebAuthn для платежей и УКЭП!).
2. **`DF-24` — Единый профиль «Покупатель + Разработчик», дедупликация `PubHub` vs `aifina-reghub` и партнёрская/маркетплейс-монетизация:**
   - как один человек в одном портале переключается между «Мои программы» и «Кабинет разработчика» (публикует модули для AiFina, FlexCRM, AiResto через единый `PubHub`) при строгой изоляции прав `AzGuard`;
   - как чисто разделить ответственность между существующим Rust-крейтом **`aifina-reghub`** (`10` таблиц + MoR-движок + 4-барьерный Kill-Switch + `af_cap_`) и общим кросс-продуктовым **`PubHub`** (`packages/pubhub/plan/`), чтобы **не построить два параллельных маркетплейса**;
   - как устроены **2 потока монетизации партнёров через `billium-rust`**: (а) продажи модулей разработчиков в `PubHub` (MoR, `0%` до 1 млн ₽ / `15%` свыше, НДС комиссии, холд на возвраты/clawback, выплаты ООО/ИП/НПД с проверкой чеков ФНС) и (б) реферальная/франчайзи-программа внедренцев (привёл клиента → процент с подписки).

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина экосистемы Axioma на **2026-12-14**.

## 1. Живое состояние AuthN, `aifina-reghub`, `PubHub` и `billium-rust` (`[EXISTING]` vs `[PLAN-ONLY]`)
- **`crates/aifina-api/src/middleware/authentication.rs` (`[STUB]`):**
  - Сейчас `Bearer` токен ищется в `ApiState::bearer_sessions: Mutex<HashMap<String, BearerSession>>` (заполняется только в тестах). Зато уже работают внешние криптопроверки `X-Sibling-Token` (Ed25519 JWS для FlexCRM) и `X-Axioma-Wire-Signature`, 9-барьерный Tower-конвейер, `PartnerStaffEpochCache` (`pg_notify('aifina_partner_invalidation')` + WS kick за `< 1с`), `HumanActorProofVerifier` (step-up для 9 `ai_forbidden` команд).
- **`crates/aifina-reghub` → `axioma_marketplace` (`[EXISTING]` домен + схема, `[STUB]` API):**
  - В `aifina-schema-gen/src/reghub_tables.rs` уже сгенерированы 10 таблиц (`reghub_package_catalog`, `reghub_package_release`, `plg_module_epoch`, `reghub_vendor_tax_profiles`, `reghub_org_installation`, `work_step_log`, `reghub_mor_order_ledger`, `reghub_fee_layer`, `reghub_vendor_settlement`, `reghub_payout_holdback`).
  - В `aifina-api/src/routes/reghub.rs` работают `af_cap_` mint/verify и Kill-Switch `plg_module_epoch` (хотя `CapabilityTokenStore` сейчас in-memory `Mutex<Vec>` — нужно перевести на БД/Redis!).
  - **Но у MoR/выплат/модерации/установок в `aifina-reghub` 0 HTTP-роутов и 0 SQL-адаптеров!**
- **`packages/pubhub/plan/` (`[PLAN-ONLY]`, 10.12.2026):**
  - Уже спроектирован **общий сервис `PubHub`** для **FlexCRM, AiFina, FlexCMS (+ AiResto)**: собственные таблицы `principals`, `external_identities(issuer, subject)`, `vendors`, `vendor_members`, `listings`, `releases`, `release_targets`, `compatibility`, `submissions`, `builds`, `artifacts`, `review_cases`, `revocations`, `installations`, `grants`, `delivery_operations`, `host_receipts`. Портал добавляет 5 проекционных таблиц (`pubhub_identity_links`, `pubhub_vendor_links`, `pubhub_host_bindings`, `pubhub_catalog_projection`, `pubhub_sync_positions`).
- **`packages/billium-rust` (`[EXISTING]` + `bridges/billium-laravel`):**
  - Уже поддерживает multi-seller, версионированные ступенчатые тиры (`billium_rating_price_tier` для `0%` до 1 млн ₽ / `15%` свыше), инвойсы, возвраты/кредит-ноты и фискализацию.

## 2. Незыблемые законы безопасности и права (L0)
1. **Запрет wildcard-кук `.aifina.ru`:** сессионная кука портала `portal.aifina.ru` обязана иметь `HostOnly` (`__Host-`), `HttpOnly`, `Secure`, `SameSite=Lax`, чтобы XSS на любом клиентском поддомене `evil-client.aifina.ru` или стороннем плагине физически не мог украсть или подменить глобальную сессию!
2. **Неприкосновенность `HumanActorProof`:** обычный SSO JWT никогда не даёт права подписать банковскую платёжку или декларацию ФНС — критичные операции обязаны требовать свежего step-up подтверждения (WebAuthn/Passkey/TOTP/SMS) с привязкой к конкретному `action_hash` и коротким TTL (`<= 120s`).
3. **Запрет конфликта интересов и 0 утечки клиентских данных в кабинет разработчика:** разработчик видит агрегаты установок и выручки, но **никогда** — ИНН, ФИО, названия компаний или финансовые записи покупателей. Модератор не может одобрить собственный релиз.
4. **Точность денег и налоговая чистота РФ (2026):** `0 float`, строгий учёт НДС комиссии (22% в 2026 по 425-ФЗ!), обязательная верификация статуса НПД (самозанятого по 422-ФЗ) и чеков ФНС перед выплатой во избежание переквалификации и доначисления НДФЛ/взносов!

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Доменная структура PHP-пакета `portal-kit` и разделение `portal-kit` vs `aifina_cp` — в **`DR-14`**.
- Облачный Provisioning БД/Docker и Edge Proxy — в **`DR-15`**.
- Внутренний процесс модерации/сборки `PubHub` уже детально разобран в `packages/pubhub/plan/` — здесь фокусируемся на **SSO-связке, границе `PubHub` vs `aifina-reghub` и финансово-правовой механике выплат через `billium-rust`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерно-правовой разбор (актуальность на **конец 2026**!):
1. **OAuth 2.1 (RFC 9700 / draft-ietf-oauth-v2-1), OpenID Connect Core 1.0, RFC 8037 (EdDSA/Ed25519 JWT), RFC 8252 (OAuth for Native Apps — PKCE + loopback `127.0.0.1:<ephemeral_port>` vs custom URI scheme `aifina://`):** лучшие практики 2026 для гибрида «Web SPA на поддоменах + Native Desktop Flutter + Stateless Rust API».
2. **BFF (Backend-for-Frontend) vs Browser-Stored Access Token vs One-Time Cross-Domain Ticket Exchange:** как Atlassian / Slack / Bitrix24 / GitHub организуют безопасный 1-клик вход с `portal.example.com` на `tenant.example.com` без wildcard cookies и без хранения долгоживущих refresh-токенов в `localStorage`!
3. **Быстрый отзыв прав при короткоживущих JWT (`< 1с`):** комбинирование короткого `access_token` (5–10 мин) + `staff_epoch` / `membership_epoch` push-инвалидации (`Redis Pub/Sub` / `pg_notify` + in-memory cache в `aifina-server`) + `WebSocket` мгновенный кик.
4. **Экономика маркетплейсов и агентские/MoR-расчёты в РФ (2026):**
   - Агентская схема (гл. 52 ГК РФ) vs Сублицензионная схема (ст. 1238 ГК РФ) vs MoR — налоговые последствия по **НДС 22% (с 2026 по 425-ФЗ)** и льготе реестра российского ПО (пп. 26 п. 2 ст. 149 НК РФ)!
   - Выплаты физическим лицам / самозанятым (422-ФЗ НПД, лимит 2.4 млн ₽/год, проверка статуса и аннулирования чека через API «Мой налог» / партнёрский шлюз) vs ИП vs ООО, резерв на возвраты (rolling holdback 14–30 дней) и clawback.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Production OIDC / Ed25519 JWT+JWKS SSO для `aifina-api`, Web и Flutter Desktop (`C-06`)
- Спроектировать **полный стек аутентификации** (выбор между встроенным OIDC-сервером в `portal-kit` на PHP vs внешним IdP вроде **Keycloak / Ory Hydra / Zitadel** — сравнить по 6 осям: RAM на 1 сервере, интеграция с `AzGuard`/`IdentityPortfolio`, поддержка Ed25519, кастомизация UI на Vue 3.5, сложность эксплуатации в Волне 1!).
- Расписать **3 точных протокола входа**:
  1. **Web Cloud (`portal.aifina.ru → romashka.aifina.ru`):** одноразовый подписанный exchange ticket (TTL `30s`, bound to `instance_id` + `pkce_challenge`) → `aifina-server` (или BFF) обменивает его на host-only `HttpOnly` cookie / короткоживущий Ed25519 JWT.
  2. **Native Flutter Desktop / Mobile (`apps/aifina-client`):** RFC 8252 (системный браузер + PKCE S256 + `127.0.0.1` loopback listener с fallback на `aifina://auth/callback`) + привязка `device_id` + хранение `refresh_token` строго в `OsSecretStorePort` (`DPAPI`/`Keychain`/`libsecret`).
  3. **Step-Up `HumanActorProof`:** как `aifina-api` инициирует свежую MFA/WebAuthn проверку для конкретной операции (напр., `action_hash = SHA256(JCS(payment_order))`) и получает короткоживущий `step_up_jwt` (`TTL 120s`, одноразовый `jti` в `auth_jti_seen`).
- Расписать **точные изменения в `crates/aifina-api/src/middleware/authentication.rs`**: структура `JwtClaimsV1` (`iss`, `sub`, `aud`, `exp`, `iat`, `jti`, `tenant_id`, `instance_id`, `org_ids`, `staff_epoch`, `policy_epoch`, `amr`), кэширование и фоновая ротация JWKS (`kid`), fail-closed поведение и сохранение тестового `InMemoryAuthVerifier` строго под `#[cfg(test)]`.
- **Обязательный артефакт:** Сравнительная таблица IdP (встроенный `portal-kit` OIDC vs Ory Hydra vs Zitadel vs Keycloak) + спецификация `JwtClaimsV1` + Mermaid `sequenceDiagram` (Web SSO + Desktop PKCE + Step-Up `HumanActorProof`).

## Блок 2. Единый профиль «Покупатель + Разработчик» и чёткое разделение `PubHub` vs `aifina-reghub` (`DF-24`)
- Спроектировать **модель ролей `AzGuard` в портале** для двуликого пользователя (Покупатель своих инстансов + Участник/Владелец студии-разработчика в `PubHub` + Партнёр-внедренец) с 0 смешиванием контекстов.
- Провести **потабличную дедупликацию `crates/aifina-reghub` (10 таблиц) vs общий `PubHub`**:
  - Что **остаётся в `aifina-reghub`** (host-side runtime: `reghub_org_installation`, `plg_module_epoch`, `work_step_log`, постоянный `af_cap_` store взамен in-memory `Mutex<Vec>`, TUF-верификатор артефакта);
  - Что **выводится из `aifina-reghub` и консолидируется в общем `PubHub` + `billium-rust`** (`reghub_package_catalog`, модерация, `reghub_mor_order_ledger`, `reghub_fee_layer`, `reghub_vendor_settlement`, `reghub_payout_holdback`, `reghub_vendor_tax_profiles` — с сохранением чистых Rust-библиотек расчёта MoR/НПД для переиспользования в `PubHub`/`billium-rust`!).
- **Обязательный артефакт:** Таблица разграничения 10 таблиц `aifina-reghub` vs `PubHub` + матрица ролей `AzGuard` в портале + Mermaid `erDiagram` связей `Identity ↔ Vendor ↔ Listing ↔ Order (Billium) ↔ Installation (Host)`.

## Блок 3. Партнёрская программа и маркетплейс-выплаты в РФ через `billium-rust` (`DF-24`)
- Спроектировать **два коммерческих потока выплат поверх `billium-rust`** (единых для AiFina, FlexCRM и AiResto!):
  1. **Поток 1 — Продажи модулей разработчиков в `PubHub`:** выбор оптимальной юридической схемы в РФ 2026 (Агентский договор vs Сублицензия MoR, учёт НДС 22% на комиссию vs освобождение лицензий ПО из реестра), ступенчатая комиссия (`0%` до `1 млн ₽` накопительно за год, `15%` свыше через `billium_rating_price_tier`), холд `reghub_payout_holdback` (14–30 дн. на возвраты), автоматический clawback при возврате/чарджбэке (LIFO по слоям `reghub_fee_layer`), проверка чека НПД для самозанятых.
  2. **Поток 2 — Реферальная / Франчайзи-программа внедренцев:** атрибуция приведённого клиента (реферальный код / партнёрский инвайт с защитой от самореферала), повторяющаяся комиссия с продлений подписок (`%` настраивается политикой в `Tariffler`/`billium-rust`), единый лицевой счёт партнёра в ЛК и акт/выплата.
- Разделить **Волну 1 (`W1-M2/M8`: production OIDC SSO + бесплатный/пилотный `PubHub` с 1-клик установкой)** и **Волну 2 (`W2-07`: боевые платные продажи MoR, автоматические выплаты ООО/ИП/НПД, реферальная программа)**.
- **Обязательный артефакт:** Таблица юридико-налогового сравнения схем в РФ (2026) + жизненный цикл выплаты разработчику с clawback (числовой пример в копейках, `0 float`!) + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **XSS на поддомене `client-a.aifina.ru`:** злоумышленник получил выполнение JS на клиентском поддомене и пытается прочитать сессию `portal.aifina.ru`, зайти в `client-b.aifina.ru` или отправить платёжку в банк.
2. **Увольнение сотрудника в портале или уход разработчика из студии `PubHub`:** у человека открыт браузер, Desktop-приложение и WebSocket-сессия — за какое время и каким механизмом обрываются его права в `aifina-server` (и запрещается публикация новых релизов в `PubHub`), даже если `access_token` ещё валиден 8 минут!
3. **Ротация ключей подписи JWT (`kid_old → kid_new`) или экстренный отзыв скомпрометированного ключа:** zero-downtime ротация JWKS в `aifina-api` (и `FlexCRM`) без массового разлогинивания живых пользователей, и мгновенная блокировка при компрометации.
4. **Самозанятый разработчик (НПД) аннулировал выданный чек через 2 дня после получения выплаты от `PubHub`:** как `NpdReceiptHoldbackReconciler` + `billium-rust` детектируют аннулирование чека, замораживают будущие выплаты, выставляют претензию/удержание и защищают оператора от налоговых штрафов.
5. **Возврат/чарджбэк покупателя за платный модуль через 20 дней, когда выплата разработчику уже ушла:** как работает отрицательный баланс / компенсация из `holdback` / будущих продаж и как отзывается `grant` в инстансе покупателя без потери его введённых данных.
6. **Офлайн-запуск Flutter Desktop после истечения `access_token`:** пользователь в поезде без интернета открывает свой локальный файл `.aifina` (`SQLite3MC`) — как разделить облачную OIDC-сессию и локальную разблокировку базы (биометрия/пароль ОС), чтобы отсутствие сети не заперло пользователя снаружи его локальной бухгалтерии!
7. **Перехват custom URI scheme `aifina://` на Windows/Linux другим установленным приложением при Desktop PKCE входе:** почему `127.0.0.1` loopback + PKCE `S256` + `state` надёжнее custom URI scheme, и как защитить обмен кода на токен.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в кросс-поддоменном OIDC SSO, объединении `PubHub`/`aifina-reghub` и налоговых расчётах маркетплейса в РФ 2026, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** OAuth 2.1 (RFC 9700 / draft), OIDC Core 1.0, RFC 8037 (EdDSA), RFC 8252 (Native Apps OAuth), RFC 7517 (JWKS), ГК РФ (гл. 52, ст. 1238), НК РФ (ст. 149 п. 2 пп. 26, 425-ФЗ НДС 22% 2026), 422-ФЗ (НПД), актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить>]`.
3. **Точность идентификаторов:** сохранять `portal-kit`, `aifina-api`, `authentication.rs`, `bearer_sessions`, `HumanActorProof`, `PartnerStaffEpochCache`, `aifina-reghub`, `axioma_marketplace`, `plg_module_epoch`, `af_cap_`, `PubHub`, `billium-rust`, `AzGuard`, `OsSecretStorePort` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий OIDC SSO в `portal-kit` и `aifina-api`, интеграцию `PubHub` и `ADR-PL-07`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк OAuth 2.1/OIDC SSO и маркетплейс-выплат РФ (2026)`
   - `## 2. Вердикты по развилке DF-24 и коллизии C-06`
   - `## 3. Спецификация OIDC/Ed25519 SSO (`portal-kit`, `aifina-api`, Web, Flutter Desktop, Step-Up)`
   - `## 4. Дедупликация `PubHub` vs `aifina-reghub`, роли `AzGuard` и финансовые потоки `billium-rust``
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
