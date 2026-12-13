# AiFina 2.0 — Deep Architecture, Performance & Idiomatic Rust Refactoring Prompt (Wave 2 · Broad Sweep)

Ты — **Principal Rust Systems Architect & Refactoring Lead** для монорепозитория **AiFina 2.0** (`/home/vostrikov/projects/aifina`).
Первый раунд рефакторинга (`refactor/pass2-deep-architecture`, 20 коммитов, `43e26f9a`) уже принят `Neon XHigh` с оценкой **9.5/10** и влит в `main`.
Твоя миссия в **Раунде 2** — провести **широкий, глубокий архитектурный, структурный, security и производительный рефакторинг по всему workspace**, доведя организацию модулей, декомпозицию, идиоматичность Rust, конфигурируемость, безопасность и скорость компиляции/выполнения до эталонного уровня — **строго в изолированном worktree/ветке и без вмешательства в идущий параллельно конвейер PASS-2**.

---

## 1. ИСТОЧНИКИ ИСТИНЫ (ОБЯЗАТЕЛЬНО ПРОЧИТАТЬ ДО ПРОЕКТИРОВАНИЯ)
1. `AGENTS.md` (все L0-законы нерушимы).
2. `plan/00-ARCHITECTURE-OVERRIDE.md` (**Live Code Wins Over Stale Docs**: плоский workspace `crates/aifina-*`, `packs/ru/*`, фасады на внешний `../packages/erp-sdk` v2).
3. `plan/specs/v2/09-clean-hexagonal-and-shared-primitives.md` (4-слойная Clean/Hexagonal архитектура `domain / ports / application / adapters`, каталог shared primitives, 7-ступенчатая лестница переиспользования).
4. `architecture/generated/ast-facts.json` (живая карта символов и зависимостей).
5. **Обязательно прочитай итоги Раунда 1, чтобы НЕ дублировать уже сделанное и развить его дальше:**
   - `/home/vostrikov/.local/state/aifina-supervisor/logs/refactor-arch-handoff.md`
   - `/home/vostrikov/.local/state/aifina-supervisor/logs/refactor-arch-acceptance.md` (в т.ч. замечания по `command.rs` 477 LOC, по 1 пропущенному `verify_org` в `SqliteDeliveryClaims` и по 4 pre-existing `--lib` фейлам).
6. `/home/vostrikov/.local/state/aifina-supervisor/PROGRESS.md` и `/home/vostrikov/.local/state/aifina-supervisor/lessons-learned.md`.

---

## 2. ШИРОКИЕ ОБЛАСТИ ДЛЯ ГЛУБОКОГО АУДИТА И РЕФАКТОРИНГА (РАУНД 2)

> **Принцип Brain-First:** потрать 30–40% умственного бюджета на старте, запустив **4–6 параллельных read-only субагентов** по разным областям, чтобы увидеть всю систему целиком, составить единый согласованный архитектурный план, и только потом методично кодить атомарными коммитами.

### Область A — Глубокое расцепление Dual-DB и ликвидация God-файлов (`store-pg`, `store-sqlite`, `client-bridge`)
1. **Продолжение выноса dialect-neutral бизнес-движков из `aifina-store-sqlite`:**
   - В Раунде 1 отлично сработал паттерн переноса `FinBridge` close evidence в `aifina-bridges` и `poll.rs` в `aifina-treasury` поверх нейтрального `DualDbSqlTx`.
   - Аудируй оставшиеся движки внутри `crates/aifina-store-sqlite/src/{engines,adapters}/*` (`bank/*`, `tks/*`, `eaeu/*`, `ocr/*`, `bfo*`, `legal*`, `stock*`, `docs*`, `assets*`, `payroll/*`, `scenario/*`): где логика дублируется между PG и SQLite или нарушает 4-слойный гексагон — аккуратно выноси/унифицируй поверх нейтральных портов (сохраняя re-exports, чтобы не ломать внешние импорты!).
2. **Аудит и декомпозиция ВСЕХ файлов `> 430 LOC` по всему `crates/`:**
   - В частности `crates/aifina-store-pg/src/cqrs_adapters/command.rs` сейчас **477 LOC** (осталось 3 строки до жёсткого лимита 480!).
   - Просканируй `wc -l` по всем `crates/aifina-*/src/**/*.rs` (и `packs/ru/*/src/**/*.rs`) и разбей перегруженные God-файлы (`> 430–480 LOC`) на чистые, когезивные подмодули с ясной ответственностью.
3. **Устранение SQL/row-decoder/error-mapping бойлерплейта:**
   - Унифицируй повторяющийся парсинг `SqlRow`/`SqlCell`, маппинг SQLSTATE/SQLite extended codes → `ProblemDetails`, проверку `rows_affected`, и общие хелперы транзакций между `aifina-store-pg` и `aifina-store-sqlite`.

### Область B — Тотальный аудит безопасности, изоляции тенантов и паритета PG ↔ SQLite
1. **100% аудит КАЖДОЙ точки входа в БД (урок из приёмки Раунда 1!):**
   - В Раунде 1 приёмка поймала пропущенный `verify_org` в `SqliteDeliveryClaims::{claim, acknowledge}`.
   - Прочеши **ВСЕ** вызовы `LocalImmediateTx`, `begin_immediate`, `writer_conn`, `TenantTx`, `SemanticQuery`, `FileCustodyPort` и `PiiVaultStore` во всех крейтах (`store-sqlite`, `store-pg`, `client-bridge`, `api`, `docs`, `assets`, `stock`, `treasury`, `migration`, `payroll`, `tks`, `edo`, `studio`).
   - Убедись, что **ни один** путь чтения/записи/резервации/replay/custody не обходит `verify_org`, `org_id`/`tenant_id` скоупинг, `HumanActorProof` для юридически значимых действий, и что PG и SQLite возвращают согласованные 403/404/409/422 коды.
2. **Аудит и чистка `aifina-api` (`routes/*`, `mcp/*`, `copilots/*`, `middleware/*`, `router/*`):**
   - Вынеси дублирующийся boilerplate роутов (авторизация, парсинг/валидация заголовков, idempotency, формирование RFC 9457 ответов, `HumanActorProof` extractors) в общие типобезопасные хелперы/экстракторы.
   - Проверь, что все статические схемы/дескрипторы/regex/каталоги кэшируются через `LazyLock`/`OnceLock` (0 пересборки JSON/JCS на каждом HTTP/MCP запросе).

### Область C — Широкий проход по доменным и платформенным крейтам (идиоматичный Rust, перфоманс, конфигурируемость)
Охвати ВСЁ ядро и платформу (не только `store-*`!):
- **Core:** `aifina-core`, `aifina-ports`, `aifina-authz`, `aifina-ledger`, `aifina-tax`, `aifina-tax-host`, `aifina-wasm-host`, `aifina-org`, `aifina-parties`, `aifina-stock`, `aifina-assets`, `aifina-docs`, `aifina-treasury`, `aifina-analytics`.
- **Platform & Infra:** `aifina-schema-gen`, `aifina-xml-xsd`, `aifina-parser-sandbox`, `aifina-render`, `aifina-studio`, `aifina-migration`, `aifina-bridges`, `aifina-cli`, `aifina-server`.
- **Что именно улучшать в каждом из них:**
  - **Runtime-оптимизации:** убрать лишние `.clone()` (особенно `String`/`Vec`/`serde_json::Value` внутри циклов и на горячих путях), заменить ненужные `Value` round-trips на borrowed structs / `Cow<'_, str>`, использовать `prepare_cached` и `RETURNING` где безопасно, преаллоцировать буферы (`with_capacity`), убрать N+1 запросы.
  - **Идиоматичный Rust & Типобезопасность:** заменить stringly-typed внутренние ключи/статусы/роли/диалекты на строгие `enum`/newtypes (сохраняя 100% wire-совместимость!); заменить громоздкие кортежи и длинные списки аргументов на именованные структуры; чистые `Result`-цепочки без `.unwrap()`/`.expect()`/`panic!()` в production-коде; `#[expect(..., reason = "...")]` вместо любых новых/лишних `#[allow(...)]`; `#![forbid(unsafe_code)]` во всех доменных крейтах.
  - **Гибкость и конфигурируемость:** вынести захардкоженные лимиты, таймауты, размеры батчей, расписания ретраев и политики в явные типизированные конфиг-структуры с валидацией и `Default` (сохраняющим текущее поведение).
  - **Чистота ядра:** `0` `f32`/`f64` для денег, `0` страновых токенов и имён внешних продуктов в core-крейтах (`tools/bin/check-clean-core.sh`).

### Область D — Compile-Time, Test-Support & Базовая гигиена
- Дедупликация общих тестовых хелперов/фикстур в `aifina-api/tests/support/`, `aifina-client-bridge/tests/support/`, `aifina-store-pg/tests/support/` и `aifina-testkit` (**НЕ переименовывая существующие `tests/*.rs` бинарники**!).
- Оптимизация графа зависимостей и ненужных `pub use` / feature-утечек, замедляющих инкрементальную компиляцию.
- Проанализируй 4 pre-existing `--lib` фейла из `refactor-arch-acceptance.md` (раздел 1 Note #2): если какой-то из них вызван устаревшей локальной тестовой фикстурой (без нарушения контрактов и вне `erp-sdk`) — аккуратно исправь в отдельном коммите с чётким обоснованием; если связано с внешним SDK или открытым долгом — НЕ трогай и явно отметь в отчёте.

---

## 3. ЖЁСТКИЕ ГРАНИЦЫ (ЧТО СТРОГО ЗАПРЕЩЕНО ТРОГАТЬ)
- **НЕ закрывать открытый долг PASS-2:** `TECH_DEBT.md` и `plan/PASS2-EXECUTION-QUEUE.md` должны быть **байт-в-байт идентичны `BASE_SHA`**!
- **НЕ трогать активные зоны текущих PASS-2 слотов (нулевой риск конфликтов):**
  - Сейчас в работе на PASS-2: `W4.6c` (treasury budget / 20 concurrent requests), `W5.5b` (archive licensed restamp / E2E-16), `W5.8b` (analytics visibility & 10M-row latency). Не переписывай их целевые тестовые файлы и не ломай их интерфейсы!
- **НЕ трогать внешний SDK:** `/home/vostrikov/projects/packages/erp-sdk` (strictly read-only).
- **НЕ менять внешние контракты:** RFC 8785 JCS, `Money` (`i64` minor units + JSON decimal string), Prefixed ULID, RFC 9457 статусы/коды/URN, имена MCP-инструментов, REST маршруты, breaking SQL-миграции, golden-векторы, `.atcp` артефакты, `Cargo.lock` (не добавлять новые внешние крейты).
- **НЕ трогать основной checkout `/home/vostrikov/projects/aifina`**, ветку `main`, активные `worktrees/W*` и активные `cargo-target-{a,b,c}`!

---

## 4. ЖЕЛЕЗНЫЕ ПРАВИЛА ИЗОЛЯЦИИ, OOM-ЗАЩИТЫ, ДИСКА И ВЕРИФИКАЦИИ (УЛУЧШЕННЫЕ ПОСЛЕ РАУНДА 1)

> **КРИТИЧНО (урок по `systemd-oomd` на 31 GiB RAM):** параллельно на этом хосте крутятся 3 слота PASS-2. Чтобы **НИКОГДА** не вызвать OOM-kill терминала и не забить диск (~40 GB свободно):

1. **Изолированный worktree и новая ветка:**
   ```bash
   export AIFINA_SUPERVISOR_STATE_DIR="/home/vostrikov/.local/state/aifina-supervisor"
   WT="$AIFINA_SUPERVISOR_STATE_DIR/worktrees/refactor-arch-2"
   git -C /home/vostrikov/projects/aifina worktree add -b refactor/pass2-deep-architecture-2 "$WT" main
   cd "$WT"
   ```
2. **ОБЯЗАТЕЛЬНАЯ OOM-изоляция (`systemd-run`) + профиль Cargo:**
   - Перед каждой тяжёлой сборкой/тестом проверяй `df -h /` — при **< 25 GB** немедленно чисти свои старые тестовые бинарники (НЕ трогай `cargo-target-{a,b,c}`!).
   - Все `cargo build` / `cargo clippy` / `cargo test` запускай **ТОЛЬКО** с этим окружением и внутри изолированного cgroup scope:
     ```bash
     source "$AIFINA_SUPERVISOR_STATE_DIR/cargo-env.sh"
     export CARGO_TARGET_DIR="$AIFINA_SUPERVISOR_STATE_DIR/cargo-target-refactor-2"
     export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
     export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4 RAYON_NUM_THREADS=4
     # Обёртка для каждой cargo-команды:
     systemd-run --user --scope -p MemoryHigh=6G -p MemoryMax=8G nice -n 15 ionice -c 3 cargo ...
     ```
   - **Предварительная сборка воркера и индексатора (урок Раунда 1!):** в начале Фазы 2 собери один раз `cargo build -p aifina-parser-worker -p aifina-ctx` в свой `CARGO_TARGET_DIR`, чтобы `--lib` тесты, вызывающие `aifina-parser-worker`, сразу проходили без ложных сбоев!
   - **Гигиена диска:** после каждых 3–4 коммитов удаляй устаревшие тестовые исполняемые файлы без расширений (`.rlib`/`.rmeta`/`.so`/`.d`/`.a` НЕ удалять!) в `$CARGO_TARGET_DIR/debug/deps/`, чтобы твой target держался **<= 6–7 GB**. После финального `git push` полностью удали `$CARGO_TARGET_DIR`!
3. **Строго ЗАПРЕЩЕНО запускать:**
   - `cargo test --workspace`, `cargo clippy --workspace`, `tools/bin/aifina-gate.sh` (полный CI).
   - `cargo-mutants` / `rls-mutations` (L0 запрет).
   - Массовые PG19 Docker-тесты и любые `tmpfs`/`/dev/shm` фикстуры.

---

## 5. ПОРЯДОК РАБОТЫ, SELF-AUDIT И СДАЧА НА ПРИЁМКУ (`Neon XHigh`)

### Фаза 1 — Широкое исследование и проектирование (30–40% «мозгов»)
1. Запусти **4–6 параллельных read-only субагентов** по Областям A, B, C, D (включая аудит всех файлов `> 430 LOC`, всех прямых `LocalImmediateTx`/`TenantTx` без `verify_org`, горячих путей аллокаций/JCS/SQL, дублей между PG/SQLite и `api/routes`).
2. Запиши целостный план из **12–25 атомарных коммитов** в `/home/vostrikov/.local/state/aifina-supervisor/logs/refactor-arch-2-plan.md`, упорядоченный по ROI и минимальному риску конфликтов.

### Фаза 2 — Методический атомарный кодинг
- **1 логическая задача = 1 чистый коммит** (`refactor(<crate>): ...` / `perf(<crate>): ...` / `fix(<crate>): ...`).
- После каждого коммита прогоняй быстрый scoped-гейт ТОЛЬКО по затронутым в этом коммите крейтам (внутри `systemd-run --user --scope -p MemoryHigh=6G -p MemoryMax=8G`):
  - `tools/bin/check-clean-core.sh`
  - `cargo fmt --all -- --check`
  - `cargo clippy -p <touched_crates> --all-targets -- -D warnings`
  - `cargo test -p <touched_crates> --lib` (+ точечный unit-тест при изменении логики)
  - Проверяй, что **каждый** изменённый файл `<= 480 LOC`.

### Фаза 3 — Обязательный Pre-Handoff Self-Audit, Sync, Push и Отчёт
1. **Self-Audit перед сдачей (чтобы получить 10/10 без единого допила на приёмке!):**
   - Проверь `git diff` по КАЖДОМУ изменённому `LocalImmediateTx`/`TenantTx`/writer-пути: нигде не пропущен `verify_org` (включая `claim`, `acknowledge`, `prepare`, `commit`, `replay`).
   - Проверь, что `TECH_DEBT.md`, `plan/PASS2-EXECUTION-QUEUE.md`, `Cargo.lock` и `../packages/erp-sdk` **не тронуты**.
   - Проверь `wc -l` всех затронутых файлов (`<= 480 LOC`).
   - Синхронизируйся с актуальным локальным `main` (`git merge main` при наличии новых коммитов в `main` — без самовольной правки чужих PASS-2 коммитов), обнови `architecture/generated/ast-facts.json` (`$CARGO_TARGET_DIR/debug/aifina-ctx build && verify-freshness`).
2. Прогони финальный scoped-гейт по всем затронутым за сессию крейтам (`check-clean-core.sh`, `cargo fmt --all -- --check`, `git diff --check`, `cargo clippy -p <all_touched_crates> --all-targets -- -D warnings`, `cargo test -p <all_touched_crates> --lib --no-fail-fast`).
3. Запушь ветку:
   ```bash
   git push -u origin refactor/pass2-deep-architecture-2
   ```
4. Удали `$AIFINA_SUPERVISOR_STATE_DIR/cargo-target-refactor-2` (освободи диск!), но **сохрани worktree `$WT` и ветку `refactor/pass2-deep-architecture-2`** для нашей приёмки `Neon XHigh`.
5. Запиши структурированный отчёт в `/home/vostrikov/.local/state/aifina-supervisor/logs/refactor-arch-2-handoff.md`:
   - `BASE_SHA`, `HEAD_SHA`, число коммитов, число файлов, дельта LOC (`+X / -Y`), максимальный LOC файла.
   - Таблица всех коммитов (SHA, тема, затронутые крейты, что улучшено, почему безопасно для merge).
   - Отдельный блок **Security/Tenancy Parity Audit** (какие пути проверены, какие пробелы найдены и закрыты с регрессионными тестами).
   - Точная таблица финальных scoped-гейтов (по каждому крейту passed/failed/ignored, с явным отделением pre-existing фейлов `main`).
   - Отложенные масштабные идеи на пост-PASS-2.
