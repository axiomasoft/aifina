# P12.6 · Материал #29 — GA Release Gate: подпись бинарников на 5 ОС, Android 16 КБ ELF, TUF 2-of-3 `.aup`, Reproducible OCI + CycloneDX/SPDX SBOM + SLSA v1.0 и финальные перф-гейты

> **Карточка задачи:** [`P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md`](../../P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md)
> **Нормативные спеки (АБСОЛЮТНЫЙ ПРИОРИТЕТ):** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/05`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/07`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Статус:** Самодостаточный механический чертёж для исполнителя `P12.6` (финальная квалификация M4 GA на всех 5 ОС, криптоподпись, TUF, OCI/SBOM/SLSA и Double-Review Release Gate).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Точное соответствие `P12.6 §2 Locked Write Set`

| Слой / Артефакт | Файлы в `§2 Locked Write Set` | Роль в финальном гейте M4 GA |
|---|---|---|
| **Приёмочный харнесс** | `tools/bin/aifina-acceptance.sh` (`--stage=candidate|premerge|postmerge`) | 6 квалификационных блоков, генерация RFC 8785 JCS `build/release-evidence/ga-evidence-manifest.jcs.json` + `evidence_digest` (SHA-256) |
| **Rust Release Gate CLI** | `crates/aifina-rs/crates/aifina-release-gate/{Cargo.toml,src/{lib.rs,main.rs,e2e_ga_3contour_runner.rs,oci_reproducible_builder.rs,sbom_and_license_auditor.rs,slsa_provenance_attester.rs,ancestor_and_double_review_verifier.rs},tests/sbom_slsa_and_ancestor_chain_verifier.rs}` | `#![forbid(unsafe_code)]`, двойная побайтово-воспроизводимая сборка, аудит `CycloneDX 1.6` + `SPDX 2.3` + `cargo-auditable` + `cargo-deny`, `in-toto` + `SLSA v1.0` + 4-ролевой TUF `.aup`, `git merge-base --is-ancestor` + `Mandatory Double Review` (`D6-4`) |
| **Rootless OCI образы** | `deploy/oci/{Containerfile.aifina-server,Containerfile.aifina-parser-sandbox,Containerfile.aifina-web}` | `USER 65532:65532`, `readOnlyRootFilesystem`, `cargo auditable build --release --locked`, `SOURCE_DATE_EPOCH`, `bwrap --tmpfs /run`, жёсткий CSP + `<iframe sandbox="allow-scripts">` |
| **Индекс и манифест** | `crates/aifina-rs/{Cargo.toml,Cargo.lock}`, `architecture/generated/ast-facts.json` | Регистрация `aifina-release-gate`, пересборка `aifina-ctx build` |

### 1.2. Зафиксированные релизные пины и аудит-гейты (`cargo-deny` / `cargo-audit`)

| Инструмент / Зависимость | Нормативный пин / Требование | Блокируемое нарушение |
|---|---|---|
| `rustc` / Edition | `>= 1.99.1` (Edition 2024, `--locked`, `--remap-path-prefix`, `SOURCE_DATE_EPOCH`) | Недетерминированный бинарник / плавающий канал |
| `cargo-auditable` + `rust-audit-info` | Встроенная сжатая секция зависимостей в `aifina-server`, `aifina-launcher`, `aifina-parser-sandbox`, `aifina-cli` | Отсутствие секции `cargo-auditable` или расхождение с `Cargo.lock` |
| `tough` | `>= 0.24.0` (`ExpirationEnforcement::Safe`) | Блок `tough < 0.24.0` (`CVE-2025-2885..2888`, `CVE-2026-6966..6968`) |
| `wasmtime` / `wasmtime-wasi` | `=51.0.1` (`p2` ONLY) | Блок `49.x`/`51.0.0` (`CVE-2026-115893`, `RUSTSEC-2026-0638/0639/0646`) |
| `flutter_rust_bridge` | `=2.13.0` (`default-features = false`, `panic = "unwind"`, `strip = "none"`, 0 `chrono`) | `panic = "abort"` в `[profile.release]` или `chrono` (`RUSTSEC-2026-0543`) |
| `libsqlite3-sys` (`crates/aifina-libsqlite3-sys`) | `sqlite3mc-src = "=207.1.0"` (SQLite `3.54.1`), iOS `HAVE_GETHOSTUUID=0`, Android 16 КБ ELF | `RUSTSEC-2026-0459`, `RUSTSEC-2026-0502`, 4 КБ ELF-сегменты на Android |
| Запрещённые лицензии и крейты (`deny.toml`) | Разрешены: `MIT`, `Apache-2.0`, `BSD-2/3-Clause`, `ISC`, `Apache-2.0 WITH LLVM-exception` | `GPL-*`, `AGPL-*`, `SSPL-*`, `serde_jcs 0.1`, `chrono`, `duckdb`, `gost3410`, `sea-orm`, `rquickjs`, `cel-interpreter`, `serde_yaml`, `trina_grid`, `ag-grid-*`, Flutter Web (`test ! -d apps/aifina-client/web`) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Матрица криптографической подписи и дистрибуции на 5 ОС

#### 1. Windows 10/11 (`x86_64-pc-windows-msvc`, 0 UAC)
- **Упаковка:** NSIS (`RequestExecutionLevel user`, `InstallDir "$LocalAppData\Programs\AiFina"`), корпоративный per-user MSI (WiX: `HKCU`, `LocalAppDataFolder`, подавление `ICE38` для GPO/SCCM с флагом отключения самообновления) и Portable ZIP.
- **Подпись Authenticode + RFC 3161:** подписываются одной и той же подписью `aifina-launcher.exe`, `aifina_client.exe`, все `.dll` внутри `.aup` (`flutter_windows.dll`, `aifina_client_bridge.dll`, `pdfium.dll`), инсталлятор NSIS и `.msi`.
  - Для РФ/СНГ: сертификат публичного УЦ OV/EV на аппаратном HSM/токене (требование CA/B Forum с июня 2023). Для юрисдикций US/CA/EU/UK: **Azure Artifact Signing** (`dotnet sign`, 72h cert + RFC 3161).
  - **Реалия SmartScreen 2026 / Smart App Control:** EV-сертификаты больше не дают мгновенного обхода SmartScreen (ротация Microsoft CA 26.03.2026), а Smart App Control в Windows 11 блокирует любые неподписанные `.exe`/`.dll` — стабильная единая подпись сохраняет репутацию между релизами.
- **Обязательная проверка CI:** `signtool verify /pa /v <artifact>` на каждом `.exe`/`.dll`/`.msi`.

#### 2. macOS 12+ (Universal `arm64 + x86_64`, Hardened Runtime, Notarization & Immutable DR)
- **Сборочный хост CI:** строго **Apple Silicon** (`arm64 + x86_64` через `lipo`; поддержка Intel Mac как сборочного хоста прекращается с Flutter 3.47).
- **Строгая структура бандла (*Placing Content in a Bundle*):** `Contents/MacOS`, `Contents/Frameworks` (`Versions/A` + симлинк `Current`, без точек в именах промежуточных каталогов). Запрещено размещать слоты обновления внутри `AiFina.app/Contents/` (ломает печать Gatekeeper → `"damaged"`).
- **Hardened Runtime (подпись изнутри наружу, БЕЗ `--deep` при подписи!):**
  - В главном `AiFina.app` **ЗАПРЕЩЕНЫ** `allow-jit`, `allow-dyld-environment-variables`, `allow-unsigned-executable-memory` и `disable-library-validation` (PKCS#11 вынесен в отдельный хелпер `aifina-pkcs11-helper`).
  - Разрешения минимальны: `com.apple.security.print`, сетевой клиент.
  - **Неизменный `CFBundleIdentifier` и Designated Requirement** (`identifier "com.aifina.client" and ... subject.OU = "<TEAM_ID>"`) между всеми релизами сохраняет гранты Keychain и TCC (`kTCCServiceSystemPolicyAppBundles`) при атомарном APFS-свопе `renamex_np(active, next, RENAME_SWAP)`.

```bash
# macOS Signing, Notarization & Verification Pipeline (выполняется в CI на Apple Silicon)
set -euo pipefail
APP="build/macos/AiFina.app"
IDENTITY="${APPLE_DEV_ID_APP:?Developer ID Application required}"

# 1. Подпись изнутри наружу (БЕЗ --deep!)
find "$APP/Contents/Frameworks" \( -name "*.dylib" -o -name "*.framework" \) -print0 | \
  xargs -0 -I{} codesign --force --timestamp --options runtime --sign "$IDENTITY" "{}"
codesign --force --timestamp --options runtime --sign "$IDENTITY" "$APP/Contents/MacOS/aifina-pkcs11-helper"
codesign --force --timestamp --options runtime --sign "$IDENTITY" "$APP/Contents/MacOS/aifina-launcher"
codesign --force --timestamp --options runtime --entitlements macos/Runner/Release.entitlements --sign "$IDENTITY" "$APP"

# 2. Упаковка через ditto (сохраняет симлинки фреймворков), нотаризация и офлайн-штамповка
ditto -c -k --keepParent "$APP" build/macos/AiFina.zip
xcrun notarytool submit build/macos/AiFina.zip --keychain-profile "aifina-notary" --wait
xcrun stapler staple "$APP"

# 3. Финальные гейты (Designated Requirement == эталон, строгая валидация Gatekeeper)
codesign -vvv --deep --strict "$APP"
spctl -a -vvv -t execute "$APP"
codesign --display -r - "$APP" | grep -F 'identifier "com.aifina.client"'
```

#### 3. Linux (Astra Linux SE 1.7/1.8 + ЗПС `bsign`, РЕД ОС 7.3/8, AppImage / `.deb` / `.rpm`)
- **Порог `glibc 2.28`:** Astra Linux SE 1.7 (Debian 10 Buster) и РЕД ОС 7.3 закреплены на `glibc 2.28` (`2.28.13`); Astra SE 1.8 и РЕД ОС 8 — на `glibc 2.36`. Базовый сборочный контейнер Linux CI — **Debian 10 (`glibc 2.28`)** (+ опциональный артефакт `glibc236`).
- **Аппаратный гейт символов `glibc`:**
  ```bash
  MAX_GLIBC=$(objdump -T build/linux/libaifina_client_bridge.so | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -Vu | tail -n1)
  printf '%s\nGLIBC_2.28\n' "$MAX_GLIBC" | sort -VC || { echo "GLIBC > 2.28: $MAX_GLIBC" >&2; exit 1; }
  ```
- **Astra Linux SE ЗПС (`astra-digsig-control` в режиме `enforce`):** самообновление в `$HOME` отключено (`/etc/aifina/policy.toml` `update_mode = "managed"` или RO `/opt/aifina`). Поставка через подписанный `.deb`:
  ```bash
  # Подпись ELF-бинарей и .so внутри .deb для ЗПС Astra Linux SE 1.7 (bsign) / 1.8 (bsign-integrator)
  fakeroot bash -euo pipefail -c '
    ar x aifina-client.deb
    mkdir -p data control
    tar -xf data.tar.* -C data
    tar -xf control.tar.* -C control
    find data -type f \( -executable -o -name "*.so*" \) -exec file {} + | grep ELF | cut -d: -f1 | \
      xargs -r bsign -N -s
    (cd data && find . -type f -printf "%P\0" | xargs -0 md5sum > ../control/md5sums)
    tar -cJf data.tar.xz -C data .
    tar -cJf control.tar.xz -C control .
    ar rcs aifina-client-zps-signed.deb debian-binary control.tar.xz data.tar.xz
  '
  # На целевом АРМ: публичный ключ -> /etc/digsig/keys/ (1.7) или /etc/digsig/certs/ (1.8) + sudo update-initramfs -u -k all
  ```
- **РЕД ОС 7.3 / 8:** `.rpm` с установкой в `/opt/aifina/`, подписанный GPG `rpm --addsign aifina-client.rpm`. Стандартные пользовательские АРМ: `AppImage` + пользовательский `Slot A/B` (`symlink + rename`).

#### 4. iOS 15+ / iPadOS 16.2+ (App Store Review & `0xdead10cc` Compliance)
- В `crates/aifina-libsqlite3-sys/build.rs`: обязательный флаг `HAVE_GETHOSTUUID=0` (запрещённый приватный символ App Store).
- **0 SQLite в App Group Container** + проверка `open_sqlite_connections == 0` при `AppLifecycleState.hidden` (`RUNNINGBOARD 0xdead10cc` guard).
- Универсальный XCFramework (`xcodebuild -create-xcframework` для `aarch64-apple-ios` + `aarch64-apple-ios-sim`), `RtPcsc.framework >= 5.5.0` + `rtpkcs11ecp.framework` (без Bitcode), `Entitlements.plist` (`TAG`), `Info.plist` (`NFCReaderUsageDescription`, `NSCameraUsageDescription`, select-identifiers `F0000000005275746F6B656E`, `A00000039742544659`).
- Каталог/маркетплейс сторонних модулей `RegHub` скрыт в iOS-сборке (соблюдение Apple App Store Guidelines `2.5.2` / `4.7`).

#### 5. Android API 29+ (Google Play 16 КБ ELF с 01.02.2027)
- **NDK `>= 27`**, обязательные флаги линкера `-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384` в `.cargo/config.toml` и `crates/aifina-libsqlite3-sys/build.rs`.
- **Обязательный гейт `readelf -l`** на КАЖДОЙ `.so` внутри APK/AAB (`libaifina_client_bridge.so`, `librtpkcs11ecp.so`, `librtpcsc.so`, `libpdfium.so`):
  ```bash
  for so in build/android/jniLibs/{arm64-v8a,x86_64}/*.so; do
    readelf -l "$so" | awk '/LOAD/ { if ($NF != "0x4000" && $NF != "0x10000") { print "BAD ALIGN:", FILENAME, $0; exit 1 } }'
  done
  ```
- В `AndroidManifest.xml`: `android:allowBackup="false"`. В `proguard-rules.pro`: `-keep class ru.rutoken.** { *; }` и `-keepclassmembers class ru.rutoken.** { *; }`.

---

### 2.2. Reproducible OCI (`Containerfile.*`), `cargo-auditable`, `CycloneDX 1.6` + `SPDX 2.3` SBOM, `SLSA v1.0` и TUF 2-of-3 `.aup`

```dockerfile
# deploy/oci/Containerfile.aifina-server (rootless, readOnlyRootFilesystem, cargo-auditable)
FROM docker.io/library/rust:1.99.1-slim-bookworm AS builder
ARG SOURCE_DATE_EPOCH=1765000000
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH} \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="--remap-path-prefix=/src=/aifina -C strip=none"
WORKDIR /src
COPY crates/aifina-rs/ crates/aifina-rs/
RUN cargo auditable build --manifest-path crates/aifina-rs/Cargo.toml \
      --release --locked --bin aifina-server

FROM gcr.io/distroless/cc-debian12:nonroot
USER 65532:65532
COPY --from=builder /src/crates/aifina-rs/target/release/aifina-server /usr/local/bin/aifina-server
ENTRYPOINT ["/usr/local/bin/aifina-server"]
```

```rust
// crates/aifina-rs/crates/aifina-release-gate/src/slsa_provenance_attester.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey, Signature};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InTotoSubject {
    pub name: String,
    pub digest: BTreeMap<String, String>, // {"sha256": "<64 lowercase hex>"}
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlsaProvenanceStatementV1 {
    #[serde(rename = "_type")]
    pub statement_type: String,   // "https://in-toto.io/Statement/v1"
    pub subject: Vec<InTotoSubject>,
    pub predicate_type: String,   // "https://slsa.dev/provenance/v1"
    pub predicate: SlsaPredicateV1,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlsaPredicateV1 {
    pub candidate_sha: String,
    pub evidence_digest_sha256: String,
    pub rustc_version: String,
    pub flutter_version: String,
    pub node_version: String,
    pub source_date_epoch: i64,
    pub reproducible_double_build_matched: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SignedJcsEnvelope {
    pub payload_jcs: String,
    pub algorithm: String,       // "PureEdDSA-Ed25519"
    pub key_id: String,
    pub signature_hex: String,
}

/// Канонизация строго через `serde_json_canonicalizer = "=0.4.1"` (RFC 8785 JCS) + PureEdDSA Ed25519.
pub fn attest_slsa_jcs(
    stmt: &SlsaProvenanceStatementV1,
    key_id: &str,
    signing_key: &SigningKey,
) -> Result<SignedJcsEnvelope, String> {
    let payload_jcs = serde_json_canonicalizer::to_string(stmt)
        .map_err(|e| format!("aifina.release.jcs_failed: {e}"))?;
    let sig: Signature = signing_key.sign(payload_jcs.as_bytes());
    Ok(SignedJcsEnvelope {
        payload_jcs,
        algorithm: "PureEdDSA-Ed25519".into(),
        key_id: key_id.to_owned(),
        signature_hex: hex::encode(sig.to_bytes()),
    })
}

pub fn verify_slsa_jcs(env: &SignedJcsEnvelope, verifying_key: &VerifyingKey) -> Result<(), String> {
    let sig_bytes = hex::decode(&env.signature_hex)
        .map_err(|e| format!("aifina.release.bad_sig_hex: {e}"))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "aifina.release.bad_sig_len".to_owned())?;
    let sig = Signature::from_bytes(&sig_arr);
    verifying_key
        .verify_strict(env.payload_jcs.as_bytes(), &sig)
        .map_err(|e| format!("aifina.release.ed25519_invalid: {e}"))
}
```

#### Контракт 4-ролевой TUF-публикации релиза (2-of-3 offline root):
1. **`root.json` (offline HSM, threshold `2-of-3` PureEdDSA Ed25519):** хранит ключи `root`, `targets`, `snapshot`, `timestamp`; ротация `N -> N+1` подписывается обеими квотами (`>= 2` старых + `>= 2` новых ключа).
2. **`targets.json` (release CI):** перечисляет точные `sha256` + `length` для `client/{win-x64,macos-universal,linux-x64-glibc228,linux-x64-glibc236}/*.aup`, `server/{linux-x64,win-x64}`, `web/aifina-web`, `packs/{ru-baseline-2026.atcp,ru.wasm,ae-baseline-2026.atcp}`.
3. **`snapshot.json` + `timestamp.json` (online signer):** `timestamp` TTL `<= 24 h` (для онлайн-контуров; в Air-Gap проверяется монотонность версии + срок сертификата).
4. **Двойная воспроизводимая сборка (`oci_reproducible_builder.rs`):** сборка в две изолированные директории `build-a/` и `build-b/` с единым `SOURCE_DATE_EPOCH`; несовпадение хотя бы 1 бита SHA-256 блокирует релиз.

---

### 2.3. Верификатор родословной и `Mandatory Double Review` (`ancestor_and_double_review_verifier.rs`)

```rust
// crates/aifina-rs/crates/aifina-release-gate/src/ancestor_and_double_review_verifier.rs
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

pub const EXIT_ANCESTOR_BROKEN: i32 = 62;
pub const EXIT_AUTHOR_HISTORY_COLLISION: i32 = 64; // HARD STOP D6-4

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReviewReceipt {
    pub task_id: String,
    pub reviewer_model: String,     // "codex/gpt-6.2-astra (xhigh)" | "agy/gemini-4-carbon-medium (:ro)"
    pub status: String,             // "APPROVED" | "CONDITIONAL_PASS_MECHANICAL" | "CHANGES_REQUESTED"
    pub round_no: u8,
    pub blocker_count: u32,
    pub major_count: u32,
    pub candidate_sha: String,
    pub evidence_digest: String,
}

pub fn verify_p12_6_double_review(
    receipts: &[ReviewReceipt],
    expected_sha: &str,
    expected_evidence_digest: &str,
    author_history: &BTreeSet<String>,
) -> Result<(), (i32, String)> {
    let p12_6: Vec<&ReviewReceipt> = receipts.iter().filter(|r| r.task_id == "P12.6").collect();

    for r in &p12_6 {
        if r.status == "CONDITIONAL_PASS_MECHANICAL" {
            return Err((1, "aifina.release.conditional_pass_forbidden_on_p12_6".into()));
        }
        if r.round_no > 2 {
            return Err((1, format!("aifina.release.round3_forbidden: round={}", r.round_no)));
        }
        if author_history.contains(&r.reviewer_model) {
            return Err((
                EXIT_AUTHOR_HISTORY_COLLISION,
                format!("HARD STOP D6-4 AUTHOR_HISTORY_COLLISION: {}", r.reviewer_model),
            ));
        }
    }

    let approved: Vec<&ReviewReceipt> = p12_6
        .into_iter()
        .filter(|r| {
            r.status == "APPROVED"
                && r.blocker_count == 0
                && r.major_count == 0
                && r.candidate_sha == expected_sha
                && r.evidence_digest == expected_evidence_digest
        })
        .collect();

    let has_astra = approved.iter().any(|r| r.reviewer_model.starts_with("codex/gpt-6.2-astra"));
    let has_carbon = approved.iter().any(|r| r.reviewer_model.starts_with("agy/gemini-4-carbon-medium"));
    if approved.len() != 2 || !has_astra || !has_carbon {
        return Err((
            1,
            "aifina.release.double_review_incomplete: required codex/gpt-6.2-astra (xhigh) + agy/gemini-4-carbon-medium (:ro)".into(),
        ));
    }
    Ok(())
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и финальные перф-гейты GA

### 3.1. Сводная таблица финальных перф- и качественных гейтов M4 GA

| Метрика / Инвариант GA | Жёсткий порог (Gate) | Инструмент измерения и профиль |
|---|---:|---|
| **Холодный старт клиента (5 ОС)** | **`p95 < 400 ms`** (`Windows Skia: 134–351 ms`) | `flutter run --profile --trace-startup` → `timeToFirstFrameRasterizedMicros < 400_000` (5 прогонов) |
| **Рендеринг 100k × 40 грида (120 Гц / 60 Гц)** | **`p99 <= 8.33 ms`** (120 Гц) / **`<= 16.0 ms`** (60 Гц), **`0 saveLayer`** | `IntegrationTestWidgetsFlutterBinding.watchPerformance`, флинг `20 000 px`, `missed_frame_rasterizer_budget_count < 1%` |
| **Синхронный пересчёт `FormSession` (`T0 Sync`)** | **`< 1.0 ms`** | Rust бенчмарк dirty-cone Kahn DAG + `O(1)` аккумуляторов |
| **7-стадийный `PublishGatekeeper` (`aifina-studio`)** | **`< 100 ms`** (`rollback < 10 ms`, `0 ALTER TABLE`) | Интеграционный тест `aifina-studio` + `ArcSwap` |
| **Online `ModeMigration` (`Standalone <-> Cloud`)** | **`<= 4 s`** (`Write Freeze <= 3 800 ms`, `0 ms` read pause) | `e2e_ga_3contour_runner.rs` (2-фазная BLAKE3 Merkle-сверка + `pg_advisory_xact_lock`) |
| **Сквозной `F5` click-to-grid paint** | **`p95 <= 300 ms`** (`<= 150 ms` Rust + `<= 150 ms` UI) | `chief_keyboard_and_prefetch_50ms_test.dart` |
| **Переключение УПД из `PrefetchRingBuffer(depth: 3)`** | **`<= 50 ms`** | 10 черновиков УПД подряд без мыши (`Ctrl+Enter`) |
| **4-барьерный `RegHub` Kill-Switch** | **`< 5 ms`** (`ArcSwap < 50 ns`, hard revoke `<= 2 ms`) | `aifina-wasm-host` + `aifina-api` |
| **50 открытых MDI-вкладок (`leak_tracker`)** | **`0` утечек**, `ACTIVE_RUST_SESSIONS <= 8` (`0` после закрытия), RSS `10..50 < 15 MiB` | `testWidgetsWithLeakTracking` (`T04`) |
| **Graceful Shutdown Desktop & iOS Suspend** | Выход **`< 1 500 ms`**, `.db-wal == 0 B`, `open_sqlite_connections == 0` | `T02` (Desktop `wal_checkpoint(TRUNCATE)`) + `T03` (iOS `0xdead10cc` guard) |
| **Потоковый экспорт XLSX (`200k+` строк)** | **`< 32 MiB` RAM** (`rust_xlsxwriter =0.105.0`, disk `TMPDIR != tmpfs`) | `aifina-render` + `statfs` check |
| **Регуляторка, Хаос, Мутации и Покрытие** | `324/324` Golden, `packs/ru+ae` Parity, `440/440` JCS, `213/213` L3 MCP, `14/14` RLS, `10 000` VOPR, `15/15` Chaos `F01..F15`, **`cargo-mutants >= 90%`**, **`H10 >= 90%`**, **`skipped == 0`** | `tools/bin/aifina-acceptance.sh --profile=full` |

### 3.2. Таблица кодов ошибок и кодов возврата Release Gate (`urn:aifina:problem:release:*`)

| Код выхода / HTTP | `type` | Причина и `hint` |
|---:|---|---|
| `EXIT 11` | `urn:aifina:problem:ci:canary_failed` | Канарейка `L01..L17` не поймала синтетическое нарушение |
| `EXIT 12` | `urn:aifina:problem:ci:zero_skip_violated` | Обнаружен `ignored > 0` или `skipped > 0` в тестах |
| `EXIT 62` | `urn:aifina:problem:release:ancestor_broken` | `git merge-base --is-ancestor` выявил переписанный/осиротевший SHA одной из 13 фаз |
| `EXIT 64` | `urn:aifina:problem:release:author_history_collision` | `HARD STOP D6-4`: рецензент `P12.6` входит в `author_history` ветки |
| `EXIT 1` | `urn:aifina:problem:release:repro_mismatch` | Побайтовое расхождение `SHA-256` между двойными сборками `build-a` и `build-b` |
| `EXIT 1` | `urn:aifina:problem:release:sbom_license_violation` | В `CycloneDX 1.6`/`SPDX 2.3`/`cargo-auditable` найдена лицензия `GPL/AGPL/SSPL` или забаненный крейт |
| `EXIT 1` | `urn:aifina:problem:release:binary_abi_gate_failed` | Нарушен `GLIBC <= 2.28`, Android ELF `Align != 0x4000`, `panic != unwind`, macOS DR/notarization или Windows Authenticode |

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты (`P12.6 §4` + бинарные гейты 5 ОС)

| Файл / Стадия | Тест-функция / проверка | Входные данные и ожидаемые ассерты |
|---|---|---|
| `crates/aifina-release-gate/tests/sbom_slsa_and_ancestor_chain_verifier.rs` | `sbom_rejects_agpl_banned_crate_and_missing_cargo_auditable` | Инжекция синтетического пакета `AGPL-3.0-only`, `serde_jcs 0.1` или бинарника без секции `cargo-auditable` → жёсткий `FAIL` |
| `sbom_slsa_and_ancestor_chain_verifier.rs` | `slsa_v1_jcs_ed25519_detects_single_bit_flip` | Изменение 1 бита бинарника или `evidence_digest` → `verify_slsa_jcs` возвращает `Err(aifina.release.ed25519_invalid)` |
| `sbom_slsa_and_ancestor_chain_verifier.rs` | `ancestor_chain_fails_exit62_on_rebased_phase_sha` | Временный Git-репозиторий с переписанным SHA фазы → `EXIT 62` |
| `sbom_slsa_and_ancestor_chain_verifier.rs` | `double_review_rejects_single_conditional_mismatch_and_d64` | (a) 1 `APPROVED` → `FAIL`; (b) `CONDITIONAL_PASS_MECHANICAL` → `FAIL`; (c) разные `candidate_sha`/`evidence_digest` у Astra и Carbon → `FAIL`; (d) совпадение ревьюера с `author_history` → `EXIT 64 (D6-4)` |
| Бинарные гейты 5 ОС (`aifina-acceptance.sh` Блок 5) | `verify_5os_signing_16kb_elf_glibc228_tuf_and_audit` | `signtool verify /pa /v` (Win); `codesign -vvv --deep --strict` + `spctl -a -vvv -t execute` + неизменный DR (macOS); `objdump -T <= GLIBC_2.28` + `bsign` `.deb` (Linux/Astra); `HAVE_GETHOSTUUID=0` (iOS); `readelf -l Align == 0x4000` (Android); `cargo audit` (блок `tough < 0.24.0`, `wasmtime < 51.0.1`); `rust-audit-info` == `Cargo.lock` |

### 4.2. Исполняемые команды проверки (`P12.6 §5`)

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Канарейка L01..L17, замок 324 векторов, 8-уровневый Rust DAG, аудит зависимостей и профиля
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file tools/ci_canary_fixtures/expected_canary_hits.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- dep-graph --verify-8-levels
cargo deny --manifest-path "$MANIFEST" check
cargo audit -f crates/aifina-rs/Cargo.lock
grep -F 'panic = "unwind"' "$MANIFEST" >/dev/null
test ! -d apps/aifina-client/web

# 2. Гигиена приёмочного скрипта, Rust форматирование/clippy/тесты, ctx freshness, Flutter Native и React 19 Web
bash -n tools/bin/aifina-acceptance.sh
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-release-gate --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-release-gate --all-targets
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test && npm run build)

# 3. Полный 6-блочный приёмочный прогон M4 GA + проверка артефактов доказательств
bash tools/bin/aifina-acceptance.sh --profile=full --stage=candidate --verify-reproducible-oci --emit-sbom-slsa
test -f build/release-evidence/ga-evidence-manifest.jcs.json
test -f build/release-evidence/cyclonedx.sbom.jcs.json
test -f build/release-evidence/spdx.sbom.jcs.json
test -f build/release-evidence/slsa.provenance.v1.jcs.json
```
