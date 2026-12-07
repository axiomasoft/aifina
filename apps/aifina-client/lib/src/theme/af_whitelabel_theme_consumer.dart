/// Thin Flutter Native White-Label Theme Consumer (`apps/aifina-client/lib/src/theme/af_whitelabel_theme_consumer.dart`).
///
/// Consumes pre-compiled `DTCG 2025.10 oklch` JSON (`dtcg_brand_tokens_jcs`) from
/// `GET /api/v1/partner/whitelabel/theme` with 0% color math or business logic in UI.
/// Strictly protects immutable semantic tokens `ax.color.accounting.red_storno` and
/// `ax.color.status.danger` (never overridden by partner JSON, zero `#RRGGBB` literals).
library;

import 'dart:convert';

import 'package:flutter/widgets.dart';

/// Immutable semantic red storno color (`oklch(0.55 0.22 27.0)` sRGB equivalent).
const Color kImmutableRedStornoColor = Color.fromARGB(255, 198, 40, 40);

/// Immutable semantic danger status color (`oklch(0.55 0.22 27.0)` sRGB equivalent).
const Color kImmutableStatusDangerColor = Color.fromARGB(255, 198, 40, 40);

/// Default neutral brand accent when no partner theme is bound.
const Color kDefaultBrandAccentLight = Color.fromARGB(255, 29, 78, 216);
const Color kDefaultBrandOnAccentLight = Color.fromARGB(255, 255, 255, 255);
const Color kDefaultBrandSurfaceLight = Color.fromARGB(255, 248, 250, 252);

const Color kDefaultBrandAccentDark = Color.fromARGB(255, 96, 165, 250);
const Color kDefaultBrandOnAccentDark = Color.fromARGB(255, 15, 23, 42);
const Color kDefaultBrandSurfaceDark = Color.fromARGB(255, 15, 23, 42);

/// Immutable white-label theme data carrying partner-scoped brand colors and protected `red_storno`.
@immutable
final class AfWhitelabelThemeExtension {
  const AfWhitelabelThemeExtension({
    required this.partnerFirmId,
    required this.orgId,
    required this.brandAccent,
    required this.brandOnAccent,
    required this.brandSurface,
    this.redStorno = kImmutableRedStornoColor,
    this.statusDanger = kImmutableStatusDangerColor,
  });

  factory AfWhitelabelThemeExtension.defaults({required Brightness brightness}) {
    final bool dark = brightness == Brightness.dark;
    return AfWhitelabelThemeExtension(
      partnerFirmId: null,
      orgId: null,
      brandAccent: dark ? kDefaultBrandAccentDark : kDefaultBrandAccentLight,
      brandOnAccent: dark ? kDefaultBrandOnAccentDark : kDefaultBrandOnAccentLight,
      brandSurface: dark ? kDefaultBrandSurfaceDark : kDefaultBrandSurfaceLight,
      redStorno: kImmutableRedStornoColor,
      statusDanger: kImmutableStatusDangerColor,
    );
  }

  final String? partnerFirmId;
  final String? orgId;
  final Color brandAccent;
  final Color brandOnAccent;
  final Color brandSurface;

  /// Protected accounting red storno token (`ax.color.accounting.red_storno`).
  final Color redStorno;

  /// Protected status danger token (`ax.color.status.danger`).
  final Color statusDanger;

  AfWhitelabelThemeExtension copyWith({
    String? partnerFirmId,
    String? orgId,
    Color? brandAccent,
    Color? brandOnAccent,
    Color? brandSurface,
  }) {
    // `redStorno` and `statusDanger` are intentionally NOT overridable.
    return AfWhitelabelThemeExtension(
      partnerFirmId: partnerFirmId ?? this.partnerFirmId,
      orgId: orgId ?? this.orgId,
      brandAccent: brandAccent ?? this.brandAccent,
      brandOnAccent: brandOnAccent ?? this.brandOnAccent,
      brandSurface: brandSurface ?? this.brandSurface,
      redStorno: kImmutableRedStornoColor,
      statusDanger: kImmutableStatusDangerColor,
    );
  }
}

/// InheritedWidget propagating [`AfWhitelabelThemeExtension`] down the thin Flutter widget tree.
final class AfWhitelabelThemeScope extends InheritedWidget {
  const AfWhitelabelThemeScope({
    required this.theme,
    required super.child,
    super.key,
  });

  final AfWhitelabelThemeExtension theme;

  static AfWhitelabelThemeExtension of(BuildContext context) {
    final AfWhitelabelThemeScope? scope =
        context.dependOnInheritedWidgetOfExactType<AfWhitelabelThemeScope>();
    return scope?.theme ?? AfWhitelabelThemeExtension.defaults(brightness: Brightness.light);
  }

  @override
  bool updateShouldNotify(AfWhitelabelThemeScope oldWidget) => theme != oldWidget.theme;
}

/// Thin consumer parsing `dtcg_brand_tokens_jcs` and scoping it to `(partnerFirmId, orgId)`.
final class AfWhitelabelThemeConsumer {
  const AfWhitelabelThemeConsumer._();

  /// Parses `dtcg_brand_tokens_jcs` for the active `(activePartnerFirmId, activeOrgId)`.
  /// If `activePartnerFirmId == null` or the token metadata does not match `activePartnerFirmId`,
  /// returns default neutral theme. `red_storno` and `status.danger` are always immutable.
  static AfWhitelabelThemeExtension consumeDtcgTokens({
    required String dtcgBrandTokensJcs,
    required String? activePartnerFirmId,
    required String? activeOrgId,
    required Brightness brightness,
  }) {
    final AfWhitelabelThemeExtension fallback =
        AfWhitelabelThemeExtension.defaults(brightness: brightness);
    if (activePartnerFirmId == null ||
        activePartnerFirmId.isEmpty ||
        activeOrgId == null ||
        activeOrgId.isEmpty ||
        dtcgBrandTokensJcs.trim().isEmpty) {
      return fallback;
    }

    final Object? decoded = jsonDecode(dtcgBrandTokensJcs);
    if (decoded is! Map<String, Object?>) {
      return fallback;
    }
    final Object? metaObj = decoded['meta'];
    if (metaObj is Map<String, Object?>) {
      final Object? tokenFirm = metaObj['partnerFirmId'];
      if (tokenFirm is String && tokenFirm != activePartnerFirmId) {
        return fallback;
      }
    }

    final Object? axObj = decoded['ax'];
    if (axObj is! Map<String, Object?>) return fallback;
    final Object? colorObj = axObj['color'];
    if (colorObj is! Map<String, Object?>) return fallback;
    final Object? brandObj = colorObj['brand'];
    if (brandObj is! Map<String, Object?>) return fallback;

    final String modeKey = brightness == Brightness.dark ? 'dark' : 'light';
    final Object? modeObj = brandObj[modeKey];
    if (modeObj is! Map<String, Object?>) return fallback;

    final Color accent =
        _extractSrgbFallback(modeObj['accent']) ?? fallback.brandAccent;
    final Color onAccent =
        _extractSrgbFallback(modeObj['on_accent']) ?? fallback.brandOnAccent;
    final Color surface =
        _extractSrgbFallback(modeObj['surface']) ?? fallback.brandSurface;

    return AfWhitelabelThemeExtension(
      partnerFirmId: activePartnerFirmId,
      orgId: activeOrgId,
      brandAccent: accent,
      brandOnAccent: onAccent,
      brandSurface: surface,
      redStorno: kImmutableRedStornoColor,
      statusDanger: kImmutableStatusDangerColor,
    );
  }

  /// Resets to default neutral theme on logout / handover / client disconnect.
  static AfWhitelabelThemeExtension reset({required Brightness brightness}) {
    return AfWhitelabelThemeExtension.defaults(brightness: brightness);
  }

  static Color? _extractSrgbFallback(Object? tokenObj) {
    if (tokenObj is! Map<String, Object?>) return null;
    final Object? valObj = tokenObj[r'$value'];
    if (valObj is! Map<String, Object?>) return null;
    final Object? srgbObj = valObj['srgbFallback'];
    if (srgbObj is! List<Object?> || srgbObj.length != 3) return null;
    final Object? r = srgbObj[0];
    final Object? g = srgbObj[1];
    final Object? b = srgbObj[2];
    if (r is num && g is num && b is num) {
      return Color.fromARGB(
        255,
        r.toInt().clamp(0, 255),
        g.toInt().clamp(0, 255),
        b.toInt().clamp(0, 255),
      );
    }
    return null;
  }
}
