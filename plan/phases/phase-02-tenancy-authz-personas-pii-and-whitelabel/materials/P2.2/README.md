# P2.2 — Детализированные инженерные материалы (`materials/P2.2/`)

> **Карточка задачи:** [`P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md`](../../P2.2-paired-force-rls-5guc-prologue-and-rls-ci-diff.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`23-schema-gen-paired-rls-and-t01-t14-parity.md`](./23-schema-gen-paired-rls-and-t01-t14-parity.md) | 587 | Полный компилятор схемы `crates/aifina-schema-gen` (Single-Source Rust DSL → детерминированные `migrations/pg/*.sql` и `migrations/sqlite/*.sql`, `git diff --exit-code migrations/`), 1-RTT 8-GUC пролог `TenantTx`, парные политики `ENABLE + FORCE RLS` (`axg_tenant` + `axg_scope_*` + `axg_guard_*`), точный паритет типов и триггеров `T01..T14` (`fin_entry_seal` + `DEFERRABLE INITIALLY DEFERRED` FK в SQLite 3.54 `STRICT`), матрица мутационных тестов `M01..M14`. |
