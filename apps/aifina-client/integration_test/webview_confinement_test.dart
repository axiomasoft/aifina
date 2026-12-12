import 'dart:io';

import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_client/src/webview/af_webview_slot.dart';
import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

AfFormRenderer preview(String resource) => AfFormRenderer(
  schema: UiSchemaV2.fromValidatedJson({
    'schemaVersion': 'aifina.ui/v2',
    'revisionId': 'cst_01J00000000000000000000052',
    'root': <String, Object?>{
      'component': 'AfPage',
      'id': 'page',
      'children': [
        <String, Object?>{
          'component': 'AfWebViewSlot',
          'id': 'widget',
          'extensionId': 'ext_01J00000000000000000000051',
          'resourceUri': resource,
          'minHeightPx': 120,
        },
      ],
    },
  }),
);

void main() {
  testWidgets(
    'renderer replaces the native slot and confines unsupported Linux',
    (tester) async {
      final unavailable =
          Platform.isLinux && !File('/.flatpak-info').existsSync();
      Future<Uri> mountedDocument() async {
        await tester.pumpAndSettle();
        final view = tester.widget<InAppWebView>(find.byType(InAppWebView));
        final params = view.platform.params;
        final settings = params.initialSettings!;
        expect(settings.allowFileAccess, isFalse);
        expect(settings.allowContentAccess, isFalse);
        expect(settings.blockNetworkLoads, isTrue);
        expect(settings.incognito, isTrue);
        expect(settings.domStorageEnabled, isFalse);
        expect(settings.javaScriptCanOpenWindowsAutomatically, isFalse);
        final document = params.initialUrlRequest!.url!.uriValue;
        expect(document.fragment, matches(RegExp(r'^[A-Za-z0-9_-]{32}$')));
        return document;
      }

      await tester.pumpWidget(preview('ui://widget/main'));
      final original = unavailable ? null : await mountedDocument();
      final first = tester.state(find.byType(AfWebViewSlot));
      await tester.pumpWidget(preview('axioma-ext://widget/other'));
      expect(first.mounted, isFalse);
      if (unavailable) {
        expect(find.text('Extension unavailable'), findsOneWidget);
        expect(find.byType(InAppWebView), findsNothing);
      } else {
        final replacement = await mountedDocument();
        expect(replacement.fragment, isNot(original!.fragment));
        expect(
          replacement.removeFragment().toString(),
          'aifina-ext://ext_01j00000000000000000000051/widget/other',
        );
      }
      await tester.pumpWidget(preview('ui://../main'));
      expect(find.text('Extension unavailable'), findsOneWidget);
      expect(find.byType(InAppWebView), findsNothing);
    },
  );
}
