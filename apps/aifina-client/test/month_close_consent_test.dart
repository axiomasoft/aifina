import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/month_close_consent_controller.dart';
import 'package:aifina_client/src/shell/month_close_http_source.dart';
import 'package:aifina_client/src/shell/month_close_consent_http_source.dart';
import 'package:aifina_client/src/shell/month_close_readiness_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _period = '2026-12';
const _digest1 = 'sha256:1111111111111111111111111111111111111111111111111111111111111111';
const _digest2 = 'sha256:2222222222222222222222222222222222222222222222222222222222222222';
const _fp1 = 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';

PersonaJson _shellResponse(String orgId, String role, {String permissionsVersion = 'p7'}) {
  final dest = <String, Object?>{
    'role': role,
    'screenKey': role == 'cfo' ? 'studio.cfo_workbench' : 'studio.chief_workbench',
    'title': role == 'cfo' ? 'Финансовый директор' : 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'close', 'reports'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': _period,
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': dest,
    'destinations': <PersonaJson>[dest],
    'help': <String>['Помощь по закрытию месяца.'],
  };
}

PersonaJson _pageResponse(String orgId, String role, {String permissionsVersion = 'p7'}) =>
    <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
      'role': role,
      'period': _period,
      'permissionsVersion': permissionsVersion,
      'drafts': const <Object?>[],
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': role == 'cfo' ? 'studio.cfo_workbench' : 'studio.chief_workbench',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': role == 'cfo' ? 'studio.cfo_workbench' : 'studio.chief_workbench',
            'title': role,
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': <Object?>[],
            },
          },
        },
      },
    };

HttpPersonaTransport _makeApi(String orgId, String role) => HttpPersonaTransport(
  HttpWsTransport(
    baseUri: Uri.parse('http://127.0.0.1:18080'),
    httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellResponse(orgId, role));
      }
      if (uri.path.startsWith('/api/v1/ui/screens/')) {
        return (statusCode: 200, body: _pageResponse(orgId, role));
      }
      return (statusCode: 200, body: <String, Object?>{'drafts': <Object?>[]});
    },
  ),
);

final class _FakeReadinessSource implements MonthCloseReadinessDataSource {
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

final class _RecordedSubmit {
  const _RecordedSubmit({
    required this.intentKey,
    required this.clientVersion,
    required this.body,
  });

  final String intentKey;
  final String clientVersion;
  final Map<String, Object?> body;
}

final class _FakeConsentSource implements MonthCloseConsentDataSource {
  _FakeConsentSource({
    required this.draft,
    this.runs = const <McRunHistoryEntry>[],
  });

  McConsentDraft draft;
  List<McRunHistoryEntry> runs;
  final List<_RecordedSubmit> submits = <_RecordedSubmit>[];
  Object? nextSubmitError;
  bool replayOnRetry = false;
  McConsentAttempt? receiptResult;
  Object? historyError;

  @override
  Future<McConsentDraft> loadConsentDraft({
    required String orgId,
    required String actorId,
    required String bookCode,
    required String postingPeriod,
  }) async => draft;

  @override
  Future<List<McRunHistoryEntry>> loadRunHistory({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    String? closeRunId,
  }) async {
    if (historyError != null) throw historyError!;
    if (closeRunId != null && closeRunId.isNotEmpty) {
      return runs.where((r) => r.id == closeRunId).toList(growable: false);
    }
    return runs;
  }

  @override
  Future<McConsentAttempt> submitCloseConsent({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  }) async {
    submits.add(_RecordedSubmit(intentKey: intentKey, clientVersion: clientVersion, body: body));
    final err = nextSubmitError;
    if (err != null) {
      nextSubmitError = null;
      throw err;
    }
    final isReplay = replayOnRetry && submits.length > 1;
    return McConsentAttempt(
      intentKey: intentKey,
      status: McAttemptStatus.committed,
      receiptId: 'rcp_01JTESTM1',
      closeRunId: 'mcr_01JTESTM1',
      supersededRunId: (body['expectedPredecessorRunId'] as String?) ?? '',
      idempotencyReplayed: isReplay,
      effects: isReplay ? 0 : 1,
      note: isReplay ? 'Повтор вернул прежний исход.' : 'Мягкое закрытие выполнено.',
    );
  }

  @override
  Future<McConsentAttempt> lookupAttemptReceipt({
    required String orgId,
    required String intentKey,
    required String clientVersion,
  }) async =>
      receiptResult ??
      McConsentAttempt(
        intentKey: intentKey,
        status: McAttemptStatus.committed,
        receiptId: 'rcp_01JTESTM1',
        closeRunId: 'mcr_01JTESTM1',
        idempotencyReplayed: true,
        effects: 1,
        note: 'recordedClient=$clientVersion;commandKey=ledger.month_close.run',
      );
}

McConsentDraft _draft({
  String orgId = _orgA,
  String actorId = 'actor_cfo_01',
  String policyVersion = 'p7',
  String planMinor = '10000000',
  String actualMinor = '6000000',
  String digest = _digest1,
  String fingerprint = _fp1,
  String? predecessorRunId,
  List<McConsentExceptionItem> exceptions = const <McConsentExceptionItem>[],
  String nextPeriodPlanNote = 'Январь v2: план 12000000 RUB',
}) => McConsentDraft(
  schemaVersion: kMcConsentSchemaV2,
  orgId: orgId,
  actorId: actorId,
  bookCode: 'RSBU',
  postingPeriod: _period,
  functionalCurrency: 'RUB',
  isYearReformation: false,
  policyVersion: policyVersion,
  predecessorRunId: predecessorRunId,
  budget: McBudgetSlice(
    budgetVersion: 'v1',
    planAmount: McMoneyMinor(currency: 'RUB', minor: planMinor),
    actualAmount: McMoneyMinor(currency: 'RUB', minor: actualMinor),
  ),
  readinessSnapshotDigest: digest,
  financialFingerprint: fingerprint,
  exceptions: exceptions,
  consequences: const <String>['Мягкое закрытие декабря без годовой реформации.'],
  nextPeriodPlanNote: nextPeriodPlanNote,
);

Widget _shellApp({
  required HttpPersonaTransport api,
  required MonthCloseConsentDataSource consentSource,
  String orgId = _orgA,
  String actorId = 'actor_chief_01',
  String clientVersion = kMcClientVersion,
}) => AfDualPersonaShell(
  api: api,
  account: const SizedBox.shrink(),
  orgId: orgId,
  initialSection: 'close',
  monthCloseSource: _FakeReadinessSource(),
  monthCloseConsentSource: consentSource,
  monthCloseActorId: actorId,
  monthCloseClientVersion: clientVersion,
);

void main() {
  testWidgets('Z160: chief sees warning ack without run; cfo runs; stale policy and blocker stop', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    final consentSource = _FakeConsentSource(
      draft: _draft(
        actorId: 'actor_chief_01',
        exceptions: const <McConsentExceptionItem>[
          McConsentExceptionItem(
            exceptionId: 'exc_mc36',
            ruleCode: 'MC-36',
            blocking: false,
            message: 'Неподтверждённое округление сверки.',
          ),
        ],
      ),
    );
    await tester.pumpWidget(
      _shellApp(
        api: _makeApi(_orgA, 'chief_accountant'),
        consentSource: consentSource,
        actorId: 'actor_chief_01',
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('mc_tab_consent_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('mc_consent_view')), findsOneWidget);
    // Chief can acknowledge warnings but cannot run close (separate view vs action).
    expect(find.byKey(const ValueKey('mc_ack_btn_exc_mc36')), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_confirm_close_btn')), findsNothing);

    await tester.enterText(
      find.byKey(const ValueKey('mc_ack_reason_input')),
      'Проверено главбухом',
    );
    await tester.tap(find.byKey(const ValueKey('mc_ack_btn_exc_mc36')));
    await tester.pumpAndSettle();

    expect(find.textContaining('автор actor_chief_01'), findsOneWidget);
    expect(find.textContaining('версия p7'), findsOneWidget);
    final ackSummary = tester.widget<Text>(find.byKey(const ValueKey('mc_ack_summary_exc_mc36')));
    expect(ackSummary.data, contains('Проверено главбухом'));
    expect(consentSource.submits, isEmpty);

    // Controller-level policy drift p7 -> p8 and blocking obstacle with accepted MC-36.
    final ctrl = MonthCloseConsentController();
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_cfo_01',
      role: 'cfo',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
      canAckOverride: true,
    );
    await ctrl.loadConsent(consentSource);
    expect(
      ctrl.acknowledgeWarning(exceptionId: 'exc_mc36', reason: 'Одобрено', nowMs: 1735600000000),
      isTrue,
    );
    // Policy changes p7 -> p8: fails closed with 0 POST calls.
    ctrl.updateLiveSlice(policyVersion: 'p8');
    await ctrl.confirmAndSubmit(consentSource, intentKey: 'C1');
    expect(ctrl.attempt?.status, McAttemptStatus.rejected);
    expect(ctrl.attempt?.note, kMcStalePolicyMsg);
    expect(consentSource.submits, isEmpty);

    // Blocking obstacle added while MC-36 ack is present: still blocked with 0 POST calls.
    ctrl.updateLiveSlice(policyVersion: 'p7', hasBlocking: true);
    await ctrl.confirmAndSubmit(consentSource, intentKey: 'C1');
    expect(ctrl.attempt?.status, McAttemptStatus.rejected);
    expect(ctrl.attempt?.note, kMcBlockedWithAckMsg);
    expect(consentSource.submits, isEmpty);

    // Alternate amount check (second amount: 15000000 - 9500000 = -5500000).
    const altBudget = McBudgetSlice(
      budgetVersion: 'v1',
      planAmount: McMoneyMinor(currency: 'RUB', minor: '15000000'),
      actualAmount: McMoneyMinor(currency: 'RUB', minor: '9500000'),
    );
    expect(altBudget.varianceAmount().minor, '-5500000');
  });

  testWidgets('Z161: C1 drop 503 preserves key across resize and narrow Back, replay idempotent', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1367, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    final consentSource = _FakeConsentSource(
      draft: _draft(actorId: 'actor_cfo_01'),
    )
      ..replayOnRetry = true
      ..nextSubmitError = const ProblemDetails(
        type: 'urn:aifina:problem:net',
        code: 'aifina.network.timeout',
        status: 503,
        title: 'Timeout',
        detail: 'Response lost',
        retryable: true,
      );

    await tester.pumpWidget(
      _shellApp(
        api: _makeApi(_orgA, 'cfo'),
        consentSource: consentSource,
        actorId: 'actor_cfo_01',
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('mc_tab_consent_btn')));
    await tester.pumpAndSettle();

    // Budget variance -4000000 and January plan 12000000.
    expect(find.textContaining('расход минус план -4000000 RUB'), findsOneWidget);
    expect(find.textContaining('Январь v2: план 12000000 RUB'), findsOneWidget);

    // First confirm loses response -> unknownOutcome.
    await tester.tap(find.byKey(const ValueKey('mc_confirm_close_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('unknownOutcome'), findsOneWidget);
    expect(consentSource.submits.length, 1);
    final firstKey = consentSource.submits.first.intentKey;

    // Resize 1367 -> 1365 (narrow) and press explicit Back button.
    await tester.binding.setSurfaceSize(const Size(1365, 900));
    await tester.pumpAndSettle();
    final sw = Stopwatch()..start();
    expect(find.text('Назад'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('mc_consent_back_btn')));
    await tester.pumpAndSettle();
    sw.stop();
    // ignore: avoid_print
    print('J12A_RETURN_TIME_SEC=${(sw.elapsedMicroseconds / 1000000).toStringAsFixed(6)}');
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);
    expect(sw.elapsedMilliseconds, lessThan(5000));

    // Return to consent tab: pending C1 survived outside destroyed panel!
    await tester.tap(find.byKey(const ValueKey('mc_tab_consent_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining(firstKey), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_retry_same_key_btn')), findsOneWidget);

    // Replay with exact same key -> committed, idempotencyReplayed=true, 0 extra effects.
    await tester.tap(find.byKey(const ValueKey('mc_retry_same_key_btn')));
    await tester.pumpAndSettle();
    expect(consentSource.submits.length, 2);
    expect(consentSource.submits[1].intentKey, firstKey);
    expect(find.textContaining('повтор без новых проводок'), findsOneWidget);
    expect(find.textContaining('mcr_01JTESTM1'), findsOneWidget);

    // Escape returns cleanly to readiness.
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);
  });

  test('Z164 & Z167: reconciliation drift, predecessor drift, v0.9 read-only, 404/403/503', () async {
    final source = _FakeConsentSource(
      draft: _draft(predecessorRunId: 'mcr_m1'),
      runs: const <McRunHistoryEntry>[
        McRunHistoryEntry(
          id: 'mcr_legacy',
          bookCode: 'RSBU',
          postingPeriod: _period,
          status: 'COMPLETED',
          originStatus: kMcLegacyOriginUnknown,
          schemaVersion: 1,
          originConfirmed: false,
          refreshRequired: true,
          detailAllowed: false,
        ),
        McRunHistoryEntry(
          id: 'mcr_m1',
          bookCode: 'RSBU',
          postingPeriod: _period,
          status: 'COMPLETED',
          originStatus: 'CONFIRMED_V2',
          schemaVersion: 2,
          originConfirmed: true,
          refreshRequired: false,
          detailAllowed: true,
          intentKey: 'C1',
        ),
      ],
    );

    final ctrl = MonthCloseConsentController();
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_cfo_01',
      role: 'cfo',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );
    await ctrl.loadConsent(source);

    // Z167: equal financial fingerprint, changed reconciliation digest -> stopped before POST.
    ctrl.updateLiveSlice(reconciliationDigest: _digest2, financialFingerprint: _fp1);
    await ctrl.confirmAndSubmit(source, intentKey: 'C2');
    expect(ctrl.attempt?.status, McAttemptStatus.rejected);
    expect(ctrl.attempt?.note, kMcReconciliationDriftMsg);
    expect(source.submits, isEmpty);

    // Z164: predecessor drift stops stale launch before POST.
    ctrl.updateLiveSlice(
      reconciliationDigest: _digest1,
      activePredecessorRunId: 'mcr_m2',
      updatePredecessor: true,
    );
    await ctrl.confirmAndSubmit(source, intentKey: 'C2');
    expect(ctrl.attempt?.status, McAttemptStatus.rejected);
    expect(ctrl.attempt?.note, kMcPredecessorDriftMsg);
    expect(source.submits, isEmpty);

    // 503 close_intake_disabled preserves read-only receipt check.
    ctrl.updateLiveSlice(activePredecessorRunId: 'mcr_m1', updatePredecessor: true);
    source.nextSubmitError = const ProblemDetails(
      type: 'urn:aifina:problem:close',
      code: 'aifina.ledger.close_intake_disabled',
      status: 503,
      title: 'Disabled',
      detail: 'Disabled',
    );
    await ctrl.confirmAndSubmit(source, intentKey: 'C2');
    expect(ctrl.attempt?.status, McAttemptStatus.writeDisabled);
    await ctrl.reconcileByReceiptKey(source);
    expect(ctrl.attempt?.status, McAttemptStatus.committed);

    // Legacy v1 run reports refreshRequired=true; missing run 404 never substitutes active run.
    await ctrl.loadRunHistory(source);
    expect(ctrl.runs.first.isLegacyUnknown, isTrue);
    expect(ctrl.runs.first.refreshRequired, isTrue);
    await ctrl.loadRunHistory(source, closeRunId: 'mcr_missing');
    expect(ctrl.selectedRun, isNull);
    expect(ctrl.historyMissingId, 'mcr_missing');

    // Old client v0.9: read-only, writes rejected, history/receipt lookup still works.
    ctrl.bindContext(
      orgId: _orgA,
      actorId: 'actor_cfo_01',
      role: 'cfo',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
      clientVersion: '0.9',
    );
    expect(ctrl.capabilities.readOnlyClient, isTrue);
    expect(ctrl.capabilities.canRunClose, isFalse);
    expect(ctrl.capabilities.canReadHistory, isTrue);
    await ctrl.confirmAndSubmit(source, intentKey: 'C3');
    expect(ctrl.attempt?.status, McAttemptStatus.readOnlyClient);
    await ctrl.reconcileByReceiptKey(source, overrideIntentKey: 'C1');
    expect(ctrl.attempt?.status, McAttemptStatus.committed);

    // Switching org clears state completely (no cross-org leakage).
    ctrl.bindContext(
      orgId: _orgB,
      actorId: 'actor_other',
      role: 'cfo',
      permissionsVersion: 'p7',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );
    expect(ctrl.draft, isNull);
    expect(ctrl.runs, isEmpty);
    expect(ctrl.attempt, isNull);
  });

  test('HttpMonthCloseConsentDataSource sends strict CloseConfirmationV2 & fails closed', () async {
    final recorded = <({String method, String path, Map<String, String> headers, String? body})>[];
    var incompletePreflight = false;
    var foreignOrg = false;
    final api = HttpPersonaTransport(
      HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18080'),
        httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
          recorded.add((method: method, path: uri.path, headers: headers, body: bodyJson));
          if (uri.path == '/api/v1/ledger/periods/2026-12/preflight') {
            if (incompletePreflight) {
              return (statusCode: 200, body: <String, Object?>{'data': <String, Object?>{'passed': true}});
            }
            return (
              statusCode: 200,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'orgId': foreignOrg ? _orgB : _orgA,
                  'policyVersion': 'p7',
                  'readinessSnapshotDigest': _digest1,
                  'financialFingerprint': _fp1,
                  'budget': <String, Object?>{
                    'budgetVersion': 'v1',
                    'planAmount': <String, String>{'currency': 'RUB', 'minor': '20000000'},
                    'actualAmount': <String, String>{'currency': 'RUB', 'minor': '13500000'},
                  },
                  'findings': const <Object?>[],
                },
              },
            );
          }
          if (uri.path == '/api/v1/ledger/month-close/runs') {
            return (
              statusCode: 200,
              body: <String, Object?>{'data': <String, Object?>{'runs': const <Object?>[]}},
            );
          }
          if (uri.path == '/api/v1/ledger/month-close/run') {
            return (
              statusCode: 201,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'receiptId': 'rcp_01JHTTP',
                  'closeRunId': 'mcr_01JHTTP',
                  'originConfirmed': true,
                },
                'meta': <String, Object?>{'idempotencyReplayed': false},
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'result': 'accepted',
              'receiptId': 'rcp_01JHTTP',
              'objectId': 'mcr_01JHTTP',
              'effects': 1,
              'idempotencyReplayed': true,
            },
          );
        },
      ),
    );
    final ds = HttpMonthCloseConsentDataSource(api);

    // 1. Happy path v2 preflight + submit + action result.
    final loaded = await ds.loadConsentDraft(
      orgId: _orgA,
      actorId: 'actor_cfo_01',
      bookCode: 'RSBU',
      postingPeriod: _period,
    );
    expect(loaded.budget.varianceAmount().minor, '-6500000');
    final body = loaded.toCloseConfirmationV2Wire(
      intentKey: 'C1',
      warningAcknowledgements: const <McWarningAck>[],
    );
    final res = await ds.submitCloseConsent(
      orgId: _orgA,
      intentKey: 'C1',
      clientVersion: '1.0',
      body: body,
    );
    expect(res.status, McAttemptStatus.committed);
    expect(res.closeRunId, 'mcr_01JHTTP');
    final postCall = recorded.firstWhere((c) => c.path == '/api/v1/ledger/month-close/run');
    expect(postCall.headers['Idempotency-Key'], 'C1');
    expect(postCall.headers['X-Aifina-Client-Version'], '1.0');

    final lookup = await ds.lookupAttemptReceipt(
      orgId: _orgA,
      intentKey: 'C1',
      clientVersion: '0.9',
    );
    expect(lookup.status, McAttemptStatus.committed);
    expect(recorded.last.headers['X-Aifina-Client-Version'], '0.9');

    // 2. Fail-closed 422 on incomplete v1 preflight.
    incompletePreflight = true;
    await expectLater(
      ds.loadConsentDraft(
        orgId: _orgA,
        actorId: 'actor_cfo_01',
        bookCode: 'RSBU',
        postingPeriod: _period,
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 422)),
    );

    // 3. Fail-closed 403 on foreign orgId.
    incompletePreflight = false;
    foreignOrg = true;
    await expectLater(
      ds.loadConsentDraft(
        orgId: _orgA,
        actorId: 'actor_cfo_01',
        bookCode: 'RSBU',
        postingPeriod: _period,
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );

    // Also ensure HttpMonthCloseReadinessDataSource stays importable/compatible.
    expect(HttpMonthCloseReadinessDataSource(api), isA<MonthCloseReadinessDataSource>());
  });
}
