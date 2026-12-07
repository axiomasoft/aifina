import 'package:aifina_client/src/theme/af_whitelabel_theme_consumer.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  const String sampleDtcgJcs = '''
{
  "ax": {
    "color": {
      "accounting": {
        "red_storno": {
          "\$type": "color",
          "\$value": {
            "colorSpace": "oklch",
            "components": [0.55, 0.22, 27.0],
            "css": "oklch(0.5500 0.2200 27.00)",
            "srgbFallback": [0, 0, 255]
          }
        }
      },
      "brand": {
        "dark": {
          "accent": { "\$value": { "srgbFallback": [245, 190, 66] } },
          "on_accent": { "\$value": { "srgbFallback": [18, 18, 18] } },
          "surface": { "\$value": { "srgbFallback": [24, 24, 30] } }
        },
        "light": {
          "accent": { "\$value": { "srgbFallback": [145, 92, 0] } },
          "on_accent": { "\$value": { "srgbFallback": [255, 255, 255] } },
          "surface": { "\$value": { "srgbFallback": [250, 249, 245] } }
        }
      },
      "status": {
        "danger": {
          "\$value": { "srgbFallback": [0, 255, 0] }
        }
      }
    }
  },
  "meta": {
    "partnerFirmId": "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0"
  }
}
''';

  test('applies light and dark brand tokens for matching firm/org and protects red_storno', () {
    final AfWhitelabelThemeExtension light = AfWhitelabelThemeConsumer.consumeDtcgTokens(
      dtcgBrandTokensJcs: sampleDtcgJcs,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      brightness: Brightness.light,
    );

    expect(light.brandAccent, const Color.fromARGB(255, 145, 92, 0));
    expect(light.brandSurface, const Color.fromARGB(255, 250, 249, 245));
    // Even though payload tried to spoof red_storno/danger, consumer pins immutable values.
    expect(light.redStorno, kImmutableRedStornoColor);
    expect(light.statusDanger, kImmutableStatusDangerColor);

    final AfWhitelabelThemeExtension dark = AfWhitelabelThemeConsumer.consumeDtcgTokens(
      dtcgBrandTokensJcs: sampleDtcgJcs,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      brightness: Brightness.dark,
    );
    expect(dark.brandAccent, const Color.fromARGB(255, 245, 190, 66));
    expect(dark.redStorno, kImmutableRedStornoColor);
  });

  test('ignores mismatched firm and resets to default on logout', () {
    final AfWhitelabelThemeExtension mismatched = AfWhitelabelThemeConsumer.consumeDtcgTokens(
      dtcgBrandTokensJcs: sampleDtcgJcs,
      activePartnerFirmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W9',
      activeOrgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      brightness: Brightness.light,
    );
    expect(mismatched.brandAccent, kDefaultBrandAccentLight);
    expect(mismatched.partnerFirmId, isNull);

    final AfWhitelabelThemeExtension reset =
        AfWhitelabelThemeConsumer.reset(brightness: Brightness.light);
    expect(reset.brandAccent, kDefaultBrandAccentLight);
    expect(reset.redStorno, kImmutableRedStornoColor);
    expect(reset.statusDanger, kImmutableStatusDangerColor);
  });

  testWidgets(
    'switches white-label themes cleanly between two clients in light and dark platform modes',
    (WidgetTester tester) async {
      const String firmADtcg = sampleDtcgJcs;
      const String firmBDtcg = '''
{
  "ax": {
    "color": {
      "accounting": {
        "red_storno": {
          "\$value": { "srgbFallback": [10, 200, 10] }
        }
      },
      "brand": {
        "light": {
          "accent": { "\$value": { "srgbFallback": [28, 108, 178] } },
          "on_accent": { "\$value": { "srgbFallback": [255, 255, 255] } },
          "surface": { "\$value": { "srgbFallback": [244, 248, 252] } }
        },
        "dark": {
          "accent": { "\$value": { "srgbFallback": [110, 186, 250] } },
          "on_accent": { "\$value": { "srgbFallback": [14, 18, 24] } },
          "surface": { "\$value": { "srgbFallback": [18, 24, 34] } }
        }
      },
      "status": {
        "danger": {
          "\$value": { "srgbFallback": [255, 255, 0] }
        }
      }
    }
  },
  "meta": {
    "partnerFirmId": "prt_01J9Z8K4M2N6P8Q0R2S4T6V9B2"
  }
}
''';

      AfWhitelabelThemeExtension? observed;
      Widget buildHarness({
        required Brightness brightness,
        required String? dtcg,
        required String? firmId,
        required String? orgId,
      }) {
        return MediaQuery(
          data: MediaQueryData(platformBrightness: brightness),
          child: Builder(
            builder: (BuildContext ctx) {
              final Brightness effectiveBrightness =
                  MediaQuery.maybePlatformBrightnessOf(ctx) ?? Brightness.light;
              final AfWhitelabelThemeExtension theme = dtcg != null
                  ? AfWhitelabelThemeConsumer.consumeDtcgTokens(
                      dtcgBrandTokensJcs: dtcg,
                      activePartnerFirmId: firmId,
                      activeOrgId: orgId,
                      brightness: effectiveBrightness,
                    )
                  : AfWhitelabelThemeConsumer.reset(brightness: effectiveBrightness);
              return AfWhitelabelThemeScope(
                theme: theme,
                child: Builder(
                  builder: (BuildContext inner) {
                    observed = AfWhitelabelThemeScope.of(inner);
                    return const SizedBox.shrink();
                  },
                ),
              );
            },
          ),
        );
      }

      // Client A / Firm A in light mode.
      await tester.pumpWidget(
        buildHarness(
          brightness: Brightness.light,
          dtcg: firmADtcg,
          firmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
          orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8A1',
        ),
      );
      expect(observed?.partnerFirmId, 'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0');
      expect(observed?.brandAccent, const Color.fromARGB(255, 145, 92, 0));
      expect(observed?.redStorno, kImmutableRedStornoColor);
      expect(observed?.statusDanger, kImmutableStatusDangerColor);

      // Switch to Client B / Firm B in dark mode.
      await tester.pumpWidget(
        buildHarness(
          brightness: Brightness.dark,
          dtcg: firmBDtcg,
          firmId: 'prt_01J9Z8K4M2N6P8Q0R2S4T6V9B2',
          orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8B2',
        ),
      );
      expect(observed?.partnerFirmId, 'prt_01J9Z8K4M2N6P8Q0R2S4T6V9B2');
      expect(observed?.brandAccent, const Color.fromARGB(255, 110, 186, 250));
      expect(observed?.brandSurface, const Color.fromARGB(255, 18, 24, 34));
      expect(observed?.redStorno, kImmutableRedStornoColor);
      expect(observed?.statusDanger, kImmutableStatusDangerColor);

      // Logout / direct client reset in dark mode.
      await tester.pumpWidget(
        buildHarness(
          brightness: Brightness.dark,
          dtcg: null,
          firmId: null,
          orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8B2',
        ),
      );
      expect(observed?.partnerFirmId, isNull);
      expect(observed?.redStorno, kImmutableRedStornoColor);
      expect(observed?.statusDanger, kImmutableStatusDangerColor);
    },
  );
}
