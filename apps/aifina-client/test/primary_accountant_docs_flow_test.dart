import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docZ203 = 'doc_01J0000000000000000000Z203';
const _line1 = 'lin_01J00000000000000000000001';
const _line2 = 'lin_01J00000000000000000000002';

PersonaJson _primaryShell(
  String orgId, {
  String permissionsVersion = 'p7',
  List<String> navSections = const <String>[
    'primary_docs',
    'edo',
    'bank_statements',
    'parties',
    'recon',
  ],
}) {
  final dest = <String, Object?>{
    'role': 'primary_accountant',
    'screenKey': 'primary_accountant',
    'title': 'Primary Accountant',
    'navSections': List<String>.of(navSections),
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'permissionsVersion': permissionsVersion,
    'active': dest,
    'destinations': <PersonaJson>[dest],
    'help': <String>['Помощь первички.'],
  };
}

PersonaJson _chiefLikeScreen({required bool includePostingToolbar}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json')
        .readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
  final doc = Map<String, Object?>.from(screen['document'] as PersonaJson);
  final schema = Map<String, Object?>.from(doc['schemaJson'] as PersonaJson);
  final root = Map<String, Object?>.from(schema['root'] as PersonaJson);
  if (!includePostingToolbar) {
    root['children'] = (root['children'] as List<Object?>)
        .whereType<PersonaJson>()
        .where((n) => n['id'] != 'posting_toolbar')
        .toList();
  }
  schema['schemaId'] = 'primary_accountant';
  schema['title'] = 'Primary Accountant';
  schema['root'] = root;
  doc['formKey'] = 'primary_accountant';
  doc['schemaJson'] = schema;
  screen['document'] = doc;
  return screen;
}

PersonaJson _primaryPage({
  required String orgId,
  String permissionsVersion = 'p7',
  required List<PersonaJson> drafts,
  bool canCreateDraft = true,
  int? queueCount,
  bool? queueComplete,
  bool? queueEmptyConfirmed,
  String? nextCursor,
}) => <String, Object?>{
  'orgId': orgId,
  'permissionsVersion': permissionsVersion,
  'canCreateDraft': canCreateDraft,
  'screen': _chiefLikeScreen(includePostingToolbar: false),
  'drafts': drafts,
  'dimensions': <PersonaJson>[
    <String, Object?>{'id': 'wh_main', 'label': 'Основной склад'},
    <String, Object?>{'id': 'wh_reserve', 'label': 'Резервный склад'},
  ],
  'navigation': <String, Object?>{
    'screenId': 'aifina.primary_accountant.primary_docs',
    'routeKey': 'primary_docs',
    'content': 'Входящие, исходящие, мои черновики',
    'primary': <String, Object?>{
      'actionId': 'new_receipt',
      'label': 'Создать поступление',
      'scope': 'view_or_prepare',
    },
    'whenEmpty': 'Ввести первый документ',
  },
  'sectionEndpoints': <String, Object?>{
    'edo': '/api/v1/edo/history',
    'bank_statements': '/api/v2/bank/statements/capabilities',
    'parties': '/api/v1/org/parties',
    'recon': '/api/v1/bank/statements/movements',
    'handoff': '/api/v1/docs/primary/{docId}/handoff',
  },
  'queueCount': ?queueCount,
  'queueComplete': ?queueComplete,
  'queueEmptyConfirmed': ?queueEmptyConfirmed,
  'nextCursor': ?nextCursor,
};

PersonaJson _z203Draft({required String orgId, String warehouse2 = 'wh_main'}) =>
    <String, Object?>{
      'id': _docZ203,
      'orgId': orgId,
      'revision': 2,
      'docKind': 'УПД',
      'number': 'Z203-1',
      'date': '2026-12-20',
      'ocrBoxes': <Object?>[],
      'lines': <PersonaJson>[
        <String, Object?>{
          'id': _line1,
          'lineNo': 1,
          'amount': <String, Object?>{'minor': '10000', 'currency': 'RUB'},
        },
        <String, Object?>{
          'id': _line2,
          'lineNo': 2,
          'amount': <String, Object?>{'minor': '24050', 'currency': 'RUB'},
        },
      ],
      'resources': <String, Object?>{
        _line1: <String, Object?>{'warehouseId': 'wh_main', 'itemVariantId': 'sku_1'},
        _line2: <String, Object?>{'warehouseId': warehouse2, 'itemVariantId': 'sku_2'},
      },
    };

HttpPersonaTransport _makeTransport(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

void main() {
  testWidgets(
    'primary_accountant primary_docs: empty step, incomplete/denied guards, Z203 read-only draft, 1366/1367 rail & Back',
    (tester) async {
      tester.view.devicePixelRatio = 1.0;
      tester.view.physicalSize = const Size(1366, 900);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var mode = 'empty';
      var postCalls = 0;
      final requestedPaths = <String>[];

      final transport = _makeTransport(({
        required method,
        required uri,
        required headers,
        bodyJson,
      }) async {
        requestedPaths.add('$method ${uri.path}${uri.hasQuery ? '?${uri.query}' : ''}');
        if (method == 'POST' && uri.path.endsWith('/post')) {
          postCalls++;
          return (statusCode: 403, body: <String, Object?>{'code': 'aifina.auth.permission_denied'});
        }
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _primaryShell(_orgA));
        }
        if (uri.path == '/api/v1/ui/screens/primary_accountant') {
          return switch (mode) {
            'empty' => (
              statusCode: 200,
              body: _primaryPage(
                orgId: _orgA,
                drafts: const <PersonaJson>[],
                canCreateDraft: true,
                queueCount: 0,
                queueComplete: true,
                queueEmptyConfirmed: true,
              ),
            ),
            'incomplete' => (
              statusCode: 200,
              body: _primaryPage(
                orgId: _orgA,
                drafts: const <PersonaJson>[],
                canCreateDraft: true,
                queueCount: 1,
                queueComplete: false,
                queueEmptyConfirmed: false,
                nextCursor: 'doc_next',
              ),
            ),
            'denied_draft' => (
              statusCode: 200,
              body: _primaryPage(
                orgId: _orgA,
                drafts: const <PersonaJson>[],
                canCreateDraft: false,
                queueCount: 0,
                queueComplete: true,
                queueEmptyConfirmed: true,
              ),
            ),
            _ => (
              statusCode: 200,
              body: _primaryPage(
                orgId: _orgA,
                drafts: <PersonaJson>[_z203Draft(orgId: _orgA, warehouse2: 'wh_reserve')],
                canCreateDraft: true,
                queueCount: 1,
                queueComplete: true,
                queueEmptyConfirmed: false,
              ),
            ),
          };
        }
        return (statusCode: 403, body: <String, Object?>{'code': 'aifina.auth.permission_denied'});
      });

      await tester.pumpWidget(
        AfDualPersonaShell(
          api: transport,
          orgId: _orgA,
          account: const Text('Account Card'),
        ),
      );
      await tester.pumpAndSettle();

      // Never hits studio.chief_workbench; uses primary_accountant directly.
      expect(requestedPaths.any((p) => p.contains('studio.chief_workbench')), isFalse);
      expect(requestedPaths.any((p) => p.contains('/api/v1/ui/screens/primary_accountant')), isTrue);

      // Rail visible at 1366 px.
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      // Full empty queue shows "Ввести первый документ" and "Создать поступление".
      expect(find.byKey(const ValueKey('chief_empty_queue_hint')), findsOneWidget);
      expect(find.textContaining('Ввести первый документ'), findsOneWidget);
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);
      // No posting toolbar rendered on read/prepare route.
      expect(find.text('Post document'), findsNothing);

      // Resize to 1367 px and verify rail stays wide and draft opens cleanly.
      tester.view.physicalSize = const Size(1367, 900);
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_unsaved_receipt_form')), findsOneWidget);

      // Incomplete last page hides create button and empty step.
      mode = 'incomplete';
      await tester.tap(find.byKey(const ValueKey('chief_refresh_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
      expect(find.byKey(const ValueKey('chief_empty_queue_hint')), findsNothing);
      expect(find.byKey(const ValueKey('chief_queue_unconfirmed_notice')), findsOneWidget);

      // Denied draft right (missing doc.primary.draft) hides create button and shows request access.
      mode = 'denied_draft';
      await tester.tap(find.byKey(const ValueKey('chief_refresh_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
      expect(find.byKey(const ValueKey('chief_create_denied')), findsOneWidget);

      // Populated Z203 draft (10000 + 24050 = 34050 kopeks), line 2 warehouse wh_reserve, 0 postings.
      mode = 'populated';
      await tester.tap(find.byKey(const ValueKey('chief_refresh_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('chief_queue_row_$_docZ203')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Z203-1'), findsWidgets);
      expect(find.byKey(const ValueKey('chief_line_selected_$_line1')), findsOneWidget);
      expect(find.byKey(const ValueKey('chief_line_selected_$_line2')), findsOneWidget);
      expect(find.textContaining('wh_main'), findsWidgets);
      expect(find.textContaining('wh_reserve'), findsWidgets);
      expect(find.textContaining('340,50'), findsWidgets);
      expect(find.text('Post document'), findsNothing);
      expect(postCalls, 0);

      // System Back exits detail view inside primary_docs workbench back to queue list.
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_queue_row_$_docZ203')), findsOneWidget);
      expect(find.byKey(const ValueKey('chief_queue_filter_input')), findsOneWidget);
      expect(postCalls, 0);
    },
  );

  testWidgets(
    'primary_accountant primary_docs: stale org A response ignored after switch to B, p8 revocation clears state',
    (tester) async {
      tester.view.devicePixelRatio = 1.0;
      tester.view.physicalSize = const Size(1366, 900);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var currentOrg = _orgA;
      var revokeP8 = false;
      final delayedOrgARead = Completer<({int statusCode, Map<String, Object?> body})>();
      var screenCalls = 0;

      final transport = _makeTransport(({
        required method,
        required uri,
        required headers,
        bodyJson,
      }) async {
        if (uri.path == '/api/v1/ui/shell') {
          if (revokeP8) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'detail': 'revoked at p8',
              },
            );
          }
          return (statusCode: 200, body: _primaryShell(currentOrg));
        }
        if (uri.path == '/api/v1/ui/screens/primary_accountant') {
          screenCalls++;
          if (revokeP8) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'detail': 'revoked at p8',
              },
            );
          }
          if (screenCalls == 1) {
            return delayedOrgARead.future;
          }
          return (
            statusCode: 200,
            body: _primaryPage(
              orgId: currentOrg,
              drafts: const <PersonaJson>[],
              canCreateDraft: true,
              queueCount: 0,
              queueComplete: true,
              queueEmptyConfirmed: true,
            ),
          );
        }
        return (statusCode: 403, body: <String, Object?>{'code': 'aifina.auth.permission_denied'});
      });

      await tester.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('shell_root'),
          api: transport,
          orgId: _orgA,
          account: const Text('Account Card'),
        ),
      );
      await tester.pump();

      // Switch to org B while org A screen read is still in flight.
      currentOrg = _orgB;
      await tester.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('shell_root'),
          api: transport,
          orgId: _orgB,
          account: const Text('Account Card'),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Ввести первый документ'), findsOneWidget);

      // Late org A payload arrives with a draft and MUST be discarded.
      delayedOrgARead.complete((
        statusCode: 200,
        body: _primaryPage(
          orgId: _orgA,
          drafts: <PersonaJson>[_z203Draft(orgId: _orgA)],
          canCreateDraft: true,
          queueCount: 1,
          queueComplete: true,
          queueEmptyConfirmed: false,
        ),
      ));
      await tester.pumpAndSettle();
      expect(find.textContaining('Z203-1'), findsNothing);
      expect(find.textContaining('Ввести первый документ'), findsOneWidget);

      // Revocation p7 -> p8 clears drafts and denies re-entry without leaking old data.
      revokeP8 = true;
      await tester.tap(find.byKey(const ValueKey('chief_refresh_btn')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Z203-1'), findsNothing);
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    },
  );
}
