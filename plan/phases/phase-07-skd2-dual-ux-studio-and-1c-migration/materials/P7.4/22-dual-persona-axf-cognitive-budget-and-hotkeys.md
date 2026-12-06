# P7.4 · Материал #22 — Двуликий UX `AXF v1`, YAML (`serde-saphyr` + `oneyaml`), OKLCH-брендинг и Keyboard-First пульт Главбуха

> **Карточка задачи:** [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](../../P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md)
> **Нормативные спеки:** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 §2`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`v2/07 §4`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08 §2`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`ui-schema-v2.schema.json`](../../../../examples/schemas/ui-schema-v2.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение чертежа:** Полные Rust/Dart/TS контракты серверного компилятора `AxfCompiler` (2D-бюджет `AXF v1`, формула `visibility = eligibility ∩ PDP ∩ persona ∩ budget`), YAML-загрузчика (`serde-saphyr` + `oneyaml = 1.2.0` с защитой от alias-bomb), OKLCH White-Label брендинга (`brandOklch` + 16-iter gamut-mapping без `withOpacity`/`saveLayer`), Кокпита Владельца (`<= 10 s`, 5 сигналов, нейтральная семантика ЕНП), Пульта Главбуха (1С-хоткеи `F2/F4/F5/F6/F8/F9/Ins/Del/Ctrl+Enter/Ctrl+K`, `GridNavMode`/`CellEditMode`, `PrefetchRingBuffer(depth: 3)` `<= 50 ms`, `PENDING_SERVER_ACK -> POSTED`) и двухуровневого `MdiWorkspaceHost` (`MAX_MOUNTED_TABS = 8 / 3`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P7.4`

| Слой | Файлы из `Locked Write Set` | Ответственность |
| --- | --- | --- |
| **Rust Studio Engine** (`crates/aifina-studio`) | `src/axf_compiler.rs`, `src/personas/owner_cockpit_schema.rs`, `src/personas/chief_workbench_schema.rs`, `src/lib.rs`, `tests/dual_persona_axf_budget_and_neutral_tax_test.rs` | `#![forbid(unsafe_code)]`. `AxfCompiler` (`visibility = eligibility ∩ PDP ∩ persona ∩ budget`, `<= 9` секций, глубина `<= 2`, `<= 1` primary, `<= 25` виджетов, `0` modal-on-modal), парсинг экранных пресетов на `serde-saphyr` + `oneyaml = "1.2.0"`, генерация единого JSON `UiSchemaV2` для обеих персон. |
| **Rust Cloud/On-Prem API** (`crates/aifina-api`) | `src/routes/ui_schema.rs` | `GET /api/v1/ui/shell`, `GET /api/v1/ui/screens/{screen_key}`, `POST /api/v1/ui/command-palette/search` (OpenAPI 3.1 `utoipa`, RFC 8785 JCS). |
| **Thin Flutter Native** (`apps/aifina-client`) | `lib/src/shell/af_dual_persona_shell.dart`, `lib/src/theme/aifina_oklch_tokens.dart`, `lib/src/cockpit/af_owner_cockpit_view.dart`, `lib/src/workbench/{chief_shortcut_router,ctrl_k_palette,detail_split_doc_workbench,prefetch_ring_buffer}.dart`, `lib/main_desktop.dart`, `lib/aifina_client.dart`, 3 тест-файла в `test/` | `MdiWorkspaceHost` (`MAX_MOUNTED_TABS = 8` Desktop / `3` Mobile + `Offstage`/`TickerMode`/`ExcludeFocus`/`FocusScopeNode` + `TabUiBookmark`), OKLCH `AifinaTokens` (16-iter gamut-mapping, `.withValues(alpha:)`), аппаратная биометрия `HumanActorProof` (без `local_auth` bool!), `pdfrx ^3.2.0` / `printing ^5.15.0` / `share_plus ^12.0.2` / `cunning_document_scanner ^1.4.0`. |
| **Thin React 19 Web** (`apps/aifina-web`) | `src/shell/AfDualPersonaShell.tsx`, `src/cockpit/AfOwnerCockpitView.tsx`, `src/workbench/{chiefShortcutRouter.ts,CtrlKPalette.tsx,DetailSplitDocWorkbench.tsx,prefetchRingBuffer.ts}`, `src/App.tsx`, `src/__tests__/dualPersonaParity.test.tsx` | 100% паритет по тому же `UiSchemaV2` JSON, CSS `oklch(...)` брендинг, `GridNavMode`/`CellEditMode`, `detail-split` + `ocr_bbox_json`, `PrefetchRingBuffer(depth: 3)` `<= 50 ms`, `PENDING_SERVER_ACK -> POSTED`. |

### 1.2 Точные пины зависимостей (строго по `Cargo.workspace.toml` и `v2/01`, `v2/07`, `v2/08`)

- **Rust:** `serde-saphyr = "0.0.15"` (YAML 1.2 + alias-bomb DoS бюджеты; **`serde_yaml` / `serde_yml` ЗАПРЕЩЕНЫ**), `oneyaml = "1.2.0"` (сохранение комментариев в Git-диффах), `cel = { version = "=0.16.1", default-features = false }`, `serde_json_canonicalizer = "=0.4.1"`.
- **Flutter Native:** `pdfrx: ^3.2.0`, `printing: ^5.15.0`, `share_plus: ^12.0.2`, `cunning_document_scanner: ^1.4.0`, `two_dimensional_scrollables: ^0.5.7`, `window_manager: ^0.7.2`. **Запрещено:** `local_auth` bool для `HumanActorProof`, `main_web.dart`, `flutter_bootstrap.js`, `dart2wasm`, `skwasm`, `dart:js`, `dart:html`, `withOpacity()`, `saveLayer()` поверх гридов.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 `crates/aifina-studio/src/axf_compiler.rs` — 2D-бюджет `AXF v1`, YAML с защитой от alias-bomb и переключение персон

```rust
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic, clippy::lossy_float_literal, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde::{Deserialize, Serialize};
use aifina_core::{Money, PrefixedUlid};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellPersona {
    Owner,
    ChiefAccountant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxDensity {
    Comfortable, // 44 px (Owner)
    Compact,     // 28 px (ChiefAccountant)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxIntent {
    Neutral,
    Positive,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxfBudgetLimits {
    pub max_sections: u8,        // <= 9 (7 +- 2)
    pub max_widgets: u8,         // <= 25
    pub max_container_depth: u8, // <= 2
    pub max_primary_actions: u8, // <= 1
    pub max_nav_rail_items: u8,  // <= 5 (Owner) | <= 7 (ChiefAccountant)
    pub max_modal_depth: u8,     // строго <= 1 (0 modal-on-modal!)
}

impl AxfBudgetLimits {
    pub const fn for_persona(persona: ShellPersona) -> Self {
        match persona {
            ShellPersona::Owner => Self {
                max_sections: 9,
                max_widgets: 25,
                max_container_depth: 2,
                max_primary_actions: 1,
                max_nav_rail_items: 5,
                max_modal_depth: 1,
            },
            ShellPersona::ChiefAccountant => Self {
                max_sections: 9,
                max_widgets: 25,
                max_container_depth: 2,
                max_primary_actions: 1,
                max_nav_rail_items: 7,
                max_modal_depth: 1,
            },
        }
    }

    pub const fn default_density(persona: ShellPersona) -> AxDensity {
        match persona {
            ShellPersona::Owner => AxDensity::Comfortable,
            ShellPersona::ChiefAccountant => AxDensity::Compact,
        }
    }
}

/// Лимиты защиты от YAML alias-bomb (billion laughs) в `serde-saphyr` (YAML 1.2).
pub const YAML_MAX_NODES: usize = 8_192;
pub const YAML_MAX_DEPTH: usize = 32;
pub const YAML_MAX_ALIAS_EXPANSIONS: usize = 128;
pub const YAML_MAX_INPUT_BYTES: usize = 512 * 1024; // 512 KiB

#[derive(Debug, Clone, thiserror::Error)]
pub enum AxfCompileError {
    #[error("aifina.studio.yaml_budget_exceeded: {0}")]
    YamlBudgetExceeded(String),
    #[error("aifina.studio.axf_sections_exceeded: found {found}, max {max}")]
    SectionsExceeded { found: usize, max: usize },
    #[error("aifina.studio.axf_widgets_exceeded: found {found}, max {max}")]
    WidgetsExceeded { found: usize, max: usize },
    #[error("aifina.studio.axf_depth_exceeded: found {found}, max {max}")]
    DepthExceeded { found: usize, max: usize },
    #[error("aifina.studio.axf_multiple_primary_actions: found {found}")]
    MultiplePrimaryActions { found: usize },
    #[error("aifina.studio.axf_nav_rail_exceeded: found {found}, max {max}")]
    NavRailExceeded { found: usize, max: usize },
    #[error("aifina.studio.modal_on_modal_forbidden")]
    ModalOnModalForbidden,
    #[error("aifina.studio.invalid_brand_oklch: {0}")]
    InvalidBrandOklch(String),
}

/// Безопасный парсер YAML 1.2 поверх `serde-saphyr` с DoS-бюджетами против alias-bomb.
pub fn parse_yaml_safe<T: for<'de> Deserialize<'de>>(raw_yaml: &str) -> Result<T, AxfCompileError> {
    if raw_yaml.len() > YAML_MAX_INPUT_BYTES {
        return Err(AxfCompileError::YamlBudgetExceeded("input > 512 KiB".to_owned()));
    }
    let opts = serde_saphyr::Options::default()
        .with_budget(
            serde_saphyr::Budget::default()
                .max_nodes(YAML_MAX_NODES)
                .max_depth(YAML_MAX_DEPTH)
                .max_aliases(YAML_MAX_ALIAS_EXPANSIONS),
        );
    serde_saphyr::from_str_with_options(raw_yaml, opts)
        .map_err(|e| AxfCompileError::YamlBudgetExceeded(e.to_string()))
}

/// Формула видимости `visibility = eligibility ∩ PDP ∩ persona ∩ budget` (вычисляется строго в Rust).
#[derive(Debug, Clone, Copy)]
pub struct VisibilityInputs {
    pub entity_eligible: bool,
    pub pdp_allowed: bool,
    pub matches_persona: bool,
    pub within_budget: bool,
}

impl VisibilityInputs {
    pub const fn is_visible(self) -> bool {
        self.entity_eligible && self.pdp_allowed && self.matches_persona && self.within_budget
    }
}

/// Валидация White-Label OKLCH тройки `[L, C, H_deg]` как десятичных строк (0 float в контракте!).
/// L ∈ [0, 1], C ∈ [0, 0.4], H ∈ [0, 360].
pub fn validate_brand_oklch_strings(triple: &[String; 3]) -> Result<(), AxfCompileError> {
    let parse_scaled_micro = |s: &str| -> Result<i64, AxfCompileError> {
        let (w, f) = s.split_once('.').unwrap_or((s, ""));
        if w.is_empty()
            || f.len() > 6
            || !w.bytes().all(|b| b.is_ascii_digit())
            || !f.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(AxfCompileError::InvalidBrandOklch(s.to_owned()));
        }
        let whole = w
            .parse::<i64>()
            .map_err(|_| AxfCompileError::InvalidBrandOklch(s.to_owned()))?;
        let mut frac_padded = f.to_owned();
        while frac_padded.len() < 6 {
            frac_padded.push('0');
        }
        let frac = frac_padded
            .parse::<i64>()
            .map_err(|_| AxfCompileError::InvalidBrandOklch(s.to_owned()))?;
        Ok(whole * 1_000_000 + frac)
    };
    let l = parse_scaled_micro(&triple[0])?;
    let c = parse_scaled_micro(&triple[1])?;
    let h = parse_scaled_micro(&triple[2])?;
    if !(0..=1_000_000).contains(&l)
        || !(0..=400_000).contains(&c)
        || !(0..=360_000_000).contains(&h)
    {
        return Err(AxfCompileError::InvalidBrandOklch(format!("{triple:?}")));
    }
    Ok(())
}
```

### 2.2 Кокпит Владельца (`owner_cockpit_schema.rs`): 5 сигналов, формула `Free Cash` и нейтральная семантика ЕНП

```rust
// crates/aifina-rs/crates/aifina-studio/src/personas/owner_cockpit_schema.rs
use serde::{Deserialize, Serialize};
use aifina_core::Money;
use crate::axf_compiler::AxIntent;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerCockpitInputs {
    /// Остатки 50 + 51 + 52 + 55_экв СТРОГО за вычетом целевых спецсчетов `is_earmarked_igk = true` (55.ИГК)!
    pub liquid_cash_ex_igk: Money,
    /// Налоговый резерв ЕНП (68.90.R) к ближайшей дате 5 / 25 / 28 числа.
    pub tax_reserve_enp: Money,
    /// Защищённый ближайший ФОТ.
    pub protected_payroll: Money,
    /// Покрытие ЕНП живыми деньгами в базисных пунктах (10_000 = 100.00%).
    pub enp_coverage_bps: i64,
    /// Календарных дней до ближайшего дедлайна ЕНП (5 / 25 / 28).
    pub days_to_enp_deadline: i32,
    /// Чистая прибыль MTD (MGMT).
    pub net_profit_mtd: Money,
    /// Прогноз минимума ДС на 30 дней по квантилям P10 / P50 / P90.
    pub cash_forecast_p10: Money,
    pub cash_forecast_p50: Money,
    pub cash_forecast_p90: Money,
    /// Просроченная ДЗ (62.01) и дельта за 7 дней.
    pub overdue_ar: Money,
    pub overdue_ar_delta_7d: Money,
    /// Наличие учётной «красноты» SYS_ACTIVE_RED_SALDO / SYS_PASSIVE_RED_SALDO.
    pub has_accounting_red_saldo: bool,
}

/// Строгий расчёт `Free Cash` на i64/i128 (0 float) — выполняется ТОЛЬКО в Rust!
pub fn compute_free_cash_minor(inp: &OwnerCockpitInputs) -> Result<i64, &'static str> {
    let v = i128::from(inp.liquid_cash_ex_igk.minor)
        - i128::from(inp.tax_reserve_enp.minor)
        - i128::from(inp.protected_payroll.minor);
    i64::try_from(v).map_err(|_| "FREE_CASH_OVERFLOW")
}

/// Железное правило цветовой гигиены ЕНП и финансовых потоков (P7.4 §3 Шаг 2):
/// Штатный резерв/уплата ЕНП = `AxIntent::Neutral`.
/// `AxIntent::Danger` разрешён СТРОГО в 5 случаях:
///   (а) прогноз кассового разрыва < 0 коп.;
///   (б) непокрытый деньгами ЕНП (coverage < 10_000 bps) за <= 3 дня до дедлайна;
///   (в) чистый убыток периода < 0;
///   (г) просроченная ДЗ/КЗ > 0;
///   (д) учётная «краснота» SYS_ACTIVE_RED_SALDO / SYS_PASSIVE_RED_SALDO.
pub fn classify_enp_intent(enp_coverage_bps: i64, days_to_deadline: i32) -> AxIntent {
    if enp_coverage_bps < 10_000 && days_to_deadline <= 3 {
        AxIntent::Danger
    } else if enp_coverage_bps < 10_000 {
        AxIntent::Warning
    } else {
        AxIntent::Neutral // Штатный резерв ЕНП при 100% покрытии НИКОГДА не красный!
    }
}

pub fn classify_cash_gap_intent(p50_minor: i64, p10_minor: i64) -> AxIntent {
    if p50_minor < 0 {
        AxIntent::Danger
    } else if p10_minor < 0 {
        AxIntent::Warning
    } else {
        AxIntent::Neutral
    }
}
```

### 2.3 Flutter Native: OKLCH 16-итерационный Gamut-Mapping (`aifina_oklch_tokens.dart`) и `MdiWorkspaceHost` (`af_dual_persona_shell.dart`)

```dart
// apps/aifina-client/lib/src/theme/aifina_oklch_tokens.dart
import 'dart:math' as math;
import 'dart:ui' show Color, ColorSpace, FontFeature;
import 'package:flutter/material.dart';

/// 16-итерационный бинарный gamut-mapping OKLCH -> ColorSpace.displayP3 (Apple) / sRGB (остальные).
/// Избегает debug-сбоев `Color.lerp` над extendedSRGB и ЗАПРЕЩАЕТ `withOpacity()` (только `.withValues(alpha:)`).
Color oklchToGamutColor({
  required double l,
  required double c,
  required double hDeg,
  required bool useDisplayP3,
  double alpha = 1.0,
}) {
  final double hRad = hDeg * math.pi / 180.0;
  final double cosH = math.cos(hRad);
  final double sinH = math.sin(hRad);

  List<double> toLinearRgb(double chroma) {
    final double a = chroma * cosH;
    final double b = chroma * sinH;
    final double l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    final double m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    final double s_ = l - 0.0894841775 * a - 1.2914855480 * b;
    final double l3 = l_ * l_ * l_;
    final double m3 = m_ * m_ * m_;
    final double s3 = s_ * s_ * s_;
    if (useDisplayP3) {
      // OKLab LMS^3 -> Linear Display P3 (матрица CSS Color 4)
      return <double>[
        3.127769 * l3 - 2.257138 * m3 + 0.129369 * s3,
        -1.091009 * l3 + 2.413330 * m3 - 0.322321 * s3,
        -0.026011 * l3 - 0.508042 * m3 + 1.534053 * s3,
      ];
    }
    // OKLab LMS^3 -> Linear sRGB
    return <double>[
      4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
      -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
      -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    ];
  }

  bool inGamut(List<double> rgb) =>
      rgb[0] >= 0.0 && rgb[0] <= 1.0 && rgb[1] >= 0.0 && rgb[1] <= 1.0 && rgb[2] >= 0.0 && rgb[2] <= 1.0;

  double lo = 0.0;
  double hi = c.clamp(0.0, 0.4);
  List<double> rgb = toLinearRgb(hi);
  if (!inGamut(rgb)) {
    for (int i = 0; i < 16; i++) {
      final double mid = (lo + hi) * 0.5;
      final List<double> candidate = toLinearRgb(mid);
      if (inGamut(candidate)) {
        lo = mid;
        rgb = candidate;
      } else {
        hi = mid;
      }
    }
  }

  double encodeSrgb(double lin) {
    final double x = lin.clamp(0.0, 1.0);
    return x <= 0.0031308 ? 12.92 * x : 1.055 * math.pow(x, 1.0 / 2.4) - 0.055;
  }

  return Color.from(
    alpha: alpha,
    red: encodeSrgb(rgb[0]),
    green: encodeSrgb(rgb[1]),
    blue: encodeSrgb(rgb[2]),
    colorSpace: useDisplayP3 ? ColorSpace.displayP3 : ColorSpace.sRGB,
  );
}

@immutable
final class AifinaTokens extends ThemeExtension<AifinaTokens> {
  const AifinaTokens({
    required this.brandPrimary,
    required this.brandSurfaceTint,
    required this.intentNeutral,
    required this.intentPositive,
    required this.intentWarning,
    required this.intentDanger,
  });

  final Color brandPrimary;
  final Color brandSurfaceTint;
  final Color intentNeutral;
  final Color intentPositive;
  final Color intentWarning;
  final Color intentDanger;

  static const List<FontFeature> tabularMoneyFeatures = <FontFeature>[
    FontFeature.tabularFigures(),
  ];

  factory AifinaTokens.fromBrandOklch(List<String> triple, {required bool useDisplayP3}) {
    final double l = double.parse(triple[0]);
    final double c = double.parse(triple[1]);
    final double h = double.parse(triple[2]);
    final Color primary = oklchToGamutColor(l: l, c: c, hDeg: h, useDisplayP3: useDisplayP3);
    return AifinaTokens(
      brandPrimary: primary,
      brandSurfaceTint: primary.withValues(alpha: 0.08),
      intentNeutral: oklchToGamutColor(l: 0.52, c: 0.02, hDeg: 250, useDisplayP3: useDisplayP3),
      intentPositive: oklchToGamutColor(l: 0.56, c: 0.14, hDeg: 145, useDisplayP3: useDisplayP3),
      intentWarning: oklchToGamutColor(l: 0.68, c: 0.16, hDeg: 75, useDisplayP3: useDisplayP3),
      intentDanger: oklchToGamutColor(l: 0.55, c: 0.21, hDeg: 25, useDisplayP3: useDisplayP3),
    );
  }

  @override
  AifinaTokens copyWith({Color? brandPrimary}) => AifinaTokens(
        brandPrimary: brandPrimary ?? this.brandPrimary,
        brandSurfaceTint: brandSurfaceTint,
        intentNeutral: intentNeutral,
        intentPositive: intentPositive,
        intentWarning: intentWarning,
        intentDanger: intentDanger,
      );

  @override
  AifinaTokens lerp(ThemeExtension<AifinaTokens>? other, double t) {
    if (other is! AifinaTokens) return this;
    return AifinaTokens(
      brandPrimary: Color.lerp(brandPrimary, other.brandPrimary, t)!,
      brandSurfaceTint: Color.lerp(brandSurfaceTint, other.brandSurfaceTint, t)!,
      intentNeutral: Color.lerp(intentNeutral, other.intentNeutral, t)!,
      intentPositive: Color.lerp(intentPositive, other.intentPositive, t)!,
      intentWarning: Color.lerp(intentWarning, other.intentWarning, t)!,
      intentDanger: Color.lerp(intentDanger, other.intentDanger, t)!,
    );
  }
}
```

### 2.4 `PrefetchRingBuffer(depth: 3)` и честный двухфазный статус `PENDING_SERVER_ACK -> POSTED` (зеркально Dart + TS)

```ts
// apps/aifina-web/src/workbench/prefetchRingBuffer.ts
// Зеркальная реализация в `apps/aifina-client/lib/src/workbench/prefetch_ring_buffer.dart`.

export type PostingAckPhase =
  | { readonly phase: 'DRAFT' }
  | { readonly phase: 'PENDING_SERVER_ACK'; readonly idempotencyKey: string; readonly sentAtMs: number }
  | { readonly phase: 'POSTED'; readonly cmdReceiptId: string; readonly journalEntryId: string; readonly replayed: boolean }
  | { readonly phase: 'FAILED'; readonly code: string; readonly hint: string; readonly idempotencyKey: string };

export interface PrefetchedDraft<TDoc> {
  readonly docId: string;
  readonly doc: TDoc;
  readonly prefetchedAtMs: number;
}

/**
 * Кольцевой буфер предзагрузки `depth = 3`:
 * нажатие Ctrl+Enter отправляет команду проведения с детерминированным Idempotency-Key,
 * немедленно (<= 50 ms) отдаёт следующий черновик из буфера и переводит предыдущий в PENDING_SERVER_ACK.
 * Статус POSTED + JournalEntryId (jrn_01J...) присваивается СТРОГО по серверной квитанции `cmd_receipt`.
 */
export class PrefetchRingBuffer<TDoc> {
  private readonly queue: PrefetchedDraft<TDoc>[] = [];
  private readonly inFlight = new Set<string>();

  constructor(
    private readonly depth: number = 3,
    private readonly fetchDraft: (docId: string) => Promise<TDoc>,
  ) {}

  async prime(upcomingDocIds: readonly string[]): Promise<void> {
    for (const id of upcomingDocIds) {
      if (this.queue.length + this.inFlight.size >= this.depth) break;
      if (this.inFlight.has(id) || this.queue.some((d) => d.docId === id)) continue;
      this.inFlight.add(id);
      void this.fetchDraft(id)
        .then((doc) => {
          if (this.queue.length < this.depth) {
            this.queue.push({ docId: id, doc, prefetchedAtMs: performance.now() });
          }
        })
        .finally(() => {
          this.inFlight.delete(id);
        });
    }
  }

  takeNextReady(): PrefetchedDraft<TDoc> | undefined {
    return this.queue.shift();
  }

  get readyCount(): number {
    return this.queue.length;
  }
}
```

### 2.5 Единый маршрутизатор 1С-хоткеев (`chiefShortcutRouter.ts` / `chief_shortcut_router.dart`)

```ts
// apps/aifina-web/src/workbench/chiefShortcutRouter.ts
export type WorkbenchInputMode = 'GridNavMode' | 'CellEditMode';

export type ChiefShortcutAction =
  | 'palette.open'          // Ctrl+K / Cmd+K
  | 'persona.toggle'        // Alt+P
  | 'nav.osv'               // G + O (только в GridNavMode!)
  | 'nav.bank'              // G + B
  | 'nav.docs'              // G + D
  | 'nav.reports'           // G + R
  | 'nav.taxes_enp'         // G + T
  | 'doc.post_and_next'     // Ctrl+Enter / Cmd+Enter
  | 'doc.save_draft'        // Ctrl+S / Cmd+S
  | 'grid.edit_or_drill'    // F2 / Enter
  | 'field.inline_picker'   // F4
  | 'report.recalculate'    // F5 (E2E click-to-grid paint p95 <= 300 ms)
  | 'focus.next_section'    // F6
  | 'doc.red_storno'        // Del / F8 (depth <= 1 confirm, 0 modal-on-modal)
  | 'row.duplicate'         // F9
  | 'row.insert'            // Insert
  | 'rows.batch_reclassify'; // Ctrl+Shift+M

export class ChiefShortcutRouter {
  private pendingChord: 'G' | null = null;
  private chordExpiresAt = 0;

  resolve(
    ev: Readonly<{ key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean }>,
    mode: WorkbenchInputMode,
    nowMs: number,
  ): ChiefShortcutAction | null {
    const mod = ev.ctrlKey || ev.metaKey;
    const k = ev.key.toUpperCase();

    if (mod && k === 'K') return 'palette.open';
    if (ev.altKey && k === 'P') return 'persona.toggle';
    if (mod && ev.key === 'Enter') return 'doc.post_and_next';
    if (mod && k === 'S') return 'doc.save_draft';
    if (mod && ev.shiftKey && k === 'M') return 'rows.batch_reclassify';
    if (ev.key === 'F4') return 'field.inline_picker';
    if (ev.key === 'F5') return 'report.recalculate';
    if (ev.key === 'F6') return 'focus.next_section';

    // В CellEditMode 1С-хорды G+* и табличные Ins/Del/F9 жёстко блокируются!
    if (mode === 'CellEditMode') {
      this.pendingChord = null;
      return null;
    }

    if (this.pendingChord === 'G' && nowMs <= this.chordExpiresAt) {
      this.pendingChord = null;
      if (k === 'O') return 'nav.osv';
      if (k === 'B') return 'nav.bank';
      if (k === 'D') return 'nav.docs';
      if (k === 'R') return 'nav.reports';
      if (k === 'T') return 'nav.taxes_enp';
    }
    if (!mod && !ev.altKey && k === 'G') {
      this.pendingChord = 'G';
      this.chordExpiresAt = nowMs + 800;
      return null;
    }
    this.pendingChord = null;

    if (ev.key === 'F2' || ev.key === 'Enter') return 'grid.edit_or_drill';
    if (ev.key === 'Insert') return 'row.insert';
    if (ev.key === 'F9') return 'row.duplicate';
    if (ev.key === 'Delete' || ev.key === 'F8') return 'doc.red_storno';
    return null;
  }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Единая responsive-трансформация Desktop (`>= 840 dp`) → Mobile (`< 600 dp`) из одного `UiSchemaV2`

| Компонент `UiSchemaV2` | Desktop (`Expanded >= 840 dp`) | Mobile (`Compact < 600 dp`) | Инвариант `AXF v1` |
| --- | --- | --- | --- |
| **Навигация** | `NAV-RAIL`: `<= 5` (Owner) / `<= 7` (Chief) + `MdiWorkspaceHost` (`MAX_MOUNTED_TABS = 8`) | 4-вкладочный `NavigationBar` (**Пульс / Платежи / Первичка / Налоги**) + `MAX_MOUNTED_TABS = 3` | Вытесненные вкладки сохраняют `TabUiBookmark` + вызывают `RustOpaque.dispose()`. |
| **`AfPage` + `side_panel`** | 2-колоночный split-view (`75%` форма / `25%` проводки + AI-аудит) | 1 колонка; боковая панель уходит в `Drawer` / отдельную вкладку | `0` modal-on-modal: при открытии `F4` справочника `Drawer` сворачивается в стек. |
| **`AfToolbar`** | Верхняя командная полоса с бейджами хоткеев | `Sticky Bottom Bar`: ровно `1` кнопка `primary` справа + меню `⋯` | Лимит `<= 1` `primary` action сохранён. |
| **`AfForm` / `AfSection`** | `2–4` колонки (`Comfortable 44 px` / `Compact 28 px`) | `1` колонка (`stack_vertical`), тач-таргеты `>= 48 dp` | `collapsible` секции свёрнуты, кроме `mobile_priority: 1`. |
| **`AfDataGrid`** | 2D `TableView` / TanStack Table + инлайн-ввод | `card_list_summary` (2–3 поля по `mobile_priority`); тап → push-роут **Row Editor Route** (не модал!) | Исключает modal-on-modal при выборе субконто внутри строки. |
| **`AfReportSkd`** | Многоуровневая ОСВ (`БУ/НУ/ПР/ВР`) | **Horizontal Frozen Lead-Column** (`pinned_leading_cols: 1` `40%` + X-скролл оборотов) | Сохраняет табличное сравнение Дт/Кт. |

### 3.2 Жизненный цикл `PENDING_SERVER_ACK -> POSTED`, MDI Zero Tab-Traps и биометрия

1. **Двухфазный статус проведения (`Ctrl+Enter`):**
   - `DRAFT` → (генерация детерминированного `Idempotency-Key`, отправка в `CommandBus`, переключение на следующий черновик из `PrefetchRingBuffer(depth: 3)` за `<= 50 ms`) → `PENDING_SERVER_ACK` («Отправлено на проведение…»).
   - Получение `cmd_receipt` (`meta.cmdReceiptId` + `jrn_01J...`) по HTTP или `/ws/v1/intents` → `POSTED` («Проведён»).
   - Обрыв связи → повторная отправка с тем же `Idempotency-Key`: при успехе `idempotencyReplayed: true` → `POSTED`, при доменной ошибке → `FAILED` с RFC 9457 `hint` без потери правок.
2. **Zero Tab-Traps в `MdiWorkspaceHost`:** неактивные вкладки Hot Tier обёрнуты строго в `KeyedSubtree(ValueKey(tabId))` + `PageStorage` + `Offstage(offstage: !isActive)` + `TickerMode(enabled: isActive)` + `ExcludeFocus(excluding: !isActive)` + собственный `FocusScopeNode` (создаётся в `initState`, освобождается в `dispose`).
3. **Аппаратный `HumanActorProof` в `OwnerActionCenter`:** акцепт платежа на iOS/Android подписывается криптографическим ключом Secure Enclave / Android StrongBox (`BiometricPrompt.CryptoObject`) или Рутокен NFC; **использование `local_auth` boolean ЗАПРЕЩЕНО**. Фактическое банковское подписание платёжки остаётся за человеком (`0` авто-списаний).

### 3.3 Таблица кодов ошибок RFC 9457 (`AxfCompiler` / Dual Persona)

| Код (`code`) | HTTP | Причина | Обязательный `hint` |
| --- | --- | --- | --- |
| `aifina.studio.yaml_budget_exceeded` | `400` | Превышен DoS-бюджет `serde-saphyr` (`> 8192` узлов, глубина `> 32`, `> 128` alias-раскрытий, `> 512 KiB`). | «Упростите структуру YAML и уберите вложенные якоря/алиасы (alias-bomb).» |
| `aifina.studio.axf_sections_exceeded` | `422` | На странице более `9` секций `AfSection`. | «Сгруппируйте поля во вкладки `AfTabs` или оставьте `<= 9` секций по бюджету `AXF v1`.» |
| `aifina.studio.axf_multiple_primary_actions` | `422` | Более `1` кнопки с `emphasis: "primary"` на странице. | «Оставьте единственную главную кнопку (`primary`), остальные переведите в `secondary`/`ghost`.» |
| `aifina.studio.modal_on_modal_forbidden` | `422` | Попытка открыть модальный диалог из модальной поверхности (`modal_depth > 1`). | «Замените вложенный диалог на inline-автокомплит (`F4`), `.slideOver` или push-роут.» |
| `aifina.studio.invalid_brand_oklch` | `400` | Тройка `brandOklch` вне диапазонов `L∈[0,1]`, `C∈[0,0.4]`, `H∈[0,360]` или не строка. | «Передайте `brandOklch` как 3 десятичных строки `["0.62","0.18","250"]`.» |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-кейсы (`P7.4 §4`)

| Тест-файл и функция | Входные данные | Ожидаемые ассерты |
| --- | --- | --- |
| `aifina-studio/tests/dual_persona_axf_budget_and_neutral_tax_test.rs` → `owner_free_cash_excludes_igk_and_enp_neutral` | `55.ИГК = 10_000_000_00` (`is_earmarked_igk = true`), ЕНП `500_000_00` при покрытии `10_000 bps`, кейс дефицита за `2` дня до 28-го, прогноз `P50 = -1` | `55.ИГК` исключён из `Free Cash`; штатный ЕНП == `AxIntent::Neutral`; дефицит за `2` дня и `P50 < 0` == `AxIntent::Danger`. |
| `aifina-studio/tests/dual_persona_axf_budget_and_neutral_tax_test.rs` → `yaml_alias_bomb_rejected_and_axf_limits_enforced` | YAML billion-laughs (`&a [*a, *a, ...]`), 10-я секция, 2-я primary-кнопка, `modal_depth = 2`, `NAV-RAIL = 6` для `Owner` | Все 5 негативных векторов возвращают точный код `AxfCompileError`; эталоны `Owner` и `ChiefAccountant` проходят и экспортируются в фикстуру `UiSchemaV2`. |
| `apps/aifina-client/test/owner_10s_cockpit_and_neutral_tax_test.dart` | Эталонная фикстура `UiSchemaV2` Кокпита Владельца + `AifinaTokens.fromBrandOklch` | 5 карточек с `comparison`, `AxIntent.neutral` для ЕНП, 16-iter gamut-mapping даёт валидный цвет без debug-ошибок `Color.lerp`, `0` `RenderFlex overflowed` на `360×800 dp`. |
| `apps/aifina-client/test/chief_keyboard_and_prefetch_50ms_test.dart` | 10 черновиков УПД (`F2 → правка → F4 → Ctrl+Enter` × 10 без мыши) + клик `ocr_bbox_json` + обрыв связи на 5-м документе | Переключение из `PrefetchRingBuffer(depth: 3)` `<= 50 ms`; E2E click-to-grid `p95 <= 300 ms`; `PENDING_SERVER_ACK -> POSTED` строго по `cmd_receipt`; реконнект по `Idempotency-Key`; `G+O` блокируется в `CellEditMode`; фокус `ocr_bbox_json <-> форма`. |
| `apps/aifina-client/test/axf_2d_budget_no_modal_stack_test.dart` | 12 открытых вкладок MDI Desktop / 6 Mobile + попытка открыть 2-й модал | `mountedTabs <= 8` (Desktop) / `<= 3` (Mobile), скрытые вкладки под `ExcludeFocus`, `RustOpaque.dispose()` вызван на вытесненных, modal-on-modal заблокирован. |
| `apps/aifina-web/src/__tests__/dualPersonaParity.test.tsx` | Та же эталонная фикстура `UiSchemaV2` JSON + `MoneyDto` `"9007199254740993"` + `ChiefShortcutRouter` + `PrefetchRingBuffer` | 100% паритет с Flutter Native: 5 сигналов, нейтральный ЕНП, `detail-split`, `Ctrl+K`, `<= 50 ms` prefetch, `PENDING_SERVER_ACK -> POSTED`, `0` modal-on-modal, `0` потерь `BigInt`. |

### 4.2 Команды приёмки (из `P7.4 §5`)

```bash
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"
test ! -f apps/aifina-client/lib/main_web.dart
test ! -f apps/aifina-client/web/flutter_bootstrap.js
! grep -rnE '(dart:js\b|dart:html\b|package:js/|dart2js|dart2wasm|skwasm|HtmlElementView|PointerInterceptor)' apps/aifina-client/lib
! grep -rnE ':\s*any\b|as\s+any\b|minor[[:space:]]*:[[:space:]]*number' apps/aifina-web/src
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-studio --test dual_persona_axf_budget_and_neutral_tax_test
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
```
