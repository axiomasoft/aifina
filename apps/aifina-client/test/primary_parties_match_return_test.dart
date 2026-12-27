import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _winnerId = 'pty_01J00000000000000000000010';
const _secretName = 'ООО «СекретАльфа»';

PersonaJson _primaryShell(String orgId, {String permissionsVersion = 'p7'}) {
  const primary = <String, Object?>{
    'role': 'primary_accountant',
    'screenKey': 'primary_accountant',
    'title': 'Accountant Primary / AP-AR',
    'navSections': <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': primary,
    'destinations': <PersonaJson>[primary],
    'help': <String>['Помощь по контрагентам.'],
  };
}

PersonaJson _primaryPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'primary_accountant',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'primary_accountant',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'primary_accountant',
        'title': 'Accountant Primary / AP-AR',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

final class _FakePartiesTransport implements PersonaTransport, SupplierPartyApi {
  _FakePartiesTransport({
    required this.orgId,
    required this.onUpsert,
  });

  String orgId;
  String permissionsVersion = 'p7';
  final Future<PersonaJson> Function(PersonaJson payload, String idempotencyKey) onUpsert;
  final List<({PersonaJson payload, String key})> calls = [];

  int get writeCalls => calls.where((c) => c.payload['matchOnly'] != true).length;
  int get matchCalls => calls.where((c) => c.payload['matchOnly'] == true).length;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async =>
      screen == 'studio.shell'
          ? _primaryShell(orgId, permissionsVersion: permissionsVersion)
          : _primaryPage(orgId, permissionsVersion: permissionsVersion);

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => throw UnimplementedError();

  @override
  Future<PersonaJson> upsertSupplierParty(
    PersonaJson payload, {
    required String idempotencyKey,
  }) {
    calls.add((payload: Map<String, Object?>.from(payload), key: idempotencyKey));
    return onUpsert(payload, idempotencyKey);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.physicalSize = Size(width, 900);
  t.view.devicePixelRatio = 1.0;
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
}

void main() {
  testWidgets('Primary accountant parties: empty CTA, duplicate race winner, 504 reconcile, org switch isolation, 403 wipe, focus return', (t) async {
    await _setWidth(t, 1366);
    var mode = 'dup_race';
    final lateOrgA = Completer<PersonaJson>();
    final api = _FakePartiesTransport(
      orgId: _orgA,
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          if (mode == 'reconcile_found') {
            return {
              'data': {
                'duplicateFound': true,
                'created': false,
                'matches': [
                  {
                    'partyId': _winnerId,
                    'kind': 'org',
                    'name': _secretName,
                    'dedupFingerprint': 'ru.inn:7707083893',
                    'matchReason': 'dedup_fingerprint',
                  },
                ],
              },
            };
          }
          if (mode == 'deny_403') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:auth:denied',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: 'Forbidden',
              detail: _secretName,
              traceId: 'trc-pty-403',
            );
          }
          return {
            'data': {'duplicateFound': false, 'created': false, 'matches': <PersonaJson>[]},
          };
        }
        if (mode == 'dup_race') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:party:duplicate_detected',
            code: 'aifina.party.duplicate_detected',
            status: 409,
            title: 'Duplicate',
            detail: 'Already registered',
            traceId: 'trc-pty-409',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: '/dedupFingerprint',
                code: 'dedup_fingerprint',
                message: '$_winnerId · $_secretName',
              ),
            ],
          );
        }
        if (mode == 'lost_504') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'Dropped',
            traceId: 'trc-pty-504',
            retryable: true,
          );
        }
        return lateOrgA.future;
      },
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        initialSection: 'primary_docs',
        account: const SizedBox.shrink(),
      ),
    );
    await t.pumpAndSettle();

    // Navigate via rail using localized label «Контрагенты» (never raw 'parties').
    await t.tap(find.byKey(const ValueKey('shell_nav_parties')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_parties_view')), findsOneWidget);
    expect(find.text('Контрагенты'), findsWidgets);

    // Full empty answer exposes «Добавить первого контрагента».
    expect(find.byKey(const ValueKey('parties_empty_card')), findsOneWidget);
    expect(find.byKey(const ValueKey('parties_add_first_btn')), findsOneWidget);

    // Resize 1366 -> 1367 px keeps parties view intact.
    await _setWidth(t, 1367);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_parties_view')), findsOneWidget);

    // Open picker manually without INN service; concurrent creation returns 409 duplicate winner.
    await t.tap(find.byKey(const ValueKey('parties_add_first_btn')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), _secretName);
    await t.enterText(find.byKey(const ValueKey('supplier_fingerprint_input')), 'ru.inn:7707083893');
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('supplier_match_btn')));
    await t.pumpAndSettle();
    expect(api.matchCalls, 1);
    expect(api.writeCalls, 0);

    await t.tap(find.byKey(const ValueKey('supplier_create_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('supplier_duplicate_warning')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_candidate_$_winnerId')), findsOneWidget);
    expect(api.writeCalls, 1);

    // Selecting winner records one confirmed card and returns focus to «Создать контрагента».
    await t.tap(find.byKey(const ValueKey('supplier_candidate_$_winnerId')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('party_card_$_winnerId')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_picker_panel')), findsNothing);
    expect(
      Focus.of(t.element(find.byKey(const ValueKey('parties_new_party_btn')))).hasFocus,
      isTrue,
    );

    // Lost 504 response keeps uncertain state and reconciles read-only with 0 extra writes.
    mode = 'lost_504';
    await t.tap(find.byKey(const ValueKey('parties_new_party_btn')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), _secretName);
    await t.enterText(find.byKey(const ValueKey('supplier_fingerprint_input')), 'ru.inn:7707083893');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('supplier_create_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('supplier_attempt_uncertain')), findsOneWidget);
    final writesBeforeReconcile = api.writeCalls;

    mode = 'reconcile_found';
    await t.tap(find.byKey(const ValueKey('supplier_reconcile_btn')));
    await t.pumpAndSettle();
    expect(api.writeCalls, writesBeforeReconcile);
    await t.tap(find.byKey(const ValueKey('supplier_candidate_$_winnerId')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('party_card_$_winnerId')), findsOneWidget);

    // Start in-flight orgA create, then switch to orgB: zero orgA name/id/list leaked!
    mode = 'hang_org_a';
    await t.tap(find.byKey(const ValueKey('parties_new_party_btn')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), _secretName);
    await t.tap(find.byKey(const ValueKey('supplier_create_btn')));
    await t.pump();

    api.orgId = _orgB;
    api.permissionsVersion = 'p8';
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgB,
        initialSection: 'primary_docs',
        account: const SizedBox.shrink(),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_parties')));
    await t.pumpAndSettle();

    lateOrgA.complete({
      'data': {'partyId': _winnerId, 'name': _secretName},
    });
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('parties_empty_card')), findsOneWidget);
    expect(find.textContaining(_secretName), findsNothing);
    expect(find.textContaining(_winnerId), findsNothing);

    // 403 revocation wipes party data and surfaces safe support ref without leaking details.
    mode = 'deny_403';
    await t.tap(find.byKey(const ValueKey('parties_add_first_btn')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Закрытая»');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('supplier_match_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('parties_forbidden_card')), findsOneWidget);
    expect(find.textContaining('trc-pty-403'), findsOneWidget);
    expect(find.textContaining(_secretName), findsNothing);

    expect(
      File('lib/src/shell/primary_parties_view.dart').readAsStringSync().contains('package:flutter/material.dart'),
      isFalse,
    );
  });
}
