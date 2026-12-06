# AiFina 2.0 — исполнение 89 карточек и промпт запуска

Для старта из корня AiFina используйте §4 и §5. Выберите профиль `m1-core` (65 карточек, фазы 00–08) или `full` (89 карточек, фазы 00–12, по умолчанию). Граф, назначения и ссылки на задачи приведены в §2. Внутри профиля действуют контрольные точки M0.5 после P6.5 и P7.8. [**Архитектурный оверрайд 2.0**](00-ARCHITECTURE-OVERRIDE.md) · [Дорожная карта](05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md) · [ADR-075](decisions/10-ecosystem-reghub-verification-and-swarm.md) · [Реестр аудита](AUDIT-CLOSURE-LEDGER.md)

> **Обязательный приоритет (`Precedence Law`):** для всех карточек начиная с `P1.5` действует мастер-оверрайд [`00-ARCHITECTURE-OVERRIDE.md`](00-ARCHITECTURE-OVERRIDE.md) (Thick Unified Rust Core + Thin Flutter Desktop/Mobile + Thin React 19 Web + Native `flutter_rust_bridge` v2 / HTTPS Cloud + Управляемые формы 2.0 + Reuse First + Universal `tax`/`packs/ru`). `Stage 0` транслирует старые Dart-серверные пути карточек `P2..P12` по таблице оверрайда; ревьюеру запрещено ставить Blocker/Major за отклонение от устаревших Dart-серверных путей карточки, если реализация следует `00-ARCHITECTURE-OVERRIDE.md` и принятому `Stage 0 Brief`. Карточки `P2..P12` актуализируются по принципу Just-In-Time (по одной фазе перед её стартом).

## 1. Назначения и границы полномочий

| Роль | Модель | Результат |
|---|---|---|
| Супервизор (Оркестратор) | **`agy/gemini-4-neon-low`** *(ультра-тонкий диспетчер, минимальный вывод в чат, свежий контекст)* | Выбирает готовую ветвь DAG, сохраняет pin репозитория, делегирует код/ревью, не читает исходники/спеки/длинные логи в свой контекст, пишет в чат строго 1–3 строки статуса на этап, ведёт `PROGRESS.md` и запускает RCA при отказе R2. |
| Context Scout | `agy/gemini-4-hydrogen-low` | Read-only бриф до Stage 1 (включая проверку `materials/<P_ID>/` и реальных путей/сигнатур). Если одного прохода мало, Hydrogen Medium уточняет конкретную сигнатуру или зависимость. |
| Executor | **Antigravity** (`Hydrogen` основной / `Neon High` на критичных узлах по §2; **`Carbon` и `Neon XHigh` в Stage 1 не используются**) | Благодаря `specs/v2/01..08` и `38` папкам `materials/<P_ID>/` **~72% активных карточек (`56/78`)** быстро и механически собирает **Hydrogen (`high`/`medium`)**. **Neon High (`22/78`)** получает только узлы с `unsafe`/C-FFI/криптографией/песочницами/RLS/ядром ГК/VOPR/релиз-гейтами. **`Neon XHigh`** зарезервирован строго для эскалации **Round 3 Recovery** после RCA. |
| Primary Reviewer | `codex/gpt-6.2-astra` (`medium`/`high`) и в ряде карточек `agy/gemini-4-carbon-medium` по §2 | Независимая read-only рецензия на каждый кандидат; семейство/провайдер всегда отличается от автора. При повторном ревью после фикса (Round 2 / дельта) **effort всегда понижается до `low`** (практика FlexCRM для экономии квот и времени). |
| Второй подписант | `agy/gemini-4-carbon-medium (:ro)` | На P8.7, P12.6 и отдельно разрешённых `statutory_corpus_update` два независимых `APPROVED` от `codex/gpt-6.2-astra (xhigh)` и `agy/gemini-4-carbon-medium` на одинаковые SHA и digest. Автор релизной карточки — `gemini-4-neon-high`. Каждый фикс проходит обе подписи заново. |
| Adversarial Verifier | Свежая read-only модель вне `author_history` и вне первичного ревью | Сверяет Blocker/Major с контрактом и воспроизводимым свидетельством, может подтвердить механическую правку в обычной карточке (§3). |
| Phase GREEN Auditor | Свежая read-only сессия `codex/gpt-6.2-astra` (`medium`, для фаз 02, 03, 04, 06, 08 и 12 — `high`) | После последнего принятого узла фазы проверяет её `PHASE.md`, полный фазовый гейт, доказательства и причины потери времени. |

В `author_history` попадают семейства всех авторов изменений карточки, включая фиксы, продолжение прерванной попытки и передачу задачи. При недоступности исполнителя резерв сохраняет Antigravity и ограничения будущих подписантов. Записать причину, точный selector и все SHA. Если нет независимого подписанта, зависимое слияние ждёт его по D6-4. Рецензия плана, рецензия продукта и подпись методолога по эталонным значениям имеют разные входы и квитанции.

| Профиль | Hydrogen | Neon | Carbon | Всего |
|---|---:|---:|---:|---:|
| m1-core | 44 | 21 | 0 | 65 |
| Дополнение фаз 09–12 | 17 | 7 | 0 | 24 |
| full | 61 | 28 | 0 | 89 |
| **Оставшиеся `P1.5..P12.6`** | **56** *(44 high + 12 med)* | **22** *(22 high, 0 xhigh)* | **0** | **78** |

## 2. Матрица маршрутизации и зависимостей

На старте готовы P0.1, P0.5, P0.6 и P0.7. Разные репозитории могут исполняться параллельно (`parallel <= 4`). P0.2 начинается после P0.1, P0.3 после P0.2, P0.4 ждёт P0.3 и P0.5. P1.1 ждёт P0.4, P0.6, P0.7 и GREEN фазы 00. В одном репозитории работает один писатель. Опережающее чтение можно продолжать во время исполнения и ревью. Зависимая запись в очередной карточке использует принятый commit родителя. P0.7 резервирует все четыре своих репозитория до закрытия карточки.

### Phase 00 — Выравнивание `erp-sdk`, `agentools` и пакетов экосистемы (`Zero-Workaround Upstream PRs`) · ([`PHASE.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P0.1` | [`P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.1-erp-sdk-utils-core-jcs-ulid-and-tuf-port.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.2` | [`P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.2-erp-sdk-data-authz-paired-rls-cst-and-authority.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P0.1` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.3` | [`P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.3-erp-sdk-finance-tax-multibook-storno-and-atcp-v2.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P0.2` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.4` | [`P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.4-erp-sdk-axioma-agentools-17pkg-sdk2-dsl-and-grid.md) | `packages/erp-sdk` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P0.3, P0.5` | `parallel = 1` (`erp-sdk`) | `M1` |
| `P0.5` | [`P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.5-agentools-l3-tx-executor-and-stateless-mcp-prs.md) | `packages/agentools` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.6` | [`P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.6-billium-contracts-dart-jcs-22pct-and-5b-prs.md) | `packages/billium` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |
| `P0.7` | [`P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md`](phases/phase-00-ecosystem-and-sdk-upstream-prs/P0.7-tariffler-vaulter-knowkit-proxyma-alignment-prs.md) | `packages/{tariffler,vaulter,knowkit,proxyma}` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `—` | Parallel (`P0.1, P0.5..P0.7`) | `M1` |

### Phase 01 — Монорепозиторий, Rust-каркас `crates/aifina-rs`, Хост `Relic ^2.0.1` и Anti-Decay CI · ([`PHASE.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P1.1` | [`P1.1-monorepo-workspace-manifests-and-aifina-ports.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.1-monorepo-workspace-manifests-and-aifina-ports.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P0.4, P0.6, P0.7` | `parallel = 1` | `M1` |
| `P1.2` | [`P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.2-rust-workspace-render-typst-pdfa-and-xlsx-zip64.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P1.1` | `parallel = 1` | `M1` |
| `P1.3` | [`P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.3-rust-xml-xsd-gost-cades-mchd-and-storage-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.2` | `parallel = 1` | `M1` |
| `P1.4` | [`P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.4-rust-wasm-host-olap-ffi-hooks-and-axum-sidecar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P1.3` | `parallel = 1` | `M1` |
| `P1.5` | [`P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4` | `parallel = 1` | `M1` |
| `P1.6` | [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P1.4, P1.5` | `parallel = 1` | `M1` |
| `P1.7` | [`P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md`](phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P1.5, P1.6` | `parallel = 1` | `M1` |

### Phase 02 — Мультиарендность `Tiered PG 19`, Персоны, `PII Vault`, `.axlic` и Бухфирма · ([`PHASE.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P2.1` | [`P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P1.7` | `parallel = 1` | `M1` |
| `P2.2` | [`P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P2.1` | `parallel = 1` | `M1` |
| `P2.3` | [`P2.3-online-mode-migration-4s-cutover-and-authority-fence.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.3-online-mode-migration-4s-cutover-and-authority-fence.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.4` | [`P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.4-active-persona-8roles-adaptive-sod-and-sensitive-fls.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P2.2` | `parallel = 1` | `M1` |
| `P2.5` | [`P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.5-pii-vault-152fz-crypto-shredding-and-rkn179-act.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P2.4` | `parallel = 1` | `M1` |
| `P2.6` | [`P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.6-axlic-3plane-licensing-tariffler-and-grace-readonly.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P2.4, P2.5` | `parallel = 1` | `M1` |
| `P2.7` | [`P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md`](phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/P2.7-b2b2c-partner-conveyor-radar-500db-and-oklch-brand.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P2.3, P2.5, P2.6` | `parallel = 1` | `M1` |

### Phase 03 — Метаданные и Мультикнижная Главная Книга (`Zero-Reposting Universal Journal`) · ([`PHASE.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P3.1` | [`P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.1-metadata-6primitives-gapless-num-and-16slot-guard.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P2.7` | `parallel = 1` | `M1` |
| `P3.2` | [`P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.2-coa-94n-offbalance-000ob-and-blake3-dimensions.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P3.1` | `parallel = 1` | `M1` |
| `P3.3` | [`P3.3-multibook-universal-journal-recon-bridge-and-storno.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.3-multibook-universal-journal-recon-bridge-and-storno.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.2` | `parallel = 1` | `M1` |
| `P3.4` | [`P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.4-settlement-allocation-engine-60-62-and-76av-clearing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.3` | `parallel = 1` | `M1` |
| `P3.5` | [`P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.5-5date-period-locks-pbu22-art54-and-ukd-isf-routing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.6` | [`P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.6-multimode-fx-revaluation-pbu3-363fz-and-usn-spread.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P3.4` | `parallel = 1` | `M1` |
| `P3.7` | [`P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md`](phases/phase-03-metadata-kernel-and-triple-book-gl/P3.7-month-close-dag-pbu18-3channel-and-m1-hr-lite.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.5, P3.6` | `parallel = 1` | `M1` |

### Phase 04 — Налоги РФ 2026+, `Regulatory Cloud` (`.atcp` v2), ТКС и ЕНС `68.90` · ([`PHASE.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P4.1` | [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P4.2` | [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.3` | [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.1` | `parallel = 1` | `M1` |
| `P4.4` | [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P4.2, P4.3` | `parallel = 1` | `M1` |
| `P4.5` | [`P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.5-ru-baseline-2026-atcp-pack-and-324-golden-vectors.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.4` | `parallel = 1` | `M1` |
| `P4.6` | [`P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.6-law-watch-cleanroom-pipeline-and-500profile-polygon.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.7` | [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.5` | `parallel = 1` | `M1` |
| `P4.8` | [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.6, P4.7` | `parallel = 1` | `M1` |

### Phase 05 — Банк-клиент OpenAPI, Сверка эквайринга `57.03`, Казначейство и Прогноз ДДС · ([`PHASE.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P5.1` | [`P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.1-openapi-top6-ru-banks-proxyma-gost-and-fencing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P3.7` | `parallel = 1` | `M1` |
| `P5.2` | [`P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.2-statement-dedup-4level-1c-txt-and-tainted-categorizer.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P5.1` | `parallel = 1` | `M1` |
| `P5.3` | [`P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.3-order-58n-payment-builder-and-3barrier-ai-money-ban.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.4` | [`P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.4-acquiring-sbp-5703-subset-sum-and-22pct-fee-vat.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P4.5, P5.2` | `parallel = 1` | `M1` |
| `P5.5` | [`P5.5-treasury-payment-requests-sod-and-payment-calendar.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.5-treasury-payment-requests-sod-and-payment-calendar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P5.3, P5.4` | `parallel = 1` | `M1` |
| `P5.6` | [`P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md`](phases/phase-05-open-banking-treasury-and-cash-forecast/P5.6-quantile-cash-forecast-30-90d-and-ens-tax-reserve.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P4.8, P5.5` | `parallel = 1` | `M1` |

### Phase 06 — Первичка, ЮЗЭДО (УПД `5.03`), ГОСТ УКЭП, OCR, Архив 402-ФЗ и ФСБУ Активы · ([`PHASE.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P6.1` | [`P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P4.8, P5.6` | `parallel = 1` | `M1` |
| `P6.2` | [`P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.3` | [`P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P6.2` | `parallel = 1` | `M1` |
| `P6.4` | [`P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.5` | [`P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P6.3, P6.4` | `parallel = 1` | `M1` |
| `P6.6` | [`P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.6-fsbu-6-14-26-temporal-asset-revisions-and-depreciation.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P6.1` | `parallel = 1` | `M1` |
| `P6.7` | [`P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.7-fsbu-25-lease-discounting-rou-liability-zero-float.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.6` | `parallel = 1` | `M1` |
| `P6.8` | [`P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md`](phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.5, P6.7` | `parallel = 1` | `M1` |

### Phase 07 — СКД 2.0, Двуликий UX (`AxDataGrid`), Конструктор `AiFina Studio` и Миграция из 1С · ([`PHASE.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P7.1` | [`P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P6.8` | `parallel = 1` | `M1` |
| `P7.2` | [`P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P7.1` | `parallel = 1` | `M1` |
| `P7.3` | [`P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.3-trina-grid-lean-vendor-and-axdatagrid-100k-virtualized.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P7.1` | `parallel = 1` | `M1` |
| `P7.4` | [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P7.2, P7.3` | `parallel = 1` | `M1` |
| `P7.5` | [`P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P7.4` | `parallel = 1` | `M1` |
| `P7.6` | [`P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P7.5` | `parallel = 1` | `M1` |
| `P7.7` | [`P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P7.2, P7.6` | `parallel = 1` | `M1` |
| `P7.8` | [`P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md`](phases/phase-07-skd2-dual-ux-studio-and-1c-migration/P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P7.6, P7.7` | `parallel = 1` | `M1` |

### Phase 08 — Stateless MCP `2026-07-28`, 5 AI-Агентов учёта, Air-Gap AI и **M1 Core Gate** · ([`PHASE.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P8.1` | [`P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P7.8` | `parallel = 1` | `M1` |
| `P8.2` | [`P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.1` | `parallel = 1` | `M1` |
| `P8.3` | [`P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.2` | `parallel = 1` | `M1` |
| `P8.4` | [`P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.4-ai-month-close-copilot-36checks-and-ai-cfo-whatif.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P8.3` | `parallel = 1` | `M1` |
| `P8.5` | [`P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.5-legal-rag-knowkit-r0-guard-and-art54-1-counterparty-radar.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P8.3, P8.4` | `parallel = 1` | `M1` |
| `P8.6` | [`P8.6-controllm-window-metering-and-airgap-local-ai-pack.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.6-controllm-window-metering-and-airgap-local-ai-pack.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P8.4, P8.5` | `parallel = 1` | `M1` |
| `P8.7` | [`P8.7-m1-core-qualification-harness-and-double-review-gate.md`](phases/phase-08-agentools-mcp-ai-copilots-and-airgap/P8.7-m1-core-qualification-harness-and-double-review-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (xhigh)` + `agy/gemini-4-carbon-medium (:ro)` | `P8.6` | `parallel = 1` | `M1 Gate` |

### Phase 09 — Экосистемные швы: `Billium` (`FinBridge`), `FlexCRM`, `AiResto` и `Agelto` · ([`PHASE.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P9.1` | [`P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.1-finbridge-billium-10facts-9801-quarantine-and-acc62-recon.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (high)` | `P8.7` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.2` | [`P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.2-flexcrm-sibling-token-deal-custom-element-and-skwasm.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.3` | [`P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.3-flexcrm-federated-mcp-ue-advance-lock-and-php-dart-saga.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P9.2` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.4` | [`P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.4-flexcrm-attendance-t13-dual-mode-payroll-bridge.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.3` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.5` | [`P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.5-airesto-shift-close-ttk-fsbu28-and-3b-catering-guard.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P9.1` | `parallel = 1` | `Stage 2 (M2)` |
| `P9.6` | [`P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md`](phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/P9.6-agelto-44fz-223fz-igk-treasury-and-55igk-shield.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P9.4, P9.5` | `parallel = 1` | `Stage 2 (M2)` |

### Phase 10 — Конфигурация «Торговля, Склад `FIFO/AVCO` и Селлеры WB / Ozon / Я.Маркет» · ([`PHASE.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P10.1` | [`P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.1-split-stock-cost-ledger-fifo-avco-zqc01-and-lot-lineage.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P8.7` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.2` | [`P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.2-short-positions-unbilled-60-late-tzr-dag-and-fsbu28.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P10.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.3` | [`P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.3-chestny-znak-fbo-fbs-kiz-and-rnpt-hybrid-routing.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `agy/gemini-4-carbon-medium` | `P10.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.4` | [`P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.4-wb-ozon-ym-streaming-reports-blake3-and-zero-delta51.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P10.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.5` | [`P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.5-seller-tax-2026-spp-ozon-points-and-kvo26-kvo01-split.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P10.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P10.6` | [`P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md`](phases/phase-10-conf-trade-fifo-and-marketplace-sellers/P10.6-eaeu-dual-track-mp-buyout-upd-and-fts-statform.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `codex/gpt-6.2-astra (medium)` | `P10.5` | `parallel = 1` | `Stage 2 (M3)` |

### Phase 11 — Конфигурация «Зарплата и Кадры» Stage 2 (`conf:payroll_zup` — полный ЗУП) · ([`PHASE.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P11.1` | [`P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.1-hr-core-staffing-gist-efs1-outbox-and-zero-ddl-zup-switch.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P9.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.2` | [`P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.2-displacement-matrix-retro-engine-and-tk137-advance-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P11.1` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.3` | [`P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.3-pp922-540-avg-earnings-rk-sn-2006-sedo-sfr-and-9601.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P11.2` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.4` | [`P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.4-ndfl-2026-5step-rk-sn-450k-and-sme-15pct-mrot-contributions.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P11.3` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.5` | [`P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.5-dual-key-hr-pii-vault-k3-70-summary-and-fssp-229fz.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P11.4` | `parallel = 1` | `Stage 2 (M3)` |
| `P11.6` | [`P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md`](phases/phase-11-conf-payroll-hr-zup-and-statutory/P11.6-statutory-6ndfl-rsv-psv-efs1-xsd-and-ks-qualification.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P11.5` | `parallel = 1` | `Stage 2 (M3)` |

### Phase 12 — Строительство ПБУ 2/2008, Консолидация Холдинга ВГО, `RegHub` и **M4 GA Release Gate** · ([`PHASE.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/PHASE.md))

| Task ID | Карточка задачи | Репозиторий | Context Scout | Исполнитель (`Executor`) | Независимый ревьюер (`Reviewer`) | Конкретные зависимости | Параллелизм | Профиль |
|---|---|---|---|---|---|---|---|---|
| `P12.1` | [`P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-medium` | `agy/gemini-4-carbon-medium` | `P9.6, P10.6, P11.6` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.2` | [`P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.2-conf-holding-vgo-icmr-5class-elimination-and-fifo-urp.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.3` | [`P12.3-studio-3phase-promote-to-code-module-plg-online.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.3-studio-3phase-promote-to-code-module-plg-online.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-hydrogen-high` | `codex/gpt-6.2-astra (medium)` | `P12.1` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.4` | [`P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (high)` | `P12.2, P12.3` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.5` | [`P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (medium)` | `P12.4` | `parallel = 1` | `Stage 2 (M4)` |
| `P12.6` | [`P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md`](phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md) | `aifina` | `agy/gemini-4-hydrogen-low` | `agy/gemini-4-neon-high` | `codex/gpt-6.2-astra (xhigh)` + `agy/gemini-4-carbon-medium (:ro)` | `P12.5` | `parallel = 1` | `GA Gate` |

## 3. Цикл одной карточки

### Stage 0. Опережающий бриф

1. Супервизор закрепляет редакцию карточки, SHA репозиториев и передаёт скауту §1–2 (через `python3 plan/supervisor.py scout-prompt <TASK>`). Скаут обязан включить в бриф ссылки на персональные чертежи `plan/phases/<phase>/materials/<TASK>/` (если папка существует для карточки). До P1.7 достаточно `git ls-files`, `rg -n` и адресных чтений. После принятия P1.7 в монорепозитории доступны `cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ctx -- verify-freshness|locate|slice`.
2. В брифе указать pin репозитория и hash карточки, реальные пути для Modify, родительские каталоги для Create, сигнатуры с `путь:строка`, владельца контракта, миграцию/версию, тест, cwd, команду запуска и требуемые fixtures/SDK. Обязательно прикладывать точные ссылки и имена полей из эталонных контрактов производителей (`plan/examples/schemas/*`, `plan/examples/onec-extractor/*`, `plan/examples/rust/aifina_rs_ffi.h`, интерфейсы `packages/aifina_ports` и `erp-sdk`), а также жёсткие непереопределяемые потолки (RAM, строки, байты, TTL), чтобы исполнитель не додумывал форматы. Для каждого `Unknowns` указать, влияет ли он на следующий шаг. Бюджет до 8000 выходных токенов. Пустой ответ, лог CLI, ответ без путей или со старым pin требует адресной перепроверки.
3. Перед записью сверить SHA и hash. Если поставщик API уже принят, прочитать фактические сигнатуры на новом SHA и обновить только затронутую часть брифа. Исполнитель стартует с пары «карточка + актуальный бриф» и читает необходимые фрагменты по ссылкам. Рутинные различия раскладки решает скаут по репозиторию. Открытый выбор, меняющий контракт или write set, супервизор направляет в SKM inbox с альтернативами и последствиями. Остальные готовые ветви продолжаются.

### Stage 1. Исполнение и быстрый барьер

- Супервизор создаёт отдельный worktree от принятого `BASE_SHA` (`START_SHA` в старых скриптах), фиксирует revision карточки и при необходимости pin upstream. Worker видит свой worktree, нужные пакеты, тестовые кеши и план. Контрольное состояние, исходные общие checkout и ключи выпуска остаются за пределами его mount namespace. По завершении вернуть изменённые пути, commit SHA, команды, коды возврата и отклонения. Супервизор сверяет их сам.
- Промпт Stage 1 задаёт selector/effort из строки, write set §2, шаги §3, обязательные тесты §4, команду §5 и ожидаемое свидетельство §6. Включать только относящиеся к задаче проверки первого прохода: целые копейки и явное округление, парность RLS и fail-closed, replay/idempotency до внешнего эффекта, отдельное подтверждение платежа, отсутствие продуктовых зависимостей в SDK, валидные отрицательные тесты и нулевой skip. Дополнительно закреплять **4 системных закона R1** (по ретроспективе P0.4 и P1.1–P1.4):
  1. **Сквозная проводка через боевую точку входа:** тесты обязаны проходить через реальный HTTP/WS-сервер, C11 FFI / `RustComputePort`, `bwrap`/OS-песочницу или реальный `dart analyze` плагин (а не проверять изолированный helper или обходить точку входа, теряющую поля/результаты);
  2. **Точное совпадение с контрактами производителей и стандартами:** форматы JSON/ASN.1/ZIP64/HTTP сверять напрямую с `plan/examples/*`, `aifina_rs_ffi.h`, RFC 3161/6960/8785/9457 и PKWARE APPNOTE (запрещено выдумывать альтернативный формат под собственный тест);
  3. **Жёсткие непереопределяемые потолки и fail-closed:** лимиты памяти/строк/байт/TTL/KDF задаются как жёсткие капы (`.min(HARD_CAP)` или отказ конструктора), а не мягкие дефолты; ошибки очистки (`post_return`), `NULL`-указатели и неподписанные/просроченные доказательства никогда не превращаются в `Ok`;
  4. **Каноничность `Rfc8785Jcs` на всех внешних швах:** запрещено использовать сырой `jsonEncode` на REST/FFI/Sidecar/MCP/WS/хеш-границах.
- В цикле правок запускать один связанный тест/пакет с подготовленными зависимостями. При первом обращении к стеку супервизор фиксирует исполнимый runner/version, cwd, lockfile и одно успешное выполнение на рабочем дереве. Повторно использовать кеши по версии toolchain и digest lockfile (`pub`, Cargo, Composer) и штатные test entrypoints из §5. Производные кеши держать вне коммита, контейнерные генераторы запускать с UID/GID пользователя. Проверки с PostgreSQL используют тестовую БД. Общий прогон фаз назначает `PHASE.md`.
- **Обязательный предбандловый гигиенический гейт (на R1 и на КАЖДОМ fix-раунде до коммита `CANDIDATE_SHA` и сборки `ro-bundle`):**
  - если затронут Rust (`crates/`): выполнить `cargo fmt --manifest-path crates/aifina-rs/Cargo.toml --all`, затем подтвердить `cargo fmt --manifest-path crates/aifina-rs/Cargo.toml --all -- --check` и `cargo clippy --manifest-path crates/aifina-rs/Cargo.toml --workspace --all-targets -- -D warnings`;
  - если затронут Thin Flutter (`apps/aifina-client/`): выполнить `flutter analyze --fatal-infos --fatal-warnings && flutter test`;
  - если затронут Thin React 19 Web (`apps/aifina-web/`): выполнить `npx tsc --noEmit && npm test`.
  - Сборка `ro-bundle` без зелёного предбандлового гейта и зелёного `§5` **запрещена** (исключает пустые раунды ревью вроде прежних R4..R11).
- **Запрет искусственной спешки (Anti-Rush Rule):** в промпт Stage 1 всегда включать директиву: *«Прочитай все файлы из `materials/<TASK>/` (если есть). У тебя достаточный бюджет времени — НЕ торопись, НЕ сокращай тесты `§4` и НЕ сдавай полуфабрикат; делай аккуратно до 100% зелёного `§5` с первого раза»*.
- Барьер перед ревью на запечатанном кандидате: проверить полный diff от базы, включая удаления и переименования, членство путей в §2 и условия `DO NOT TOUCH`. Если для закрытия реального бага или сквозной интеграции требуется правка lock-файла (`pubspec.lock`, `Cargo.lock`, `revision.lock.json`) или точки входа, супервизор фиксирует авторасширение `Locked Write Set` до вызова ревьюера (без остановки конвейера). Тесты исполнителя обязаны проверять **сквозной путь** через производственную точку входа, а не только изолированный guard. В `P1.1` и `P1.2` корневые манифесты сразу задают glob-паттерны (`apps/*`, `packages/*`, `modules/*` и `rust/*`). Для защиты D6-2 разрешено первоначальное создание и запечатывание эталонов в пределах §2 P4.5, далее действует read-only lock. Изменения корпуса после P4.5 оформляются отдельно как `statutory_corpus_update` с предусмотренными подписью методолога и двойным ревью. В обычной карточке изменение вектора останавливает исполнение.
- Выполнить весь применимый §5 в дочернем процессе, сохранить команду, cwd, SHA, stdout/stderr и exit. В Phase 00 и P1.1–P1.6 действует барьер конкретной карточки. В P1.7 впервые проходит собственная канарейка всех 17 линтов, далее она обязательна. На P8.7/P12.6 сначала выполнить техническую часть и собрать pre-signoff digest. Квитанции и финальная проверка §5 следуют в Stage 2. Полный `PHASE.md` для закрываемой фазы исполняется после принятия карточки.
- Для P0.* супервизор передаёт `AIFINA_PACKAGES_DIR` со структурой `<root>/<package>` в изолированных worktree/snapshot. Для проверки нейтральности SDK `$AIFINA_PACKAGES_DIR/erp-sdk` должен быть чистым Git-worktree с проверяемым HEAD и объектами базового commit `2d9604c322e0855604971210f9c59010aecc79f3`. Для продукта `AIFINA_REPO_DIR` указывает на проверяемое дерево. `AIFINA_PLAN_DIR` указывает на read-only каталог применяемой редакции `plan`. В скриптах со старыми абсолютными путями привязать эти пути к тем же деревьям через mount namespace. Прочитанный `HEAD` каждого git-worktree должен совпадать с ожидаемым SHA. Гейт запускается на чистом дереве, тесты могут создавать локальные артефакты только в копии/кеше.

**Таймауты и пульсовый контроль (НЕ душить крупные задачи коротким таймером!).** Жёсткие короткие таймауты заставляют исполнителя торопиться и бросать недоделанное, что порождает 5–11 раундов ревью. Поэтому действуют щедрые потолки и **пульсовый watchdog**:
- **Бюджеты вызова Stage 1:** **`5400 с` (90 мин)** для всех стандартных и крупных карточек (`Hydrogen Medium/High` и `Neon High`), **`7200 с` (120 мин)** для фундаментных/компиляционных/релизных карточек (`P1.5`, `P1.6`, `P7.3`, `P8.7`, `P12.5`, `P12.6`). Длительные предписанные прогоны (`cargo test`, `vopr`, `cargo-mutants`) идут отдельным незасчитываемым таймером. На scout — `480 с`, на первичное ревью — `1800/2400 с`, на дельта-ревью R2 (`low`) — `900 с`.
- **Пульс вместо слепой гильотины:** пока растут лог CLI / `git diff` или активен дочерний процесс (`cargo`, `rustc`, `flutter`, `npm`, `postgres`) — **НЕ прерывать** исполнителя! Управляемый перезапуск допускается ТОЛЬКО при реальном **`0` байт активности и отсутствии дочерних процессов в течение `900 с` (15 мин)** (`600 с` для ревью).
- **Продолжение без потерь:** при рестарте или срабатывании верхнего потолка **сохранить тот же `worktree`**, включая untracked и `git diff`, убедиться в остановке старого писателя и выдать короткий prompt «продолжи с текущего `git status` и доведи до зелёного `§5`» (или продолжить `agy --conversation <id>`). После изменения selector обновить `author_history`.

### Stage 2. Ревью на фиксированном кандидате

- Супервизор экспортирует `git archive <CANDIDATE_SHA>` в свежий пустой каталог для каждой попытки. Пакет содержит ссылку на карточку, архив без `.git`, `git diff --binary BASE_SHA CANDIDATE_SHA`, список путей, проверенные факты из брифа и результаты §5. Карточку из внешнего плана и результаты передать отдельными read-only входами. Все рецензенты читают одинаковые `CANDIDATE_SHA` и `evidence_digest`. Сохранять независимые результаты, время и идентификатор каждого подписанта. На P0.7 вместо одиночного SHA брать digest упорядоченного манифеста четырёх записей `repo/base/candidate` и давать все четыре diff.
- До вызова модели проверить из её окружения `/workspace`: исходники читаются, создание файла даёт `EROFS`, `.git` и каталог состояния отсутствуют. Исходники монтировать через `bwrap --ro-bind`. Выдать только входной пакет. Для offline workspace с `--unshare-net` транспорт к провайдеру ведёт внешний runner, которому передаются входные данные и ответ модели. Проверьте транспорт коротким read-only вызовом до выдачи первой записи. Внешний процесс CLI с доступом ко всем host checkout не удовлетворяет этой проверке.
- В Round 1 первичный рецензент проверяет diff по §6 (с обязательным учётом приоритета [`00-ARCHITECTURE-OVERRIDE.md`](00-ARCHITECTURE-OVERRIDE.md) и `Stage 0 Brief` — не отклонять код за замену устаревших Dart-серверных/FFI путей на Rust-крейты по таблице оверрайда!), открывает указанные контракт/строки, возвращает `APPROVED` или находки с локализацией, сценарием и серьёзностью. Спорный Blocker/Major получает один разбор арбитра. При исправлении находок действуют **4 жёстких правила fix-цикла**:
  1. **Исправлять класс проблемы и инвариант целиком, а не конкретный контрпример ревьюера:** запрещено лепить локальную заплатку под один вход или ослаблять валидацию (как при обходе `None` в P1.3 R2); каждый фикс обязан закрывать корневой инвариант и добавлять регрессионный тест на весь класс дефекта.
  2. **Запрет понижения `neon -> hydrogen` на алгоритмических, парсерных, криптографических, конкурентных и RLS/security фиксах:** `Hydrogen High` допустим **только** для мелких механических/форматных правок, не затрагивающих инвариант, алгоритм или криптографию (с учётом `author_history`); все правки инвариантов, криптографии, алгоритмов и любые правки на релизных карточках (`P8.7`, `P12.6`, `statutory_corpus_update`) остаются на `Neon` (без расходования Opus и Carbon).
  3. **Обязательный предбандловый гигиенический прогон перед каждым новым `CANDIDATE_SHA`:** после фикса в обязательном порядке прогоняются `cargo fmt --all -- --check` + `clippy -D warnings` (Rust), `flutter analyze --fatal-infos --fatal-warnings && flutter test` (Thin Flutter), `npx tsc --noEmit && npm test` (Thin React 19) и применимые тесты §5 до сборки `ro-bundle`.
  4. **Политика `2+1 Smart RCA Escalation` (золотая середина — 0 бесконечных R4..R11, но с правом доделать реальный косяк!):**
     - **Целевой цикл (`R1 + R2`):** `Round 1` (основной исполнитель по §2 + полное независимое ревью) → при наличии замечаний `Round 2` (delta-фикс + ревьюер с пониженным `effort=low`).
     - **Если `Round 2` НЕ прошёл (`REJECTED` / остался хотя бы один `Blocker` или системный `Major`) — ОБЯЗАТЕЛЬНЫЙ `RCA` ДО `Round 3`:** слепой повторный фикс на том же исполнителе **ЗАПРЕЩЁН**! Оркестратор запускает короткий read-only разбор причины (`RCA`) и записывает вердикт в `${AIFINA_SUPERVISOR_STATE_DIR}/plan-retrospective-log.jsonl` по 3 классам:
       - `SPEC_OR_PLAN_GAP` — обнаружен пробел/противоречие в карточке, `materials/<TASK>/` или `specs/v2`: оркестратор фиксирует точечную правку в плане/карточке (чтобы последующие карточки не наступили на ту же ошибку!), затем запускает **Round 3 Recovery** с обновлённым контрактом;
       - `MODEL_CAPABILITY_OR_CONTEXT` — задача оказалась сложнее ожидаемого или перегрузила контекст: **обязательная эскалация `Round 3 Recovery`** в чистом контексте на модель ступенью выше (**`Hydrogen → agy/gemini-4-neon-high`**, **`Neon High → agy/gemini-4-neon-xhigh`**) с подачей только diff + замечаний R2 + нарушенного инварианта;
       - `ENV_OR_GATE_FLAKINESS` — проблема тулчейна/БД/скрипта гейта: чинить среду один раз и перезапустить барьер, а не мучить код.
     - **Финальный `Round 3 Recovery` и жёсткий потолок `MAX_ROUNDS = 3`:** если на `Round 3` `blocker_count == 0` и все обязательные тесты §4/§5 зелёные — карточка принимается (теоретические/неконтрактные хвосты фиксируются в `TECH_DEBT.md` с `путь:строка` и карточкой-владельцем). Если даже после RCA + эскалации на `Round 3` остаётся `Blocker` → немедленный **`D6-1` Hard Stop** (сохранить состояние, короткий 5-строчный отчёт владельцу — **никаких R4..R11!**).
- Новому SHA нужны повторный барьер и неавторская проверка дельты. На нерелизных карточках с 1–2 локальными механическими находками допускается `CONDITIONAL_PASS_MECHANICAL`, когда арбитр подтвердил **исправленную** дельту и зелёные гейты на новом SHA. Иначе Round 2 получает прежний вердикт, diff от ранее проверенного кандидата, замечания и свежие гейты, **при этом effort рецензента на Round 2 всегда понижается до `low`** (практика FlexCRM). Целевой предел — одно полное ревью и один цикл исправления.
- Для релизов супервизор запрашивает *параллельно* два `APPROVED` (`blocker_count == 0`, `major_count == 0`, одна пара SHA/digest), затем передаёт read-only квитанции финальному верификатору и сохраняет sign-off. Квитанции не входят в digest, который сами подписывают. Текущая фаза получает GREEN после принятия её замыкающей карточки. При новом SHA обе квитанции собираются заново. Предыдущий успех, fixture вердикта или подпись методолога не закрывают модельный гейт.

### Stage 3. Слияние, рестарт и самоконтроль

Влить точный принятый commit через `git merge --ff-only` с ожидаемого базового ref. Если база сдвинулась, сверить зависимости, сформировать новый кандидат и повторить его гейты и ревью. Для P0.7 сначала проверить все четыре ref и результаты как набор. Отмечать каждый успешный fast-forward отдельно. При возобновлении допускаются только ожидаемый base (нужно влить) или approved candidate (уже влит). Третье состояние требует нового согласования. Зависимые узлы открываются только после приёмки всего набора. **Обязательная уборка диска после закрытия каждой карточки:** сразу после `APPROVED` и слияния карточки супервизор удаляет её временный `git worktree` (`git worktree remove --force`), все её архивы `ro-bundles/<TASK>-*` и временные директории тестов, оставляя только компактные логи, квитанции и `PROGRESS.md`/`handoff.md`. Исполнители также не должны оставлять временные артефакты и `target/`-мусор сверх общего кеша.

В приватном `AIFINA_SUPERVISOR_STATE_DIR` хранить baseline, `PROGRESS.md`, `handoff.md`, `logs/`, `ro-bundles/`, `candidate-manifest.json`, `changed_files.json`, `reviews/review-attempts.jsonl`, ключевые отпечатки, доказательства и `plan-retrospective-log.jsonl`. После каждой стадии записывать попытку/статус, базу, SHA, digest и следующее действие. После карточки — model/reviewer, раунды, scout/exec/gate/review/fix в секундах, перезапуски и причину ожидания. При рестарте проверить реальные refs/процессы и квитанции по SHA, продолжить с первой неподтверждённой стадии.

**Задание независимому Phase GREEN Auditor.** Проверь `PHASE.md` на принятом состоянии всех её репозиториев, полноту evidence и повторяемость гейтов. Сопоставь журнал с `first_pass >= 85%`, `round2 <= 15%`, `round3 == 0`. Назови самые долгие ожидания, просроченные брифы, повторы поиска/установки, повторные замечания и вызовы полного прогона на обычной карточке. Дай метрику до коррекции, одну точечную правку для следующей фазы и свидетельство, по которому проверить результат. Перерасход времени сам по себе не делает продуктовый гейт красным.

**Hard Stops.** D6-1 — карточка остаётся `REJECTED` с `Blocker` даже после RCA и финального эскалированного `Round 3 Recovery` (`MAX_ROUNDS = 3`, запрет R4..R11). D6-2 — пробой write set, read-only архива или защиты корпуса. D6-3 — обязательная канарейка пропустила нарушение или фазовый аудит остаётся RED после исправления. D6-4 — отсутствует допустимая пара независимых подписантов. D6-5 — сломан I1a/I1b, потеряна копейка в эталонах или не пойман обязательный мутант RLS (с P2.2 — M01..M14). На остановке сохранить артефакты, приостановить выпуск затронутого кандидата и выдать владельцу короткий 5-строчный отчёт с причиной RCA и вариантами решения. Общая компрометация границы или гейта останавливает затронутый контур целиком.

### Дисциплина свежего контекста Оркестратора (`Gemini 4 Neon Low` — Silent-Chat Protocol)

Чтобы управляющая сессия на `Neon Low` оставалась быстрой и свежей на десятки карточек подряд:
1. **Нулевой балласт в контексте:** Оркестратор **никогда** не читает исходный код репозитория, полные `specs/v2/*`, полные `materials/*` и длинные stdout-логи (`> 30` строк читать строго через `tail -n 30` или файл в `$AIFINA_SUPERVISOR_STATE_DIR/logs/`). Всё глубокое чтение делают только Scout, Executor и Reviewer.
2. **Контракт короткого ответа субагентов:** каждый субагент сохраняет свой подробный отчёт в файл (`$AIFINA_SUPERVISOR_STATE_DIR/logs/<TASK>-<stage>.md`) и возвращает оркестратору **не более 8 строк**: `STATUS`, `CANDIDATE_SHA`, `GATE_EXIT`, `BLOCKERS`, `MAJORS`, `REPORT_PATH`, `NEXT`.
3. **Минимализм в чате пользователя (1–3 строки на событие):**
   - Старт: `▶ [P1.5] START · exec=neon-high · rev=astra-med · base=<sha7>`
   - Финиш: `✓ [P1.5] DONE · R1 APPROVED · sha=<sha7> · next=P1.6`
   - Повтор/RCA: `↻ [P1.5] R2→RCA(<CLASS>) · fix=<action> · R3=<model>`
   - Hard Stop: до 6 строк (`D6-x`, причина RCA, путь к отчёту, какой выбор нужен от владельца).
   - **Запрещено** печатать в чат простыни, пересказывать код или повторять содержимое карточек. Вся история хранится на диске в `PROGRESS.md` и `handoff.md`.

## 4. Первая минута и preflight

Из корня этой редакции плана выполните проверку `preflight` (читает пути инструментов и HEAD репозиториев). После принятия `P1.7` единой проверкой монорепозитория является живой CI `tools/bin/aifina-gate.sh`.

```bash
python3 plan/supervisor.py preflight
```

При недоступности одного upstream продолжайте готовые Stage 0 ветви, отмеченные `bases`. Неудача общей проверки плана требует диагностики перед записью. Проверить `skm inbox list --project aifina --state open`, учесть решения по выбранным ветвям. На хосте управляющей сессии выбрать состояние вне всех рабочих деревьев и подготовить прямые входы четырёх скаутов. В уже идущем запуске сначала открыть сохранённые `PROGRESS.md` и `handoff.md`, сохранить историю попыток. Для каждого нового запуска или рестарта выделить отдельный каталог попытки.

```bash
set -euo pipefail
umask 077
export AIFINA_PLAN_DIR="$PWD/plan"
export AIFINA_SUPERVISOR_STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/aifina-supervisor}"
mkdir -p "$AIFINA_SUPERVISOR_STATE_DIR"/{logs,reviews,ro-bundles,integration}
attempt_dir=$(mktemp -d "$AIFINA_SUPERVISOR_STATE_DIR/logs/launch.XXXXXXXX")
for task in P0.1 P0.5 P0.6 P0.7; do
  if python3 plan/supervisor.py scout-prompt "$task" > "$attempt_dir/$task.prompt"; then
    echo "$task scout input ready"
  else
    echo "$task missing input" >&2
  fi
done
agy models > "$attempt_dir/agy-models.txt"
```

Сопоставить результаты `agy models` с точными selectors §2, где `agy/` обозначает провайдера и в `--model` опускается. На хосте запуска 04.12.2026 список содержал Hydrogen/Neon low, medium, high и xhigh, Carbon low, medium и high. При отсутствии выбранного selector проверить доступность того же класса на другом слоте, зафиксировать любой согласованный резерв и обновить авторство. Dart, Flutter, Rust, PHPUnit, PG, OCI и Windows runners нужны к первой карточке, чей §5 их использует. Время подготовки такого runner можно перекрыть с работой скаутов.

Сначала отправить один готовый prompt (P0.1, при локальной задержке — другая готовая карточка) через реальный Antigravity worker. Это одновременно первый полезный scout и проверка транспорта. После первого содержательного ответа раздать остальные готовые prompt. Если сервис возвращает неретрайный отказ, например HTTP 400 `FAILED_PRECONDITION` / `User location is not supported for the API use` с `retryable:false`, записать `BLOCKED_PROVIDER`, код и сообщение, прекратить повторные вызовы этого провайдера и сохранить готовые пакеты. Возобновление ожидает подтверждённого изменения доступности сервиса. Каталог `agy models` и offline preflight не заменяют этот шаг.

Диспетчер передаёт каждый готовый prompt отдельному read-only worker с закреплёнными snapshot пакетов и планом по путям брифа. Ниже аргументы CLI **внутри** соответствующего worker. Супервизор подаёт `SCOUT_PROMPT`, `EXEC_PROMPT`, `REVIEW_PROMPT` текстом, собирает stdout/stderr и exit, сам записывает их в каталог попытки. Именно он экспортирует `AIFINA_GATE_CARD` с текущим ID для §5 (для фазового гейта — ID закрывающей карточки). Также супервизор передаёт `AIFINA_ACCEPTED_CARDS` — разделённые пробелами ID карточек с проверенными квитанциями и интегрированными SHA на базе кандидата. Общий gate проверяет замкнутость множества по DAG и сам добавляет текущий ID; формат и действующие наборы тестов приведены в [safety/04 §5.2](specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md). При работе непосредственно с CLI необходима предварительно проверенная worker-изоляция из §3.

```bash
# Stage 0, read-only scout
agy --model gemini-4-hydrogen-low --effort low --mode plan --sandbox \
  --print-timeout 480s --output-format text --print "$SCOUT_PROMPT"

# Stage 1. EXEC_MODEL, EXEC_EFFORT из §2; EXEC_TIMEOUT = 5400s (7200s для P1.5/P1.6/P7.3/P8.7/P12.5/P12.6).
agy --model "$EXEC_MODEL" --effort "$EXEC_EFFORT" --mode accept-edits --sandbox \
  --print-timeout "$EXEC_TIMEOUT" --output-format stream-json --print "$EXEC_PROMPT"

# Stage 2, отдельный кандидат в read-only worker, вне git.
# REVIEW_EFFORT берётся из §2 (на Round 2 effort всегда понижается до low).
codex -a never exec --ephemeral --skip-git-repo-check -s read-only \
  -m gpt-6.2-astra -c "model_reasoning_effort=\"$REVIEW_EFFORT\"" "$REVIEW_PROMPT"

# Альтернативный ревьюер для карточек с Carbon в §2 (на Round 2 effort=low):
agy --model gemini-4-carbon-medium --effort "$REVIEW_EFFORT" --mode plan --sandbox \
  --print-timeout 1800s --output-format text --print "$REVIEW_PROMPT"
```

До выдачи записи исполнителю проверить рабочий runner: чтение pinned файла, разрешённая запись в тестовый worktree, недоступность supervisor state, read-only snapshot для рецензента, получение независимого ответа. Убедиться, что bwrap работает на данном хосте и ACL/монтирования распространяются на процессы инструментов. Результат `agy models` подтверждает каталог селекторов. Выполнение карточки подтверждают её собственные evidence. Приватные пакеты брать по закреплённым SHA. Общие деревья разработки не использовать как каталоги тестового прогона.

Практики перенесены из рабочих инструкций FlexCRM в редакции `3a88c9d2`. Оттуда взяты опережающий scout, проверка фактических сигнатур после merge, подготовка тестового окружения, watchdog с сохранением worktree, дельта-ревью и аудит скорости по журналу. В монорепозитории AiFina скауты готовят будущие карточки во время исполнения и ревью предыдущих в пределах §2. [Запуск FlexCRM](https://github.com/axiomasoft/flexcrm/blob/3a88c9d22098718f648933a37a079e992b8f90dd/plan-new/prompts/01-MAIN-ORCHESTRATOR-LAUNCH-PROMPT.md) · [Самоконтроль](https://github.com/axiomasoft/flexcrm/blob/3a88c9d22098718f648933a37a079e992b8f90dd/plan-new/prompts/02-SUBAGENT-EFFICIENCY-AND-ANTIDRAG-AUDIT.md) · [Практики исполнения](https://github.com/axiomasoft/flexcrm/blob/3a88c9d22098718f648933a37a079e992b8f90dd/plan-new/prompts/03-HIGH-VELOCITY-SUPERVISOR-PATTERNS.md)

## 5. Промпт запуска (для новой сессии Оркестратора на `Gemini 4 Neon Low`)

Актуальный готовый промпт для старта с `P1.5` (с учётом завершённых `Phase 00` + `P1.1..P1.4` и синтеза `specs/v2/01..08` + `38` папок `materials/<P_ID>/`) поддерживается в [`NEXT_SESSION_PROMPT.md`](./NEXT_SESSION_PROMPT.md). Базовый шаблон цикла:

```text
/goal Ты ультра-тонкий Supervisor-Orchestrator AiFina 2.0 (запущен на Neon Low).
Твоя ЕДИНСТВЕННАЯ задача — строго вести конвейер карточек P1.5..P12.6 (или до P8.7 при профиле m1-core) по plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md (§1–§4) и сохранять собственный контекст максимально свежим.

ЖЕЛЕЗНЫЕ ПРАВИЛА КОНТЕКСТА И ЧАТА:
1. САМ НЕ читай исходники, полные specs/v2/*, полные materials/* и длинные логи (>30 строк — только tail -n 30 или файл в $AIFINA_SUPERVISOR_STATE_DIR/logs/). Всю глубину читают только Scout, Executor и Reviewer.
2. В чат пиши МИНИМУМ — строго 1–3 строки статуса на старт/финиш карточки, RCA или Hard Stop (0 простыней, 0 пересказов кода). Вся история пишется на диск в $AIFINA_SUPERVISOR_STATE_DIR/{PROGRESS.md,handoff.md,plan-retrospective-log.jsonl}.
3. От каждого субагента требуй писать подробный лог в файл и возвращать тебе <= 8 строк (STATUS, SHA, GATE_EXIT, BLOCKERS, MAJORS, REPORT_PATH, NEXT).

КОНВЕЙЕР КАЖДОЙ КАРТОЧКИ:
1. Stage 0 Scout (`gemini-4-hydrogen-low`): `python3 plan/supervisor.py scout-prompt <TASK>` + обязательное указание всех файлов `materials/<TASK>/`.
2. Stage 1 Executor (модель строго из §2 ростера: 56 Hydrogen / 22 Neon High, 0 Neon XHigh в Stage 1): щедрый таймаут 5400s (7200s для P1.5/P1.6/P7.3/P8.7/P12.5/P12.6), пульсовый watchdog (НЕ прерывать пока активны процессы или растёт лог; рестарт только после 900s простоя с сохранением worktree), запрет спешки (сдавать только 100% зелёные §4 + §5 + fmt/clippy/flutter/tsc).
3. Stage 2 Independent Reviewer (в :ro bwrap без .git, модель из §2; на Round 2 effort=low).
4. Политика `2+1 Smart RCA Escalation` (MAX_ROUNDS=3, НИКОГДА R4..R11):
   - R1 fail -> R2 delta fix (rev=low).
   - R2 fail -> СТОП слепого повтора -> короткий RCA (SPEC_OR_PLAN_GAP -> пофиксить план/карточку; MODEL_CAPABILITY -> эскалация Hydrogen->Neon High / Neon High->Neon XHigh в чистом контексте; ENV_FLAKY -> починить среду) + запись в plan-retrospective-log.jsonl -> 1 финальный R3 Recovery.
   - R3 Blocker -> D6-1 Hard Stop (до 6 строк владельцу).
5. Stage 3: `git merge --ff-only`, чистка worktree и ro-bundle, запись в PROGRESS.md, переход к следующей карточке (перед новой фазой P2..P12 — 15-минутная JIT-адаптация §2/§5). Начинай с preflight + P1.5.
```
