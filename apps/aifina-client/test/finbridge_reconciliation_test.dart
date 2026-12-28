import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/finbridge_reconciliation_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const String _orgA = 'org_01J0000000000000000000000A';
const String _orgB = 'org_01J0000000000000000000000B';
const String _stream = 'billium-default';

PersonaJson _chiefShell(String orgId, {String permissionsVersion = 'p10'}) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'exchange', 'finbridge_recon', 'close'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': chief,
    'destinations': <PersonaJson>[chief],
    'help': <String>['Помощь по сверке обмена.'],
  };
}

PersonaJson _chiefPage(String orgId, {String permissionsVersion = 'p10'}) =>
    <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
      'role': 'chief_accountant',
      'period': '2026-12',
      'permissionsVersion': permissionsVersion,
      'drafts': const <Object?>[],
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'studio.chief_workbench',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': <Object?>[],
            },
          },
        },
      },
    };

HttpPersonaTransport _makeApi(String orgId) => HttpPersonaTransport(
  HttpWsTransport(
    baseUri: Uri.parse('http://127.0.0.1:18080'),
    httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _chiefShell(orgId));
      }
      if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (statusCode: 200, body: _chiefPage(orgId));
      }
      return (statusCode: 200, body: <String, Object?>{'drafts': <Object?>[]});
    },
  ),
);

Map<String, Object?> _legacyReceipt({
  String cutoffCursor = '43',
  String effectVersion = '1',
  bool mislabeledCutover = false,
}) => <String, Object?>{
  'schemaVersion': 'legacy.2of3',
  'status': 'INCOMPLETE_TWO_OF_THREE',
  'completenessLabel': kFbLegacyTwoOfThreeLabel,
  'cutoverAllowed': mislabeledCutover,
  'cutoffCursor': cutoffCursor,
  'effectVersion': effectVersion,
  'deltaReceivables': '0',
  'deltaUnappliedCash': '0',
  'deltaExposures': null,
  'itemizedChecked': false,
  'exposureDiffs': <Object?>[],
};

Map<String, Object?> _v1Receipt({
  String ruleVersion = 'finbridge.recon.v1',
  bool methodologistApproved = true,
  String currency = 'RUB',
  String cutoffCursor = '43',
  String effectVersion = '2',
  String deltaReceivables = '0',
  String deltaUnappliedCash = '0',
  String deltaExposures = '0',
  String localOpenExposuresTotal = '500',
  String donorOpenExposuresTotal = '500',
  bool itemizedChecked = true,
  List<Map<String, Object?>> exposureDiffs = const <Map<String, Object?>>[],
  List<Map<String, Object?>> adjustments = const <Map<String, Object?>>[],
  String status = 'VERIFIED',
  bool cutoverAllowed = true,
}) => <String, Object?>{
  'schemaVersion': kFbThreeWaySchemaVersion,
  'ruleVersion': ruleVersion,
  'methodologistApproved': methodologistApproved,
  'currency': currency,
  'cutoffCursor': cutoffCursor,
  'effectVersion': effectVersion,
  'deltaReceivables': deltaReceivables,
  'deltaUnappliedCash': deltaUnappliedCash,
  'deltaExposures': deltaExposures,
  'localOpenExposuresTotal': localOpenExposuresTotal,
  'donorOpenExposuresTotal': donorOpenExposuresTotal,
  'itemizedChecked': itemizedChecked,
  'localExposures': const <Object?>[],
  'adjustments': adjustments,
  'donorExposures': const <Object?>[],
  'exposureDiffs': exposureDiffs,
  'status': status,
  'completenessLabel': status == 'VERIFIED' ? 'Сверено' : 'Есть расхождения',
  'cutoverAllowed': cutoverAllowed,
  'checkedAtUtcMs': '1798339200000',
};

Map<String, Object?> _effectsPayload({
  String orgId = _orgA,
  String streamId = _stream,
  String currency = 'RUB',
  String cutoffCursor = '43',
  String effectVersion = '2',
  String processed = '43',
  String pending = '0',
  String confirmed = '43',
  String lag = '0',
  bool complete = true,
  Map<String, Object?>? threeWay,
  List<Map<String, Object?>>? receipts,
  List<Map<String, Object?>> openings = const <Map<String, Object?>>[],
  List<Map<String, Object?>> correctiveFactsAfterCutoff = const <Map<String, Object?>>[],
}) => <String, Object?>{
  'orgId': orgId,
  'streamId': streamId,
  'currency': currency,
  'cutoff': <String, Object?>{
    'cursor': cutoffCursor,
    'effectVersion': effectVersion,
  },
  'processed': processed,
  'pending': pending,
  'confirmed': confirmed,
  'lag': lag,
  'knownTail': processed,
  'complete': complete,
  'syncStatus': 'DRIFT_DETECTED',
  'checkpoint': <String, Object?>{
    'id': 'rec_01J00000000000000000000001',
    'authenticated': '1',
    'currency': currency,
    'open_ar': '0',
    'unapplied_cash': '10000',
    'exposure': '500',
    'gl_ar': '0',
    'net_fx': '0',
    'gl_cash': '9500',
    'quarantine_ar': '0',
    'quarantine_cash': '0',
    'delta_6201': '0',
    'delta_6202': '0',
    'checked_ms': '1798339200000',
  },
  'threeWay': threeWay,
  'receipts': receipts ?? <Object?>[?threeWay],
  'openings': openings,
  'correctiveFactsAfterCutoff': correctiveFactsAfterCutoff,
};

final class _FakeFinBridgeSource implements FinBridgeReconciliationDataSource {
  _FakeFinBridgeSource({
    required this.onLoad,
    this.onAssign,
    this.onLookup,
  });

  final Future<FbEffectsReply> Function(FbEffectsRequest req) onLoad;
  final Future<FbAssignCaseResult> Function(FbAssignCaseRequest req)? onAssign;
  final Future<FbActionLookupResult> Function(FbActionLookupRequest req)? onLookup;

  final List<FbEffectsRequest> loadCalls = <FbEffectsRequest>[];
  final List<FbAssignCaseRequest> assignCalls = <FbAssignCaseRequest>[];
  final List<FbActionLookupRequest> lookupCalls = <FbActionLookupRequest>[];

  @override
  Future<FbEffectsReply> loadEffects(FbEffectsRequest request) {
    loadCalls.add(request);
    return onLoad(request);
  }

  @override
  Future<FbAssignCaseResult> assignCase(FbAssignCaseRequest request) {
    assignCalls.add(request);
    if (onAssign != null) return onAssign!(request);
    throw UnimplementedError();
  }

  @override
  Future<FbActionLookupResult> lookupActionOutcome(FbActionLookupRequest request) {
    lookupCalls.add(request);
    if (onLookup != null) return onLookup!(request);
    throw UnimplementedError();
  }
}

Future<void> _pumpShell(
  WidgetTester tester, {
  required FinBridgeReconciliationDataSource? source,
  Size size = const Size(1440, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(() {
    tester.view.resetPhysicalSize();
    tester.view.resetDevicePixelRatio();
  });
  await tester.pumpWidget(
    AfAppRoot(
      home: AfDualPersonaShell(
        api: _makeApi(_orgA),
        orgId: _orgA,
        initialSection: 'finbridge_recon',
        finBridgeSource: source,
        account: const SizedBox.shrink(),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
    'J19: -1 kopeck drift at equal first two sums blocks cutover and keeps legacy 2/3 immutable',
    (tester) async {
      final legacy = _legacyReceipt(mislabeledCutover: true);
      final v1 = _v1Receipt(
        deltaExposures: '-1',
        localOpenExposuresTotal: '499',
        donorOpenExposuresTotal: '500',
        status: 'DRIFT_DETECTED',
        cutoverAllowed: false,
        adjustments: const <Map<String, Object?>>[
          <String, Object?>{
            'sourceFactRef': 'fact_excess_500',
            'cursor': '43',
            'debitAccount': '62.02',
            'creditAccount': '76.09',
            'side': 'UNAPPLIED_CASH',
            'amount': '500',
            'exposureKind': 'OVER_CAPTURE',
          },
        ],
        exposureDiffs: const <Map<String, Object?>>[
          <String, Object?>{
            'sourceFactRef': 'fact_excess_500',
            'kind': 'OVER_CAPTURE',
            'localAmount': '499',
            'donorAmount': '500',
            'delta': '-1',
          },
        ],
      );
      final source = _FakeFinBridgeSource(
        onLoad: (_) async => FbEffectsReply(
          payload: _effectsPayload(
            threeWay: v1,
            receipts: <Map<String, Object?>>[legacy, v1],
          ),
        ),
      );

      await _pumpShell(tester, source: source);

      expect(find.text('Обмен → Сверка с Billium'), findsOneWidget);
      expect(find.text('Есть расхождения'), findsOneWidget);
      expect(find.text('Передача остановлена'), findsOneWidget);
      expect(find.text('Дельта: −1 коп.'), findsOneWidget);
      expect(find.text('ACK отправлено: 0'), findsOneWidget);
      expect(find.text('Записей: 0'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('fb_tab_receipts')));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('fb_select_receipt_43_1_legacy')));
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_legacy_banner')), findsOneWidget);
      expect(find.text(kFbLegacyTwoOfThreeLabel), findsOneWidget);
      expect(find.text('Передача остановлена'), findsOneWidget);
    },
  );

  testWidgets(
    'J20: zero aggregate delta with +1/-1 itemized diffs stays DRIFT_DETECTED and halts cutover',
    (tester) async {
      final v1 = _v1Receipt(
        deltaExposures: '0',
        localOpenExposuresTotal: '500',
        donorOpenExposuresTotal: '500',
        // Deliberately mislabeled server status/cutover to verify client-side invariant guard.
        status: 'VERIFIED',
        cutoverAllowed: true,
        exposureDiffs: const <Map<String, Object?>>[
          <String, Object?>{
            'sourceFactRef': 'fact_over_refund',
            'kind': 'OVER_REFUND',
            'localAmount': '201',
            'donorAmount': '200',
            'delta': '1',
          },
          <String, Object?>{
            'sourceFactRef': 'fact_discrepancy',
            'kind': 'DISCREPANCY_EXCESS',
            'localAmount': '299',
            'donorAmount': '300',
            'delta': '-1',
          },
        ],
      );
      final source = _FakeFinBridgeSource(
        onLoad: (_) async => FbEffectsReply(
          payload: _effectsPayload(threeWay: v1),
        ),
      );

      await _pumpShell(tester, source: source);

      expect(find.text('Есть расхождения'), findsOneWidget);
      expect(find.text('Передача остановлена'), findsOneWidget);
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('fb_delta_receivables'))).data,
        'Дельта: 0 коп.',
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('fb_delta_cash'))).data,
        'Дельта: 0 коп.',
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('fb_delta_exposures'))).data,
        'Дельта: 0 коп.',
      );
      expect(find.textContaining('fact_over_refund'), findsOneWidget);
      expect(find.textContaining('+1 коп.'), findsOneWidget);
      expect(find.textContaining('fact_discrepancy'), findsOneWidget);
      expect(find.textContaining('−1 коп.'), findsOneWidget);
      expect(find.text('Спорных: 2'), findsOneWidget);
    },
  );

  testWidgets(
    'J21: drilldown, lost response unknown_outcome survives resize, single case lookup, focus return, and 403 revocation hides details',
    (tester) async {
      var failNextWith503 = true;
      var revokeRead = false;
      String? savedAttemptKey;

      final source = _FakeFinBridgeSource(
        onLoad: (_) async {
          if (revokeRead) {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:auth:forbidden',
              code: 'aifina.auth.forbidden',
              status: 403,
              title: 'Forbidden',
              detail: 'Access revoked',
              traceId: 'req-fb-403',
            );
          }
          return FbEffectsReply(
            payload: _effectsPayload(
              threeWay: _v1Receipt(
                deltaExposures: '1',
                localOpenExposuresTotal: '501',
                donorOpenExposuresTotal: '500',
                status: 'DRIFT_DETECTED',
                cutoverAllowed: false,
                exposureDiffs: const <Map<String, Object?>>[
                  <String, Object?>{
                    'sourceFactRef': 'fact_dispute_42',
                    'kind': 'DISCREPANCY_EXCESS',
                    'localAmount': '301',
                    'donorAmount': '300',
                    'delta': '1',
                  },
                ],
              ),
              openings: const <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'op_42',
                  'source_fact_ref': 'fact_dispute_42',
                  'cursor_seq': '42',
                  'quarantine_reason_code': 'VAT_HINT_MISMATCH',
                  'currency': 'RUB',
                  'ar_delta_minor': '0',
                  'cash_delta_minor': '1',
                },
              ],
            ),
          );
        },
        onAssign: (req) async {
          savedAttemptKey = req.idempotencyKey;
          if (failNextWith503) {
            failNextWith503 = false;
            throw const ProblemDetails(
              type: 'urn:aifina:problem:net:unavailable',
              code: 'aifina.network.unavailable',
              status: 503,
              title: 'Unavailable',
              detail: 'Response lost after commit',
              retryable: true,
              traceId: 'req-fb-503',
            );
          }
          throw StateError('Should reconcile instead of re-submitting');
        },
        onLookup: (req) async {
          expect(req.attemptKey, savedAttemptKey);
          return FbActionLookupResult(
            found: true,
            status: FbAttemptStatus.accepted,
            orgId: _orgA,
            sourceFactRef: req.sourceFactRef,
            attemptKey: req.attemptKey,
            caseId: 'case_01J0000000000000000000042',
            cmdReceiptId: 'cmd_01J0000000000000000000042',
            assignee: 'methodologist',
            effects: '1',
          );
        },
      );

      await _pumpShell(tester, source: source, size: const Size(1440, 900));

      // Switch to openings tab and filter by VAT_HINT_MISMATCH.
      await tester.tap(find.byKey(const ValueKey('fb_tab_openings')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('fb_reason_VAT_HINT_MISMATCH')));
      await tester.pumpAndSettle();

      final openBtn = find.byKey(const ValueKey('fb_open_opening_fact_dispute_42'));
      await tester.tap(openBtn);
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_fact_detail_fact_dispute_42')), findsOneWidget);

      await tester.enterText(
        find.byKey(const ValueKey('fb_assignee_input')),
        'methodologist',
      );
      await tester.enterText(
        find.byKey(const ValueKey('fb_note_input')),
        'Проверить ставку НДС',
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('fb_assign_submit_btn')));
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_attempt_unknownOutcome')), findsOneWidget);
      expect(source.assignCalls.length, 1);

      // Resize wide -> narrow while unknown_outcome is active; state and draft survive.
      tester.view.physicalSize = const Size(900, 800);
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_attempt_unknownOutcome')), findsOneWidget);
      expect(find.text('← Назад к сверке'), findsOneWidget);
      expect(find.text('methodologist'), findsWidgets);

      // Reconcile outcome by exact same idempotencyKey without duplicate assign call.
      final checkBtn = find.byKey(const ValueKey('fb_check_outcome_btn'));
      await tester.ensureVisible(checkBtn);
      await tester.pumpAndSettle();
      await tester.tap(checkBtn);
      await tester.pumpAndSettle();

      expect(source.assignCalls.length, 1);
      expect(source.lookupCalls.length, 1);
      expect(source.lookupCalls.single.attemptKey, savedAttemptKey);
      expect(find.byKey(const ValueKey('fb_receipt_case_id')), findsOneWidget);
      expect(find.text('Эффектов: 1'), findsOneWidget);

      // Close detail via Escape -> returns to list with preserved filter & focus.
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_fact_detail_fact_dispute_42')), findsNothing);
      expect(find.byKey(const ValueKey('fb_opening_fact_dispute_42')), findsOneWidget);
      final openBtnCtx = tester.element(
        find.byKey(const ValueKey('fb_open_opening_fact_dispute_42')),
      );
      expect(Focus.of(openBtnCtx).hasFocus, isTrue);

      // Revoke read right (403) -> all protected details hidden.
      revokeRead = true;
      final rereadBtn = find.byKey(const ValueKey('fb_reread_btn'));
      await tester.ensureVisible(rereadBtn);
      await tester.pumpAndSettle();
      await tester.tap(rereadBtn);
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('fb_forbidden_card')), findsOneWidget);
      expect(find.text('Код обращения · req-fb-403'), findsOneWidget);
      expect(find.byKey(const ValueKey('fb_three_way_card')), findsNothing);
      expect(find.byKey(const ValueKey('fb_opening_fact_dispute_42')), findsNothing);
    },
  );

  testWidgets(
    'J22: re-reading H keeps old receipt immutable and corrective fact H+1 opens only on explicit click',
    (tester) async {
      final oldH = _v1Receipt(
        cutoffCursor: '43',
        effectVersion: '2',
        deltaExposures: '-1',
        localOpenExposuresTotal: '499',
        donorOpenExposuresTotal: '500',
        status: 'DRIFT_DETECTED',
        cutoverAllowed: false,
      );
      final fixedH = _v1Receipt(
        cutoffCursor: '43',
        effectVersion: '3',
        deltaExposures: '0',
        localOpenExposuresTotal: '500',
        donorOpenExposuresTotal: '500',
        status: 'VERIFIED',
        cutoverAllowed: true,
      );
      final sliceH1 = _v1Receipt(
        cutoffCursor: '44',
        effectVersion: '4',
        deltaExposures: '0',
        localOpenExposuresTotal: '500',
        donorOpenExposuresTotal: '500',
        status: 'VERIFIED',
        cutoverAllowed: true,
      );
      final source = _FakeFinBridgeSource(
        onLoad: (req) async {
          if (req.cursor == '44') {
            return FbEffectsReply(
              payload: _effectsPayload(
                cutoffCursor: '44',
                effectVersion: '4',
                processed: '44',
                confirmed: '44',
                threeWay: sliceH1,
                receipts: <Map<String, Object?>>[oldH, fixedH, sliceH1],
              ),
            );
          }
          return FbEffectsReply(
            payload: _effectsPayload(
              cutoffCursor: '43',
              effectVersion: '3',
              processed: '43',
              confirmed: '43',
              threeWay: fixedH,
              receipts: <Map<String, Object?>>[oldH, fixedH],
              correctiveFactsAfterCutoff: const <Map<String, Object?>>[
                <String, Object?>{
                  'sourceFactRef': 'fact_corr_44',
                  'cursor': '44',
                  'summary': 'Корректирующий факт на H+1',
                },
              ],
            ),
          );
        },
      );

      await _pumpShell(tester, source: source);

      expect(find.text('Срез H=43'), findsOneWidget);
      expect(find.text('Сверено'), findsOneWidget);
      expect(find.byKey(const ValueKey('fb_open_cutoff_44')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('fb_tab_receipts')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('fb_receipt_43_2_v1')), findsOneWidget);
      expect(find.byKey(const ValueKey('fb_receipt_43_3_v1')), findsOneWidget);
      expect(find.byKey(const ValueKey('fb_receipt_44_4_v1')), findsNothing);

      // Explicitly open corrective slice H+1 = 44.
      await tester.tap(find.byKey(const ValueKey('fb_open_cutoff_44')));
      await tester.pumpAndSettle();

      expect(find.text('Срез H=44'), findsOneWidget);
      expect(source.loadCalls.last.cursor, '44');
      expect(find.text('ACK отправлено: 0'), findsOneWidget);
      expect(find.text('Записей: 0'), findsOneWidget);
    },
  );

  testWidgets(
    'Unconfigured source (null and 404) renders explicit unconfigured notice',
    (tester) async {
      await _pumpShell(tester, source: null);
      expect(find.byKey(const ValueKey('fb_unconfigured_card')), findsOneWidget);
      expect(find.byKey(const ValueKey('fb_three_way_card')), findsNothing);

      final source404 = _FakeFinBridgeSource(
        onLoad: (_) async => throw const ProblemDetails(
          type: 'urn:aifina:problem:not_found',
          code: 'aifina.http.not_found',
          status: 404,
          title: 'Not found',
          detail: 'Route not mounted',
        ),
      );
      await _pumpShell(tester, source: source404);
      expect(find.byKey(const ValueKey('fb_unconfigured_card')), findsOneWidget);
    },
  );

  test('Foreign scope, mixed currency, lag>0, and missing fact guards reject unsafe states', () async {
    final controller = FinBridgeReconciliationController();
    final basePayload = _effectsPayload(threeWay: _v1Receipt());

    final good = _FakeFinBridgeSource(
      onLoad: (_) async => FbEffectsReply(payload: basePayload),
    );
    await controller.loadEffects(good, orgId: _orgA);
    expect(controller.status, FbLoadStatus.ready);
    expect(controller.snapshot, isNotNull);

    // Foreign org response must not overwrite valid snapshot.
    final foreignOrg = _FakeFinBridgeSource(
      onLoad: (_) async => FbEffectsReply(
        payload: _effectsPayload(orgId: _orgB, threeWay: _v1Receipt()),
      ),
    );
    await controller.loadEffects(foreignOrg, orgId: _orgA);
    expect(controller.snapshot?.orgId, _orgA);
    expect(controller.errorMessage, kFbForeignScopeMessage);

    // Foreign stream response must not overwrite valid snapshot.
    final foreignStream = _FakeFinBridgeSource(
      onLoad: (_) async => FbEffectsReply(
        payload: _effectsPayload(streamId: 'billium-foreign', threeWay: _v1Receipt()),
      ),
    );
    await controller.loadEffects(foreignStream, orgId: _orgA);
    expect(controller.snapshot?.streamId, _stream);
    expect(controller.errorMessage, kFbForeignScopeMessage);

    // Mixed currency must be rejected without corrupting totals.
    final mixedCur = _FakeFinBridgeSource(
      onLoad: (_) async => FbEffectsReply(
        payload: _effectsPayload(currency: 'EUR', threeWay: _v1Receipt(currency: 'EUR')),
      ),
    );
    await controller.loadEffects(mixedCur, orgId: _orgA);
    expect(controller.snapshot?.currency, 'RUB');
    expect(controller.errorMessage, kFbCurrencyMixMessage);

    // Lag > 0 revokes «Сверено».
    final lagged = parseFbEffectsPayload(
      _effectsPayload(lag: '2', complete: false, threeWay: _v1Receipt()),
      expectedOrgId: _orgA,
      expectedStreamId: _stream,
      expectedCurrency: 'RUB',
      canRead: true,
      canManage: true,
    );
    final verdict = evaluateFbVerdict(lagged.snapshot!);
    expect(verdict.kind, FbVerdictKind.incompleteLag);
    expect(verdict.cutoverAllowed, isFalse);

    // Missing fact sets missingFactRef with zero auto-substitution.
    controller.openOpeningFact(
      const FbOpeningItem(
        id: 'op_gone',
        sourceFactRef: 'fact_gone',
        cursor: '10',
        quarantineReasonCode: 'MISSING_ORIGINAL_FACT_REF',
        responsibleRole: 'accountant',
        currency: 'RUB',
        arDeltaMinor: '0',
        cashDeltaMinor: '0',
        deltaBasisSummary: '',
      ),
    );
    await controller.loadEffects(good, orgId: _orgA);
    expect(controller.selectedFact, isNull);
    expect(controller.missingFactRef, 'fact_gone');

    controller.dispose();
  });

  test('Legacy mislabeled receipt and unapproved rule never allow cutover', () {
    final legacy = parseFbThreeWayReceipt(
      _legacyReceipt(mislabeledCutover: true),
      expectedCurrency: 'RUB',
      authenticated: true,
    );
    expect(legacy.receipt, isNotNull);
    expect(legacy.receipt!.status, FbThreeWayStatus.incompleteTwoOfThree);
    expect(legacy.receipt!.cutoverAllowed, isFalse);

    final unapproved = parseFbThreeWayReceipt(
      _v1Receipt(methodologistApproved: false, status: 'VERIFIED', cutoverAllowed: true),
      expectedCurrency: 'RUB',
      authenticated: true,
    );
    expect(unapproved.receipt!.status, FbThreeWayStatus.unverifiedRulePending);
    expect(unapproved.receipt!.cutoverAllowed, isFalse);
  });

  test('Quarantine filter covers all four exact reasons and preserves search matching', () {
    const items = <FbOpeningItem>[
      FbOpeningItem(
        id: '1',
        sourceFactRef: 'f_schema',
        cursor: '1',
        quarantineReasonCode: 'UNKNOWN_SCHEMA_VERSION',
        responsibleRole: 'integrator',
        currency: 'RUB',
        arDeltaMinor: '0',
        cashDeltaMinor: '0',
        deltaBasisSummary: '',
      ),
      FbOpeningItem(
        id: '2',
        sourceFactRef: 'f_missing',
        cursor: '2',
        quarantineReasonCode: 'MISSING_ORIGINAL_FACT_REF',
        responsibleRole: 'accountant',
        currency: 'RUB',
        arDeltaMinor: '0',
        cashDeltaMinor: '0',
        deltaBasisSummary: '',
      ),
      FbOpeningItem(
        id: '3',
        sourceFactRef: 'f_conflict',
        cursor: '3',
        quarantineReasonCode: 'PAYLOAD_CONFLICT_SAME_FACT_REF',
        responsibleRole: 'source_owner',
        currency: 'RUB',
        arDeltaMinor: '0',
        cashDeltaMinor: '0',
        deltaBasisSummary: '',
      ),
      FbOpeningItem(
        id: '4',
        sourceFactRef: 'f_vat',
        cursor: '4',
        quarantineReasonCode: 'VAT_HINT_MISMATCH',
        responsibleRole: 'methodologist',
        currency: 'RUB',
        arDeltaMinor: '0',
        cashDeltaMinor: '0',
        deltaBasisSummary: '',
      ),
    ];

    expect(filterFbOpenings(items, 'all', '').length, 4);
    for (final reason in kFbQuarantineReasons) {
      final filtered = filterFbOpenings(items, reason, '');
      expect(filtered.length, 1);
      expect(filtered.single.quarantineReasonCode, reason);
    }
    expect(filterFbOpenings(items, 'all', 'f_vat').single.id, '4');
  });

  test('normalizes Rust OwnerLease shape and negates legacy 2/3 donor-local deltas', () {
    final parsed = parseFbEffectsPayload(
      <String, Object?>{
        'streamId': 'sub_billium_default',
        'processed': '10',
        'pending': '0',
        'confirmed': '10',
        'lag': '0',
        'knownTail': '10',
        'effectVersion': '1',
        'ownerLease': <String, Object?>{
          'owner': 'worker-a',
          'generation': 4,
          'state': 'ACTIVE',
        },
        'checkpoint': <String, Object?>{
          'id': 'rcn_legacy',
          'authenticated': '1',
          'currency': 'RUB',
          'delta_6201': '150',
          'delta_6202': '-50',
          'checked_ms': '1700000000000',
        },
      },
      expectedOrgId: _orgA,
      expectedStreamId: 'sub_billium_default',
      expectedCurrency: 'RUB',
      canRead: true,
      canManage: false,
    );
    expect(parsed.error, isNull);
    final snap = parsed.snapshot!;
    expect(snap.ownerId, 'worker-a');
    expect(snap.ownerGeneration, '4');
    expect(snap.threeWay?.deltaReceivables, '-150');
    expect(snap.threeWay?.deltaUnappliedCash, '50');
    expect(
      snap.threeWay?.legacyTwoOfThree,
      isTrue,
    );
  });
}
