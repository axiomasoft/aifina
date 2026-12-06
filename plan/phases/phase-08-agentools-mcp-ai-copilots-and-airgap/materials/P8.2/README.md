# P8.2 — Детализированные инженерные материалы (`materials/P8.2/`)

> **Карточка задачи:** [`P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md`](../../P8.2-prepare-edit-approve-commit-2tx-cocommit-and-dev-mcp.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-aifina-dev-mcp-12tools-2tx-cocommit-and-cli.md`](./27-aifina-dev-mcp-12tools-2tx-cocommit-and-cli.md) | 484 | Локальный **`aifina-dev-mcp`** (`aifina mcp dev` по stdio, 0 auth, ровно 12 Poka-Yoke тулов из `aifina-dev-mcp-tools.v1.schema.json`), единый Rust CLI `crates/aifina-cli` (`init`, `add page/hook`, `dev`, `check --json <= 2s`, `test`, `replay <doc_id>`, `inspect sdk`, `pack`, `publish`, `upgrade --explain`, `mcp dev`), полный протокол **2-TX Co-Commit** (`Prepare -> Edit -> Approve(HumanActorProof + facts_hash) -> Commit`) и `rfc9457` каталог с полем `hint`. |
