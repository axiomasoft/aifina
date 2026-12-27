import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/holding/holding_consolidation_controller.dart';
import 'package:aifina_client/src/holding/holding_consolidation_models.dart';
import 'package:aifina_client/src/holding/holding_consolidation_sources.dart';
import 'package:aifina_client/src/holding/holding_consolidation_view.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

final class _FakeHoldingSource implements HoldingConsolidationDataSource {
  _FakeHoldingSource(this._handler);

  final Future<HoldingConsolidatedEnvelope> Function(
    HoldingScopeContext scope,
    HoldingQueryInput input,
  ) _handler;

  final List<HoldingQueryInput> calls = <HoldingQueryInput>[];

  @override
  Future<HoldingConsolidatedEnvelope> readConsolidated(
    HoldingScopeContext scope,
    HoldingQueryInput input,
  ) {
    calls.add(input);
    return _handler(scope, input);
  }
}

final class _FakeHoldingApi implements HoldingConsolidatedApi {
  _FakeHoldingApi(this._handler);

  final Future<PersonaJson> Function(PersonaJson body, String? clientVersion) _handler;
  PersonaJson? lastBody;
  String? lastClientVersion;

  @override
  Future<PersonaJson> readHoldingConsolidated(
    PersonaJson body, {
    String? clientVersion,
  }) {
    lastBody = body;
    lastClientVersion = clientVersion;
    return _handler(body, clientVersion);
  }
}

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport({this.policyEpoch = 7});

  int policyEpoch;
  String role = 'cfo';
  String orgId = 'org_01JGROUPA0000000000000000';

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': 'Группа Альфа',
        'period': '2026-12',
        'asOfDay': '2026-12-26',
        'permissionsVersion': 'p$policyEpoch',
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'cfo',
            'title': 'Финдиректор',
            'screenKey': 'studio.cfo_treasury',
            'permissionsVersion': 'p$policyEpoch',
            'navSections': <String>['treasury', 'bdds', 'consolidation', 'approvals'],
          },
        ],
        'active': <String, Object?>{
          'role': role,
          'title': 'Финдиректор',
          'screenKey': 'studio.cfo_treasury',
          'permissionsVersion': 'p$policyEpoch',
          'navSections': <String>['treasury', 'bdds', 'consolidation', 'approvals'],
        },
      };
    }
    return <String, Object?>{
      'orgId': orgId,
      'orgTitle': 'Группа Альфа',
      'role': role,
      'permissionsVersion': 'p$policyEpoch',
      'period': '2026-12',
      'asOfDay': '2026-12-26',
      'freshness': 'live',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'cfo_consolidation',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.cfo_treasury',
            'title': 'Группа компаний',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
    };
  }

  @override
  Future<void> activate(String role) async {
    this.role = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async =>
      <String, Object?>{'cmdReceiptId': 'rcp_01JTEST', 'aggregateId': 'doc_01JTEST'};
}

PersonaJson _z141Envelope({
  required String attemptKey,
  required int pageSize,
  String? cursor,
  int policyEpoch = 7,
  String? lastConfirmedVersion,
}) {
  final isPage2 = cursor != null && cursor.isNotEmpty;
  final rows = isPage2
      ? <PersonaJson>[
          <String, Object?>{
            'lineId': 'doc_101',
            'orgId': 'org_b',
            'orgTitle': 'Компания B',
            'account': '62.01',
            'occurredOn': '2026-12-20',
            'book': 'MGMT',
            'directionId': 'dir_b',
            'amount': <String, Object?>{'minor': '5000', 'currency': 'RUB'},
            'currency': 'RUB',
            'level': 'detail',
            'position': 101,
            'linkedPairIds': <String>['pair_001'],
          },
        ]
      : <PersonaJson>[
          <String, Object?>{
            'lineId': 'doc_001',
            'orgId': 'org_a',
            'orgTitle': 'Компания A',
            'account': '62.01',
            'occurredOn': '2026-12-01',
            'book': 'MGMT',
            'directionId': 'dir_a',
            'amount': <String, Object?>{'minor': '1000', 'currency': 'RUB'},
            'currency': 'RUB',
            'level': 'detail',
            'position': 1,
            'linkedPairIds': <String>['pair_001'],
          },
          <String, Object?>{
            'lineId': 'doc_101',
            'orgId': 'org_b',
            'orgTitle': 'Компания B',
            'account': '62.01',
            'occurredOn': '2026-12-20',
            'book': 'MGMT',
            'directionId': 'dir_b',
            'amount': <String, Object?>{'minor': '5000', 'currency': 'RUB'},
            'currency': 'RUB',
            'level': 'detail',
            'position': 101,
            'linkedPairIds': <String>['pair_001'],
          },
        ];

  return <String, Object?>{
    'contractVersion': '1',
    'envelopeKind': 'read_group_result',
    'viewKey': 'holding.consolidated',
    'postingPeriod': '2026-12',
    'grouping': 'ROLLUP',
    'policyEpoch': policyEpoch,
    'attemptKey': attemptKey,
    'lastConfirmedVersion': lastConfirmedVersion,
    'scope': <String, Object?>{
      'period': '2026-12',
      'snapshotId': 'snap_z141_p$policyEpoch',
      'cursor': isPage2 ? null : 'cur_page2_sz$pageSize',
      'cursorValid': true,
      'complete': true,
      'restrictedScope': false,
      'emptyKind': 'not_empty',
      'reason': null,
    },
    'ignoredSubtotalCount': 1,
    'deduplicatedPairCount': 1,
    'includedCompanies': <PersonaJson>[
      <String, Object?>{'orgId': 'org_a', 'title': 'Компания A'},
      <String, Object?>{'orgId': 'org_b', 'title': 'Компания B'},
    ],
    'explainedExclusions': <PersonaJson>[],
    'currencies': <String, Object?>{
      'RUB': <String, Object?>{
        'complete': true,
        'preElimTotal': <String, Object?>{'minor': '105000', 'currency': 'RUB'},
        'elimTotal': <String, Object?>{'minor': '-3000', 'currency': 'RUB'},
        'consolidatedTotal': <String, Object?>{'minor': '102000', 'currency': 'RUB'},
        'rollupCubeMatched': true,
        'incompleteReason': null,
      },
    },
    'pairs': <String, Object?>{
      'pair_001': <String, Object?>{
        'pairId': 'pair_001',
        'memberA': 'org_a',
        'memberB': 'org_b',
        'currency': 'RUB',
        'adjustment': <String, Object?>{'minor': '-3000', 'currency': 'RUB'},
        'status': 'confirmed',
        'sourceLineIds': <String>['doc_101'],
        'sourceBookmarks': <PersonaJson>[
          <String, Object?>{
            'lineId': 'doc_101',
            'snapshotId': 'snap_z141_p$policyEpoch',
            'policyEpoch': policyEpoch,
            'position': 101,
            'pageNumber': 2,
          },
        ],
      },
    },
    'rows': rows,
    'mgmtTotal': <String, Object?>{'minor': '105000', 'currency': 'RUB'},
    'elimTotal': <String, Object?>{'minor': '-3000', 'currency': 'RUB'},
    'consolidatedTotal': <String, Object?>{'minor': '102000', 'currency': 'RUB'},
    'reconciliationDigest': 'dig_z141_p$policyEpoch',
  };
}

PersonaJson _z142Envelope({
  required String attemptKey,
  bool unknownCurrency = false,
  bool disputedPair = false,
  bool confirmedEmpty = false,
}) {
  if (confirmedEmpty) {
    return <String, Object?>{
      'contractVersion': '1',
      'envelopeKind': 'read_group_result',
      'viewKey': 'holding.consolidated',
      'postingPeriod': '2026-12',
      'grouping': 'ROLLUP',
      'policyEpoch': 7,
      'attemptKey': attemptKey,
      'scope': <String, Object?>{
        'period': '2026-12',
        'snapshotId': 'snap_empty',
        'cursor': null,
        'cursorValid': true,
        'complete': true,
        'restrictedScope': false,
        'emptyKind': 'confirmed_empty',
        'reason': null,
      },
      'ignoredSubtotalCount': 0,
      'deduplicatedPairCount': 0,
      'includedCompanies': <PersonaJson>[],
      'explainedExclusions': <PersonaJson>[],
      'currencies': <String, Object?>{},
      'rows': <PersonaJson>[],
      'mgmtTotal': null,
      'elimTotal': null,
      'consolidatedTotal': null,
      'reconciliationDigest': null,
    };
  }
  final reason = unknownCurrency
      ? 'unknown_currency'
      : disputedPair
          ? 'elimination_disputed'
          : null;
  final complete = reason == null;
  return <String, Object?>{
    'contractVersion': '1',
    'envelopeKind': 'read_group_result',
    'viewKey': 'holding.consolidated',
    'postingPeriod': '2026-12',
    'grouping': 'ROLLUP',
    'policyEpoch': 7,
    'attemptKey': attemptKey,
    'scope': <String, Object?>{
      'period': '2026-12',
      'snapshotId': 'snap_z142',
      'cursor': null,
      'cursorValid': true,
      'complete': complete,
      'restrictedScope': false,
      'emptyKind': 'not_empty',
      'reason': reason,
    },
    'ignoredSubtotalCount': 1,
    'deduplicatedPairCount': 1,
    'includedCompanies': <PersonaJson>[
      <String, Object?>{'orgId': 'org_a', 'title': 'Компания A'},
      <String, Object?>{'orgId': 'org_b', 'title': 'Компания B'},
    ],
    'explainedExclusions': <PersonaJson>[
      <String, Object?>{
        'orgId': 'org_c',
        'reason': 'outside_consolidation_perimeter',
        'basis': 'board_policy_2026',
      },
    ],
    'currencies': <String, Object?>{
      'RUB': <String, Object?>{
        'complete': complete,
        'preElimTotal': complete ? <String, Object?>{'minor': '105000', 'currency': 'RUB'} : null,
        'elimTotal': complete ? <String, Object?>{'minor': '-3000', 'currency': 'RUB'} : null,
        'consolidatedTotal': complete ? <String, Object?>{'minor': '102000', 'currency': 'RUB'} : null,
        'rollupCubeMatched': complete,
        'incompleteReason': reason,
      },
      'USD': <String, Object?>{
        'complete': complete,
        'preElimTotal': complete ? <String, Object?>{'minor': '700', 'currency': 'USD'} : null,
        'elimTotal': complete ? <String, Object?>{'minor': '0', 'currency': 'USD'} : null,
        'consolidatedTotal': complete ? <String, Object?>{'minor': '700', 'currency': 'USD'} : null,
        'rollupCubeMatched': complete,
        'incompleteReason': reason,
      },
    },
    'rows': <PersonaJson>[
      <String, Object?>{
        'lineId': 'doc_101',
        'orgId': 'org_b',
        'orgTitle': 'Компания B',
        'directionId': 'dir_b',
        'amount': unknownCurrency ? null : <String, Object?>{'minor': '5000', 'currency': 'RUB'},
        'currency': unknownCurrency ? null : 'RUB',
        'level': 'detail',
      },
      <String, Object?>{
        'lineId': 'doc_usd_1',
        'orgId': 'org_a',
        'orgTitle': 'Компания A',
        'directionId': 'dir_a',
        'amount': <String, Object?>{'minor': '700', 'currency': 'USD'},
        'currency': 'USD',
        'level': 'detail',
      },
    ],
    'mgmtTotal': null,
    'elimTotal': null,
    'consolidatedTotal': null,
    'reconciliationDigest': complete ? 'dig_z142' : null,
  };
}

void main() {
  testWidgets('Z141: shell opens consolidation, ignores subtotal, switches pageSize, opens pair and returns focus to doc_101', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final transport = _FakePersonaTransport(policyEpoch: 7);
    final source = _FakeHoldingSource(
      (scope, input) async => parseHoldingEnvelope(
        _z141Envelope(
          attemptKey: input.attemptKey,
          pageSize: input.pageSize,
          cursor: input.cursor,
          policyEpoch: scope.policyEpoch,
          lastConfirmedVersion: input.lastConfirmedVersion,
        ),
      ),
    );

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: transport.orgId,
          initialSection: 'consolidation',
          holdingConsolidationSource: source,
          holdingAllowedDirections: const <String>['dir_a', 'dir_b'],
          account: const Text('CFO'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('holding_show_composition_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('holding_show_composition_btn')));
    await tester.pumpAndSettle();

    expect(find.textContaining('1\u00A0050,00 RUB'), findsOneWidget);
    expect(find.textContaining('1\u00A0020,00 RUB'), findsOneWidget);
    expect(find.textContaining('Подытоги не прибавлены: 1'), findsOneWidget);
    expect(find.textContaining('dig_z141_p7'), findsOneWidget);

    // Switch pageSize 100 -> 50 -> same totals, fresh snapshot without stale cursor.
    await tester.tap(find.byKey(const ValueKey('holding_page_size_50')));
    await tester.pumpAndSettle();
    expect(source.calls.last.pageSize, 50);
    expect(source.calls.last.cursor, isNull);
    expect(find.textContaining('1\u00A0020,00 RUB'), findsOneWidget);

    // Navigate to next page then open pair_001 from doc_101 via focus+keyboard and return via Escape.
    await tester.tap(find.byKey(const ValueKey('holding_next_page_btn')));
    await tester.pumpAndSettle();
    expect(source.calls.last.cursor, 'cur_page2_sz50');

    final doc101BtnBefore = tester.widget<AfButton>(find.byKey(const ValueKey('holding_open_row_doc_101')));
    doc101BtnBefore.focusNode!.requestFocus();
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_open_pair_doc_101_pair_001')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_pair_detail_pair_001')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_pair_detail_pair_001')), findsNothing);
    final rowBtn = tester.widget<AfButton>(find.byKey(const ValueKey('holding_open_row_doc_101')));
    expect(rowBtn.selected, isTrue);
    expect(rowBtn.focusNode?.hasFocus, isTrue);

    // Re-open pair_001 and verify explicit return button bookmark to doc_101 as well.
    await tester.tap(find.byKey(const ValueKey('holding_open_pair_doc_101_pair_001')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_pair_return_doc_101')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_pair_detail_pair_001')), findsNothing);
    expect(tester.widget<AfButton>(find.byKey(const ValueKey('holding_open_row_doc_101'))).focusNode?.hasFocus, isTrue);
  });

  testWidgets('Z142: separate RUB & USD, explained exclusion C, withheld totals on unknown currency/dispute/empty continuation, confirmed empty without RUB', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var mode = 'ok';
    final source = _FakeHoldingSource((scope, input) async {
      if (mode == 'unknown') {
        return parseHoldingEnvelope(_z142Envelope(attemptKey: input.attemptKey, unknownCurrency: true));
      }
      if (mode == 'dispute') {
        return parseHoldingEnvelope(_z142Envelope(attemptKey: input.attemptKey, disputedPair: true));
      }
      if (mode == 'empty') {
        return parseHoldingEnvelope(_z142Envelope(attemptKey: input.attemptKey, confirmedEmpty: true));
      }
      if (mode == 'empty_cont') {
        return parseHoldingEnvelope(<String, Object?>{
          ..._z142Envelope(attemptKey: input.attemptKey),
          'scope': <String, Object?>{
            'period': '2026-12',
            'snapshotId': 'snap_z142',
            'cursor': 'cur_gap',
            'cursorValid': true,
            'complete': true,
            'restrictedScope': false,
            'emptyKind': 'not_empty',
            'reason': null,
          },
          'rows': input.cursor != null ? <PersonaJson>[] : <PersonaJson>[
            <String, Object?>{
              'lineId': 'doc_101',
              'amount': <String, Object?>{'minor': '5000', 'currency': 'RUB'},
              'currency': 'RUB',
            },
          ],
        });
      }
      return parseHoldingEnvelope(_z142Envelope(attemptKey: input.attemptKey));
    });

    final ctrl = HoldingConsolidationController()
      ..bindContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: const <String>['dir_a', 'dir_b'],
      );
    final nodes = <String, FocusNode>{};
    addTearDown(() {
      ctrl.dispose();
      for (final n in nodes.values) {
        n.dispose();
      }
    });

    await tester.pumpWidget(
      AfAppRoot(
        home: SingleChildScrollView(
          child: ListenableBuilder(
            listenable: ctrl,
            builder: (context, _) => HoldingConsolidationView(
              controller: ctrl,
              isWide: true,
              rowFocusNodes: nodes,
              onShowComposition: () => unawaited(ctrl.openComposition(source)),
              onNewSnapshot: () => unawaited(ctrl.refreshNewSnapshot(source)),
              onNextPage: () => unawaited(ctrl.loadNextPage(source)),
              onDirectionSelected: (d) => unawaited(ctrl.setDirection(source, d)),
              onPageSizeSelected: (s) => unawaited(ctrl.setPageSize(source, s)),
              onOpenLine: (id) => ctrl.openLineDetail(id, isNarrow: false),
              onOpenPair: (p, l) => ctrl.openPair(p, fromLineId: l, isNarrow: false),
              onReturnToLine: (l) => ctrl.returnToLine(l, isNarrow: false),
              onBack: ctrl.backFromNarrowDetail,
              onRollback: ctrl.applyRollback,
              onMoveFocus: (_) {},
            ),
          ),
        ),
      ),
    );

    await ctrl.openComposition(source);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_currency_card_RUB')), findsOneWidget);
    expect(find.byKey(const ValueKey('holding_currency_card_USD')), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('holding_currency_card_RUB')),
        matching: find.text('Итого: 1\u00A0020,00 RUB'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('holding_currency_card_USD')),
        matching: find.text('Итого: 7,00 USD'),
      ),
      findsOneWidget,
    );
    expect(find.textContaining('RUB RUB'), findsNothing);
    expect(find.textContaining('USD USD'), findsNothing);
    expect(find.textContaining('org_c: Вне периметра консолидации (board_policy_2026)'), findsOneWidget);

    mode = 'unknown';
    await ctrl.refreshNewSnapshot(source);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_incomplete_banner')), findsOneWidget);
    expect(find.textContaining('подстановка RUB запрещена'), findsWidgets);
    expect(ctrl.envelope!.currencies['RUB']!.consolidatedTotal, isNull);

    mode = 'dispute';
    await ctrl.refreshNewSnapshot(source);
    await tester.pumpAndSettle();
    expect(find.textContaining('Спор по паре исключения оборота'), findsWidgets);
    expect(ctrl.envelope!.currencies['USD']!.consolidatedTotal, isNull);

    mode = 'empty_cont';
    await ctrl.refreshNewSnapshot(source);
    await tester.pumpAndSettle();
    await ctrl.loadNextPage(source);
    await tester.pumpAndSettle();
    expect(ctrl.envelope!.scope.reason, HoldingIncompleteReason.incompleteRead);
    expect(ctrl.envelope!.currencies['RUB']!.consolidatedTotal, isNull);

    mode = 'empty';
    await ctrl.refreshNewSnapshot(source);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_confirmed_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('holding_currency_card_RUB')), findsNothing);
    expect(ctrl.envelope!.currencies, isEmpty);
  });

  test('Z143: revocation closes disclosure without leaks, single direction dir_a, malformed link, forbidden vs confirmed_empty, org switch, 401/426/501/503, rollback', () async {
    var now = DateTime.utc(2026, 12, 26, 12, 0, 0);
    final ctrl = HoldingConsolidationController(clock: () => now)
      ..bindContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: const <String>['dir_a', 'dir_b'],
      );
    addTearDown(ctrl.dispose);

    var failMode = 'none';
    final source = _FakeHoldingSource((scope, input) async {
      if (failMode == '409') {
        throw const ProblemDetails(
          type: 'about:blank',
          title: 'Cursor expired',
          status: 409,
          detail: 'Continuation cursor invalidated by epoch change',
          code: 'ERR_CURSOR_EPOCH_CHANGED',
          traceId: 'trc_409',
        );
      }
      if (failMode == '403') {
        throw const ProblemDetails(
          type: 'about:blank',
          title: 'Forbidden',
          status: 403,
          detail: 'Access revoked',
          code: 'aifina.auth.permission_denied',
          traceId: 'trc_403',
        );
      }
      if (failMode == '401') {
        throw const ProblemDetails(
          type: 'about:blank',
          title: 'Session expired',
          status: 401,
          detail: 'Re-authenticate',
          code: 'aifina.auth.session_expired',
          traceId: 'trc_401',
        );
      }
      if (failMode == '501') {
        throw const ProblemDetails(
          type: 'about:blank',
          title: 'Perimeter unavailable',
          status: 501,
          detail: 'Standalone profile lacks grp_perimeter',
          code: 'aifina.holding.perimeter_unavailable',
          traceId: 'trc_501',
        );
      }
      if (failMode == '503') {
        throw const ProblemDetails(
          type: 'about:blank',
          title: 'Unavailable',
          status: 503,
          detail: 'Backend down',
          code: 'aifina.network.unavailable',
          traceId: 'trc_503',
          retryable: true,
        );
      }
      if (failMode == 'restricted_dir_a') {
        return parseHoldingEnvelope(<String, Object?>{
          'contractVersion': '1',
          'envelopeKind': 'read_group_result',
          'viewKey': 'holding.consolidated',
          'postingPeriod': '2026-12',
          'grouping': 'ROLLUP',
          'policyEpoch': 8,
          'attemptKey': input.attemptKey,
          'scope': <String, Object?>{
            'period': '2026-12',
            'snapshotId': 'snap_dir_a_p8',
            'cursor': null,
            'cursorValid': true,
            'complete': false,
            'restrictedScope': true,
            'emptyKind': 'not_empty',
            'reason': 'permission_revoked',
            'directionIds': <String>['dir_a'],
          },
          'ignoredSubtotalCount': 0,
          'deduplicatedPairCount': 0,
          'includedCompanies': <PersonaJson>[
            <String, Object?>{'orgId': 'org_a', 'title': 'Компания A'},
          ],
          'explainedExclusions': <PersonaJson>[],
          'currencies': <String, Object?>{},
          'rows': <PersonaJson>[
            <String, Object?>{
              'lineId': 'doc_a1',
              'orgId': 'org_a',
              'directionId': 'dir_a',
              'amount': <String, Object?>{'minor': '1000', 'currency': 'RUB'},
              'currency': 'RUB',
            },
          ],
        });
      }
      if (failMode == 'forbidden_env') {
        return parseHoldingEnvelope(<String, Object?>{
          'contractVersion': '1',
          'postingPeriod': '2026-12',
          'attemptKey': input.attemptKey,
          'scope': <String, Object?>{
            'period': '2026-12',
            'cursorValid': false,
            'complete': false,
            'restrictedScope': true,
            'emptyKind': 'forbidden',
            'reason': 'permission_revoked',
          },
          'currencies': <String, Object?>{},
          'rows': <PersonaJson>[],
        });
      }
      return parseHoldingEnvelope(
        _z141Envelope(
          attemptKey: input.attemptKey,
          pageSize: input.pageSize,
          cursor: input.cursor,
          policyEpoch: scope.policyEpoch,
        ),
      );
    });

    await ctrl.openComposition(source);
    expect(ctrl.disclosureOpen, isTrue);
    expect(ctrl.lastConfirmedVersion, 'dig_z141_p7');
    expect(ctrl.writeEffectCount, 0);

    // Revoke B between pages -> 409 closes old disclosure immediately.
    failMode = '409';
    now = now.add(const Duration(milliseconds: 50));
    await ctrl.loadNextPage(source);
    expect(ctrl.disclosureOpen, isFalse);
    expect(ctrl.envelope, isNull);
    expect(ctrl.failure?.isCursorInvalid, isTrue);
    expect(ctrl.lastConfirmedVersion, 'dig_z141_p7');

    // Reopen only dir_a without new role -> restricted, zero org_b leak.
    ctrl.bindContext(
      orgId: 'org_a',
      role: 'cfo',
      policyEpoch: 8,
      canRead: true,
      allowedDirections: const <String>['dir_a'],
    );
    failMode = 'restricted_dir_a';
    now = now.add(const Duration(milliseconds: 250));
    await ctrl.setDirection(source, 'dir_a');
    expect(ctrl.disclosureOpen, isTrue);
    expect(ctrl.envelope!.isRestricted, isTrue);
    expect(ctrl.envelope!.includedCompanies.any((c) => c.orgId == 'org_b'), isFalse);
    expect(ctrl.envelope!.consolidatedTotal, isNull);
    expect(ctrl.lastRecoveryMs, 250);

    // Malformed link & unauthorized direction link do not throw or silently substitute.
    await ctrl.applyRouteLink(source, 'holdingPeriod=%E0%A4%A');
    expect(ctrl.notice, contains('Некорректная прямая ссылка'));
    await ctrl.applyRouteLink(source, 'holdingDir=dir_b');
    expect(ctrl.disclosureOpen, isFalse);
    expect(ctrl.failure?.isForbidden, isTrue);

    // Forbidden vs confirmed_empty are distinct.
    failMode = 'forbidden_env';
    await ctrl.refreshNewSnapshot(source);
    expect(ctrl.envelope!.scope.emptyKind, HoldingEmptyKind.forbidden);

    // 401 session expiration preserves safe return line while wiping payload.
    ctrl.openLineDetail('doc_101', isNarrow: false);
    failMode = '401';
    await ctrl.refreshNewSnapshot(source);
    expect(ctrl.status, HoldingViewStatus.sessionExpired);
    expect(ctrl.envelope, isNull);
    expect(ctrl.pendingReturnLineId, 'doc_101');

    // 501 perimeter_unavailable surfaces supported server entry.
    failMode = '501';
    await ctrl.refreshNewSnapshot(source);
    expect(ctrl.failure?.isPerimeterUnavailable, isTrue);
    expect(ctrl.failure?.supportedServerEntry, kHoldingSupportedServerEntry);

    // 503 unavailable keeps error state.
    failMode = '503';
    await ctrl.refreshNewSnapshot(source);
    expect(ctrl.status, HoldingViewStatus.error);
    expect(ctrl.failure?.retryable, isTrue);

    // Rollback withdraws grand total while keeping scope selection.
    failMode = 'none';
    await ctrl.refreshNewSnapshot(source);
    expect(ctrl.envelope!.isComplete, isTrue);
    ctrl.applyRollback();
    expect(ctrl.envelope!.isComplete, isFalse);
    expect(ctrl.envelope!.scope.reason, HoldingIncompleteReason.grandTotalClosed);
    expect(ctrl.envelope!.currencies['RUB']!.consolidatedTotal, isNull);

    // Org switch wipes everything including lastConfirmedVersion & pendingReturnLineId.
    ctrl.bindContext(
      orgId: 'org_other',
      role: 'cfo',
      policyEpoch: 1,
      canRead: true,
      allowedDirections: const <String>['dir_x'],
    );
    expect(ctrl.envelope, isNull);
    expect(ctrl.lastConfirmedVersion, isNull);
    expect(ctrl.pendingReturnLineId, isEmpty);

    // Incompatible version 0.9 blocked with 426 before touching network.
    ctrl.bindContext(
      orgId: 'org_other',
      role: 'cfo',
      policyEpoch: 1,
      canRead: true,
      clientVersion: '0.9',
    );
    await ctrl.openComposition(source);
    expect(ctrl.status, HoldingViewStatus.incompatible);
    expect(ctrl.failure?.status, 426);
  });

  testWidgets('Narrow screen sequential drilldown (list -> row -> pair -> back -> row -> back -> list) and resize retention', (tester) async {
    tester.view.physicalSize = const Size(420, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakeHoldingSource(
      (scope, input) async => parseHoldingEnvelope(
        _z141Envelope(attemptKey: input.attemptKey, pageSize: input.pageSize),
      ),
    );
    final ctrl = HoldingConsolidationController()
      ..bindContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: const <String>['dir_a', 'dir_b'],
      );
    final nodes = <String, FocusNode>{};
    addTearDown(() {
      ctrl.dispose();
      for (final n in nodes.values) {
        n.dispose();
      }
    });

    Widget buildAt(bool wide) => AfAppRoot(
      home: SingleChildScrollView(
        child: ListenableBuilder(
          listenable: ctrl,
          builder: (context, _) => HoldingConsolidationView(
            controller: ctrl,
            isWide: wide,
            rowFocusNodes: nodes,
            onShowComposition: () => unawaited(ctrl.openComposition(source)),
            onNewSnapshot: () => unawaited(ctrl.refreshNewSnapshot(source)),
            onNextPage: () => unawaited(ctrl.loadNextPage(source)),
            onDirectionSelected: (d) => unawaited(ctrl.setDirection(source, d)),
            onPageSizeSelected: (s) => unawaited(ctrl.setPageSize(source, s)),
            onOpenLine: (id) => ctrl.openLineDetail(id, isNarrow: !wide),
            onOpenPair: (p, l) => ctrl.openPair(p, fromLineId: l, isNarrow: !wide),
            onReturnToLine: (l) => ctrl.returnToLine(l, isNarrow: !wide),
            onBack: () {
              final ret = ctrl.backFromNarrowDetail();
              if (ret.isNotEmpty) {
                nodes[ret]?.requestFocus();
              }
            },
            onRollback: ctrl.applyRollback,
            onMoveFocus: (_) {},
          ),
        ),
      ),
    );

    await tester.pumpWidget(buildAt(false));
    await ctrl.openComposition(source);
    await tester.pumpAndSettle();

    final savedAttempt = ctrl.attemptKey;
    final savedDigest = ctrl.lastConfirmedVersion;

    await tester.ensureVisible(find.byKey(const ValueKey('holding_open_row_doc_101')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_open_row_doc_101')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_row_detail_doc_101')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const ValueKey('holding_detail_open_pair_pair_001')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_detail_open_pair_pair_001')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_pair_detail_pair_001')), findsOneWidget);

    // Resize narrow -> wide -> narrow preserves attemptKey, digest, activePairId.
    await tester.pumpWidget(buildAt(true));
    await tester.pumpAndSettle();
    expect(ctrl.attemptKey, savedAttempt);
    expect(ctrl.lastConfirmedVersion, savedDigest);
    expect(ctrl.activePairId, 'pair_001');

    await tester.pumpWidget(buildAt(false));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_pair_detail_pair_001')), findsOneWidget);

    // Back from pair -> row detail -> list.
    await tester.ensureVisible(find.byKey(const ValueKey('holding_back_btn')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_row_detail_doc_101')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const ValueKey('holding_back_btn')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_rows_panel')), findsOneWidget);
    expect(ctrl.activeLineId, 'doc_101');
  });

  test('HttpHoldingConsolidationDataSource sends exact B52a contract fields and header', () async {
    final api = _FakeHoldingApi(
      (body, ver) async => _z141Envelope(
        attemptKey: body['attemptKey']! as String,
        pageSize: body['pageSize']! as int,
      ),
    );
    final ds = HttpHoldingConsolidationDataSource(api);
    final env = await ds.readConsolidated(
      const HoldingScopeContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: <String>['dir_a'],
      ),
      const HoldingQueryInput(
        postingPeriod: '2026-12',
        grouping: 'ROLLUP',
        pageSize: 50,
        attemptKey: 'att_01JTEST',
        directionId: 'dir_a',
        lastConfirmedVersion: 'dig_prev',
        clientVersion: '1.0',
      ),
    );
    expect(api.lastClientVersion, '1.0');
    expect(api.lastBody!['postingPeriod'], '2026-12');
    expect(api.lastBody!['grouping'], 'ROLLUP');
    expect(api.lastBody!['pageSize'], 50);
    expect(api.lastBody!['supportsCompleteness'], isTrue);
    expect(api.lastBody!['supportsMultiCurrency'], isTrue);
    expect(api.lastBody!['directionId'], 'dir_a');
    expect(api.lastBody!['directionIds'], <String>['dir_a']);
    expect(api.lastBody!['attemptKey'], 'att_01JTEST');
    expect(api.lastBody!['lastConfirmedVersion'], 'dig_prev');
    expect(env.isComplete, isTrue);
    expect(env.currencies['RUB']!.consolidatedTotal!.minorString, '102000');
  });

  testWidgets('Envelope without includedCompanies derives unique companies from rows and suppresses leakage on forbidden/confirmed_empty', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final rawWireNoIncluded = <String, Object?>{
      'contractVersion': '1',
      'envelopeKind': 'read_group_result',
      'orgId': 'org_group',
      'placement': 'local_sqlite3mc',
      'role': 'cfo',
      'policyEpoch': 7,
      'attemptKey': 'att_01JWIRE',
      'lastConfirmedVersion': null,
      'scope': <String, Object?>{
        'directionIds': <String>['dir_a', 'dir_b'],
        'period': '2026-12',
        'snapshotId': 'snap_wire_p7',
        'cursor': null,
        'cursorValid': true,
        'complete': true,
        'restrictedScope': false,
        'emptyKind': 'not_empty',
        'reason': null,
      },
      'ignoredSubtotalCount': 1,
      'deduplicatedPairCount': 0,
      'explainedExclusions': <PersonaJson>[],
      'currencies': <String, Object?>{
        'RUB': <String, Object?>{
          'complete': true,
          'preElimTotal': <String, Object?>{'minor': '105000', 'currency': 'RUB'},
          'elimTotal': <String, Object?>{'minor': '-3000', 'currency': 'RUB'},
          'consolidatedTotal': <String, Object?>{'minor': '102000', 'currency': 'RUB'},
          'rollupCubeMatched': true,
          'incompleteReason': null,
        },
      },
      'rows': <PersonaJson>[
        <String, Object?>{
          'lineId': 'doc_001',
          'orgId': 'org_a',
          'account': '62.01',
          'occurredOn': '2026-12-01',
          'book': 'MGMT',
          'directionId': 'dir_a',
          'amount': <String, Object?>{'minor': '1000', 'currency': 'RUB'},
          'position': 1,
          'linkedPairIds': <String>[],
        },
        <String, Object?>{
          'lineId': 'doc_002',
          'orgId': 'org_a',
          'account': '62.01',
          'occurredOn': '2026-12-02',
          'book': 'MGMT',
          'directionId': 'dir_a',
          'amount': <String, Object?>{'minor': '2000', 'currency': 'RUB'},
          'position': 2,
          'linkedPairIds': <String>[],
        },
        <String, Object?>{
          'lineId': 'doc_101',
          'orgId': 'org_b',
          'account': '62.01',
          'occurredOn': '2026-12-20',
          'book': 'MGMT',
          'directionId': 'dir_b',
          'amount': <String, Object?>{'minor': '5000', 'currency': 'RUB'},
          'position': 101,
          'linkedPairIds': <String>[],
        },
      ],
      'reconciliationDigest': 'dig_wire_p7',
    };
    expect(rawWireNoIncluded.containsKey('includedCompanies'), isFalse);

    final parsed = parseHoldingEnvelope(rawWireNoIncluded);
    expect(parsed.includedCompanies.map((c) => c.orgId).toList(), <String>['org_a', 'org_b']);
    expect(parsed.includedCompanies.map((c) => c.title).toList(), <String>['org_a', 'org_b']);

    // Forbidden scope must never disclose companies even if rows or includedCompanies appear.
    final forbiddenParsed = parseHoldingEnvelope(<String, Object?>{
      ...rawWireNoIncluded,
      'scope': <String, Object?>{
        ...(rawWireNoIncluded['scope']! as Map<String, Object?>),
        'complete': false,
        'restrictedScope': true,
        'emptyKind': 'forbidden',
        'reason': 'permission_revoked',
      },
      'includedCompanies': <PersonaJson>[
        <String, Object?>{'orgId': 'org_secret', 'title': 'Секретная компания'},
      ],
    });
    expect(forbiddenParsed.includedCompanies, isEmpty);

    // Confirmed empty scope produces empty includedCompanies.
    final emptyParsed = parseHoldingEnvelope(
      _z142Envelope(attemptKey: 'att_01JEMPTY', confirmedEmpty: true),
    );
    expect(emptyParsed.includedCompanies, isEmpty);

    final transport = _FakePersonaTransport(policyEpoch: 7);
    final source = _FakeHoldingSource((scope, input) async => parseHoldingEnvelope(rawWireNoIncluded));
    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: transport.orgId,
          initialSection: 'consolidation',
          holdingConsolidationSource: source,
          account: const Text('CFO'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_show_composition_btn')));
    await tester.pumpAndSettle();

    final includedCard = find.byKey(const ValueKey('holding_included_companies'));
    expect(includedCard, findsOneWidget);
    expect(find.descendant(of: includedCard, matching: find.textContaining('org_a')), findsOneWidget);
    expect(find.descendant(of: includedCard, matching: find.textContaining('org_b')), findsOneWidget);
    expect(find.descendant(of: includedCard, matching: find.text('Нет данных')), findsNothing);
  });

  testWidgets('NativePersonaTransport auto-wires local holding.consolidated path in AfDualPersonaShell and surfaces 501 perimeter_unavailable', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final invoker = _FakeHoldingNativeInvoker(policyEpoch: 7);
    var fail501 = false;
    final recordedCalls = <({String viewKey, String filtersJson})>[];
    final nativeTransport = _TestNativePersonaTransport(
      FrbNativeTransport(invoker),
      onHoldingQuery: (viewKey, filtersJson) async {
        recordedCalls.add((viewKey: viewKey, filtersJson: filtersJson));
        if (fail501) {
          throw const ProblemDetails(
            type: 'about:blank',
            code: 'aifina.holding.perimeter_unavailable',
            title: 'Not Implemented',
            status: 501,
            detail: 'local schema does not contain grp_perimeter',
            hint: 'use POST /api/v1/reports/holding/consolidated',
          );
        }
        final decoded = jsonDecode(filtersJson) as Map<String, Object?>;
        return <String, Object?>{
          'contractVersion': '1',
          'envelopeKind': 'read_group_result',
          'orgId': invoker.orgId,
          'placement': 'local_sqlite3mc',
          'role': 'cfo',
          'policyEpoch': 7,
          'attemptKey': decoded['attemptKey'],
          'lastConfirmedVersion': decoded['lastConfirmedVersion'],
          'scope': <String, Object?>{
            'directionIds': decoded['directionIds'] ?? <String>['dir_a', 'dir_b'],
            'period': decoded['postingPeriod'],
            'snapshotId': 'snap_local_p7',
            'cursor': null,
            'cursorValid': true,
            'complete': true,
            'restrictedScope': false,
            'emptyKind': 'not_empty',
            'reason': null,
          },
          'ignoredSubtotalCount': 0,
          'deduplicatedPairCount': 0,
          'explainedExclusions': <PersonaJson>[],
          'currencies': <String, Object?>{
            'RUB': <String, Object?>{
              'complete': true,
              'preElimTotal': <String, Object?>{'minor': '50000', 'currency': 'RUB'},
              'elimTotal': <String, Object?>{'minor': '0', 'currency': 'RUB'},
              'consolidatedTotal': <String, Object?>{'minor': '50000', 'currency': 'RUB'},
              'rollupCubeMatched': true,
              'incompleteReason': null,
            },
          },
          'rows': <PersonaJson>[
            <String, Object?>{
              'lineId': 'loc_001',
              'orgId': 'org_a',
              'account': '62.01',
              'occurredOn': '2026-12-05',
              'book': 'MGMT',
              'directionId': 'dir_a',
              'amount': <String, Object?>{'minor': '50000', 'currency': 'RUB'},
              'position': 1,
              'linkedPairIds': <String>[],
            },
            <String, Object?>{
              'lineId': 'loc_002',
              'orgId': 'org_b',
              'account': '62.01',
              'occurredOn': '2026-12-06',
              'book': 'MGMT',
              'directionId': 'dir_b',
              'amount': <String, Object?>{'minor': '20000', 'currency': 'RUB'},
              'position': 2,
              'linkedPairIds': <String>[],
            },
          ],
          'reconciliationDigest': 'dig_local_p7',
        };
      },
    )..activeRole = 'cfo';

    // Deliberately omit holdingConsolidationSource to verify automatic NativePersonaTransport wiring.
    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: nativeTransport,
          orgId: invoker.orgId,
          initialSection: 'consolidation',
          holdingAllowedDirections: const <String>['dir_a', 'dir_b'],
          account: const Text('CFO'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('holding_show_composition_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('holding_show_composition_btn')));
    await tester.pumpAndSettle();

    expect(recordedCalls, hasLength(1));
    expect(recordedCalls.single.viewKey, kHoldingViewKey);
    final filter = jsonDecode(recordedCalls.single.filtersJson) as Map<String, Object?>;
    expect(filter['postingPeriod'], '2026-12');
    expect(filter['pageSize'], 100);
    expect(filter['clientVersion'], '1.0');
    expect(filter['supportsCompleteness'], isTrue);
    expect(filter['supportsMultiCurrency'], isTrue);
    expect(filter['expectedPolicyEpoch'], 7);
    expect(filter.containsKey('grouping'), isFalse);
    expect(filter.containsKey('directionId'), isFalse);

    final includedCard = find.byKey(const ValueKey('holding_included_companies'));
    expect(find.descendant(of: includedCard, matching: find.textContaining('org_a')), findsOneWidget);
    expect(find.descendant(of: includedCard, matching: find.textContaining('org_b')), findsOneWidget);

    // Direct NativeHoldingConsolidationDataSource direction filter check (directionIds list only).
    final directDs = NativeHoldingConsolidationDataSource.fromNativeTransport(nativeTransport);
    await directDs.readConsolidated(
      const HoldingScopeContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: <String>['dir_a'],
      ),
      const HoldingQueryInput(
        postingPeriod: '2026-12',
        grouping: 'ROLLUP',
        pageSize: 50,
        attemptKey: 'att_01JDIRECT',
        directionId: 'dir_a',
        expectedPolicyEpoch: 7,
      ),
    );
    final dirFilter = jsonDecode(recordedCalls.last.filtersJson) as Map<String, Object?>;
    expect(dirFilter['directionIds'], <String>['dir_a']);
    expect(dirFilter.containsKey('directionId'), isFalse);
    expect(dirFilter.containsKey('grouping'), isFalse);

    // Standalone profile without grp_perimeter returns 501 perimeter_unavailable.
    fail501 = true;
    await tester.tap(find.byKey(const ValueKey('holding_new_snapshot_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('holding_perimeter_unavailable_banner')), findsOneWidget);
    expect(find.text('Поддерживаемый вход: $kHoldingSupportedServerEntry'), findsOneWidget);
    expect(find.byKey(const ValueKey('holding_currency_card_RUB')), findsNothing);
    expect(find.byKey(const ValueKey('holding_included_companies')), findsNothing);
  });

  testWidgets('Mounted AfDualPersonaShell closes disclosure without FlutterError on revocation and policyEpoch change', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final transport = _FakePersonaTransport(policyEpoch: 7);
    final source = _FakeHoldingSource(
      (scope, input) async => parseHoldingEnvelope(
        _z141Envelope(
          attemptKey: input.attemptKey,
          pageSize: input.pageSize,
          policyEpoch: scope.policyEpoch,
        ),
      ),
    );

    Widget buildShell({
      required bool canRead,
      List<String> directions = const <String>['dir_a', 'dir_b'],
    }) => AfAppRoot(
      home: AfDualPersonaShell(
        api: transport,
        orgId: transport.orgId,
        initialSection: 'consolidation',
        holdingConsolidationSource: source,
        holdingCanRead: canRead,
        holdingAllowedDirections: directions,
        account: const Text('CFO'),
      ),
    );

    await tester.pumpWidget(buildShell(canRead: true));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_show_composition_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('holding_included_companies')), findsOneWidget);
    expect(find.textContaining('org_b'), findsWidgets);

    // Revoking holdingCanRead on mounted shell must close disclosure with zero FlutterError.
    await tester.pumpWidget(buildShell(canRead: false));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.byKey(const ValueKey('holding_included_companies')), findsNothing);
    expect(find.byKey(const ValueKey('holding_currency_card_RUB')), findsNothing);
    expect(find.byKey(const ValueKey('holding_forbidden_banner')), findsOneWidget);
    expect(find.textContaining('Компания B'), findsNothing);

    // Re-grant on a fresh epoch p7 -> open -> bump shell epoch p7 -> p8 and reload.
    await tester.pumpWidget(buildShell(canRead: true));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('holding_show_composition_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('holding_included_companies')), findsOneWidget);

    transport.policyEpoch = 8;
    // Trigger rebuild + shell refresh (narrowing allowed directions exercises didUpdateWidget too).
    await tester.pumpWidget(buildShell(canRead: true, directions: const <String>['dir_a']));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);

    // Direct controller check: bindContext(..., notify: false) closes disclosure without notifying.
    var notified = 0;
    final ctrl = HoldingConsolidationController()
      ..bindContext(
        orgId: 'org_a',
        role: 'cfo',
        policyEpoch: 7,
        canRead: true,
        allowedDirections: const <String>['dir_a', 'dir_b'],
      )
      ..addListener(() => notified++);
    addTearDown(ctrl.dispose);

    await ctrl.openComposition(source);
    expect(ctrl.disclosureOpen, isTrue);
    final before = notified;
    ctrl.bindContext(
      orgId: 'org_a',
      role: 'cfo',
      policyEpoch: 8,
      canRead: true,
      allowedDirections: const <String>['dir_a'],
      notify: false,
    );
    expect(notified, before);
    expect(ctrl.disclosureOpen, isFalse);
    expect(ctrl.envelope, isNull);
    expect(ctrl.failure?.code, 'ERR_CURSOR_EPOCH_CHANGED');
  });
}

final class _FakeHoldingNativeInvoker implements NativeRustBridgeInvoker {
  _FakeHoldingNativeInvoker({this.policyEpoch = 7});

  int policyEpoch;
  final String orgId = 'org_01JLOCAL0000000000000000';

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelope) async =>
      fail('unexpected native write');

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    if (schemaId == 'studio.shell') {
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': 'Локальная группа',
        'period': '2026-12',
        'asOfDay': '2026-12-26',
        'permissionsVersion': 'p$policyEpoch',
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'cfo',
            'title': 'Финдиректор',
            'screenKey': 'studio.cfo_treasury',
            'permissionsVersion': 'p$policyEpoch',
            'navSections': <String>['treasury', 'consolidation'],
          },
        ],
        'active': <String, Object?>{
          'role': 'cfo',
          'title': 'Финдиректор',
          'screenKey': 'studio.cfo_treasury',
          'permissionsVersion': 'p$policyEpoch',
          'navSections': <String>['treasury', 'consolidation'],
        },
      };
    }
    return <String, Object?>{
      'orgId': orgId,
      'orgTitle': 'Локальная группа',
      'role': 'cfo',
      'permissionsVersion': 'p$policyEpoch',
      'period': '2026-12',
      'asOfDay': '2026-12-26',
      'freshness': 'local_sqlite3mc',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'cfo_consolidation',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.cfo_treasury',
            'title': 'Группа компаний',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
    };
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List(0);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async => fail('unused');

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async => <String, Object?>{};

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => <String, Object?>{};
}

final class _TestNativePersonaTransport extends NativePersonaTransport {
  _TestNativePersonaTransport(super.host, {required this.onHoldingQuery});

  final HoldingMetadataQuery onHoldingQuery;

  @override
  Future<PersonaJson> queryHoldingMetadata(String viewKey, String filtersJson) =>
      onHoldingQuery(viewKey, filtersJson);
}
