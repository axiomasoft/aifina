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
  });
}
