import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_client/src/webview/af_webview_slot.dart';
import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _extension = 'ext_01J00000000000000000000051';
const _resource = 'ui://waybill/main';

// Keep the extension and tree position fixed across the revision change.
UiSchemaV2 _fleet(int version) => UiSchemaV2.fromValidatedJson({
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': 'acme.fleet.waybill',
  'entityRef': 'acme.fleet.waybill',
  'revisionId': 'cst_01J0000000000000000000000$version',
  'title': 'Fleet $version',
  'brandOklch': ['0.62', '0.14', '245'],
  'root': {
    'id': 'page',
    'component': 'AfPage',
    'children': [
      {
        'id': 'header',
        'component': 'AfSection',
        'title': version == 1 ? 'doc.waybill.header.right' : 'doc.waybill.header.left',
      },
      {'id': 'tabs', 'component': 'AfTabs', 'title': 'doc.waybill.tabs'},
      {
        'id': 'details',
        'component': 'AfForm',
        'proCodeHookRef': {'hookId': 'waybill_post_v$version'},
        'children': [
          {
            'id': 'note',
            'component': 'AfField',
            'fieldKind': 'text',
            'label': 'legacy_dispatcher_note',
            'readOnly': version == 1,
          },
        ],
      },
      {
        'id': 'widget',
        'component': 'AfWebViewSlot',
        'extensionId': _extension,
        'resourceUri': _resource,
      },
    ],
  },
});

void main() {
  testWidgets('rollback restores Fleet 1 and replaces the extension state', (tester) async {
    final slot = find.byType(AfWebViewSlot);
    final readOnlyNote = find.ancestor(
      of: find.text('legacy_dispatcher_note'),
      matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.readOnly == true),
    );
    const obsolete = ['Fleet 2', 'doc.waybill.header.left', 'waybill_post_v2'];
    await tester.pumpWidget(AfFormRenderer(schema: _fleet(2)));
    for (final text in obsolete) {
      expect(find.text(text), findsOneWidget);
    }
    expect(find.text('legacy_dispatcher_note'), findsOneWidget);
    expect(readOnlyNote, findsNothing);
    final oldState = tester.state(slot);
    expect(tester.widget(slot).key, const ValueKey('cst_01J00000000000000000000002|widget|$_extension|$_resource'));

    await tester.pumpWidget(AfFormRenderer(schema: _fleet(1)));
    for (final text in obsolete) {
      expect(find.text(text), findsNothing);
    }
    for (final text in ['Fleet 1', 'doc.waybill.header.right', 'doc.waybill.tabs', 'waybill_post_v1']) {
      expect(find.text(text), findsOneWidget);
    }
    expect(readOnlyNote, findsOneWidget);
    expect(tester.widget(slot).key, const ValueKey('cst_01J00000000000000000000001|widget|$_extension|$_resource'));
    expect(oldState.mounted, isFalse);
    expect(tester.state(slot), isNot(same(oldState)));
  });
}
