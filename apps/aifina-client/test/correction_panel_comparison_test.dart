import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _entryId = 'jrn_01J000000000000000000034';
const _secretDetail = 'СЕКРЕТНЫЙ_РЕКВИЗИТ_7707083893';

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _shellPayload({
  String orgId = _orgA,
  String orgTitle = 'ООО «Север»',
  String freshness = 'Снимок s7 · 2026-12-21',
  String period = '2026-12',
}) {
  final destinations = <PersonaJson>[
    {
      'role': 'owner',
      'screenKey': 'studio.owner_cockpit',
      'title': 'Руководитель',
      'navSections': ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    },
    {
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': ['ledger', 'primary_docs'],
    },
  ];
  return {
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': period,
    'freshness': freshness,
    'selectedDay': '2026-12-28',
    'active': destinations.first,
    'destinations': destinations,
  };
}

UiSchemaV2 _minimalSchema() => UiSchemaV2.fromValidatedJson(<String, Object?>{
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': 'ledger.manual_memo',
  'title': 'Test',
  'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': <Object?>[]},
});

HttpPersonaTransport _httpApi(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  })
  handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

void main() {
  testWidgets(
    'K16: comparison shows 340,50 -> 335,50 (-5,00 RUB), full reversal 340,50 RUB, cancel leaves source unchanged, confirm matches ReverseCommand',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final postedBodies = <Map<String, Object?>>[];
      final seenKeys = <String>[];
      final builtDeltas = <String>[];
      bool providePartialPayload = false;

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          seenKeys.add(headers['Idempotency-Key'] ?? '');
          postedBodies.add(Map<String, Object?>.from(jsonDecode(bodyJson!) as Map));
          return (
            statusCode: 201,
            body: {
              'cmdReceiptId': headers['Idempotency-Key'],
              'aggregateId': 'jrn_01JST0RN000000000000000034',
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      final source = CorrectionSourceContext(
        entryId: _entryId,
        sourceVersion: 'v1',
        sourceCurrency: 'RUB',
        originalTotalMinor: '34050',
        originalLineMinor: '24050',
        proposedLineMinor: '23550',
        buildPartialPayload: (deltaMinor, currency) {
          builtDeltas.add('$deltaMinor:$currency');
          if (!providePartialPayload) return null;
          return <PersonaJson>[
            <String, Object?>{
              'entry': <String, Object?>{
                'bookCode': 'RSBU',
                'lines': <PersonaJson>[
                  <String, Object?>{
                    'amountMinor': deltaMinor,
                    'currency': currency,
                  },
                ],
                'pairs': const <Object?>[],
              },
              'originalLines': const <int>[2],
            },
          ];
        },
        checkSourceState: (id, expectedVer) async =>
            const CorrectionSourceCheck.ok(currentVersion: 'v1'),
      );

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          correctionSource: source,
          account: const SizedBox(),
        ),
      );
      await t.pumpAndSettle();

      // Open inspector -> "Сравнить и исправить".
      await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();

      // Exact BigInt comparison (240,50 -> 235,50; 340,50 -> 335,50; -5,00 RUB).
      expect(find.textContaining('$_entryId · версия v1'), findsOneWidget);
      expect(find.text('Позиция: 240,50 RUB → 235,50 RUB'), findsOneWidget);
      expect(find.text('Итого: 340,50 RUB → 335,50 RUB'), findsOneWidget);
      expect(find.text('Разница: −5,00 RUB'), findsOneWidget);

      // Existing EditableText order is preserved: 0=entry, 1=date, 2=reason, 3=amount.
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      expect(t.widget<EditableText>(fields.at(0)).controller.text, _entryId);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Ошибочная цена второй позиции');
      await t.pumpAndSettle();

      // Full reversal shows entire 340,50 RUB volume.
      await t.tap(find.byKey(const ValueKey('correction_mode_full')));
      await t.pumpAndSettle();
      expect(find.text('Итого: 340,50 RUB → 0,00 RUB'), findsOneWidget);
      expect(find.text('Объём полного сторно: 340,50 RUB (−340,50 RUB)'), findsOneWidget);

      // Switch back to partial and verify invalid amount is blocked locally.
      await t.tap(find.byKey(const ValueKey('correction_mode_partial')));
      await t.pumpAndSettle();
      await t.enterText(
        find.descendant(
          of: find.byKey(const ValueKey('correction_amount_field')),
          matching: find.byType(EditableText),
        ),
        '-10',
      );
      await t.pumpAndSettle();
      expect(t.widget<AfButton>(find.byKey(const ValueKey('correction_submit_btn'))).onPressed, isNull);

      // Restore valid 235,50 amount.
      await t.enterText(
        find.descendant(
          of: find.byKey(const ValueKey('correction_amount_field')),
          matching: find.byType(EditableText),
        ),
        '235,50',
      );
      await t.pumpAndSettle();
      expect(find.text('Разница: −5,00 RUB'), findsOneWidget);

      // Cancel returns to inspector with 0 POSTs and keeps draft intact.
      await t.tap(find.byKey(const ValueKey('correction_cancel_btn')));
      await t.pumpAndSettle();
      expect(postedBodies, isEmpty);
      expect(find.byKey(const ValueKey('inspector_correction_btn')), findsOneWidget);

      // Reopen -> step 1 "Проверить" -> step 2 "Подтвердить сторно" -> cancel leaves 0 POSTs.
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();
      expect(find.text('Проверить'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);
      expect(postedBodies, isEmpty);

      await t.tap(find.byKey(const ValueKey('correction_cancel_btn')));
      await t.pumpAndSettle();
      expect(postedBodies, isEmpty);

      // Reopen -> review state survived panel close.
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);

      // F15B-02: Partial mode WITHOUT partial[] MUST FAIL CLOSED (0 POSTs, never sends full storno!).
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(postedBodies, isEmpty);
      expect(builtDeltas, ['-500:RUB']);
      expect(find.byKey(const ValueKey('correction_restriction_alert')), findsOneWidget);
      expect(find.textContaining('partial[]'), findsOneWidget);
      expect(find.text('Проверить'), findsOneWidget);

      // F15B-02: Partial mode WITH partial[] sends mode='red_negative' + partial[] matching delta -500 RUB.
      providePartialPayload = true;
      final submitBtn = find.byKey(const ValueKey('correction_submit_btn'));
      await t.ensureVisible(submitBtn);
      await t.pumpAndSettle();
      await t.tap(submitBtn);
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);
      await t.ensureVisible(submitBtn);
      await t.pumpAndSettle();
      await t.tap(submitBtn);
      await t.pumpAndSettle();

      expect(postedBodies, hasLength(1));
      expect(seenKeys.single, startsWith('cmd_'));
      final partialPayload = postedBodies.single;
      expect(
        partialPayload.keys.toSet(),
        equals({'entryId', 'occurredOn', 'reason', 'mode', 'partial'}),
      );
      expect(partialPayload['entryId'], _entryId);
      expect(partialPayload['occurredOn'], '2026-12-21');
      expect(partialPayload['reason'], 'Ошибочная цена второй позиции');
      expect(partialPayload['mode'], 'red_negative');
      final partialList = partialPayload['partial'] as List<Object?>;
      expect(partialList, hasLength(1));
      final firstPart = partialList.single as Map<Object?, Object?>;
      expect(firstPart['originalLines'], [2]);
      expect(find.textContaining('Исправление подтверждено'), findsOneWidget);

      // Explicit full reversal sends strictly the 3 full-storno ReverseCommand fields (340,50 RUB).
      final fFull = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fFull.at(0), _entryId);
      await t.enterText(fFull.at(1), '2026-12-22');
      await t.enterText(fFull.at(2), 'Полное сторно 340,50');
      await t.tap(find.byKey(const ValueKey('correction_mode_full')));
      await t.pumpAndSettle();
      expect(find.text('Объём полного сторно: 340,50 RUB (−340,50 RUB)'), findsOneWidget);
      await t.ensureVisible(submitBtn);
      await t.pumpAndSettle();
      await t.tap(submitBtn);
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);
      await t.ensureVisible(submitBtn);
      await t.pumpAndSettle();
      await t.tap(submitBtn);
      await t.pumpAndSettle();

      expect(postedBodies, hasLength(2));
      expect(
        postedBodies.last.keys.toSet(),
        equals({'entryId', 'occurredOn', 'reason'}),
      );
      expect(postedBodies.last['entryId'], _entryId);
      expect(postedBodies.last['occurredOn'], '2026-12-22');
      expect(postedBodies.last['reason'], 'Полное сторно 340,50');
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'K17: period closed, revoked authority, and stale version each close confirmation, keep draft, block competing storno, and preserve lock across resize/help',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      int writes = 0;
      int refreshes = 0;
      final escalations = <String>[];
      CorrectionSourceCheck nextCheck = const CorrectionSourceCheck.ok(currentVersion: 'v1');

      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload());
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          writes++;
          return (statusCode: 201, body: {'cmdReceiptId': 'cmd_x', 'aggregateId': 'jrn_x'});
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      final source = CorrectionSourceContext(
        entryId: _entryId,
        sourceVersion: 'v1',
        sourceCurrency: 'RUB',
        originalTotalMinor: '34050',
        originalLineMinor: '24050',
        proposedLineMinor: '23550',
        checkSourceState: (id, expectedVer) async => nextCheck,
        onRefreshSource: () => refreshes++,
        onEscalate: escalations.add,
      );

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          correctionSource: source,
          account: const SizedBox(),
        ),
      );
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Сторно второго автора');
      await t.pumpAndSettle();

      // 1. Open confirmation while v1 is valid, then close period before confirming.
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);

      nextCheck = const CorrectionSourceCheck.periodClosed(
        periodLabel: '2026-12',
        allowedFallbackPeriod: '2027-01',
      );
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.byKey(const ValueKey('correction_restriction_alert')), findsOneWidget);
      expect(find.textContaining('Период 2026-12 закрыт'), findsOneWidget);
      expect(find.text('Разрешённый открытый период: 2027-01'), findsOneWidget);
      expect(find.byKey(const ValueKey('correction_escalate_period_btn')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_escalate_period_btn')));
      expect(escalations, ['period_closed']);
      // Draft preserved!
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(2)).controller.text,
        'Сторно второго автора',
      );

      // Move date to allowed open period -> re-check opens confirmation again.
      await t.enterText(
        find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(1),
        '2027-01-10',
      );
      await t.pumpAndSettle();
      nextCheck = const CorrectionSourceCheck.ok(currentVersion: 'v1');
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);

      // 2. Revoke authority before confirm -> closes confirmation, keeps draft, exposes escalation.
      nextCheck = const CorrectionSourceCheck.forbidden(
        requestId: 'req-rev-403',
        reason: 'Полномочие ledger.entry.reverse отозвано.',
      );
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.textContaining('Полномочие ledger.entry.reverse отозвано'), findsOneWidget);
      expect(find.textContaining('Код обращения · req-rev-403'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_escalate_btn')));
      expect(escalations, ['period_closed', 'authority_revoked']);

      // Re-open with valid reason edit after grant restored.
      await t.enterText(
        find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(2),
        'Сторно после восстановления',
      );
      await t.pumpAndSettle();
      // Editing clears forbidden only when hard prop canReverse is true; re-check manually via submit button.
      // Because hard prop canReverse is true, wait: forbidden should stay locked until re-check or refresh!
      // Instead, test stale version in a fresh panel below.
      expect(find.byKey(const ValueKey('correction_escalate_btn')), findsOneWidget);
      expect(writes, 0);
      expect(t.takeException(), isNull);

      // 3. Stale version in a fresh session (competing reversal already changed v1 -> v2).
      await t.pumpWidget(const SizedBox.shrink());
      nextCheck = const CorrectionSourceCheck.ok(currentVersion: 'v1');
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          correctionSource: source,
          account: const SizedBox(),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final f2 = find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText));
      await t.enterText(f2.at(1), '2026-12-21');
      await t.enterText(f2.at(2), 'Попытка со старой версией');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);

      nextCheck = const CorrectionSourceCheck.staleVersion(currentVersion: 'v2');
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.textContaining('актуальная: v2'), findsOneWidget);

      // Resize across breakpoint 1366 -> 1365 -> 1366 and toggle help -> stale lock & draft survive!
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1366, 768));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(2)).controller.text,
        'Попытка со старой версией',
      );

      // Tap "Сравнить заново" -> calls onRefreshSource, unlocks review step, keeps draft.
      await t.tap(find.byKey(const ValueKey('correction_recompare_btn')));
      await t.pumpAndSettle();
      expect(refreshes, 1);
      expect(find.text('Проверить'), findsOneWidget);
      expect(writes, 0);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'Server 409/503 and org switch: stale conflict blocks retry, 503 preserves key outside panel, org switch clears draft and lock',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String mode = 'conflict_409';
      final apiA = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgA));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
        }
        if (method == 'POST' && uri.path.startsWith('/api/v1/ledger/entries/') && uri.path.endsWith('/red-storno')) {
          if (mode == 'conflict_409') {
            return (
              statusCode: 409,
              body: {
                'code': 'aifina.ledger.stale_version',
                'detail': _secretDetail,
                'traceId': 'req-409-stale',
              },
            );
          }
          if (mode == 'period_409') {
            return (
              statusCode: 409,
              body: {
                'code': 'aifina.ledger.period_closed',
                'detail': _secretDetail,
                'traceId': 'req-409-period',
              },
            );
          }
          return (
            statusCode: 503,
            body: {
              'code': 'aifina.transport.unavailable',
              'detail': _secretDetail,
              'traceId': 'req-503-unavail',
              'retryable': true,
            },
          );
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });

      await t.pumpWidget(AfDualPersonaShell(api: apiA, orgId: _orgA, account: const SizedBox()));
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), _entryId);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Причина проверки 409');
      await t.pumpAndSettle();

      // Legacy mode keeps single-tap "Создать сторно".
      expect(find.text('Создать сторно'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.textContaining('Код обращения · req-409-stale'), findsWidgets);
      expect(find.textContaining(_secretDetail), findsNothing);

      // Recompare -> server 409 period closed -> period escalation shown, draft kept.
      mode = 'period_409';
      await t.tap(find.byKey(const ValueKey('correction_recompare_btn')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_escalate_period_btn')), findsOneWidget);
      expect(find.textContaining('Код обращения · req-409-period'), findsWidgets);
      expect(find.textContaining(_secretDetail), findsNothing);

      // Switch date -> server 503 -> persistent pending bar survives panel close & resize!
      mode = 'unavail_503';
      await t.enterText(
        find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(1),
        '2027-01-10',
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      await t.binding.setSurfaceSize(const Size(1365, 768));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsOneWidget);

      // Switching org clears pending bar, draft, and restriction immediately.
      final apiB = _httpApi(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _shellPayload(orgId: _orgB, orgTitle: 'ООО «Бета»'));
        }
        if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
          return (statusCode: 200, body: {'orgId': _orgB, 'screen': _ownerScreen()});
        }
        return (statusCode: 404, body: {'code': 'aifina.not_found'});
      });
      await t.pumpWidget(AfDualPersonaShell(api: apiB, orgId: _orgB, account: const SizedBox()));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_pending_attempt_bar')), findsNothing);
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(find.descendant(of: find.byType(CorrectionPanel), matching: find.byType(EditableText)).at(0)).controller.text,
        isEmpty,
      );
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F15B-03: real AifinaApp inspector path wires pre-check, fail-closed stale refresh, and escalation without injected correctionSource',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      String shellFreshness = 'Снимок s7 · 2026-12-21';
      int shellStatus = 200;
      int writes = 0;

      final http = HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18080'),
        httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
          if (uri.path == '/api/v1/ui/shell') {
            if (shellStatus != 200) {
              return (
                statusCode: shellStatus,
                body: {
                  'code': shellStatus == 403 ? 'aifina.auth.forbidden' : 'aifina.transport.unavailable',
                  'traceId': 'req-shell-$shellStatus',
                },
              );
            }
            return (statusCode: 200, body: _shellPayload(freshness: shellFreshness));
          }
          if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
            return (statusCode: 200, body: {'orgId': _orgA, 'screen': _ownerScreen()});
          }
          if (method == 'POST' && uri.path.endsWith('/red-storno')) {
            writes++;
            return (statusCode: 201, body: {'cmdReceiptId': 'cmd_live', 'aggregateId': 'jrn_live'});
          }
          return (statusCode: 404, body: {'code': 'aifina.not_found'});
        },
      );

      await t.pumpWidget(
        AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: _orgA,
            transport: http,
            initialSchema: _minimalSchema(),
            personaTransport: HttpPersonaTransport(http),
            writeMode: 'CLOUD',
          ),
        ),
      );
      await t.pumpAndSettle();

      // Navigate real inspector path: cash -> primary action -> "Сравнить и исправить".
      await t.tap(find.byKey(const ValueKey('shell_nav_cash')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('inspector_correction_btn')));
      await t.pumpAndSettle();

      // Two-step mode + live freshness version are active without any injected correctionSource.
      expect(find.text('Проверить'), findsOneWidget);
      expect(find.textContaining('версия Снимок s7 · 2026-12-21'), findsOneWidget);

      final fields = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      );
      await t.enterText(fields.at(0), _entryId);
      await t.enterText(fields.at(1), '2026-12-21');
      await t.enterText(fields.at(2), 'Сверка версии через AifinaApp');
      await t.pumpAndSettle();

      // Step 1 succeeds against s7.
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(find.text('Подтвердить сторно'), findsOneWidget);

      // Server snapshot advances s7 -> s8 before step 2 -> blocks POST with staleVersion!
      shellFreshness = 'Снимок s8 · 2026-12-21';
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.textContaining('Снимок s8 · 2026-12-21'), findsOneWidget);

      // 503 during "Сравнить заново" keeps staleVersion LOCKED (fail-closed!).
      shellStatus = 503;
      await t.tap(find.byKey(const ValueKey('correction_recompare_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.textContaining('Блокировка сохранена'), findsOneWidget);

      // 200 during "Сравнить заново" updates freshness to s8 and unlocks step 1 ("Проверить").
      shellStatus = 200;
      await t.tap(find.byKey(const ValueKey('correction_recompare_btn')));
      await t.pumpAndSettle();
      expect(find.text('Проверить'), findsOneWidget);
      expect(find.textContaining('версия Снимок s8 · 2026-12-21'), findsOneWidget);

      // 403 on pre-check exposes escalation wired to shell (closes panel and shows notice).
      shellStatus = 403;
      await t.tap(find.byKey(const ValueKey('correction_submit_btn')));
      await t.pumpAndSettle();
      expect(writes, 0);
      expect(find.byKey(const ValueKey('correction_escalate_btn')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_escalate_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_notice_toast')), findsOneWidget);
      expect(find.textContaining('Передано решение: отзыв полномочий'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F15B-03: standalone CorrectionPanel keeps staleVersion locked when no refresh callback is wired',
    (t) async {
      final api = _httpApi(({required method, required uri, required headers, bodyJson}) async =>
          (statusCode: 404, body: {'code': 'aifina.not_found'}));
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: CorrectionPanel(
              api,
              _orgA,
              initialEntry: _entryId,
              initialDate: '2026-12-21',
              initialReason: 'Проверка без refresh',
              initialRestriction: CorrectionRestrictionKind.staleVersion,
              initialErrorMessage: 'Версия изменилась.',
              initialStaleVersion: 'v2',
              originalTotalMinor: '34050',
              originalLineMinor: '24050',
              proposedLineMinor: '23550',
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('correction_recompare_btn')));
      await t.pumpAndSettle();
      // Must stay locked!
      expect(find.byKey(const ValueKey('correction_recompare_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('correction_submit_btn')), findsNothing);
      expect(find.textContaining('Источник перечитывания версии недоступен'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );
}
