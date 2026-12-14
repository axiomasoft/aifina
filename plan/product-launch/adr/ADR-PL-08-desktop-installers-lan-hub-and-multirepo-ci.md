# ADR-PL-08: Упаковка Desktop, подписи ОС, TUF `Slot A/B`, 1-клик Office LAN Hub, `release-compatibility.json` и Multi-Repo CI

> **Статус:** `ACCEPTED` (Синтез `DR-17`, арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-25`, `OQ-04`  
> **Связанные швы:** `DR-02 ↔ DR-17`, `DR-17 ↔ DR-11`  
> **Целевые вехи:** Wave-0 Hygiene (`W1-M1`) · Слой 1 (`W1-M1`, `W1-M3`, `W1-M4`) · Слой 2 (`W2-09`)

---

## 1. Контекст и принятый вердикт

Для выполнения маршрутов `J1` («скачал на Win/macOS/Linux и за 5 минут работает») и `J2` («1-клик Офисный LAN Hub без DevOps») и устранения сломанных сборок (`path = "../packages/erp-sdk"`, баг `AIFINA_LISTEN_ADDR` vs `AIFINA_BIND_ADDR` в `Containerfile.aifina-server`) нужна воспроизводимая multi-repo сборка, безопасные инсталляторы и совместимые обновления. Аудит также вскрыл **3 срочные тайм-бомбы Wave-0**, которые необходимо закрыть до старта активной разработки!

### Принятые решения
1. **Wave-0 Hygiene P0 (обязательный старт `W1-M1` — арбитраж Opus 5.5 + Astra xH!):**
   - **Тайм-бомба #1 (7 недель — истечение старого Apple Developer ID Sub-CA `2027-02-01`):** CI обязан проверять `OU=G2` в сертификате (`openssl x509 -noout -issuer`), подписывать все macOS-сборки строго с `--timestamp` и алертовать за 60 дней до ротации.
   - **Тайм-бомба #2 (5 недель — `Wasmtime =51.0.1` EOL `2027-01-20`):** выпустить короткий P0-ADR перехода на LTS-линию (`48.x` LTS до `2028-08` или следующую LTS), синхронизировать `AGENTS.md`, хранить канонический `.wasm` и кэшировать `.cwasm` по `(Engine::precompile_compatibility_hash(), wasm_sha256)`.
   - **Тайм-бомба #3 (`sqlite3mc 2.7.1` `GHSA-r3rv-3mw2-rv5c` — коллизия ChaCha20 с libsodium + UAF шифра + Apple Clang 21):** обновить `axioma-libsqlite3-sys` в `erp-sdk` до **`sqlite3mc 2.8.0`** с `-fvisibility=hidden`, явно закрепив параметры `cipher`/`kdf` и добавив **обязательный регрессионный фикстур «открыть и прочитать зашифрованную БД, созданную `2.7.1`»**!
   - **Нормативная синхронизация:** одновременно обновить `AGENTS.md` (Law #3/#4) и `plan/00-ARCHITECTURE-OVERRIDE.md` под Vue 3.5 и новые пины, и удалить осиротевшие `.dart_tool/` каталоги (`apps/control-plane`, `apps/aifina-dev-mcp`, `apps/regcloud-publisher`, root `modules/*`, `packages/*`).

2. **Упаковка Desktop и совместимость обновлений (`DF-25a/b`, арбитраж Astra xH):**
   - **Строгое разделение бинарников (`slots/slot-{a,b}`) и пользовательских данных (`data/`, `backups/`):** деинсталлятор никогда не удаляет `data/` и `backups/` (удаление баз только из настроек с тройным подтверждением).
   - **Форматы Волны 1 (`W1-M4`):**
     - **Windows:** **`Inno Setup 6.4.3`** `.exe` (пин по SHA-256! v6.5+/7.x платные >$5k/yr; dual-mode Per-User/AllUsers; ACL для `AppContainer` `S-1-15-2-1`/`S-1-15-2-2:(OI)(CI)(RX)` строго на папку `AiFina`, не трогать родительский `Programs`!). Подпись: OV Cloud HSM (макс. 460 дн. по Ballot CSC-31) + dual-sign `/as` НУЦ/ОТУЦ + WDSI/Kaspersky Allowlist.
     - **macOS Universal (`arm64`+`x86_64`):** подписанный (`G2` + `--timestamp`) и нотаризованный `.dmg`; `Slot A/B` строго вне `/Applications/AiFina.app` в `~/Library/Application Support/AiFina/slots/slot-{a,b}/AiFinaClient.app` (вне iCloud).
     - **Linux:** `.deb` (основной) с `/opt/aifina/libexec/aifina-bwrap-shim` + узкий профиль AppArmor `/etc/apparmor.d/aifina-sandbox` (никогда не трогать `/usr/bin/bwrap`!) + авто-режим `MANAGED_DEB`.
   - **Единый протокол совместимости релиза `release-compatibility.json` (рекомендация Astra xH!):** каждый подписанный релиз декларирует совместимые диапазоны версий (`core`, `min_reader_version` / `min_writer_version` схемы БД, `renderer`, `.axlic`, `ir`, `wit`, `plugin_api`, `pack_atcp`). Перед миграцией схемы `aifina-launcher` (`tough >= 0.24.0`) выполняет `VACUUM INTO` + `integrity_check` и проверяет совместимость отката N-1; при отказе `TRIAL` за 15с — гарантированный откат на `Slot A` + испытанное восстановление зашифрованной копии!
   - **`StorageSafetyGate` (W1-M4):** до `sqlite3_open_v2` жёстко блокирует запись БД на OneDrive, Яндекс.Диск, Dropbox, iCloud Drive, SMB/NFS/FUSE и предлагает 1-клик перенос с `-wal`/`-shm` или переход на LAN Hub.

3. **Автономный 1-клик «Офисный LAN Hub» (`DF-25c`, арбитраж Opus 5.5 + Astra xH):**
   - **Движок:** Managed Portable **PostgreSQL 19** (`100%` паритет Paired `FORCE RLS`, `SeatLeasePort`, `sqlx 0.9` — без потолка single-writer SQLite WAL и без Docker Desktop/WSL2!).
   - **Исправление критичного бага Windows (Opus 5.5):** `postgres.exe` отказывается работать под `LocalSystem`/Admin → запускать через `pg_ctl` под ограниченным Virtual Service Account **`NT SERVICE\AiFinaHubPg`** (а `aifina-server` под **`NT SERVICE\AiFinaHubApi`**, `PowerRequestSystemRequired` не требует `LocalSystem`!).
   - **Автономный bootstrap (`P0-08` от Astra xH):** в `W1-M3` LAN Hub поставляется с локальным `LocalLanAuthorityAdapter` (без внешнего портала!), локальным bootstrap организации/placement, локальным входом сотрудников при отсутствии интернета, `aifina-server` TLS 1.3 (порт 8443) + SPKI-пиннингом `HubTlsBinding` и предсказуемым восстановлением после обрыва питания и restore бэкапа.
   - Корпоративные MSI (`WiX v5.0.2`, пин по SHA-256!), `.deb`/`.pkg` инсталляторы Hub и встроенное TUF-зеркало `/tuf/*` (HTTP 426) выносятся в **Волну 2 (`W2-09`)**, чтобы в `W1-M3` сфокусироваться на работающем автономном бинарнике/скрипте 1-клик запуска Hub и контракте `J2`.

4. **Multi-Repo CI & OCI Builds (`OQ-04`):**
   - **0 путей `../` в Git и Docker (`W1-M1`):**
     - **Rust:** pinned Git tags/40-char revs + `Cargo.lock` + Cargo `1.93+` `config-include` (`.cargo/config.local.toml` в `.gitignore`, `just dev-link-sdk` / `just dev-lock-sync`); CI-гейт `< 10s` `ci/check-no-relative-deps.sh` + `cargo metadata --locked` + запрет `[[patch.unused]]`.
     - **PHP:** статический Packman/Satis `packages.json` + `COMPOSER=composer.local.json` в `.gitignore`.
     - **TS:** GitHub Packages / private npm + локальный override только при `CI !== 'true'` (единый пакетный менеджер `pnpm` при переходе `apps/aifina-web` на Vue 3.5 в `W1-M5`).
   - **Сохранение hardening живого `Containerfile.aifina-server` (`F2`):** сохранить `rust:1.99.1-slim-bookworm`, `cargo auditable build`, `COPY configs/ packs/`, `gcr.io/distroless/cc-debian12:nonroot` (`USER 65532:65532`); исправить `ENV AIFINA_BIND_ADDR="0.0.0.0:8080"`; добавить `--healthcheck` в `crates/aifina-server/src/main.rs`; подключить `cargo-chef` + BuildKit `--mount=type=secret` (`git_credentials` и `axioma_cargo_token` сразу как шов для Forgejo!).
   - **Волна 2 (`W2-09`):** суверенный self-hosted **Forgejo** (`>= 16.0.4`, единый Cargo sparse + Composer + npm + OCI) + `cargo vendor --locked` Air-Gap bundles.

### Отвергнутые альтернативы
- *MSIX / Velopack / Flatpak* (read-only `WindowsApps` ломает Slot A/B и Hub, конфликт `bwrap`, несовместимость с Astra ЗПС).
- *EV Code Signing для Windows* (с 2024 не даёт мгновенного обхода SmartScreen).
- *SQLite3MC WAL как сервер LAN Hub на 50 мест* (lock contention `300+ms`, нет DB-enforced RLS) и *Docker Desktop/WSL2 на офисных Windows ПК* (VT-x, 3–5 GB RAM, не работает до логина).
- *Cloudsmith* (санкционный риск) и *понижение `Containerfile` до `rust:1.94.0` + `debian:bookworm-slim`* (ломает MSRV `1.99.1` и hardening).

---

## 2. Фиксированные контракты

```mermaid
flowchart TB
    REL["Signed Release + release-compatibility.json (core/db/ui/.axlic/ir/wit/atcp)"]
    REL -->|"W1: Inno 6.4.3 / DMG G2 / DEB AppArmor"| DESK["Desktop: aifina-launcher (tough Slot A/B + VACUUM INTO)"]
    REL -->|"W1: Portable PG19 + LocalLanAuthorityAdapter"| HUB["Office LAN Hub (NT SERVICE\\AiFinaHubPg + TLS 1.3 SPKI)"]
    REL -->|"W1: cargo-chef + BuildKit secrets + distroless 65532"| OCI["Cloud OCI: aifina-server (AIFINA_BIND_ADDR + --healthcheck)"]
    DESK -->|"StorageSafetyGate (0 OneDrive/SMB)"| DB["Encrypted SQLite3MC 2.8.0 (data/)"]
```

- **`release-compatibility.json` (обязательный артефакт релиза):**
```json
{
  "schemaVersion": "axioma.release_compat.v1",
  "releaseVersion": "2.1.0",
  "dbSchema": { "minReaderVersion": "2026121501", "minWriterVersion": "2026121501", "supportsRollbackNMinus1": true },
  "protocols": { "axlic": ">=1.0 <2.0", "irBundle": "axioma.ir.bundle.v2", "witPostingHook": "aifina:docs/doc-posting-hook@1.0.0", "uiSchema": "aifina.ui/v2", "atcpPack": ">=2.0 <3.0" },
  "minClientVersion": "2.0.0"
}
```
- **CI-гейт `< 10s` (`ci/check-no-relative-deps.sh`):** 0 вхождений `path = "../`, `file:../`, `link:../`, `branch = "main"` в `Cargo.toml`/`composer.json`/`package.json`; 0 `[[patch.unused]]` в `Cargo.lock`; проверка `OU=G2` на macOS signing cert.

---

## 3. Критичные edge cases (детерминированные решения)
1. **Обрыв питания при обновлении `Slot A → Slot B` с миграцией схемы:** до миграции `VACUUM INTO` + `integrity_check` + `migration_in_progress.json`; при сбое `TRIAL` (15с) или перезагрузке — автоматический откат на `Slot A` и восстановление зашифрованной БД из `VACUUM INTO` по матрице `release-compatibility.json`.
2. **Антивирус (Defender/Kaspersky/Dr.Web) удалил `aifina-parser-worker.exe`:** `StartupPreflight` ловит Win32 `225/226/5/126` + SHA-256, показывает понятный русский `TaskDialogIndirect` с кнопкой отката на `Slot A` и копированием пути для исключения.
3. **Ubuntu 24.04/26.04 AppArmor `userns` (`bwrap → EPERM`):** `.deb` ставит `/etc/apparmor.d/aifina-sandbox` строго на `/opt/aifina/libexec/aifina-bwrap-shim`; при отказе — Fail-Closed (никогда не предлагает `sysctl ...=0`).
4. **Перенос `.aifina` в OneDrive / Яндекс.Диск / SMB:** `StorageSafetyGate` блокирует запись до `sqlite3_open_v2` и предлагает 1-клик перенос с `-wal/-shm` + `integrity_check`.
5. **Открытие старой БД `sqlite3mc 2.7.1` после апгрейда на `2.8.0`:** фиксированные параметры шифра/KDF + обязательный CI-фикстур миграционного открытия.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M1`, `W1-M3`, `W1-M4`) | Слой 2 — Волна 2 (`W2-09`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| **Wave-0 Hygiene (`W1-M1`):** `OU=G2` check, `Wasmtime` LTS ADR, `sqlite3mc 2.8.0` + 2.7.1 compat fixture, `AGENTS.md` sync, чистка `.dart_tool/`, `0` `../` в Git/Docker, фикс `Containerfile.aifina-server` (`1.99.1`, `AIFINA_BIND_ADDR`, `--healthcheck`, `cargo-chef`, BuildKit secrets) | Суверенный self-hosted **Forgejo** (Cargo sparse + Composer + npm + OCI) + `cargo vendor --locked` Air-Gap bundles | Сразу 2 BuildKit секрета (`git_credentials` + `axioma_cargo_token`) в `Containerfile` |
| Desktop инсталляторы 3 ОС (`Inno 6.4.3`, macOS `.dmg` G2, Linux `.deb` AppArmor), `aifina-launcher` (`tough`, `Slot A/B`, `VACUUM INTO`, `release-compatibility.json`, `StorageSafetyGate`, `StartupPreflight`) | Корпоративный `WiX v5.0.2 .msi` GPO, Astra Linux ГОСТ `bsign -s -E` CI + `MANAGED_DEB`, `.rpm` (RED OS/ALT), macOS App Sandbox Helper (взамен `sandbox-exec`), отказ от macOS `x86_64` | `MANAGED_DEB` и `tuf_mirror_url` флаги в `aifina-launcher` |
| Автономный **Office LAN Hub** (`LocalLanAuthorityAdapter`, Portable PG19 под `NT SERVICE\AiFinaHubPg` / `systemd`, локальный вход, 1-клик запуск) | MSI/deb/pkg-установщики Hub, встроенное LAN TUF-зеркало `/tuf/*` (HTTP 426), 3-2-1 автобэкапы `age` в GUI Hub, Windows Smart App Control (SAC) сертификация | Единый бинарник `aifina-server` и `release-compatibility.json` |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Фикстур `sqlite3mc 2.7.1 → 2.8.0` + отсутствие коллизии ChaCha20/libsodium:** прогон на Win/macOS Apple Clang 21/Linux (`W1-M1`).
2. **Ubuntu 24.04/26.04 AppArmor `aifina-bwrap-shim` + `seccomp` network-deny:** проверка на чистой ВМ (`W1-M4`).
3. **macOS 26/27 запуск нотаризованного `Slot B` из `~/Library/Application Support/` + Win 11 `AppContainer` ACL на `%LOCALAPPDATA%\Programs\AiFina` (`W1-M4`).**
4. **Astra Linux SE 1.7/1.8 ЗПС (`bsign -s -E`) и Forgejo private Cargo sparse (`W2-09`).**
