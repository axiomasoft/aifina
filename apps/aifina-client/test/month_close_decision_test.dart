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
  final List<Map<String, Object?>> d1Bodies = <Map<String, Object?>>[];
  final Set<String> _committedD1Keys = <String>{};
  final Set<String> _committedPostKeys = <String>{};
  final Set<String> _committedC2Keys = <String>{};
  Object? nextD1Error;
  Object? nextPostError;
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
    d1Bodies.add(Map<String, Object?>.from(body));
    if (nextD1Error != null) {
      final e = nextD1Error!;
      nextD1Error = null;
      throw e;
    }
    final rawRes = body['resolution'];
    if (rawRes is! String) {
      throw const FormatException('Missing resolution string in D1 body');
    }
    // Strictly require Rust `#[serde(rename_all = "snake_case")]` wire values.
    final parsedRes = McLateDateResolution.fromWireValue(rawRes);
    final isReplay = !_committedD1Keys.add(intentKey);
    final selected = body['selectedDate'] as String;
    return McDateDecisionReceipt(
      decisionId: 'drf_01JTESTD1',
      intentKey: intentKey,
      selectedDate: selected,
      targetPeriod: selected.substring(0, 7),
      policyVersion: body['policyVersion'] as String,
      reason: body['reason'] as String,
      resolution: parsedRes,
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
    if (nextPostError != null) {
      final e = nextPostError!;
      nextPostError = null;
      throw e;
    }
    final isReplay = !_committedPostKeys.add(postingIntentKey);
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
    final isReplay = !_committedC2Keys.add(intentKey);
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
      replayed: isReplay,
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
      )
      ..nextPostError = const ProblemDetails(
        type: 'urn:aifina:problem:net',
        code: 'aifina.network.timeout',
        status: 503,
        title: 'Timeout',
        detail: 'P1 response lost',
        retryable: true,
      )
      ..nextC2Error = const ProblemDetails(
        type: 'urn:aifina:problem:net',
        code: 'aifina.network.timeout',
        status: 503,
        title: 'Timeout',
        detail: 'C2 response lost before commit',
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
    expect(src.d1Bodies.last['resolution'], 'admit_original_period');
    expect(find.textContaining('groupConfirmed=false'), findsOneWidget);

    // Separate posting P1 (key != D1): first attempt hits 503, retry reuses exact same key.
    await tester.tap(find.byKey(const ValueKey('mc_post_p1_btn')));
    await tester.pumpAndSettle();
    expect(src.postKeys.length, 1);
    final p1Key = src.postKeys.first;
    expect(p1Key, isNot(d1Key));
    expect(find.byKey(const ValueKey('mc_retry_p1_btn')), findsOneWidget);
    expect(find.textContaining('активна mcr_m1'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('mc_retry_p1_btn')));
    await tester.pumpAndSettle();
    expect(src.postKeys.length, 2);
    expect(src.postKeys[1], p1Key);
    expect(find.textContaining('postPart · ключ $p1Key · статус committed · отправок 2 · эффектов 1'), findsOneWidget);
    expect(find.textContaining('активна mcr_m1'), findsOneWidget);

    // Pre-commit 503 on C2 -> primary button reuses the same key, first commit reports effects=1 (not replay).
    await tester.tap(find.byKey(const ValueKey('mc_reclose_c2_btn')));
    await tester.pumpAndSettle();
    expect(src.c2Keys.length, 1);
    final c2Key = src.c2Keys.first;
    expect(find.byKey(const ValueKey('mc_retry_c2_btn')), findsOneWidget);
    expect(find.textContaining('активна mcr_m1'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('mc_reclose_c2_btn')));
    await tester.pumpAndSettle();
    expect(src.c2Keys.length, 2);
    expect(src.c2Keys[1], c2Key);
    expect(find.textContaining('recloseC2 · ключ $c2Key · статус committed · отправок 2 · эффектов 1'), findsOneWidget);
    expect(find.textContaining('900000 → 1024000 RUB'), findsOneWidget);
    expect(find.textContaining('разница 124000 RUB'), findsOneWidget);
    final deltaText = tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_delta')));
    expect(deltaText.data, contains('часть S'));
    expect(find.textContaining('исходная продажа сторнирована: нет'), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);
  });

  test('J13A-WIRE-01: LateDateResolution serializes strictly to Rust snake_case', () {
    expect(McLateDateResolution.admitOriginalPeriod.toWireValue(), 'admit_original_period');
    expect(McLateDateResolution.redirectOpenPeriod.toWireValue(), 'redirect_open_period');
    expect(McLateDateResolution.requireReopen.toWireValue(), 'require_reopen');
    expect(McLateDateResolution.rejectToMethodologist.toWireValue(), 'reject_to_methodologist');
    for (final v in McLateDateResolution.values) {
      expect(McLateDateResolution.fromWireValue(v.toWireValue()), v);
    }
    expect(
      () => McLateDateResolution.fromWireValue('admitOriginalPeriod'),
      throwsA(isA<FormatException>()),
    );
    expect(
      () => McLateDateResolution.fromWireValue('redirectOpenPeriod'),
      throwsA(isA<FormatException>()),
    );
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
    expect(altSrc.d1Bodies.last['resolution'], 'admit_original_period');
    await ctrl.postLatePartByDecision(altSrc, postingIntentKey: 'd1-alt', reason: 'same key');
    expect(ctrl.errorCode, 'aifina.ledger.separate_posting_key_required');
    expect(altSrc.postKeys, isEmpty);

    // P1 pre-commit 503 -> retry reuses exact key (effects=1, replayed=false); post-commit replay -> effects=0, replayed=true.
    altSrc.nextPostError = const ProblemDetails(
      type: 'urn:aifina:problem:net',
      code: 'aifina.network.timeout',
      status: 503,
      title: 'Drop',
      detail: 'Lost P1 before commit',
      retryable: true,
    );
    await ctrl.postLatePartByDecision(altSrc, postingIntentKey: 'p1-alt', reason: 'Вторая сумма');
    expect(ctrl.attemptFor(McStepKind.postPart)?.status, McStepStatus.unknownOutcome);
    expect(ctrl.posting, isNull);
    await ctrl.retryPostLatePart(altSrc);
    expect(altSrc.postKeys, <String>['p1-alt', 'p1-alt']);
    expect(ctrl.attemptFor(McStepKind.postPart)?.status, McStepStatus.committed);
    expect(ctrl.attemptFor(McStepKind.postPart)?.sendCount, 2);
    expect(ctrl.attemptFor(McStepKind.postPart)?.effects, 1);
    expect(ctrl.attemptFor(McStepKind.postPart)?.replayed, isFalse);
    await ctrl.retryPostLatePart(altSrc);
    expect(altSrc.postKeys, <String>['p1-alt', 'p1-alt', 'p1-alt']);
    expect(ctrl.attemptFor(McStepKind.postPart)?.sendCount, 3);
    expect(ctrl.attemptFor(McStepKind.postPart)?.effects, 0);
    expect(ctrl.attemptFor(McStepKind.postPart)?.replayed, isTrue);

    // Z164: pre-commit C2 drop keeps M1 active without reversals;
    // first commit after drop reports effects=1, replayed=false; post-commit replay reports effects=0, replayed=true.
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
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.status, McStepStatus.unknownOutcome);
    await ctrl.retryRecloseC2(altSrc);
    expect(ctrl.activeRunId, 'mcr_m2');
    expect(ctrl.comparison?.deltaRevenue().minor, '250000');
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.sendCount, 2);
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.effects, 1);
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.replayed, isFalse);
    // Post-commit replay of C2 with identical key -> effects=0, replayed=true.
    await ctrl.retryRecloseC2(altSrc);
    expect(altSrc.c2Keys, <String>['c2-alt', 'c2-alt', 'c2-alt']);
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.sendCount, 3);
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.effects, 0);
    expect(ctrl.attemptFor(McStepKind.recloseC2)?.replayed, isTrue);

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
    expect(altSrc.c2Keys.length, 3); // No extra re-launch!

    // Also verify redirect_open_period serializes to snake_case.
    final janOpt = altSrc.part.options.firstWhere(
      (o) => o.resolution == McLateDateResolution.redirectOpenPeriod,
    );
    await ctrl.loadLatePart(altSrc, sourceRunId: 'mcr_m1', externalPartKey: 'S');
    ctrl.selectOption(janOpt);
    await ctrl.recordDecisionD1(altSrc, intentKey: 'd1-jan', reason: 'Перенос в январь');
    expect(altSrc.d1Bodies.last['resolution'], 'redirect_open_period');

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

  testWidgets(
    'J56 (X21c): readiness->decision link restores row focus, shows budget M1/M2 & bankLineSecondSale=false, hides all receipts on 403, reconciles on restore without re-post',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1366, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      const shiftFinding = McFindingItem(
        findingKey: 'j56:shift_S',
        ruleCode: 'MC-14',
        severity: McFindingSeverity.blocking,
        objectRef: 'shift_S',
        message: 'Запоздалая смена S (124000)',
        ownerRole: 'chief_accountant',
        count: 1,
        findingRef: McFindingRefV2(
          schemaVersion: kMcSchemaVersionV2,
          origin: McFindingOriginKey(
            orgId: _orgA,
            bookCode: 'RSBU',
            postingPeriod: _period,
            checkVersion: 'chk-j56',
            catalog: kMcLedgerCatalog,
            revision: kMcLedgerRevision,
            sourceCode: 'MC-14',
            objectKind: 'shift',
            objectId: 'S',
          ),
          severity: McFindingSeverity.blocking,
          source: McFindingSourceKind.ledgerPrecheck,
          actionRoute: 'ledger.period.reconciliation',
        ),
        originConfirmed: true,
      );

      const readiness = _ShiftReadinessSource(shiftFinding);
      final decisionSrc = _J56DecisionSource(part: _shiftPart());

      await tester.pumpWidget(
        AfDualPersonaShell(
          api: _makeApi(_orgA, 'chief_accountant'),
          account: const SizedBox.shrink(),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: readiness,
          monthCloseDecisionSource: decisionSrc,
          monthCloseActorId: 'actor_chief_01',
        ),
      );
      await tester.pumpAndSettle();

      // Open readiness obstacle and jump to linked decision screen (zero writes on open!).
      await tester.tap(find.byKey(const ValueKey('mc_open_j56:shift_S')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_open_decision_link_btn')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('mc_open_decision_link_btn')));
      await tester.pumpAndSettle();
      expect(decisionSrc.d1Keys, isEmpty);
      expect(decisionSrc.postKeys, isEmpty);
      expect(decisionSrc.c2Keys, isEmpty);

      // Return via Escape restores focus to the originating readiness row!
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);
      final returnedFocus = Focus.of(
        tester.element(find.byKey(const ValueKey('mc_row_j56:shift_S'))),
        scopeOk: false,
      );
      expect(returnedFocus.hasFocus || returnedFocus.hasPrimaryFocus, isTrue);

      // Re-open decision, commit D1 -> P1 -> C2 and verify budget plan-fact + no second sale.
      await tester.tap(find.byKey(const ValueKey('mc_open_decision_link_btn')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const ValueKey('mc_decision_reason_input')),
        'Согласована смена S на 124000',
      );
      await tester.tap(find.byKey(const ValueKey('mc_record_d1_btn')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('mc_post_p1_btn')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('mc_reclose_c2_btn')));
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('mc_comparison_budget')), findsOneWidget);
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_budget'))).data,
        contains('Бюджет v1 (план 10000000 RUB)'),
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_budget'))).data,
        contains('исходный mcr_m1: факт 6000000 RUB, отклонение -4000000 RUB'),
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_budget'))).data,
        contains('редакция mcr_m2: факт 6124000 RUB, отклонение -3876000 RUB'),
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_reversals'))).data,
        contains('вторая продажа от банковской строки: нет'),
      );
      expect(
        tester.widget<Text>(find.byKey(const ValueKey('mc_comparison_delta'))).data,
        contains('разница 124000 RUB'),
      );

      // Simulate 403 revocation on reconcile -> ALL receipts & comparison cards must disappear.
      decisionSrc.nextLookupError = const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: 'Access revoked',
      );
      await tester.tap(find.byKey(const ValueKey('mc_reconcile_recloseC2_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_decision_revoked_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('mc_late_part_card')), findsNothing);
      expect(find.byKey(const ValueKey('mc_d1_receipt_card')), findsNothing);
      expect(find.byKey(const ValueKey('mc_post_receipt_card')), findsNothing);
      expect(find.byKey(const ValueKey('mc_comparison_card')), findsNothing);

      // After access restored, reconcile restores comparison WITHOUT re-sending D1/P1/C2.
      final sendsBefore = (
        decisionSrc.d1Keys.length,
        decisionSrc.postKeys.length,
        decisionSrc.c2Keys.length,
      );
      await tester.tap(find.byKey(const ValueKey('mc_reconcile_recloseC2_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_decision_revoked_banner')), findsNothing);
      expect(find.byKey(const ValueKey('mc_comparison_card')), findsOneWidget);
      expect(
        (
          decisionSrc.d1Keys.length,
          decisionSrc.postKeys.length,
          decisionSrc.c2Keys.length,
        ),
        sendsBefore,
      );
    },
  );

  test('X21c: foreign-org comparison in C2/reconcile fails closed and old client 0.9 stays read-only', () async {
    final ctrl = MonthCloseDecisionController();
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_chief_01',
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );
    final foreignSrc = _J56DecisionSource(part: _shiftPart(), comparisonOrgId: _orgB);
    await ctrl.loadLatePart(foreignSrc, sourceRunId: 'mcr_m1', externalPartKey: 'S');
    await ctrl.recordDecisionD1(foreignSrc, intentKey: 'd1-f', reason: 'test');
    expect(ctrl.decision, isNotNull);

    await ctrl.recalculateC2(
      foreignSrc,
      intentKey: 'c2-f',
      expectedPredecessorRunId: 'mcr_m1',
      body: <String, Object?>{'expectedPredecessorRunId': 'mcr_m1'},
    );
    expect(ctrl.sourceRevoked, isTrue);
    expect(ctrl.decision, isNull);
    expect(ctrl.posting, isNull);
    expect(ctrl.comparison, isNull);

    // Foreign-org comparison returned by reconcile also fails closed.
    await ctrl.reconcileStepReceipt(
      foreignSrc,
      step: McStepKind.recloseC2,
      commandKey: kMcRecloseCmd,
    );
    expect(ctrl.sourceRevoked, isTrue);
    expect(ctrl.comparison, isNull);

    // Old client 0.9 keeps read access and refuses writes.
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_chief_01',
      role: 'chief_accountant',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
      clientVersion: '0.9',
    );
    expect(ctrl.permissions.canReadSource, isTrue);
    expect(ctrl.permissions.readOnlyClient, isTrue);
    expect(ctrl.permissions.canDecideDate, isFalse);
    expect(ctrl.permissions.canPostLateDoc, isFalse);
    expect(ctrl.permissions.canRerunClose, isFalse);
  });
}

final class _ShiftReadinessSource implements MonthCloseReadinessDataSource {
  const _ShiftReadinessSource(this.finding);
  final McFindingItem finding;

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
    scheduleSha256: 's-j56',
    packSha256: 'p-j56',
    checksEvaluated: 36,
    passed: false,
    rows: <McFindingItem>[finding],
  );

  @override
  Future<McDrilldownDetail?> loadDrilldown({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required McFindingItem finding,
    String? selectedCandidateId,
  }) async => McDrilldownDetail(
    orgId: orgId,
    findingKey: finding.findingKey,
    route: finding.actionRoute,
    title: 'Смена S · оригинал',
    documentId: 'doc_01JSHIFTS',
    ownerRole: finding.ownerRole,
    itemCount: 1,
    originalVersion: 'v2',
    linkedPartKey: 'S',
    linkedDecisionId: 'drf_01JTESTD1',
  );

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

final class _J56DecisionSource extends _FakeDecisionSource {
  _J56DecisionSource({
    required super.part,
    this.comparisonOrgId = _orgA,
  });

  final String comparisonOrgId;
  Object? nextLookupError;

  McRunComparison _cmp(String predecessor, {bool replayed = false}) => McRunComparison(
    orgId: comparisonOrgId,
    m1RunId: predecessor,
    m2RunId: 'mcr_m2',
    m1Revenue: const McMoneyMinor(currency: 'RUB', minor: '900000'),
    m2Revenue: const McMoneyMinor(currency: 'RUB', minor: '1024000'),
    budgetVersion: 'v1',
    budgetPlan: const McMoneyMinor(currency: 'RUB', minor: '10000000'),
    m1Actual: const McMoneyMinor(currency: 'RUB', minor: '6000000'),
    m2Actual: const McMoneyMinor(currency: 'RUB', minor: '6124000'),
    m1BudgetVariance: const McMoneyMinor(currency: 'RUB', minor: '-4000000'),
    m2BudgetVariance: const McMoneyMinor(currency: 'RUB', minor: '-3876000'),
    bankLineSecondSale: false,
    linkedPartKey: 'S',
    linkedDecisionId: 'drf_01JTESTD1',
    diffAuthor: 'actor_chief_01',
    effectiveDate: '2026-12-30',
    activeRunId: 'mcr_m2',
    m1ReversalCount: 1,
    sourceSaleReversed: false,
    replayed: replayed,
  );

  @override
  Future<McRunComparison> triggerRecloseC2({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required String predecessorRunId,
    required Map<String, Object?> body,
  }) async {
    c2Keys.add(intentKey);
    return _cmp(predecessorRunId);
  }

  @override
  Future<McStepAttempt> lookupStepReceipt({
    required String orgId,
    required String intentKey,
    required String commandKey,
    required String clientVersion,
  }) async {
    if (nextLookupError != null) {
      final err = nextLookupError!;
      nextLookupError = null;
      throw err;
    }
    return McStepAttempt(
      step: McStepKind.recloseC2,
      intentKey: intentKey,
      status: McStepStatus.committed,
      receiptId: 'mcr_m2',
      effects: 1,
      replayed: true,
      comparison: _cmp('mcr_m1', replayed: true),
    );
  }
}
