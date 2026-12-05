# AiFina Monorepo — L0 Agent Laws

1. **Money & Numbers (0 `double`/`num`):**
   - Money: `Money` (`int64` minor units, ISO 4217). Never `double`/`num`.
   - Rates/shares: `rate_nano` (`10^9` integer).
   - Quantities: primary docs `BigInt` (`10^11`), warehouse `qty_micro` (`10^6`).
2. **Identifiers & Wire:**
   - Internal PKs: 26-char `ULID` (`Ulid`).
   - External JSON seams (REST, FFI, MCP, hash): strictly `Rfc8785Jcs`.
3. **CQRS & Architecture:**
   - All writes go through `CommandBus`; all analytics/reads through `SemanticQuery`.
   - `packages/aifina_ports` has 0 `dart:io`/`dart:ffi`/`flutter`/`drift`/`postgres`/`http`.
   - External legal/bank actions (`submitSignedContainer`, `pushPaymentOrderDraft`) require `HumanActorProof`; 0 auto-debit methods.
4. **Build & Runtime:**
   - Native Assets builds: `dart build cli`.
   - Web builds: `dart2wasm` (`skwasm`). Never `dart2js`.
   - Root `pubspec.yaml` owns `hooks.user_defines.sqlite3.source: sqlite3mc`.
   - Never add `serverpod`, `build_runner`, `freezed`, `json_serializable`, or `tools/axioma_lints` to `workspace:`.
5. **Verification:**
   - Context slicer: `dart run tools/ctx/bin/ctx.dart`
   - Repo gate: `tools/bin/aifina-gate.sh`
   - Ports check: `cd packages/aifina_ports && dart analyze --fatal-infos --fatal-warnings && dart test --concurrency=4`
