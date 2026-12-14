# Слой 1 (Волна 1 MVP) — Индекс 8 вех, 24 слайсов и 32 физических операций (`W1-M1 .. W1-M8`)

> **Принцип Слоя 1 (утверждён владельцем + Консилиумом 3 моделей):** Волна 1 — это **лёгкая, быстрая, вертикально-сквозная разработка**, цель которой — собрать весь программный комплекс воедино, **протестировать и утвердить все живые контракты (`J1..J5`)** и вскрыть реальные сложности ДО глубокой детализации Слоя 2 ([`wave2/WAVE2-BACKLOG.md`](../wave2/WAVE2-BACKLOG.md)).  
> **Архитектура исполнения (Smart Slicing v2.4 + 5 ретро PASS-2 + 2-й аудит Astra xH):** ровно **8 логических файлов вех** (`W1-M1..W1-M8`) = **24 логических слайса** = **32 однорепозиторные физические операции (`job_id`)**, с единым **`§5` источником гейтов** и **`§6 Shared Verification Checklist` + `Reviewer Anti-Blocker Shield`**. Полный ростер, DAG и правила запуска — в [`WAVE1-ORCHESTRATOR-AND-ROSTER.md`](../WAVE1-ORCHESTRATOR-AND-ROSTER.md), машиночитаемые реестры — [`seams.v1.json`](../seams.v1.json) и [`owner-decisions.v1.json`](../owner-decisions.v1.json).  
> **Запрет `D6-2`:** `~/projects/flexcrm` строго **READ-ONLY** (охраняется полным content-hash `flexcrm-fingerprint.sh`).

---

## 1. Единый ациклический граф исполнения (с явными межтрековыми рёбрами и Чекпоинтами A/B/C)

```mermaid
flowchart TB
    M1["W1-M1 (a,b,c / 6 jobs): Wave-0 Hygiene + erp-sdk v2 + Paritone + Tariffler/Billium/Packman [M1 GREEN]"]
    M2a["W1-M2a: portal-kit core+oidc+laravel"]
    M2b["W1-M2b: portal-kit-ui Vue 3.5"]
    M2c["W1-M2c (2 jobs): billium Quote + aifina OIDC/BFF/CP CAS"]
    M3a["W1-M3a (2 jobs): 1C Tariffs + .axlic v1.1 + Ratchet"]
    M2d["W1-M2d: Host Deployer + Dedicated PG19/Caddy + PITR"]
    M3bc["W1-M3b..c: C-01 SeatLeasePort + Autonomous LAN Hub"]
    M4a["W1-M4a (2 jobs): @themeply/flutter + Flutter 3.50.3 naked_ui + Design Lock"]
    M4bc["W1-M4b..c: 12/12 + 10 Personas + Onboarding/1C + Installers"]
    M5a["W1-M5a: Vue 3.5 Shell + F6 + Deal-Invoices"]
    M5b["W1-M5b: Vue 12/12 + AxDataGrid + SigningPort"]
    M6ab["W1-M6a..b: Enterprise WIT + configs/enterprise Vertical"]
    M6c["W1-M6c: Vibe SDK Tourism [Checkpoint C]"]
    CPA["Checkpoint A: M3c + M6b (Full J2.1..J2.4)"]
    CPB["Checkpoint B: M2d + M3c + M4c + M5b (Full J1 + J3)"]
    M7["W1-M7 (a,b,c / 4 jobs): Unified AI Budget + Dual-MCP + Multi-Chat UI"]
    M8["W1-M8 (a,b,c / 4 jobs): PubHub MVP + RegHub + Full J1..J5 [LAYER 1 GREEN]"]

    M1 --> M2a
    M1 --> M4a
    M1 --> M6ab
    M2a --> M2b
    M2a --> M2c
    M2c --> M3a
    M2b & M2c & M3a --> M2d
    M3a --> M3bc
    M4a --> M4bc
    M4a & M2c --> M5a
    M5a & M4bc & M2d --> M5b
    M6ab --> M6c
    M3bc & M6ab --> CPA
    M2d & M3bc & M4bc & M5b --> CPB
    CPA & CPB & M6c --> M7 --> M8
```

### Интеграционные контрольные точки (отделены от узких локальных слайсов!)
- **Гейт `Design Lock` (после `W1-M4a`):** визуальный sign-off владельца на 5 эталонных экранах `aifina_ui_gallery` (`0% material_ui`, Light/Dark × 44/28px, Windows Skia Gate, 6 защищённых инвариантов).
- **Чекпоинт A (`W1-M3c + W1-M6b`):** полный коммерческий/коробочный цикл `J1.4`, `J2.1..J2.4` (покупка → `.axlic` `ten_` → `conf:enterprise` → `N` мест → автономный LAN Hub → Lost-Response `J1`/`J2`).
- **Чекпоинт B (`W1-M2d + W1-M3c + W1-M4c + W1-M5b`):** полноценный `J1` (Desktop с нуля на 3 ОС) и полный `J3` (Cloud покупка → Dedicated PG19 + Caddy → OIDC BFF → Vue 3.5 Web).
- **Чекпоинт C (`W1-M6c`):** активация `conf:enterprise` и локальная сборка/валидация модуля «Туризм» через `aifina dev` + `aifina mcp dev` (`J5.1`).

---

## 2. Сводная карта 8 вех, 24 слайсов, фиксов `F1..F7` и маршрутов `J1..J5`

| Веха | Слайсы / Jobs | Трек | Закрываемые фиксы & ADR | Маршруты `J1..J5` | Главная проверяемая сложность |
|---|---|---|---|---|---|
| [`W1-M1`](W1-M1.md) | `3` / `6 jobs` | База | `F1`, `F2` (CI/OCI), Wave-0 P0 · `ADR-PL-03`, `ADR-PL-08` | Фундамент `J1..J5` | `erp-sdk` v2 (`libsqlite3-sys` 2.8.0) + `OU=G2` + Wasmtime LTS + `AGENTS.md` sync + **`Paritone`** + `Tariffler` PG19/Behavior + `billium-rust` `legacy_adopt` |
| [`W1-M2`](W1-M2.md) | `4` / `5 jobs` | Трек 1 (Portal/Cloud) | `F2`, `F3`, `C-05`, `C-06` · `ADR-PL-07` | `J1.4`, `J2.4`, `J3.1`, `J3.2` | `portal-kit` (`core`+`oidc` 0 Laravel + executable Laravel host) + `billium` Quote + Dedicated PG19/Caddy/PITR + OIDC EdDSA SSO + `aifina_cp` `p_account_id =>` CAS |
| [`W1-M3`](W1-M3.md) | `3` / `4 jobs` | Трек 1 (Licensing/LAN) | `F4`, `C-01` · `ADR-PL-01`, `ADR-PL-08` | `J1.4`, `J2.1..J2.4` | Закрытие `max_concurrent_seats` & `max_active_orgs` + `SeatLeasePort` в `PgCommandBus` + единая схема `.axlic` v1.1 + автономный LAN Hub (`NT SERVICE\AiFinaHubPg` + SPKI TLS) + Nonce Ratchet |
| [`W1-M4`](W1-M4.md) | `3` / `4 jobs` | Трек 2 (Desktop UI) | `F5` (Flutter), `DF-12`, `DF-13` · `ADR-PL-04`, `ADR-PL-05`, `ADR-PL-08` | `J1.1..J1.3`, `J2.1..J2.2`, `J3.2` | `@themeply/flutter` (`#7A7A00`, 6 protected в Rust+Dart+Vue) + Flutter 3.50.3 `WidgetsApp` + `naked_ui` (`0% material_ui`, миграция 10 живых файлов) + `ffigen` macOS + Win/macOS runners + `Design Lock` + 12/12 + 10 `PersonaId` + 1С + инсталляторы |
| [`W1-M5`](W1-M5.md) | `2` / `2 jobs` | Трек 2 (Web Vue 3.5) | `F5` (Web), `F6`, `C-03`, `OQ-03` · `ADR-PL-04`, `ADR-PL-05` | `J3.2` + шов FlexCRM | Перевод `apps/aifina-web` на Vue 3.5 + Nuxt UI v4 + `Themeply` (`0 B` table v8), `AxDataGrid` (`CAP_PX=10M`, `fetch keepalive`), Vanilla TS `<aifina-deal-invoices>`, HITL, WORM `Shift+R`, `SigningBridgePort` |
| [`W1-M6`](W1-M6.md) | `3` / `3 jobs` | Трек 3 (Enterprise) | `F7` (`configs/`) · `ADR-PL-02`, `ADR-PL-04` | `J2.1`, `J5.1` | 1 сквозная вертикаль `configs/enterprise` (`AxiomaIrBundle` + `AccumRegister`) + YAML/CEL + Rust `wasm32-wasip2` WIT + UI L1 + `aifina dev` + «Туризм» |
| [`W1-M7`](W1-M7.md) | `3` / `4 jobs` | Интеграция (AI) | `F7` (MCP), `C-04` · `ADR-PL-06` | `J3.3`, `J4.1..J4.3` | Мульти-чат (A2UI 1.0 каталог без HITL RPC) + `aifina-app-mcp` (8 discovery + app-only `commit_approved` с `approval_token`) + `aifina-cloud-mcp` + отделённый `PII Vault` + единый автомат `HELD→DISPATCHING→SETTLED` |
| [`W1-M8`](W1-M8.md) | `3` / `4 jobs` | Финал & Приёмка | `DF-24` · `ADR-PL-07` | `J5.2`, `J5.3`, **все `J1..J5`** | MVP `PubHub` + персистентный `reghub_capability_tokens` (`records` + `granted_by_module`, digest-only) + `aifina-gate.sh full --profile=wave1` + `golden_journeys_e2e` + `seams.v1.json` + актуализация `02-FLEXCRM-ADOPTION-SUMMARY.md` |

---

## 3. Обязательные сквозные проверки Волны 1 (Консилиум)

### 3.1. Единый тест потери ответа после фиксации (`Commit → потеря ответа → restart → повтор → исходная квитанция → ровно 1 эффект`)
| Маршрут | Инжектируемый отказ | Обязательный результат | Слайс проверки |
|---|---|---|---|
| **`J1`** | Активация `ACT-*` завершена на сервере, HTTP-ответ потерян + restart сервера | Повтор с `(activation_key_id, instance_id)` возвращает исходный подписанный `.axlic` (без `409 KEY_ALREADY_BOUND` и без 2-го выпуска) | `W1-M3a`, `W1-M3c`, `W1-M8c` |
| **`J2`** | Место `SeatLease` выдано, Hub перезапущен до отправки ответа | Повтор по `slot_key` выполняет `Same-Slot Takeover` (`active_seats == 1`), а старый `fencing_seq` отклоняется | `W1-M3b`, `W1-M3c`, `W1-M8c` |
| **`J3`** | Оплата принята, БД создана, сбой до записи результата / потеря ответа `Host Deployer` + restart | Повтор `HostDeployCommandV1` с тем же `(operation_id, payload_sha256)` возвращает `idempotent_replay: true`, 2-я БД не создаётся (`UNIQUE(order_line_id)`) | `W1-M2d`, `W1-M8c` |
| **`J4`** | ИИ-запрос завершён (`SETTLED`), клиент отключился + restart (в т.ч. через границу месяца) | Повтор с тем же `idempotency_key` возвращает прежнюю квитанцию и неизменную ledger delta без второго списания | `W1-M7a`, `W1-M7c`, `W1-M8c` |
| **`J5`** | Плагин «Туризм» атомарно установлен + durable outbox, рестарт отправителя до доставки `install_receipt` | Повторная доставка квитанции в `PubHub` идемпотентно закрывает операцию установки без дублей | `W1-M8a`, `W1-M8b`, `W1-M8c` |

### 3.2. Двенадцать несущих швов (машиночитаемый реестр: [`../seams.v1.json`](../seams.v1.json))
1. **Identity (`W1-M1b`):** `identifier-registry.v1` (полный список, `pord_` vs `ord_`, `lse_` vs `ail_`).
2. **Authority (`W1-M2c`):** матрица 21 таблицы `aifina_cp` + `GRANT` + 11 ревизий полномочий.
3. **Events (`W1-M1b`/`W1-M2d`):** `event_version`, `aggregate_revision`, `causation_id`, `correlation_id`, `digest`, deduplication.
4. **Money (`W1-M1b`/`W1-M2c`/`W1-M7a`):** `WireMoney { minor, currency }`, `iso4217-active.json`, явный `RoundingMode`, `carry_ticks` `Floor`.
5. **License (`W1-M3a`/`W1-M3b`):** раздельные 4 эпохи + единая схема `.axlic` v1.1 (PHP → Rust Golden).
6. **Schema Evolution (`W1-M1b`/`W1-M4c`):** `min_reader_version`, `min_writer_version`, `ax_schema_fingerprint()`, `baseline`, `release-compatibility.json`, N-1 rollback.
7. **Offline (`W1-M3b`/`W1-M4b`):** `command_id`, локальная квитанция, повтор, `row_version`, `sync_class`, `axioma_ref_tombstone`.
8. **Execution (`W1-M3b`):** транзакционный допуск `PgCommandBus` (все ветки dispatch, включая `fencing_seq` и `placement_epoch`).
9. **Migration (`W1-M4b`):** неизменяемая идентичность 1С, `mig_3gate_recon`, нейтральная роль `MigrationSuspense` (маппинг `76.*` в `packs/ru`).
10. **Plugins (`W1-M6a`/`W1-M8b`):** `extension_ulid` vs `extension_slug`, IR/WIT digest, `reghub_capability_tokens` (digest-only + grants), `install_receipt`.
11. **AI (`W1-M7a`/`W1-M7b`):** `WireMoney` в `MetricLedger`, монотонный `Provenance`, серверный `approval_token`, immutable `billing_period` на `RESERVE`.
12. **Recovery (`W1-M2d`/`W1-M8c`):** 5-шаговый PITR E2E и критерий снятия `fenced_pitr_quarantine` поверх `cp_bump_writer_epoch_for_pitr`.
