/// Consume scoped DTCG brand patches. Only brand roles may come from the tenant.
library;

import 'dart:convert';
import 'dart:ui' show ColorSpace;
import 'package:aifina_ui/aifina_ui.dart';

final kImmutableRedStornoColor = const AfThemeData().color('ax.color.accounting.red_storno');
final kImmutableStatusDangerColor = const AfThemeData().color('ax.color.status.danger');
final kDefaultBrandAccentLight = const AfThemeData().color('ax.color.accent');

@immutable
final class AfWhitelabelThemeExtension {
  AfWhitelabelThemeExtension._(this.data, this.partnerFirmId, this.orgId, Map<String, Color> patch)
      : colors = data.enforceProtectedInvariants(patch);
  factory AfWhitelabelThemeExtension.defaults({required Brightness brightness, ColorSpace gamut = ColorSpace.sRGB}) =>
      AfWhitelabelThemeExtension._(AfThemeData(brightness: brightness, gamut: gamut), null, null, const {});

  final AfThemeData data;
  final String? partnerFirmId, orgId;
  final Map<String,Color> colors;
  Color get brandAccent => colors['ax.color.accent']!;
  Color get brandOnAccent => colors['ax.color.on.accent']!;
  Color get brandSurface => colors['ax.color.surface']!;
  Color get accentText => colors['ax.color.accent.text']!;
  Color get redStorno => colors['ax.color.accounting.red_storno']!;
  Color get statusDanger => colors['ax.color.status.danger']!;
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
    ColorSpace gamut = ColorSpace.sRGB,
  }) {
    final AfWhitelabelThemeExtension fallback =
        AfWhitelabelThemeExtension.defaults(brightness: brightness, gamut: gamut);
    if (activePartnerFirmId == null ||
        activePartnerFirmId.isEmpty ||
        activeOrgId == null ||
        activeOrgId.isEmpty ||
        dtcgBrandTokensJcs.trim().isEmpty) {
      return fallback;
    }

    final Object? decoded;
    try {
      decoded = jsonDecode(dtcgBrandTokensJcs);
    } on FormatException {
      return fallback;
    }
    if (decoded is! Map<String, Object?>) {
      return fallback;
    }
    final Object? metaObj = decoded['meta'];
    if (metaObj is Map<String, Object?>) {
      final Object? tokenFirm = metaObj['partnerFirmId'];
      if ((tokenFirm != null && tokenFirm != activePartnerFirmId) ||
          (metaObj['orgId'] != null && metaObj['orgId'] != activeOrgId)) {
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

    return AfWhitelabelThemeExtension._(fallback.data, activePartnerFirmId, activeOrgId,
      afBrandPatch(fallback.data, accent, surface, onAccent, _extractSrgbFallback(modeObj['accent_text'])));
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
