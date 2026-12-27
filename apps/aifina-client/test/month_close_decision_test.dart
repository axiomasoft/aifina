import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/month_close_consent_controller.dart';
import 'package:aifina_client/src/shell/month_close_decision_controller.dart';
import 'package:aifina_client/src/shell/month_close_readiness_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _period = '2026-12';

HttpPersonaTransport _makeApi(String orgId, String role) {
  final dest = <String, Object?>{
    'role': role,
    'screenKey': role == 'cfo' ? 'studio.cfo_workbench' : 'studio.chief_workbench',
    'title': role == 'cfo' ? 'Финансовый директор' : 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'close', 'reports'],
    'rowHeightPx': 28,
  };
  return HttpPersonaTransport(
    HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18080'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': orgId,
              'orgTitle': 'ООО «Альфа»',
              'period': _period,
              'freshness': 'Снимок p7',
              'permissionsVersion': 'p7',
              'active': dest,
              'destinations': <PersonaJson>[dest],
              'help': const <String>['Помощь.'],
            },
          );
        }
        if (uri.path.startsWith('/api/v1/ui/screens/')) {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': orgId,
              'orgTitle': 'ООО «Альфа»',
              'role': role,
              'period': _period,
              'permissionsVersion': 'p7',
              'drafts': const <Object?>[],
              'screen': <String, Object?>{
                'document': <String, Object?>{
                  'formKey': dest['screenKey'],
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': <String, Object?>{
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': dest['screenKey'],
                    'title': role,
                    'root': <String, Object?>{
                      'component': 'AfPage',
                      'id': 'page_root',
                      'children': <Object?>[],
                    },
                  },
                },
              },
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'drafts': const <Object?>[]});
      },
    ),
  );
}

final class _FakeReadiness implements MonthCloseReadinessDataSource {
  @override
  Future<McReadinessSnapshot> loadReadiness({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
  }) async => McReadinessSnapshot(
    orgId: orgId,
    bookCode: bookCode,
    bookTitle: 'РСБУ',
    postingPeriod: postingPeriod,
    scheduleSha256: 's',
    packSha256: 'p',
    checksEvaluated: 36,
    passed: true,
    rows: const <McFindingItem>[],
  );

  @override
  Future<McDrilldownDetail?> loadDrilldown({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required McFindingItem finding,
    String? selectedCandidateId,
  }) async => null;

  @override
  Future<McExportOutcome> exportReport({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String format,
  }) async => McExportOutcome(format: format, complete: true);

  @override
  Future<McPendingRunOutcome> reconcilePendingRun({
    required String orgId,
    required String intentKey,
  }) async => McPendingRunOutcome(intentKey: intentKey, status: 'accepted');
}

final class _FakeDecisionSource implements MonthCloseDecisionDataSource {
  _FakeDecisionSource({required this.part, this.m1Minor = '900000', this.deltaMinor = '124000'});

  McLatePartDetail part;
  final String m1Minor;
  final String deltaMinor;
  final List<String> d1Keys = <String>[];
  final List<String> postKeys = <String>[];
  final List<String> c2Keys = <String>[];
  Object? nextD1Error;
  Object? nextC2Error;
  Object? nextLoadError;

  @override
  Future<McLatePartDetail> loadLatePart({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String sourceRunId,
    required String externalPartKey,
  }) async {
    if (nextLoadError != null) {
      final e = nextLoadError!;
      nextLoadError = null;
      throw e;
    }
    return part;
  }

  @override
  Future<McDateDecisionReceipt> recordDateDecision({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  }) async {
    d1Keys.add(intentKey);
    if (nextD1Error != null) {
      final e = nextD1Error!;
      nextD1Error = null;
      throw e;
    }
    final isReplay = d1Keys.length > 1 && d1Keys.last == d1Keys.first;
    final selected = body['selectedDate'] as String;
    return McDateDecisionReceipt(
      decisionId: 'drf_01JTESTD1',
      intentKey: intentKey,
      selectedDate: selected,
      targetPeriod: selected.substring(0, 7),
      policyVersion: body['policyVersion'] as String,
      reason: body['reason'] as String,
      resolution: McLateDateResolution.values.firstWhere((v) => v.name == body['resolution']),
      decisionDigest: 'sha256:d1digest',
      groupConfirmed: false,
      replayed: isReplay,
    );
  }

  @override
  Future<McLatePostingReceipt> postLatePartByDecision({
    required String orgId,
    required String postingIntentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  }) async {
    postKeys.add(postingIntentKey);
    final isReplay = postKeys.length > 1 && postKeys.last == postKeys.first;
    return McLatePostingReceipt(
      postingIntentKey: postingIntentKey,
      decisionId: body['decisionId'] as String,
      entryId: 'je_01JTESTS',
      postingGroupId: 'grp_01JTESTS',
      occurredOn: part.economicDate,
      targetPeriod: _period,
      netAmount: part.amount,
      replayed: isReplay,
    );
  }

  @override
  Future<McRunComparison> triggerRecloseC2({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required String predecessorRunId,
    required Map<String, Object?> body,
  }) async {
    c2Keys.add(intentKey);
    if (nextC2Error != null) {
      final e = nextC2Error!;
      nextC2Error = null;
      throw e;
    }
    final m2Minor = (BigInt.parse(m1Minor) + BigInt.parse(deltaMinor)).toString();
    return McRunComparison(
      m1RunId: predecessorRunId,
      m2RunId: 'mcr_m2',
      m1Revenue: McMoneyMinor(currency: 'RUB', minor: m1Minor),
      m2Revenue: McMoneyMinor(currency: 'RUB', minor: m2Minor),
      linkedPartKey: part.externalPartKey,
      linkedDecisionId: 'drf_01JTESTD1',
      diffAuthor: 'actor_chief_01',
      effectiveDate: part.economicDate,
      activeRunId: 'mcr_m2',
      m1ReversalCount: 1,
      sourceSaleReversed: false,
    );
  }

  @override
  Future<McStepAttempt> lookupStepReceipt({
    required String orgId,
    required String intentKey,
    required String commandKey,
    required String clientVersion,
  }) async => McStepAttempt(
    step: commandKey == kMcLateDateCmd
        ? McStepKind.decisionD1
        : (commandKey == kMcLatePostCmd ? McStepKind.postPart : McStepKind.recloseC2),
    intentKey: intentKey,
    status: McStepStatus.committed,
    receiptId: 'rcp_01JFOUND',
    effects: 1,
    replayed: true,
    note: 'recordedClient=$clientVersion',
  );
}

McLatePartDetail _shiftPart({
  McPeriodLockState state = McPeriodLockState.softClosed,
  String amountMinor = '-124000',
  McDeferredComparison? deferred,
}) => McLatePartDetail(
  orgId: _orgA,
  bookCode: 'RSBU',
  documentId: 'doc_01JSHIFTS',
  externalPartKey: 'S',
  economicDate: '2026-12-30',
  receivedOn: '2027-01-03',
  documentVersion: 'v2',
  amount: McMoneyMinor(currency: 'RUB', minor: amountMinor),
  periodState: state,
  periodEpoch: 2,
  policyVersion: 'p7',
  options: const <McLateDateOption>[
    McLateDateOption(
      date: '2026-12-30',
      period: '2026-12',
      resolution: McLateDateResolution.admitOriginalPeriod,
      label: 'Признать декабрём',
      allowed: true,
    ),
    McLateDateOption(
      date: '2027-01-01',
      period: '2027-01',
      resolution: McLateDateResolution.redirectOpenPeriod,
      label: 'Перенести в январь',
      allowed: true,
    ),
  ],
  deferredComparison: deferred,
);

void main() {
  testWidgets('Z162: D1 drop 503 survives resize/narrow Back, separate P1, M1=900000 -> M2=1024000', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1367, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    final src = _FakeDecisionSource(part: _shiftPart())
      ..nextD1Error = const ProblemDetails(
        type: 'urn:aifina:problem:net',
        code: 'aifina.network.timeout',
        status: 503,
        title: 'Timeout',
        detail: 'D1 response lost',
        retryable: true,
      );

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: _makeApi(_orgA, 'chief_accountant'),
        account: const SizedBox.shrink(),
        orgId: _orgA,
        initialSection: 'close',
        monthCloseSource: _FakeReadiness(),
        monthCloseDecisionSource: src,
        monthCloseActorId: 'actor_chief_01',
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('mc_tab_decision_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('сумма -124000 RUB'), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('mc_decision_reason_input')),
      'Смена 30 декабря',
    );
    await tester.tap(find.byKey(const ValueKey('mc_record_d1_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('unknownOutcome'), findsOneWidget);
    final d1Key = src.d1Keys.first;

    // Resize 1367 -> 1365 (narrow) and press explicit Back button.
    await tester.binding.setSurfaceSize(const Size(1365, 900));
    await tester.pumpAndSettle();
    final sw = Stopwatch()..start();
    expect(find.text('Назад'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('mc_decision_back_btn')));
    await tester.pumpAndSettle();
    sw.stop();
    // ignore: avoid_print
    print('J13A_RETURN_TIME_SEC=${(sw.elapsedMicroseconds / 1000000).toStringAsFixed(6)}');
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);

    // Return to decision tab: pending D1 key preserved!
    await tester.tap(find.byKey(const ValueKey('mc_tab_decision_btn')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('mc_retry_d1_btn')));
    await tester.pumpAndSettle();
    expect(src.d1Keys.length, 2);
    expect(src.d1Keys[1], d1Key);
    expect(find.textContaining('groupConfirmed=false'), findsOneWidget);

    // Separate posting P1 (key != D1), M1 remains active until C2.
    await tester.tap(find.byKey(const ValueKey('mc_post_p1_btn')));
    await tester.pumpAndSettle();
    expect(src.postKeys.length, 1);
    expect(src.postKeys.first, isNot(d1Key));
    expect(find.textContaining('активна mcr_m1'), findsOneWidget);

    // Recalculate C2 -> M2=1024000 (+124000), single reversal, source sale NOT reversed.
    await tester.tap(find.byKey(const ValueKey('mc_reclose_c2_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('900000 → 1024000 RUB'), findsOneWidget);
    expect(find.textContaining('разница 124000 RUB'), findsOneWidget);
    final deltaText = tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_delta')));
    expect(deltaText.data, contains('часть S'));
    expect(find.textContaining('исходная продажа сторнирована: нет'), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);
  });

  test('Z163, Z164, Z166 & second amount: HardClosed, BfoApprovedSealed, reopen, revoke', () async {
    final ctrl = MonthCloseDecisionController();
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_chief_01',
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );

    // Z163: HardClosed rejects AdmitOriginalPeriod; BfoApprovedSealed rejects reopen.
    final hardSrc = _FakeDecisionSource(part: _shiftPart(state: McPeriodLockState.hardClosed));
    await ctrl.loadLatePart(hardSrc, sourceRunId: 'mcr_m1', externalPartKey: 'S');
    await ctrl.recordDecisionD1(hardSrc, intentKey: 'd1-h', reason: 'test');
    expect(ctrl.errorCode, 'aifina.ledger.period_closed');
    expect(hardSrc.d1Keys, isEmpty);

    expect(
      ctrl.validateReopen(
        currentState: McPeriodLockState.bfoApprovedSealed,
        currentEpoch: 2,
        expectedEpoch: 2,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      ),
      isFalse,
    );
    expect(ctrl.errorCode, 'aifina.ledger.sealed_bfo_immutable');

    // Same-actor reopen rejected, stale epoch rejected, second-actor fresh epoch allowed.
    expect(
      ctrl.validateReopen(
        currentState: McPeriodLockState.hardClosed,
        currentEpoch: 2,
        expectedEpoch: 2,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_a',
      ),
      isFalse,
    );
    expect(
      ctrl.validateReopen(
        currentState: McPeriodLockState.hardClosed,
        currentEpoch: 2,
        expectedEpoch: 1,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      ),
      isFalse,
    );
    expect(
      ctrl.validateReopen(
        currentState: McPeriodLockState.hardClosed,
        currentEpoch: 2,
        expectedEpoch: 2,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      ),
      isTrue,
    );
    expect(ctrl.decemberStateLabel, 'softClosed');

    // Separate posting key enforcement (P1 != D1) + second amount (-250000).
    final altSrc = _FakeDecisionSource(
      part: _shiftPart(
        amountMinor: '-250000',
        deferred: const McDeferredComparison(
          localVersion: 'local-v2',
          confirmedVersion: 'srv-v1',
          allowedNextAction: 'Выбрать дату D1',
          stornoCreated: false,
        ),
      ),
      m1Minor: '1500000',
      deltaMinor: '250000',
    );
    await ctrl.loadLatePart(altSrc, sourceRunId: 'mcr_m1', externalPartKey: 'S');
    await ctrl.recordDecisionD1(altSrc, intentKey: 'd1-alt', reason: 'Вторая сумма');
    await ctrl.postLatePartByDecision(altSrc, postingIntentKey: 'd1-alt', reason: 'same key');
    expect(ctrl.errorCode, 'aifina.ledger.separate_posting_key_required');
    expect(altSrc.postKeys, isEmpty);

    // Z164: pre-commit C2 drop keeps M1 active without reversals; replay activates M2 once.
    altSrc.nextC2Error = const ProblemDetails(
      type: 'urn:aifina:problem:net',
      code: 'aifina.network.timeout',
      status: 503,
      title: 'Drop',
      detail: 'Lost before commit',
      retryable: true,
    );
    await ctrl.recalculateC2(
      altSrc,
      intentKey: 'c2-alt',
      expectedPredecessorRunId: 'mcr_m1',
      body: <String, Object?>{'expectedPredecessorRunId': 'mcr_m1'},
    );
    expect(ctrl.activeRunId, 'mcr_m1');
    expect(ctrl.comparison, isNull);
    await ctrl.retryRecloseC2(altSrc);
    expect(ctrl.activeRunId, 'mcr_m2');
    expect(ctrl.comparison?.deltaRevenue().minor, '250000');

    // Z166: 403 revocation hides details; restore checks receipt without re-launching.
    ctrl.revokeSourceAccess();
    expect(ctrl.sourceRevoked, isTrue);
    expect(ctrl.latePart, isNull);
    expect(ctrl.comparison, isNull);
    ctrl.restoreSourceAccess();
    await ctrl.reconcileStepReceipt(
      altSrc,
      step: McStepKind.recloseC2,
      commandKey: kMcRecloseCmd,
    );
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.status, McStepStatus.committed);
    expect(altSrc.c2Keys.length, 2); // No extra re-launch!

    // Cross-org context switch clears everything.
    ctrl.bindContext(
      orgId: _orgB,
      actorId: 'actor_other',
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );
    expect(ctrl.decision, isNull);
    expect(ctrl.comparison, isNull);
  });
}
