import 'dart:ui' show ColorSpace;
import 'package:flutter/foundation.dart' show debugDefaultTargetPlatformOverride;
import 'package:aifina_client/src/theme/af_whitelabel_theme_consumer.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:aifina_ui_gallery/main.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async {
    for (final font in {'Inter Variable v4.1':'Inter','Onest':'Onest',
        'JetBrains Mono NL':'Mono','Noto Sans Arabic':'Arabic'}.entries) {
      await (FontLoader(font.key)..addFont(rootBundle.load('packages/aifina_ui/fonts/${font.value}.ttf'))).load();
    }
  });

  test('untrusted DTCG never controls protected roles or yellow foregrounds', () {
    final brand = AfWhitelabelThemeConsumer.consumeDtcgTokens(
      dtcgBrandTokensJcs: r'''{"ax":{"color":{"accounting":{"red_storno":{"$root":null,"fg":null},
        "debit":null,"credit":null},"status":{"danger":null},"tax":{"urgent":null},"brand":{"light":{
        "accent":{"$value":{"srgbFallback":[255,255,0]}},"surface":{"$value":{"srgbFallback":[255,255,255]}}}}}}}''',
      activePartnerFirmId:'prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      activeOrgId:'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0',brightness:Brightness.light);
    for (final role in const {'accent':0xffffff00,'accent.text':0xff7a7a00,'on.accent':0xff1b1917,
      'accounting.red_storno':0xffd40c1a,'accounting.red_storno.fg':0xffd40c1a,'status.danger':0xffc62828,
      'accounting.debit':0xff006755,'accounting.credit':0xff204f9f,'tax.urgent':0xff944000}.entries) {
      expect(brand.colors['ax.color.${role.key}'],Color(role.value));
    }
    expect(1.05 / (brand.accentText.computeLuminance()+.05), greaterThanOrEqualTo(4.5));
    expect(AfPixelSnap.snap(1,1.25),.8);
    expect(AfPixelSnap.snap(1,1.5),4/3);
  });

  test('dark and P3 roles stay protected and Windows weights track DPI', () {
    const dark = AfThemeData(brightness: Brightness.dark);
    const p3 = AfThemeData(brightness: Brightness.dark, gamut: ColorSpace.displayP3);
    const expected = {'accounting.red_storno':0xffd40c1a,'accounting.red_storno.fg':0xffff9892,
      'status.danger':0xffff9892,'accounting.debit':0xff68d5bc,'accounting.credit':0xff98bcff,'tax.urgent':0xffffbd73};
    // P3 byte channels, before any platform-dependent display conversion.
    const expectedP3 = {'accounting.red_storno':0xffc22c28,'accounting.red_storno.fg':0xfff19d95,
      'status.danger':0xfff19d95,'accounting.debit':0xff84d2bd,'accounting.credit':0xff9fbbfa,'tax.urgent':0xfff5c07e};
    final patch = {for (final k in expected.keys) 'ax.color.$k': const Color(0xff00ff00)};
    final locked = dark.enforceProtectedInvariants(patch);
    final wide = p3.enforceProtectedInvariants(patch);
    for (final item in expected.entries) {
      final key = 'ax.color.${item.key}';
      expect(locked[key], Color(item.value));
      expect(wide[key]?.colorSpace, ColorSpace.displayP3);
      expect(wide[key]?.toARGB32(), expectedP3[item.key]);
    }
    debugDefaultTargetPlatformOverride = TargetPlatform.windows;
    try {
      expect(dark.bodyStyle(1.25).fontWeight, const FontWeight(430));
      expect(dark.bodyStyle(1.5).fontVariations, const [FontVariation.weight(430)]);
      expect(dark.bodyStyle(2).fontWeight, FontWeight.w400);
    } finally {
      debugDefaultTargetPlatformOverride = null;
    }
  });

  for (final dark in [false,true]) {
    for (final compact in [false,true]) {
      final axis = '${dark ? "dark" : "light"}_${compact ? "compact" : "comfortable"}';
      testWidgets('Atelier $axis', (t) async {
        final semantics = t.ensureSemantics();
        t.view.devicePixelRatio = 1;
        addTearDown(t.view.resetDevicePixelRatio);
        await t.binding.setSurfaceSize(const Size(1140,1140));
        addTearDown(() => t.binding.setSurfaceSize(null));
        for (final page in [0,1,2,3,4]) {
          await t.pumpWidget(AtelierGallery(key: ValueKey(page), page: page, dark: dark, compact: compact));
          await t.pumpAndSettle();
          expect(t.takeException(), isNull);
          expect(AfTheme.of(t.element(find.byType(AfHeading).first)).rowHeight, compact ? 28 : 44);
          await expectLater(find.byType(AtelierGallery), matchesGoldenFile('goldens/${axis}_$page.png'));
        }
        semantics.dispose();
      });
    }
  }

  testWidgets('IME composition, RTL and secondary-click menu', (t) async {
    for (final text in {'ru':'Счёт','kk':'Ә Ғ Қ Ң Ө Ұ Ү Һ І','ar':'الحساب'}.entries) {
      await t.pumpWidget(AfAppRoot(locale: Locale(text.key), home: const Center(child: AfTextField(label:'Name'))));
      await t.pumpAndSettle();
      final field = find.byType(EditableText);
      expect(Directionality.of(t.element(field)), text.key == 'ar' ? TextDirection.rtl : TextDirection.ltr);
      await t.showKeyboard(field);
      t.testTextInput.updateEditingValue(TextEditingValue(text:text.value,
        selection: TextSelection.collapsed(offset:text.value.length), composing: TextRange(start:0,end:text.value.length)));
      await t.pump();
      expect(t.widget<EditableText>(field).controller.value.composing.end,text.value.length);
    }
    await t.tap(find.byType(EditableText), buttons:kSecondaryMouseButton, kind:PointerDeviceKind.mouse);
    await t.pumpAndSettle();
    expect(find.byType(AfContextMenu), findsOneWidget);
  });

  testWidgets('command palette opens the document and preview dialog', (t) async {
    await t.pumpWidget(const AtelierGallery());
    await t.pumpAndSettle();
    await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyK);
    await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await t.pumpAndSettle();
    expect(find.text('Document workbench'), findsNWidgets(2));
    await t.tap(find.text('Document workbench').last);
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Preview document'));
    await t.tap(find.text('Preview document'));
    await t.pumpAndSettle();
    expect(find.text('Document preview'), findsOneWidget);
    await t.tap(find.text('OK'));
    await t.pumpAndSettle();
    expect(find.text('Document preview'), findsNothing);
  });
}
