# Curated Rust API & Idiom Reference (L3 — Read On Demand)

Distilled from Microsoft Pragmatic Rust Guidelines (`M-*`) and Rust API Guidelines (`C-*`), adapted to AiFina 2.0 (Rust Edition 2024, `#![forbid(unsafe_code)]` in domain crates):

1. **Borrowed inputs, owned outputs:** Accept `&str`, `&[T]`, or `impl AsRef<T>` on public APIs unless ownership is required.
2. **Eager standard derives:** Derive `Debug, Clone, PartialEq, Eq` (and `Hash` for IDs/keys) on domain value types; mark extensible cross-crate enums `#[non_exhaustive]`.
3. **Canonical domain errors (`M-ERRORS-CANONICAL-STRUCTS`):** Use `thiserror` enums with actionable variants mapped to `aifina_core::ProblemDetails`; omit speculative `is_*()` methods nobody branches on.
4. **No hidden global state (`M-AVOID-STATICS`):** Never introduce global mutable statics or direct wall-clock/env reads inside `domain/` or `application/`; pass `jiff` timestamps, IDs, and `Config` explicitly.
5. **Thin `dyn` boundaries (`M-DI-HIERARCHY`):** Keep port traits object-safe only where runtime dispatch is needed (e.g., `CommandBus` / `SemanticQuery` registries); prefer static generics or enums inside domain loops.
6. **Zero silent integer narrowing:** Never cast money, rates, or quantities with `as`; use `TryFrom`, `checked_*`, and explicit `RoundingMode`.
7. **Compact tests:** Use workspace `clippy.toml` test allowances (`allow-expect-in-tests`) to keep tests concise; prefer `.expect_err("...")` over `.unwrap_err()` and avoid `Result` boilerplate unless testing `?` paths.
8. **Deterministic tests:** Inject fixed `jiff` timestamps, deterministic IDs/seeds, and shared `OnceLock<TestPg19>` per integration target; never use `std::thread::sleep` to synchronize logic.
