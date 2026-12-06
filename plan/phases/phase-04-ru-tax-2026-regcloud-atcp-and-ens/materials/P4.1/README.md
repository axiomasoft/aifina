# P4.1 — Детализированные инженерные материалы (`materials/P4.1/`)

> **Карточка задачи:** [`P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md`](../../P4.1-atcp-v2-loader-ks-rule-ast-and-savepoint-dryrun.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-zero-float-cel-ast-atcp-v2-and-loader.md`](./26-zero-float-cel-ast-atcp-v2-and-loader.md) | 1006 | Полная реализация 3-слойного Zero-Float Google CEL (`cel = "=0.16.1"`, `default-features = false`: Layer 1 `scan_forbidden_float_tokens` + `validate_zero_float_ast` `MAX_EXPR_BYTES=4096`/`MAX_AST_DEPTH=16`/`MAX_AST_NODES=256`/`MAX_COMPREHENSION_DEPTH=2`; Layer 2 integer-only runtime functions `mul_div_round`, `apply_rate`, `pct_share`, `max_i64`, `min_i64`, запрет `double()`/`f64`; Layer 3 `RuntimeOptions::with_max_iterations(1024)` + post-eval `Value::Float` trap), `.atcp` v2 loader (`BoundedZipReader`, 4-role TUF Ed25519 + SHA-256), `SAVEPOINT` dry-run и CI-регекс 0 страновых токенов в `aifina-tax`. |
