# P1.6 · Материал #22 — Стартовый каркас тонких UI-рендереров (`apps/aifina-client` Flutter Native + `apps/aifina-web` React 19/TS) для Управляемых форм 2.0, `MoneyDto` и `CatalogGuard`

> **Карточка задачи:** [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](../../P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md)
> **Нормативные спеки:** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/07`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`ui-schema-v2.schema.json`](../../../../examples/schemas/ui-schema-v2.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение чертежа:** Зафиксировать стартовые контракты, Dart Pub Workspace / Vite TS каркас, обёртку `aifina-client-bridge`, строковый `MoneyDto` (`BigInt` / Dart 64-bit `int`), клиентский барьер `CatalogGuard` (12 компонентов / 31 ребро) и запрет бизнес-логики / прямых БД в обоих UI с первой фазы.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P1.6`

| Слой / директория | Файлы из `Locked Write Set` | Роль в стартовом каркасе Управляемых форм 2.0 |
| --- | --- | --- |
| **Rust ↔ Flutter Native Bridge** (`crates/aifina-rs/crates/aifina-client-bridge/`) | `Cargo.toml`, `src/lib.rs`, `src/api.rs` | Единственный владелец `frb_generated.rs` (`#![deny(unsafe_code)]` + `#[allow(unsafe_code)]` строго на `mod frb_generated;`). Тонкий FFI-фасад над `CommandBus`, `SemanticQuery`, `UiSchemaV2`, `FormSession`, `GridSession` и `shutdown_graceful`. |
| **Thin Flutter Native** (`apps/aifina-client/`) | `pubspec.yaml`, `packages/aifina_bridge/hook/build.dart`, `flutter_rust_bridge.yaml`, `windows/runner/main.cpp`, `lib/aifina_client.dart`, `lib/main_desktop.dart`, `lib/src/transport/aifina_transport.dart`, `test/thin_client_transport_test.dart` | Dart Pub Workspace (`aifina_contracts`, `aifina_ui`, `aifina_bridge`, `aifina_client`). Транспорт `FrbNativeTransport` (офлайн Desktop/Mobile) и `HttpWsTransport` (облако), DTO `MoneyDto`, 31-рёберный `CatalogGuard`, безопасное закрытие окна без `destroy()`. |
| **Thin React 19 Web** (`apps/aifina-web/`) | `package.json`, `tsconfig.json`, `src/transport/apiClient.ts`, `src/App.tsx` | Vite + React 19 + TS `strict`, брендированный `MoneyDto` на `BigInt`, типизированный HTTP/WS транспорт к `aifina-api`, зеркальный `CatalogGuard` и рендерер `UiSchemaV2` (`0%` бизнес-логики). |

### 1.2 Точные пины зависимостей (синхронизировано с `v2/01`, `v2/07`, `v2/08`, `Cargo.workspace.toml`)

```toml
# crates/aifina-rs/crates/aifina-client-bridge/Cargo.toml
[package]
name = "aifina-client-bridge"
edition.workspace = true       # "2024"
rust-version.workspace = true  # "1.99.1"

[lib]
crate-type = ["cdylib", "staticlib"]

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-store-sqlite.workspace = true
aifina-studio.workspace = true
# КРИТИЧНО: default-features = false убирает chrono (RUSTSEC-2026-0543)!
flutter_rust_bridge = { version = "=2.13.0", default-features = false, features = ["rust-async", "thread-pool", "backtrace", "log"] }
serde.workspace = true
serde_json.workspace = true
tokio.workspace = true
tokio-util.workspace = true

[lints.rust]
unsafe_code = "deny" # Точечный #[allow(unsafe_code)] разрешён ТОЛЬКО на `mod frb_generated;`
```

```yaml
# apps/aifina-client/pubspec.yaml (корневой Dart Pub Workspace: Flutter 3.50 / Dart 3.14, min 3.47 / 3.13)
name: aifina_client_workspace
publish_to: none
environment:
  sdk: ^3.14.0
  flutter: ">=3.47.0"
workspace:
  - packages/aifina_contracts
  - packages/aifina_ui
  - packages/aifina_bridge
  - .
hooks:
  user_defines:
    aifina_bridge:
      # Обход FRB Issue #3296: в CI и flutter test можно подставить предсобранный .so/.dll/.dylib без запуска Cargo
      prebuilt_lib_dir: ""
dependencies:
  flutter:
    sdk: flutter
  aifina_contracts: any
  aifina_ui: any
  aifina_bridge: any
  two_dimensional_scrollables: ^0.5.7
  window_manager: ^0.7.2
  # ЗАПРЕЩЕНЫ в pubspec.yaml: sqlite3, drift, postgres, trina_grid, local_auth,
  # pdf, rxdart, shadcn_ui, serverpod, build_runner, dart:js, dart:html, package:js
```

```yaml
# apps/aifina-client/flutter_rust_bridge.yaml
rust_input: crate::api
rust_root: ../../crates/aifina-rs/crates/aifina-client-bridge
dart_output: packages/aifina_bridge/lib/src/rust
dart_entrypoint_class_name: AifinaRustLib
full_dep: true
web: false
```

```json
// apps/aifina-web/package.json (ключевые секции)
{
  "name": "aifina-web",
  "private": true,
  "type": "module",
  "scripts": {
    "dev": "vite",
    "build": "tsc --noEmit && vite build",
    "test": "vitest run"
  },
  "dependencies": {
    "react": "^19.0.0",
    "react-dom": "^19.0.0",
    "@tanstack/react-table": "^9.3.1",
    "@tanstack/react-virtual": "^3.14.31"
  },
  "devDependencies": {
    "@types/react": "^19.0.0",
    "@types/react-dom": "^19.0.0",
    "@vitejs/plugin-react": "^4.3.0",
    "typescript": "^5.7.0",
    "vite": "^6.0.0",
    "vitest": "^3.0.0"
  }
}
```

```json
// apps/aifina-web/tsconfig.json
{
  "compilerOptions": {
    "target": "ES2022",
    "lib": ["ES2022", "DOM", "DOM.Iterable"],
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "jsx": "react-jsx",
    "strict": true,
    "noUncheckedIndexedAccess": true,
    "exactOptionalPropertyTypes": true,
    "noImplicitOverride": true,
    "noEmit": true,
    "skipLibCheck": true
  },
  "include": ["src"]
}
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Изоляция `unsafe` FRB и фасад `crates/aifina-client-bridge/src/{lib,api}.rs`

В Rust Edition 2024 `#[no_mangle]` и C-ABI требуют явного `unsafe`, поэтому `crates/aifina-core`, `crates/aifina-ports` и `crates/aifina-studio` компилируются под `#![forbid(unsafe_code)]`, а `crates/aifina-client-bridge` является единственной границей `frb_generated.rs`. Запрещены `#[frb(opaque)]` и `RustAutoOpaque` — используются строго явные `crate::frb_generated::RustOpaque<T>` (`T: Send + Sync`).

```rust
// crates/aifina-rs/crates/aifina-client-bridge/src/lib.rs
#![deny(unsafe_code)]

#[allow(unsafe_code, clippy::all)]
mod frb_generated;
pub mod api;
```

```rust
// crates/aifina-rs/crates/aifina-client-bridge/src/api.rs
use std::sync::{Arc, OnceLock};
use flutter_rust_bridge::frb;
use crate::frb_generated::{RustOpaque, StreamSink};
use aifina_core::{Money, PrefixedUlid};
use aifina_studio::{FormDeltaPatch, FormSession, GridSession, UiSchemaV2};

/// Канонический DTO денег на проводе FRB v2 и HTTP/WS:
/// `minor` — строго каноническая десятичная ASCII-строка (0 f64/double!).
#[frb(serialize)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MoneyDto {
    pub minor: String,
    pub currency: String,
}

impl TryFrom<MoneyDto> for Money {
    type Error = String;
    fn try_from(dto: MoneyDto) -> Result<Self, Self::Error> {
        if dto.minor.is_empty()
            || dto.minor.contains('.')
            || dto.minor.contains('e')
            || dto.minor.contains('E')
            || (dto.minor.starts_with('0') && dto.minor.len() > 1)
            || dto.minor.starts_with("-0")
        {
            return Err("aifina.core.non_canonical_money_string".to_owned());
        }
        let minor = dto
            .minor
            .parse::<i64>()
            .map_err(|_| "aifina.core.money_i64_overflow".to_owned())?;
        let currency = aifina_core::CurrencyCode::parse(&dto.currency)
            .map_err(|_| "aifina.core.invalid_iso4217_currency".to_owned())?;
        Ok(Money { minor, currency })
    }
}

impl From<Money> for MoneyDto {
    fn from(m: Money) -> Self {
        Self {
            minor: m.minor.to_string(),
            currency: m.currency.as_str().to_owned(),
        }
    }
}

#[frb(serialize)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IntentEventDto {
    pub event_id: String,
    pub kind: String,
    pub payload_jcs: String,
}

pub struct StandaloneKernelHandle {
    // Внутренняя синхронизация внутри RustOpaque — БЕЗ внешнего RwLock (RustAutoOpaque запрещён)
    pub(crate) shutdown_token: tokio_util::sync::CancellationToken,
}

#[frb(serialize)]
pub async fn dispatch_command_json(
    kernel: RustOpaque<StandaloneKernelHandle>,
    command_jcs: String,
) -> Result<String, String> {
    let _ = (&kernel, &command_jcs);
    // Делегирует в CommandBus (aifina-ports) и возвращает канонический RFC 8785 JCS CommandReceipt
    Err("wire_command_bus_adapter".to_owned())
}

#[frb(serialize)]
pub async fn fetch_ui_schema_v2(
    kernel: RustOpaque<StandaloneKernelHandle>,
    schema_id: String,
) -> Result<String, String> {
    let _ = (&kernel, &schema_id);
    // Возвращает канонический JSON UiSchemaV2, уже прошедший серверный CatalogGuard
    Err("wire_ui_schema_provider".to_owned())
}

/// Поток бинарных артефактов (PDF/A, сканы): строго CST+DCO по умолчанию (БЕЗ #[frb(serialize)]).
/// В Dart приходит как Uint8List через Dart_PostCObject без копирования сериализацией.
pub async fn load_attachment_bytes(
    kernel: RustOpaque<StandaloneKernelHandle>,
    vault_uri: String,
) -> Result<Vec<u8>, String> {
    let _ = (&kernel, &vault_uri);
    Err("wire_file_custody_port".to_owned())
}

pub fn subscribe_intents(
    kernel: RustOpaque<StandaloneKernelHandle>,
    sink: StreamSink<IntentEventDto>,
) -> Result<(), String> {
    let token = kernel.shutdown_token.clone();
    let _ = (token, sink);
    Ok(())
}

/// Детерминированный сброс WAL (wal_checkpoint(TRUNCATE) с busy == 0 && log == checkpointed)
/// перед закрытием Desktop-окна (window_manager: setPreventClose(false) -> close()).
#[frb(serialize)]
pub async fn shutdown_graceful(kernel: RustOpaque<StandaloneKernelHandle>) -> Result<(), String> {
    kernel.shutdown_token.cancel();
    Ok(())
}
```

### 2.2 Dart Pub Workspace: `MoneyDto`, `AifinaTransport` и `CatalogGuard` (`apps/aifina-client`)

В 64-битной Dart VM (Native Desktop/Mobile ONLY — 0 Flutter Web!) тип `int` является точным знаковым 64-битным целым, но на всех JSON/FRB швах `minor` **всегда** остаётся десятичной строкой `String`, а `double` категорически запрещён.

```dart
// apps/aifina-client/lib/src/transport/aifina_transport.dart
import 'dart:async';
import 'dart:convert';

final RegExp _canonicalMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _iso4217Re = RegExp(r'^[A-Z]{3}$');

/// Неизменяемый денежный DTO без единого `double`.
/// Wire-формат: {"minor":"1250050","currency":"RUB"}.
final class MoneyDto {
  const MoneyDto._({
    required this.minorString,
    required this.minorInt64,
    required this.currency,
  });

  final String minorString;
  final int minorInt64;
  final String currency;

  factory MoneyDto.fromJson(Map<String, Object?> json) {
    final Object? rawMinor = json['minor'];
    final Object? rawCurrency = json['currency'];
    if (rawMinor is! String || !_canonicalMinorRe.hasMatch(rawMinor)) {
      throw const FormatException(
        'aifina.core.invalid_money_minor: JSON string i64 required (no number/float)',
      );
    }
    if (rawCurrency is! String || !_iso4217Re.hasMatch(rawCurrency)) {
      throw const FormatException(
        'aifina.core.invalid_iso4217_currency: 3 uppercase ASCII letters required',
      );
    }
    final int parsed = int.parse(rawMinor);
    if (parsed.toString() != rawMinor) {
      throw const FormatException('aifina.core.money_i64_roundtrip_mismatch');
    }
    return MoneyDto._(
      minorString: rawMinor,
      minorInt64: parsed,
      currency: rawCurrency,
    );
  }

  Map<String, String> toJson() => <String, String>{
        'minor': minorString,
        'currency': currency,
      };

  /// Чистое отображение ISO 4217 (2 знака после запятой) на целочисленной арифметике `int`.
  String formatDisplay({String thousandsSep = '\u00A0', String decSep = ','}) {
    final bool negative = minorInt64 < 0;
    final String digits = negative ? minorString.substring(1) : minorString;
    final String padded = digits.padLeft(3, '0');
    final String frac = padded.substring(padded.length - 2);
    final String whole = padded.substring(0, padded.length - 2);
    final StringBuffer out = StringBuffer(negative ? '−' : '');
    for (int i = 0; i < whole.length; i++) {
      final int remaining = whole.length - i;
      if (i > 0 && remaining % 3 == 0) {
        out.write(thousandsSep);
      }
      out.write(whole[i]);
    }
    out
      ..write(decSep)
      ..write(frac)
      ..write(' ')
      ..write(currency);
    return out.toString();
  }
}

/// Единый транспортный контракт для тонкого Flutter-клиента:
/// - `FrbNativeTransport` (Offline Desktop/Mobile через RustOpaque + SSE)
/// - `HttpWsTransport` (Cloud / On-Prem к `aifina-api`)
abstract interface class AifinaTransport {
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId);
  Future<Map<String, Object?>> dispatchCommand(
    String commandName,
    Map<String, Object?> payload, {
    required String idempotencyKey,
  });
  Stream<Map<String, Object?>> subscribeIntents();
  Future<void> dispose();
}

/// Нормативная 12-компонентная / 31-рёберная матрица CatalogGuard (`specs/v2/08 §2.1`).
enum AfComponentKind {
  afPage('AfPage'),
  afSection('AfSection'),
  afTabs('AfTabs'),
  afCard('AfCard'),
  afForm('AfForm'),
  afField('AfField'),
  afDataGrid('AfDataGrid'),
  afToolbar('AfToolbar'),
  afFilterBar('AfFilterBar'),
  afReportSkd('AfReportSkd'),
  afKpi('AfKpi'),
  afWebViewSlot('AfWebViewSlot');

  const AfComponentKind(this.wireName);
  final String wireName;

  static AfComponentKind? tryParse(String? raw) {
    for (final kind in values) {
      if (kind.wireName == raw) return kind;
    }
    return null;
  }
}

final class ClientCatalogGuard {
  static const Map<AfComponentKind, Set<AfComponentKind>> allowedChildren = {
    AfComponentKind.afPage: {
      AfComponentKind.afToolbar,
      AfComponentKind.afFilterBar,
      AfComponentKind.afSection,
      AfComponentKind.afTabs,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afKpi,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afSection: {
      AfComponentKind.afToolbar,
      AfComponentKind.afFilterBar,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afKpi,
      AfComponentKind.afField,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afTabs: {
      AfComponentKind.afSection,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afCard: {
      AfComponentKind.afForm,
      AfComponentKind.afField,
      AfComponentKind.afKpi,
      AfComponentKind.afToolbar,
    },
    AfComponentKind.afForm: {
      AfComponentKind.afField,
      AfComponentKind.afDataGrid,
    },
    AfComponentKind.afField: {},
    AfComponentKind.afDataGrid: {},
    AfComponentKind.afToolbar: {},
    AfComponentKind.afFilterBar: {},
    AfComponentKind.afReportSkd: {},
    AfComponentKind.afKpi: {},
    AfComponentKind.afWebViewSlot: {},
  };

  static void assertValidTree(Map<String, Object?> schemaJson) {
    if (schemaJson['schemaVersion'] != 'aifina.ui/v2') {
      throw const FormatException('UNSUPPORTED_UI_SCHEMA_VERSION');
    }
    final Object? root = schemaJson['root'];
    if (root is! Map<String, Object?> || root['component'] != 'AfPage') {
      throw const FormatException('UNALLOWED_PARENT: root must be AfPage');
    }
    _walk(root, AfComponentKind.afPage, 0, <String>{});
  }

  static void _walk(
    Map<String, Object?> node,
    AfComponentKind kind,
    int containerDepth,
    Set<String> seenIds,
  ) {
    final String? id = node['id'] as String?;
    if (id == null || !seenIds.add(id)) {
      throw FormatException('DUPLICATE_OR_MISSING_NODE_ID: $id');
    }
    final Object? rawChildren = node['children'];
    if (rawChildren == null) return;
    if (rawChildren is! List<Object?>) {
      throw FormatException('INVALID_CHILDREN_ARRAY: $id');
    }
    final Set<AfComponentKind> allowed = allowedChildren[kind]!;
    for (final Object? child in rawChildren) {
      if (child is! Map<String, Object?>) {
        throw FormatException('INVALID_CHILD_NODE: $id');
      }
      final AfComponentKind? childKind =
          AfComponentKind.tryParse(child['component'] as String?);
      if (childKind == null || !allowed.contains(childKind)) {
        throw FormatException(
          'UNALLOWED_CHILD / UNALLOWED_PARENT: ${kind.wireName} -> ${child['component']}',
        );
      }
      final bool isContainer = childKind == AfComponentKind.afSection ||
          childKind == AfComponentKind.afTabs ||
          childKind == AfComponentKind.afCard;
      final int nextDepth = isContainer ? containerDepth + 1 : containerDepth;
      if (nextDepth > 2) {
        throw FormatException('AXF_MAX_CONTAINER_DEPTH_EXCEEDED: ${child['id']}');
      }
      _walk(child, childKind, nextDepth, seenIds);
    }
  }
}

/// Безопасный жизненный цикл Desktop-окна (`apps/aifina-client/lib/main_desktop.dart`):
/// windowManager.destroy() ЗАПРЕЩЁН (v2/07 §4, P1.6 §5)!
/// При закрытии окна:
///   onWindowClose() async {
///     await transport.dispose(); // вызывает Rust `shutdown_graceful` (WAL TRUNCATE)
///     await windowManager.setPreventClose(false);
///     await windowManager.close();
///   }
```

### 2.3 Windows Skia Opt-Out (`apps/aifina-client/windows/runner/main.cpp`) и Build Hook (`hook/build.dart`)

```cpp
// apps/aifina-client/windows/runner/main.cpp — фрагмент до создания FlutterViewController
// Закрывает flutter#183495/#191860/#197347: старт < 400 ms вместо 618–1232 ms ANGLE,
// и исключает 0xC0000005 до выхода нативного Vulkan-композитора Windows.
std::vector<std::string> command_line_arguments = GetCommandLineArguments();
command_line_arguments.push_back("--no-enable-impeller");
project.set_dart_entrypoint_arguments(std::move(command_line_arguments));
```

```dart
// apps/aifina-client/packages/aifina_bridge/hook/build.dart — обход FRB Issue #3296
import 'dart:io';
import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';

void main(List<String> args) async {
  await build(args, (input, output) async {
    final String prebuiltDir =
        (input.userDefines['prebuilt_lib_dir'] as String?) ?? '';
    if (prebuiltDir.isNotEmpty) {
      final String libName = switch (input.config.code.targetOS) {
        OS.windows => 'aifina_client_bridge.dll',
        OS.macOS || OS.iOS => 'libaifina_client_bridge.dylib',
        _ => 'libaifina_client_bridge.so',
      };
      output.assets.code.add(
        CodeAsset(
          package: input.packageName,
          name: 'src/rust/frb_generated.dart',
          linkMode: DynamicLoadingBundled(),
          file: Uri.file('$prebuiltDir${Platform.pathSeparator}$libName'),
        ),
      );
      return;
    }
    // Иначе делегирует в RustBuilder (`native_toolchain_rust >= 1.1.1`)
    // с корневым `.cargo/config.toml` (`target-dir = "target/frb-native"`, `rustc-wrapper = "sccache"`).
  });
}
```

### 2.4 Thin React 19 / TS Web Каркас (`apps/aifina-web/src/transport/apiClient.ts` и `src/App.tsx`)

```ts
// apps/aifina-web/src/transport/apiClient.ts
// СТРОГО: tsc --strict, noUncheckedIndexedAccess, 0 `any`, 0 `number` для денег!

export type MinorUnitsStr = string & { readonly __brand: 'MinorUnitsI64' };
export type CurrencyCode = string & { readonly __brand: 'Iso4217Currency' };
export type PrefixedUlid = string & { readonly __brand: 'PrefixedUlid' };

export type MoneyDto = Readonly<{
  minor: MinorUnitsStr;
  currency: CurrencyCode;
}>;

const CANONICAL_I64_RE = /^(?:0|-?[1-9][0-9]{0,18})$/;
const ISO_4217_RE = /^[A-Z]{3}$/;
const PREFIXED_ULID_RE = /^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$/;
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

export function parseMoneyDto(raw: unknown): MoneyDto {
  if (typeof raw !== 'object' || raw === null) {
    throw new TypeError('aifina.core.invalid_money_object');
  }
  const rec = raw as Record<string, unknown>;
  if (typeof rec['minor'] !== 'string' || !CANONICAL_I64_RE.test(rec['minor'])) {
    throw new TypeError('aifina.core.money_minor_must_be_canonical_string');
  }
  const val = BigInt(rec['minor']);
  if (val < I64_MIN || val > I64_MAX) {
    throw new RangeError('aifina.core.money_i64_out_of_range');
  }
  if (typeof rec['currency'] !== 'string' || !ISO_4217_RE.test(rec['currency'])) {
    throw new TypeError('aifina.core.invalid_iso4217_currency');
  }
  return {
    minor: rec['minor'] as MinorUnitsStr,
    currency: rec['currency'] as CurrencyCode,
  };
}

export function parsePrefixedUlid(raw: unknown): PrefixedUlid {
  if (typeof raw !== 'string' || !PREFIXED_ULID_RE.test(raw)) {
    throw new TypeError('aifina.core.invalid_prefixed_ulid');
  }
  return raw as PrefixedUlid;
}

/** Форматирование ISO 4217 строго через BigInt — `9007199254740993` (> 2^53) без потери бита. */
export function formatMoneyDto(m: MoneyDto, thousandsSep = '\u00A0', decSep = ','): string {
  const n = BigInt(m.minor);
  const neg = n < 0n;
  const digits = (neg ? -n : n).toString().padStart(3, '0');
  const frac = digits.slice(-2);
  const whole = digits.slice(0, -2).replace(/\B(?=(\d{3})+(?!\d))/g, thousandsSep);
  return `${neg ? '−' : ''}${whole}${decSep}${frac} ${m.currency}`;
}

export type AfComponentKind =
  | 'AfPage'
  | 'AfSection'
  | 'AfTabs'
  | 'AfCard'
  | 'AfForm'
  | 'AfField'
  | 'AfDataGrid'
  | 'AfToolbar'
  | 'AfFilterBar'
  | 'AfReportSkd'
  | 'AfKpi'
  | 'AfWebViewSlot';

export const CATALOG_ALLOWED_CHILDREN: Readonly<Record<AfComponentKind, ReadonlySet<AfComponentKind>>> = {
  AfPage: new Set(['AfToolbar', 'AfFilterBar', 'AfSection', 'AfTabs', 'AfCard', 'AfForm', 'AfDataGrid', 'AfReportSkd', 'AfKpi', 'AfWebViewSlot']),
  AfSection: new Set(['AfToolbar', 'AfFilterBar', 'AfCard', 'AfForm', 'AfDataGrid', 'AfReportSkd', 'AfKpi', 'AfField', 'AfWebViewSlot']),
  AfTabs: new Set(['AfSection', 'AfCard', 'AfForm', 'AfDataGrid', 'AfReportSkd', 'AfWebViewSlot']),
  AfCard: new Set(['AfForm', 'AfField', 'AfKpi', 'AfToolbar']),
  AfForm: new Set(['AfField', 'AfDataGrid']),
  AfField: new Set(),
  AfDataGrid: new Set(),
  AfToolbar: new Set(),
  AfFilterBar: new Set(),
  AfReportSkd: new Set(),
  AfKpi: new Set(),
  AfWebViewSlot: new Set(),
};

export interface UiNodeBase {
  readonly id: string;
  readonly component: AfComponentKind;
  readonly children?: readonly UiNodeBase[];
}

export interface UiSchemaV2 {
  readonly schemaVersion: 'aifina.ui/v2';
  readonly schemaId: string;
  readonly revisionId: PrefixedUlid;
  readonly title: string;
  readonly entityRef: string;
  readonly brandOklch: readonly [string, string, string];
  readonly root: UiNodeBase & { readonly component: 'AfPage' };
}

export function validateUiSchemaCatalog(schema: UiSchemaV2): void {
  const seen = new Set<string>();
  const walk = (node: UiNodeBase, containerDepth: number): void => {
    if (seen.has(node.id)) {
      throw new Error(`DUPLICATE_NODE_ID:${node.id}`);
    }
    seen.add(node.id);
    const allowed = CATALOG_ALLOWED_CHILDREN[node.component];
    for (const child of node.children ?? []) {
      if (!allowed.has(child.component)) {
        throw new Error(`UNALLOWED_CHILD:${node.component}->${child.component}`);
      }
      const isContainer =
        child.component === 'AfSection' ||
        child.component === 'AfTabs' ||
        child.component === 'AfCard';
      const nextDepth = isContainer ? containerDepth + 1 : containerDepth;
      if (nextDepth > 2) {
        throw new Error(`AXF_MAX_CONTAINER_DEPTH_EXCEEDED:${child.id}`);
      }
      walk(child, nextDepth);
    }
  };
  walk(schema.root, 0);
}

export class AifinaApiClient {
  constructor(
    private readonly baseUrl: string,
    private readonly apiVersion = '2026-10-01',
  ) {}

  async fetchUiSchemaV2(schemaId: string, signal?: AbortSignal): Promise<UiSchemaV2> {
    const res = await fetch(`${this.baseUrl}/api/v1/ui/screens/${encodeURIComponent(schemaId)}`, {
      method: 'GET',
      headers: {
        Accept: 'application/json',
        'AiFina-Version': this.apiVersion,
      },
      credentials: 'include',
      signal,
    });
    if (!res.ok) {
      throw new Error(`HTTP_${res.status}`);
    }
    const schema = (await res.json()) as UiSchemaV2;
    validateUiSchemaCatalog(schema);
    return schema;
  }

  async dispatchCommand<TResp>(
    path: string,
    body: Readonly<Record<string, unknown>>,
    idempotencyKey: string,
    signal?: AbortSignal,
  ): Promise<TResp> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        'AiFina-Version': this.apiVersion,
        'Idempotency-Key': idempotencyKey,
      },
      credentials: 'include',
      body: JSON.stringify(body),
      signal,
    });
    if (!res.ok) {
      throw new Error(`HTTP_${res.status}`);
    }
    return (await res.json()) as TResp;
  }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Платформенные инварианты и обходы CVE/багов

| Инвариант / баг | Обязательное решение в `P1.6` | Что категорически запрещено |
| --- | --- | --- |
| **RUSTSEC-2026-0543 (`chrono`)** | В `aifina-client-bridge/Cargo.toml` строго `flutter_rust_bridge = { version = "=2.13.0", default-features = false, features = ["rust-async", "thread-pool", "backtrace", "log"] }`. | Включение дефолтных фич FRB или прямое добавление `chrono`. |
| **Rust Edition 2024 `unsafe` C-ABI** | `crates/aifina-studio` и `aifina-core` держат `#![forbid(unsafe_code)]`; автогенерированный `frb_generated.rs` изолирован строго в `crates/aifina-client-bridge`. | `#[allow(unsafe_code)]` в доменных крейтах или ручной C11 FFI `aifina-ffi/src/lib.rs`. |
| **Паники на C-ABI границе** | Во всех профилях (`dev`, `release`) `panic = "unwind"`, `strip = "none"` (символы выносятся в `.pdb`/`.dSYM`/`.debug` для Windows `#2200`). | `panic = "abort"` (убивает процесс Flutter без `CatchUnwindWithBacktrace`). |
| **FRB Issue #3296 + `flutter test` без Cargo** | Dart Pub Workspace (`aifina_contracts` / `aifina_ui` / `aifina_bridge`), `target-dir = "target/frb-native"` вне Dart-пакета, `hooks.user_defines.aifina_bridge.prebuilt_lib_dir`. | Запуск Cargo при каждом `flutter test` в `aifina_ui`. |
| **Утечка Rust Heap через `RustOpaque`** | `Dart GC` не отслеживает размер памяти в Rust: `dispose()` вызывается детерминированно в `State.dispose()` и при закрытии окна. | `#[frb(opaque)]` / `RustAutoOpaque` или оставление `RustOpaque` на откуп финализатору GC. |
| **Windows Skia opt-out & Close** | `--no-enable-impeller` в `windows/runner/main.cpp` (`< 400 ms` старт); закрытие через `shutdown_graceful` → `windowManager.setPreventClose(false)` → `windowManager.close()`. | `windowManager.destroy()` (обрывает WAL checkpoint), мультиокна Windows под ANGLE (`0xC0000005`). |
| **0% бизнес-логики и БД в UI** | Оба клиента не имеют SQLite/PG драйверов и не считают налоги/итоги; `MoneyDto` на проводе всегда строковый (`9007199254740993` без потери бита). | `sqlite3`, `drift`, `postgres`, `dart:js`, `dart:html`, `package:js`, Flutter Web, `any`, `minor: number`. |

### 3.2 Коды ошибок границы транспорта и `CatalogGuard` (RFC 9457)

| Код (`code` / `type`) | HTTP | Причина | Обязательный `hint` |
| --- | --- | --- | --- |
| `aifina.core.invalid_money_minor` (`urn:aifina:problem:core:invalid_money_minor`) | `400` | В `MoneyDto.minor` передано JSON-число, `float` или неканоническая строка (`"0125"`, `"-0"`, `"12.50"`). | «Передайте `minor` как каноническую десятичную строку целых минорных единиц `i64` без ведущих нулей и дробной части.» |
| `aifina.studio.unallowed_child` (`urn:aifina:problem:studio:unallowed_child`) | `422` | Нарушена 31-рёберная матрица вложенности `CatalogGuard`. | «Укажите допустимого родителя/потомка из 12-компонентного каталога `ui-schema-v2.schema.json`.» |
| `aifina.studio.unallowed_parent` (`urn:aifina:problem:studio:unallowed_parent`) | `422` | Корневой узел не `AfPage` или недопустимый родитель компонента. | «Корнем `UiSchemaV2` может быть только `AfPage`; проверьте `allowedParents`.» |
| `aifina.studio.axf_depth_exceeded` (`urn:aifina:problem:studio:axf_depth_exceeded`) | `422` | Глубина контейнеров (`AfSection`/`AfTabs`/`AfCard`) превысила `2`. | «Уменьшите вложенность контейнеров до `<= 2` уровней по бюджету `AXF v1`.» |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-кейсы каркаса тонких UI

| Тест-файл и функция | Входные векторы | Ожидаемые ассерты |
| --- | --- | --- |
| `apps/aifina-client/test/thin_client_transport_test.dart` → `money_dto_rejects_numbers_and_formats_int64` | `{"minor": 1250050, "currency": "RUB"}`, `{"minor": "12500.50", "currency": "RUB"}`, `{"minor": "0125", "currency": "RUB"}`, валидный `{"minor": "9007199254740993", "currency": "RUB"}` | 3 невалидных бросают `FormatException`; валидный `9007199254740993` проходит round-trip `toJson()` побитово и форматируется без `double`. |
| `apps/aifina-client/test/thin_client_transport_test.dart` → `client_catalog_guard_enforces_31_edges` | Все 144 пары `12 × 12` `AfComponentKind` + дерево с глубиной `3` | Ровно 31 разрешённая пара проходит, 113 запрещённых и глубина `3` бросают `FormatException` (`UNALLOWED_CHILD` / `AXF_MAX_CONTAINER_DEPTH_EXCEEDED`). |
| `apps/aifina-client/test/thin_client_transport_test.dart` → `transport_abstracts_frb_and_http_without_db` | Мок `AifinaTransport` (`FrbNativeTransport` и `HttpWsTransport`) | Вызовы `fetchUiSchemaV2` и `dispatchCommand` с `Idempotency-Key` работают без SQLite/Cargo. |
| `apps/aifina-web/src/transport/apiClient.test.ts` → `parseMoneyDto_and_formatMoneyDto_bigint_precision` | `9007199254740993` (`2^53 + 1`), `-1250050`, JSON number `1250050`, `"0125"`, `"9223372036854775808"` (`> i64::MAX`) | Валидные строки форматируются точно через `BigInt` (`90 071 992 547 409,93 RUB`, `−12 500,50 RUB`); числа/переполнение бросают `TypeError`/`RangeError`. |
| `apps/aifina-web/src/transport/apiClient.test.ts` → `validateUiSchemaCatalog_parity_with_flutter` | Эталонный JSON из `plan/examples/schemas/ui-schema-v2.schema.json` + нелегальная пара `AfForm -> AfTabs` | Эталон валиден; нелегальная пара бросает `UNALLOWED_CHILD:AfForm->AfTabs`. |

### 4.2 Команды проверки (из `P1.6 §5`)

```bash
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
! grep -rnE '(dart:js\b|dart:html\b|package:js/|package:sqlite3|package:drift|package:postgres|litestream)' "$REPO_DIR/apps/aifina-client/lib"
! grep -rnF 'windowManager.destroy(' "$REPO_DIR/apps/aifina-client/lib"
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-client-bridge --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-client-bridge
(cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit)
```
