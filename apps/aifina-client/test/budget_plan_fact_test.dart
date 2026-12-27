import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/bank/budget_plan_fact_controller.dart';
import 'package:aifina_client/src/bank/budget_plan_fact_http_source.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J0000000000000000000000A';
const _kOrgB = 'org_01J0000000000000000000000B';
const _kLimitQ = 'lim_01J00000000000000000001330';
const _kLimitEmpty = 'lim_01J00000000000000000001339';
const _kDir = 'dir_01J00000000000000000000001';
const _kArt = 'art_01J00000000000000000000001';
const _kRevV1 = 'rev_01J00000000000000000000001';
const _kRevV2 = 'rev_01J00000000000000000000002';

MoneyDto _rub(String minor) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport();

  String orgId = _kOrgA;
  String role = 'cfo';
  String permissionsVersion = 'p7';

  @override
  Future<void> activate(String targetRole) async {
    role = targetRole;
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': orgId == _kOrgA ? 'Организация А' : 'Организация Б',
        'period': '2026-12',
        'permissionsVersion': permissionsVersion,
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'cfo',
            'title': 'Финдиректор',
            'screenKey': 'studio.cfo_treasury',
            'permissionsVersion': permissionsVersion,
            'navSections': <String>['treasury', 'bdds', 'approvals'],
          },
          <String, Object?>{
            'role': 'external_auditor',
            'title': 'Аудитор',
            'screenKey': 'studio.auditor',
            'permissionsVersion': permissionsVersion,
            'navSections': <String>['reports'],
          },
        ],
        'active': <String, Object?>{
          'role': role,
          'title': role == 'cfo' ? 'Финдиректор' : 'Аудитор',
          'screenKey': role == 'cfo' ? 'studio.cfo_treasury' : 'studio.auditor',
          'permissionsVersion': permissionsVersion,
          'navSections': role == 'cfo'
              ? <String>['treasury', 'bdds', 'approvals']
              : <String>['reports'],
        },
      };
    }
    return <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgId == _kOrgA ? 'Организация А' : 'Организация Б',
      'role': role,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'cfo_bdds',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.cfo_bdds',
            'title': 'Бюджет денег',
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
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

final class _FakeBudgetDataSource implements BudgetPlanFactDataSource {
  _FakeBudgetDataSource({
    Map<String, List<BudgetPlanRevision>>? revisionsByOrg,
    this.dropNextPublishResponse = false,
  }) : _revisionsByOrg = revisionsByOrg ??
            <String, List<BudgetPlanRevision>>{
              _kOrgA: <BudgetPlanRevision>[
                BudgetPlanRevision(
                  revisionId: _kRevV1,
                  revisionNo: 1,
                  periodMonth: '2026-12',
                  periodStartDay: '2026-12-01',
                  periodEndDay: '2026-12-31',
                  planLimit: _rub('10000000'),
                  executionLimit: _rub('8000000'),
                  policy: BudgetLimitPolicy.signal,
                  executionPolicy: BudgetLimitPolicy.blockingEscalate,
                  authorPrincipalId: 'usr_cfo_01',
                  basisRef: 'Утверждённый бюджет декабря v1',
                  policyEpoch: 7,
                  attemptKey: 'att_z133_dec_v1',
                  publishedAtMs: 1764547200000,
                ),
              ],
            };

  final Map<String, List<BudgetPlanRevision>> _revisionsByOrg;
  final List<BudgetOperationRecord> operations = <BudgetOperationRecord>[];
  Object? throwOnLoad;
  Object? throwOnPublish;
  bool dropNextPublishResponse;
  int publishCalls = 0;
  Completer<BudgetPlanFactSnapshot>? pendingPlanFact;

  final List<BudgetLimitSummary> limits = const <BudgetLimitSummary>[
    BudgetLimitSummary(
      limitId: _kLimitQ,
      articleTitle: 'Бюджет Q — аренда и связь',
      directionId: _kDir,
      articleId: _kArt,
      currency: 'RUB',
      activePeriodMonth: '2026-12',
      activeRevisionNo: 1,
    ),
    BudgetLimitSummary(
      limitId: _kLimitEmpty,
      articleTitle: 'Новая статья без плана',
      directionId: _kDir,
      articleId: 'art_empty',
      currency: 'RUB',
    ),
  ];

  @override
  Future<List<BudgetLimitSummary>> listLimits({required String orgId}) async {
    if (throwOnLoad != null) throw throwOnLoad!;
    if (orgId == _kOrgB) return const <BudgetLimitSummary>[];
    return limits;
  }

  @override
  Future<List<String>> listPublishedPeriods({
    required String orgId,
    required String limitId,
  }) async {
    if (limitId == _kLimitEmpty) return const <String>['2026-12'];
    final revs = _revisionsByOrg[orgId] ?? const <BudgetPlanRevision>[];
    final periods = revs.map((r) => r.periodMonth).toSet().toList()..sort();
    return periods;
  }

  @override
  Future<BudgetPlanFactSnapshot> loadPlanFact({
    required String orgId,
    required String limitId,
    required String periodMonth,
    int? revisionNo,
  }) async {
    if (pendingPlanFact != null) {
      final c = pendingPlanFact!;
      pendingPlanFact = null;
      return c.future;
    }
    if (throwOnLoad != null) throw throwOnLoad!;
    final revs = _revisionsByOrg[orgId] ?? const <BudgetPlanRevision>[];
    final candidates = limitId == _kLimitEmpty
        ? const <BudgetPlanRevision>[]
        : revs.where((r) => r.periodMonth == periodMonth).toList();
    BudgetPlanRevision? selected;
    if (candidates.isNotEmpty) {
      selected = revisionNo != null
          ? candidates.firstWhere(
              (r) => r.revisionNo == revisionNo,
              orElse: () => candidates.last,
            )
          : candidates.last;
    }
    final latest = revs.isNotEmpty ? revs.last : null;
    if (selected == null) {
      return BudgetPlanFactSnapshot(
        schemaVersion: 1,
        limitId: limitId,
        periodMonth: periodMonth,
        currency: 'RUB',
        planStatus: 'no_plan',
        reconciliationComplete: true,
        factStatus: 'missing',
        reserves: const BudgetReservesSnapshot(),
        activeRevisionId: latest?.revisionId,
        activeRevisionNo: latest?.revisionNo,
      );
    }
    final isDec = selected.periodMonth == '2026-12';
    final fact = isDec ? _rub('6000000') : _rub('0');
    final diff = BigInt.parse(fact.minorString) - BigInt.parse(selected.planLimit.minorString);
    return BudgetPlanFactSnapshot(
      schemaVersion: 1,
      limitId: limitId,
      periodMonth: selected.periodMonth,
      asOfLocalDate: isDec ? '2026-12-31' : '2027-01-01',
      currency: 'RUB',
      planStatus: 'published',
      selectedRevision: selected,
      activeRevisionId: latest?.revisionId,
      activeRevisionNo: latest?.revisionNo,
      reserves: BudgetReservesSnapshot(
        splitStatus: 'split',
        requestReserved: _rub('9000000'),
        executionReserved: _rub('1000000'),
        executed: _rub('6000000'),
      ),
      reconciliationComplete: true,
      factStatus: isDec ? 'confirmed' : 'confirmed_zero',
      factBasis: isDec
          ? BudgetFactBasis.confirmedBankDebit
          : BudgetFactBasis.zeroConfirmedExpense,
      factSnapshotId: isDec ? 'snp_dec_01' : 'snp_jan_01',
      factEvidenceRefs: isDec ? const <String>['btx_01JDEC001'] : const <String>[],
      fact: fact,
      plan: selected.planLimit,
      factMinusPlan: _rub(diff.toString()),
      varianceSign: diff < BigInt.zero
          ? BudgetVarianceSign.underPlan
          : (diff > BigInt.zero ? BudgetVarianceSign.overPlan : BudgetVarianceSign.onPlan),
    );
  }

  @override
  Future<BudgetHistorySnapshot> loadHistory({
    required String orgId,
    required String limitId,
    String? periodMonth,
  }) async {
    final revs = limitId == _kLimitEmpty
        ? const <BudgetPlanRevision>[]
        : (_revisionsByOrg[orgId] ?? const <BudgetPlanRevision>[]);
    final latest = revs.isNotEmpty ? revs.last : null;
    return BudgetHistorySnapshot(
      schemaVersion: 1,
      limitId: limitId,
      currency: 'RUB',
      splitStatus: 'split',
      activeRevisionId: latest?.revisionId,
      activeRevisionNo: latest?.revisionNo,
      revisions: List<BudgetPlanRevision>.unmodifiable(revs),
      operations: List<BudgetOperationRecord>.unmodifiable(operations),
    );
  }

  @override
  Future<BudgetPlanRevision> publishRevision({
    required String orgId,
    required BudgetPublishRequest request,
  }) async {
    publishCalls++;
    if (throwOnPublish != null) throw throwOnPublish!;
    final list = _revisionsByOrg.putIfAbsent(orgId, () => <BudgetPlanRevision>[]);
    final nextNo = list.isEmpty ? 1 : list.last.revisionNo + 1;
    final created = BudgetPlanRevision(
      revisionId: request.revisionId,
      revisionNo: nextNo,
      periodMonth: request.periodMonth,
      periodStartDay: request.periodStartDay,
      periodEndDay: request.periodEndDay,
      planLimit: request.limit,
      executionLimit: request.executionLimit,
      policy: request.policy,
      executionPolicy: request.executionPolicy ?? BudgetLimitPolicy.signal,
      authorPrincipalId: 'usr_cfo_02',
      basisRef: request.basisRef,
      policyEpoch: request.policyEpoch ?? 7,
      attemptKey: request.attemptKey,
      publishedAtMs: 1767225600000,
    );
    list.add(created);
    operations.add(
      BudgetOperationRecord(
        operationId: request.operationId,
        attemptKey: request.attemptKey,
        operationKind: 'publish',
        outcome: 'committed',
        actorPrincipalId: 'usr_cfo_02',
        policyEpoch: request.policyEpoch ?? 7,
        recordedAtMs: 1767225600000,
        revisionId: created.revisionId,
        expectedRevisionNo: request.expectedRevisionNo,
        confirmedRevisionNo: created.revisionNo,
      ),
    );
    if (dropNextPublishResponse) {
      dropNextPublishResponse = false;
      throw const SocketException('Simulated connection drop after commit');
    }
    return created;
  }

  @override
  Future<BudgetPlanRevision?> lookupByAttemptKey({
    required String orgId,
    required String limitId,
    required String attemptKey,
  }) async {
    final revs = _revisionsByOrg[orgId] ?? const <BudgetPlanRevision>[];
    for (final r in revs) {
      if (r.attemptKey == attemptKey) return r;
    }
    return null;
  }
}

void main() {
  test('Z130: exact integer Signal overrun preview with zero transfer/debit', () {
    final preview = BudgetLimitPreview.evaluate(
      limit: _rub('10000000'),
      reservedBefore: _rub('9000000'),
      requestAmount: _rub('2000000'),
      policy: BudgetLimitPolicy.signal,
    );
    expect(preview.availableBeforeMinor, BigInt.from(1000000));
    expect(preview.overrunMinor, BigInt.from(1000000));
    expect(preview.projectedReservedMinor, BigInt.from(11000000));
    expect(preview.warningRequired, isTrue);
    expect(preview.blocked, isFalse);

    final blocking = BudgetLimitPreview.evaluate(
      limit: _rub('10000000'),
      reservedBefore: _rub('9000000'),
      requestAmount: _rub('2000000'),
      policy: BudgetLimitPolicy.blockingEscalate,
    );
    expect(blocking.overrunMinor, BigInt.from(1000000));
    expect(blocking.projectedReservedMinor, BigInt.from(9000000));
    expect(blocking.blocked, isTrue);
  });

  test('Z133: Dec v1 (-4000000) -> Jan v2 lost response recovery -> 409 conflict -> Dec return', () async {
    var nowMs = 1767225600000;
    final src = _FakeBudgetDataSource(dropNextPublishResponse: true);
    final c = BudgetPlanFactController(
      clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs),
    );
    c.bindContext(
      orgId: _kOrgA,
      role: 'cfo',
      policyEpoch: 7,
      clientVersion: '1.0',
      canRead: true,
      canPublish: true,
      allowBudgetPublish: true,
      allowedPeriods: const <String>['2026-12', '2027-01'],
    );
    await c.loadWorkspace(src, preferredLimitId: _kLimitQ, preferredPeriod: '2026-12');
    expect(c.snapshot!.plan!.minorString, '10000000');
    expect(c.snapshot!.fact!.minorString, '6000000');
    expect(c.snapshot!.factMinusPlan!.minorString, '-4000000');
    expect(c.snapshot!.varianceSign, BudgetVarianceSign.underPlan);
    expect(c.offerRepublishForPeriod, isFalse);

    // Midnight transition to January v2 with lost response after commit.
    await c.selectPeriod(src, '2027-01');
    expect(c.snapshot!.hasPublishedPlan, isFalse);
    expect(c.offerRepublishForPeriod, isTrue);

    c.setDraftFields(
      planMinorText: '12000000',
      basisRef: 'Утверждённый бюджет января v2',
      policy: BudgetLimitPolicy.blockingEscalate,
      executionPolicy: BudgetLimitPolicy.blockingEscalate,
    );
    final ok = await c.publishRevision(
      src,
      revisionId: _kRevV2,
      operationId: 'op_z133_jan_v2',
      periodMonth: '2027-01',
      periodStartDay: '2027-01-01',
      periodEndDay: '2027-01-31',
      attemptKey: 'att_z133_jan_v2',
    );
    expect(ok, isFalse);
    expect(c.hasUnknownOutcome, isTrue);
    expect(c.phase, BudgetPlanFactPhase.unknownOutcome);
    expect(src.publishCalls, 1);

    // Recover by attemptKey without republishing.
    nowMs += 1500;
    final found = await c.recoverByAttemptKey(src);
    expect(found, isNotNull);
    expect(found!.revisionNo, 2);
    expect(found.planLimit.minorString, '12000000');
    expect(found.authorPrincipalId, 'usr_cfo_02');
    expect(c.hasUnknownOutcome, isFalse);
    expect(c.lastRecoverySeconds, closeTo(1.5, 0.001));
    expect(src.publishCalls, 1);
    expect(c.history!.revisions.length, 2);

    // Concurrent device sees 409 conflict without overwriting confirmed state.
    src.throwOnPublish = const BudgetPlanFactProblem(
      status: 409,
      code: 'aifina.treasury.budget_revision_conflict',
      message: 'Revision mismatch',
    );
    c.setDraftFields(planMinorText: '13000000', basisRef: 'Конкурентная попытка');
    final conflictOk = await c.publishRevision(
      src,
      revisionId: 'rev_conflict',
      operationId: 'op_conflict',
      periodMonth: '2027-01',
      periodStartDay: '2027-01-01',
      periodEndDay: '2027-01-31',
      attemptKey: 'att_z133_conflict',
    );
    expect(conflictOk, isFalse);
    expect(c.phase, BudgetPlanFactPhase.conflict);
    expect(c.lastConfirmedRevisionNo, 2);

    // Return to December v1: exact variance -4000000 and no republish offered.
    src.throwOnPublish = null;
    await c.selectPeriod(src, '2026-12');
    expect(c.snapshot!.factMinusPlan!.minorString, '-4000000');
    expect(c.offerRepublishForPeriod, isFalse);
  });

  test('Z155: compatibility matrix, rollback mode, org switch, 403/503, and stale race', () async {
    final src = _FakeBudgetDataSource();
    final c = BudgetPlanFactController();

    // 0.9 allows reading prior outcome, blocks write.
    c.bindContext(
      orgId: _kOrgA,
      role: 'cfo',
      policyEpoch: 7,
      clientVersion: '0.9',
      canRead: true,
      canPublish: true,
      allowBudgetPublish: true,
      allowedPeriods: const <String>['2026-12'],
    );
    await c.loadWorkspace(src, preferredLimitId: _kLimitQ, preferredPeriod: '2026-12');
    expect(c.snapshot, isNotNull);
    expect(c.compatibility.readAllowed, isTrue);
    expect(c.compatibility.writeAllowed, isFalse);
    expect(c.canShowPublishForm, isFalse);

    // Unsupported version blocks read & write and clears report.
    c.bindContext(
      orgId: _kOrgA,
      role: 'cfo',
      policyEpoch: 7,
      clientVersion: '0.1-legacy',
      canRead: true,
      canPublish: true,
      allowBudgetPublish: true,
      allowedPeriods: const <String>['2026-12'],
    );
    expect(c.phase, BudgetPlanFactPhase.incompatible);
    expect(c.snapshot, isNull);

    // Return to 1.0, switch org B -> report cleared, zero Org A leak.
    c.bindContext(
      orgId: _kOrgA,
      role: 'cfo',
      policyEpoch: 7,
      clientVersion: '1.0',
      canRead: true,
      canPublish: true,
      allowBudgetPublish: false,
      allowedPeriods: const <String>['2026-12'],
    );
    await c.loadWorkspace(src, preferredLimitId: _kLimitQ, preferredPeriod: '2026-12');
    expect(c.canShowPublishForm, isFalse); // rollback mode hides publish

    // Stale async response from Org A must be ignored after Org B switch.
    final delayed = Completer<BudgetPlanFactSnapshot>();
    src.pendingPlanFact = delayed;
    final inFlight = c.selectPeriod(src, '2026-12');
    c.bindContext(
      orgId: _kOrgB,
      role: 'cfo',
      policyEpoch: 8,
      clientVersion: '1.0',
      canRead: true,
      canPublish: true,
      allowBudgetPublish: true,
      allowedPeriods: const <String>['2026-12'],
    );
    delayed.complete(
      const BudgetPlanFactSnapshot(
        schemaVersion: 1,
        limitId: _kLimitQ,
        periodMonth: '2026-12',
        currency: 'RUB',
        planStatus: 'published',
        reconciliationComplete: true,
        factStatus: 'confirmed',
        reserves: BudgetReservesSnapshot(),
      ),
    );
    await inFlight;
    expect(c.snapshot, isNull);

    // 403 clears report & drafts; 503 enters unavailable.
    src.throwOnLoad = const BudgetPlanFactProblem(
      status: 403,
      code: 'aifina.authz.denied',
      message: 'Forbidden',
    );
    await c.loadWorkspace(src);
    expect(c.phase, BudgetPlanFactPhase.denied);
    expect(c.snapshot, isNull);

    src.throwOnLoad = const BudgetPlanFactProblem(
      status: 503,
      code: 'aifina.service.unavailable',
      message: 'Unavailable',
    );
    await c.loadWorkspace(src);
    expect(c.phase, BudgetPlanFactPhase.unavailable);
  });

  testWidgets('AfDualPersonaShell CFO bdds: narrow back focus return, 1366 keyboard, resize retention', (tester) async {
    final api = _FakePersonaTransport();
    final src = _FakeBudgetDataSource(dropNextPublishResponse: true);

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('CFO'),
          initialSection: 'bdds',
          budgetPlanFactSource: src,
          allowedBudgetPeriods: const <String>['2026-12', '2027-01'],
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Verify December v1 metrics on wide 1366 layout.
    expect(find.byKey(const ValueKey('budget_metric_variance')), findsOneWidget);
    expect(find.textContaining('−40 000,00 ₽'), findsOneWidget);
    expect(find.byKey(const ValueKey('budget_list_pane')), findsOneWidget);
    expect(find.byKey(const ValueKey('budget_detail_pane')), findsOneWidget);

    // Focus the first article row and test keyboard ArrowDown -> empty article.
    Focus.of(tester.element(find.byKey(const ValueKey('budget_limit_row_$_kLimitQ')))).requestFocus();
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_empty_plan_card')), findsOneWidget);

    // ArrowUp returns to Q article.
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(find.textContaining('−40 000,00 ₽'), findsOneWidget);

    // Switch to January, open History tab, trigger lost-response publish.
    await tester.tap(find.byKey(const ValueKey('budget_period_2027-01')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('budget_tab_history')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('budget_publish_plan_field')), '12000000');
    await tester.enterText(find.byKey(const ValueKey('budget_publish_basis_field')), 'Январь v2');
    await tester.ensureVisible(find.byKey(const ValueKey('budget_publish_submit_btn')));
    await tester.tap(find.byKey(const ValueKey('budget_publish_submit_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_unknown_outcome_banner')), findsOneWidget);

    // Resize 1366 -> 480 narrow preserves unknown outcome outside widget subtree.
    await tester.binding.setSurfaceSize(const Size(480, 900));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_unknown_outcome_banner')), findsOneWidget);

    // Recover by key without duplicate publish.
    await tester.tap(find.byKey(const ValueKey('budget_recover_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_unknown_outcome_banner')), findsNothing);
    expect(src.publishCalls, 1);

    // Narrow sequential navigation: open detail, press Back -> returns to list with focus.
    await tester.tap(find.byKey(const ValueKey('budget_limit_row_$_kLimitQ')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_back_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('budget_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_list_pane')), findsOneWidget);
  });

  testWidgets('B47a rollback & 0.9 client hide publish button', (tester) async {
    final api = _FakePersonaTransport();
    final src = _FakeBudgetDataSource();
    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('CFO'),
          initialSection: 'bdds',
          budgetPlanFactSource: src,
          allowBudgetPublish: false,
          budgetClientVersion: '0.9',
          allowedBudgetPeriods: const <String>['2026-12', '2027-01'],
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_rollback_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('budget_readonly_compat_banner')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('budget_tab_history')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_publish_form')), findsNothing);
    expect(find.byKey(const ValueKey('budget_open_publish_form_btn')), findsNothing);
  });

  test('B47A-01: HttpBudgetPlanFactDataSource hits live treasury & action_results routes', () async {
    final recorded = <({String method, Uri uri, Map<String, String> headers, String? body})>[];
    String actionResultMode = 'accepted';
    int actionResultStatus = 200;
    String actionResultOrg = _kOrgA;
    int publishStatus = 201;

    final ws = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:8080'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        recorded.add((method: method, uri: uri, headers: headers, body: bodyJson));
        final path = uri.path;
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <Object?>[
                <String, Object?>{
                  'id': _kLimitQ,
                  'directionId': _kDir,
                  'articleId': _kArt,
                  'periodMonth': '2026-12',
                  'policy': 'SIGNAL',
                  'limit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                },
              ],
            },
          );
        }
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits/$_kLimitQ/plan-fact') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'schemaVersion': 1,
                'limitId': _kLimitQ,
                'periodMonth': uri.queryParameters['periodMonth'] ?? '2026-12',
                'currency': 'RUB',
                'planStatus': 'published',
                'reconciliationComplete': true,
                'factStatus': 'confirmed',
                'factBasis': 'confirmed_bank_debit',
                'plan': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                'fact': <String, Object?>{'minor': '6000000', 'currency': 'RUB'},
                'factMinusPlan': <String, Object?>{'minor': '-4000000', 'currency': 'RUB'},
                'varianceSign': 'under_plan',
                'activeRevisionId': _kRevV1,
                'activeRevisionNo': 1,
                'selectedRevision': <String, Object?>{
                  'revisionId': _kRevV1,
                  'revisionNo': 1,
                  'periodMonth': '2026-12',
                  'periodStartDay': '2026-12-01',
                  'periodEndDay': '2026-12-31',
                  'planLimit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                  'policy': 'SIGNAL',
                  'executionPolicy': 'BLOCKING_ESCALATE',
                  'authorPrincipalId': 'usr_cfo_01',
                  'basisRef': 'Декабрь v1',
                  'policyEpoch': 7,
                },
                'reserves': <String, Object?>{
                  'splitStatus': 'VERIFIED',
                  'requestReserved': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'executionReserved': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'executed': <String, Object?>{'minor': '6000000', 'currency': 'RUB'},
                },
              },
            },
          );
        }
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits/$_kLimitQ/history') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'schemaVersion': 1,
                'limitId': _kLimitQ,
                'currency': 'RUB',
                'activeRevisionId': _kRevV2,
                'activeRevisionNo': 2,
                'revisions': <Object?>[
                  <String, Object?>{
                    'revisionId': _kRevV2,
                    'revisionNo': 2,
                    'periodMonth': '2027-01',
                    'periodStartDay': '2027-01-01',
                    'periodEndDay': '2027-01-31',
                    'planLimit': <String, Object?>{'minor': '12000000', 'currency': 'RUB'},
                    'policy': 'BLOCKING_ESCALATE',
                    'executionPolicy': 'BLOCKING_ESCALATE',
                    'authorPrincipalId': 'usr_cfo_02',
                    'basisRef': 'Январь v2',
                    'policyEpoch': 7,
                    'attemptKey': 'att_http_v2',
                    'publishedAtMs': 1767225600000,
                  },
                ],
                'operations': const <Object?>[],
              },
            },
          );
        }
        if (method == 'POST' && path == '/api/v1/treasury/bdds-limits/publish') {
          if (publishStatus != 201) {
            return (
              statusCode: publishStatus,
              body: <String, Object?>{
                'code': 'aifina.treasury.budget_revision_conflict',
                'detail': 'Conflict',
              },
            );
          }
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{
                'revisionId': _kRevV2,
                'revisionNo': 2,
                'periodMonth': '2027-01',
                'periodStartDay': '2027-01-01',
                'periodEndDay': '2027-01-31',
                'planLimit': <String, Object?>{'minor': '12000000', 'currency': 'RUB'},
                'policy': 'BLOCKING_ESCALATE',
                'executionPolicy': 'BLOCKING_ESCALATE',
                'authorPrincipalId': 'usr_cfo_02',
                'basisRef': 'Январь v2',
                'policyEpoch': 7,
                'attemptKey': 'att_http_v2',
              },
            },
          );
        }
        if (method == 'GET' && path.startsWith('/api/v1/actions/')) {
          if (actionResultStatus != 200) {
            return (
              statusCode: actionResultStatus,
              body: <String, Object?>{
                'code': 'aifina.action.error',
                'detail': 'status=$actionResultStatus',
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': actionResultOrg,
              'result': actionResultMode,
              'effects': 1,
            },
          );
        }
        throw StateError('Unexpected request: $method $uri');
      },
    );

    final persona = HttpPersonaTransport(ws);
    String currentClientVersion = '1.0';
    final src = HttpBudgetPlanFactDataSource(
      persona,
      clientVersionProvider: () => currentClientVersion,
    );

    final limits = await src.listLimits(orgId: _kOrgA);
    expect(limits.single.limitId, _kLimitQ);
    expect(limits.single.currency, 'RUB');

    final snap = await src.loadPlanFact(
      orgId: _kOrgA,
      limitId: _kLimitQ,
      periodMonth: '2026-12',
    );
    expect(snap.factMinusPlan!.minorString, '-4000000');

    final published = await src.publishRevision(
      orgId: _kOrgA,
      request: BudgetPublishRequest(
        limitId: _kLimitQ,
        revisionId: 'brv_01J00000000000000000000002',
        operationId: 'bop_01J00000000000000000000002',
        directionId: _kDir,
        articleId: _kArt,
        periodMonth: '2027-01',
        periodStartDay: '2027-01-01',
        periodEndDay: '2027-01-31',
        limit: _rub('12000000'),
        policy: BudgetLimitPolicy.blockingEscalate,
        executionLimit: _rub('9000000'),
        executionPolicy: BudgetLimitPolicy.blockingEscalate,
        basisRef: 'Январь v2',
        expectedRevisionNo: 1,
        attemptKey: 'att_http_v2',
        policyEpoch: 7,
      ),
    );
    expect(published.revisionNo, 2);
    final pubReq = recorded.last;
    expect(pubReq.headers['Idempotency-Key'], 'att_http_v2');
    expect(pubReq.headers['X-Aifina-Client-Version'], '1.0');
    expect(pubReq.headers['AiFina-Version'], isNotEmpty);
    expect((jsonDecode(pubReq.body!) as Map<String, Object?>).containsKey('policyEpoch'), isFalse);

    // 200 accepted -> resolves revision from durable history.
    final found = await src.lookupByAttemptKey(
      orgId: _kOrgA,
      limitId: _kLimitQ,
      attemptKey: 'att_http_v2',
    );
    expect(found!.revisionNo, 2);
    expect(
      recorded.any(
        (r) =>
            r.uri.path == '/api/v1/actions/att_http_v2/result' &&
            r.uri.queryParameters['commandKey'] == kBudgetPublishCommandKey,
      ),
      isTrue,
    );

    // 200 unknown_outcome -> surfaces 503 pending (does not falsely report vanished).
    actionResultMode = 'unknown_outcome';
    await expectLater(
      src.lookupByAttemptKey(orgId: _kOrgA, limitId: _kLimitQ, attemptKey: 'att_http_v2'),
      throwsA(isA<BudgetPlanFactProblem>().having((p) => p.status, 'status', 503)),
    );

    // Cross-org action result -> 403 fail closed.
    actionResultMode = 'accepted';
    actionResultOrg = _kOrgB;
    await expectLater(
      src.lookupByAttemptKey(orgId: _kOrgA, limitId: _kLimitQ, attemptKey: 'att_http_v2'),
      throwsA(isA<BudgetPlanFactProblem>().having((p) => p.status, 'status', 403)),
    );

    // 403 & 426 from action_results fail closed without falling back to history.
    actionResultOrg = _kOrgA;
    for (final st in <int>[403, 426]) {
      actionResultStatus = st;
      final before = recorded.length;
      await expectLater(
        src.lookupByAttemptKey(orgId: _kOrgA, limitId: _kLimitQ, attemptKey: 'att_http_v2'),
        throwsA(isA<BudgetPlanFactProblem>().having((p) => p.status, 'status', st)),
      );
      expect(recorded.length, before + 1);
    }

    // 404 from action_results falls back to durable history (cross-device recovery).
    actionResultStatus = 404;
    final fromHistory = await src.lookupByAttemptKey(
      orgId: _kOrgA,
      limitId: _kLimitQ,
      attemptKey: 'att_http_v2',
    );
    expect(fromHistory!.revisionNo, 2);

    // 409 conflict on publish is mapped to BudgetPlanFactProblem(status: 409).
    publishStatus = 409;
    currentClientVersion = '0.9';
    await expectLater(
      src.publishRevision(
        orgId: _kOrgA,
        request: BudgetPublishRequest(
          limitId: _kLimitQ,
          revisionId: 'brv_01J00000000000000000000003',
          operationId: 'bop_01J00000000000000000000003',
          directionId: _kDir,
          articleId: _kArt,
          periodMonth: '2027-01',
          periodStartDay: '2027-01-01',
          periodEndDay: '2027-01-31',
          limit: _rub('13000000'),
          policy: BudgetLimitPolicy.signal,
          basisRef: 'Конфликт',
          expectedRevisionNo: 1,
          attemptKey: 'att_http_conflict',
        ),
      ),
      throwsA(isA<BudgetPlanFactProblem>().having((p) => p.status, 'status', 409)),
    );
    expect(recorded.last.headers['X-Aifina-Client-Version'], '0.9');
  });

  testWidgets('B47A-01 + B47A-02: AifinaApp wires HttpPersonaTransport and republishes v2 without allowedBudgetPeriods', (tester) async {
    final revisions = <Map<String, Object?>>[
      <String, Object?>{
        'revisionId': _kRevV1,
        'revisionNo': 1,
        'periodMonth': '2026-12',
        'periodStartDay': '2026-12-01',
        'periodEndDay': '2026-12-31',
        'planLimit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
        'executionLimit': <String, Object?>{'minor': '8000000', 'currency': 'RUB'},
        'policy': 'SIGNAL',
        'executionPolicy': 'BLOCKING_ESCALATE',
        'authorPrincipalId': 'usr_cfo_01',
        'basisRef': 'Декабрь v1',
        'policyEpoch': 7,
        'attemptKey': 'att_dec_v1',
        'publishedAtMs': 1764547200000,
      },
    ];
    Map<String, Object?>? lastPublishBody;

    final ws = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:8080'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        final path = uri.path;
        if (path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Организация А',
              'period': '2026-12',
              'permissionsVersion': 'p7',
              'destinations': <Object?>[
                <String, Object?>{
                  'role': 'cfo',
                  'title': 'Финдиректор',
                  'screenKey': 'studio.cfo_treasury',
                  'permissionsVersion': 'p7',
                  'navSections': <String>['treasury', 'bdds', 'approvals'],
                },
              ],
              'active': <String, Object?>{
                'role': 'cfo',
                'title': 'Финдиректор',
                'screenKey': 'studio.cfo_treasury',
                'permissionsVersion': 'p7',
                'navSections': <String>['treasury', 'bdds', 'approvals'],
              },
            },
          );
        }
        if (path.startsWith('/api/v1/ui/screens/')) {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Организация А',
              'role': 'cfo',
              'permissionsVersion': 'p7',
              'screen': <String, Object?>{
                'document': <String, Object?>{
                  'formKey': 'cfo_bdds',
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': <String, Object?>{
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': 'studio.cfo_bdds',
                    'title': 'Бюджет денег',
                    'root': <String, Object?>{
                      'component': 'AfPage',
                      'id': 'page_root',
                      'children': const <Object?>[],
                    },
                  },
                },
              },
            },
          );
        }
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <Object?>[
                <String, Object?>{
                  'id': _kLimitQ,
                  'directionId': _kDir,
                  'articleId': _kArt,
                  'periodMonth': '2026-12',
                  'policy': 'SIGNAL',
                  'limit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                },
              ],
            },
          );
        }
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits/$_kLimitQ/history') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'schemaVersion': 1,
                'limitId': _kLimitQ,
                'currency': 'RUB',
                'activeRevisionId': revisions.last['revisionId'],
                'activeRevisionNo': revisions.last['revisionNo'],
                'revisions': List<Object?>.from(revisions),
                'operations': const <Object?>[],
              },
            },
          );
        }
        if (method == 'GET' && path == '/api/v1/treasury/bdds-limits/$_kLimitQ/plan-fact') {
          final month = uri.queryParameters['periodMonth'] ?? '2026-12';
          final match = revisions.where((r) => r['periodMonth'] == month).toList();
          final sel = match.isNotEmpty ? match.last : null;
          final plan = sel == null ? null : sel['planLimit'] as Map<String, Object?>;
          final isDec = month == '2026-12';
          final factMinor = isDec ? '6000000' : '0';
          final diffMinor = plan == null
              ? null
              : (BigInt.parse(factMinor) - BigInt.parse(plan['minor'] as String)).toString();
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'schemaVersion': 1,
                'limitId': _kLimitQ,
                'periodMonth': month,
                'currency': 'RUB',
                'planStatus': sel == null ? 'no_plan' : 'published',
                'selectedRevision': sel,
                'activeRevisionId': revisions.last['revisionId'],
                'activeRevisionNo': revisions.last['revisionNo'],
                'reconciliationComplete': true,
                'factStatus': isDec ? 'confirmed' : 'confirmed_zero',
                'factBasis': isDec ? 'confirmed_bank_debit' : 'zero_confirmed_expense',
                'plan': plan,
                'fact': <String, Object?>{'minor': factMinor, 'currency': 'RUB'},
                'factMinusPlan': diffMinor == null
                    ? null
                    : <String, Object?>{'minor': diffMinor, 'currency': 'RUB'},
                'varianceSign': diffMinor == null
                    ? null
                    : (BigInt.parse(diffMinor) < BigInt.zero ? 'under_plan' : 'on_plan'),
                'reserves': <String, Object?>{
                  'splitStatus': 'VERIFIED',
                  'requestReserved': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'executionReserved': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'executed': <String, Object?>{'minor': factMinor, 'currency': 'RUB'},
                },
              },
            },
          );
        }
        if (method == 'POST' && path == '/api/v1/treasury/bdds-limits/publish') {
          lastPublishBody = (jsonDecode(bodyJson!) as Map<String, Object?>);
          final nextNo = revisions.length + 1;
          final created = <String, Object?>{
            'revisionId': lastPublishBody!['revisionId'],
            'revisionNo': nextNo,
            'periodMonth': lastPublishBody!['periodMonth'],
            'periodStartDay': lastPublishBody!['periodStartDay'],
            'periodEndDay': lastPublishBody!['periodEndDay'],
            'planLimit': lastPublishBody!['limit'],
            'executionLimit': lastPublishBody!['executionLimit'],
            'policy': lastPublishBody!['policy'],
            'executionPolicy': lastPublishBody!['executionPolicy'],
            'authorPrincipalId': 'usr_cfo_02',
            'basisRef': lastPublishBody!['basisRef'],
            'policyEpoch': 7,
            'attemptKey': lastPublishBody!['attemptKey'],
            'publishedAtMs': 1767225600000,
          };
          revisions.add(created);
          return (statusCode: 201, body: <String, Object?>{'data': created});
        }
        throw StateError('Unexpected request: $method $uri');
      },
    );

    final initialSchema = UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'ledger.manual_memo',
      'title': 'Мемо',
      'root': <String, Object?>{
        'component': 'AfPage',
        'id': 'root',
        'children': const <Object?>[],
      },
    });
    final session = BootstrappedAifinaClient(
      orgId: _kOrgA,
      transport: ws,
      initialSchema: initialSchema,
      personaTransport: HttpPersonaTransport(ws),
      writeMode: 'CLOUD',
    );

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    // Notice: NO budgetPlanFactSource injection and NO allowedBudgetPeriods prefill!
    await tester.pumpWidget(
      AfAppRoot(
        home: AifinaApp(
          session: session,
          initialSection: 'bdds',
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Derived live HTTP adapter loaded December v1 variance (-40 000,00 ₽).
    expect(find.byKey(const ValueKey('budget_plan_fact_root')), findsOneWidget);
    expect(find.textContaining('−40 000,00 ₽'), findsOneWidget);

    // Open History tab: form is hidden by default on published December, explicit button is visible.
    await tester.tap(find.byKey(const ValueKey('budget_tab_history')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_publish_form')), findsNothing);
    expect(find.byKey(const ValueKey('budget_open_publish_form_btn')), findsOneWidget);

    // Open publish form explicitly, enter target period 2027-01, plan, basis, and both policies.
    await tester.tap(find.byKey(const ValueKey('budget_open_publish_form_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_publish_form')), findsOneWidget);

    await tester.enterText(find.byKey(const ValueKey('budget_publish_period_field')), '2027-01');
    await tester.enterText(find.byKey(const ValueKey('budget_publish_plan_field')), '12000000');
    await tester.enterText(find.byKey(const ValueKey('budget_publish_basis_field')), 'Январь v2');
    await tester.tap(find.byKey(const ValueKey('budget_policy_blocking_btn')));
    await tester.enterText(find.byKey(const ValueKey('budget_publish_exec_minor_field')), '9000000');
    await tester.ensureVisible(find.byKey(const ValueKey('budget_exec_policy_blocking_btn')));
    await tester.tap(find.byKey(const ValueKey('budget_exec_policy_blocking_btn')));
    await tester.pumpAndSettle();

    await tester.ensureVisible(find.byKey(const ValueKey('budget_publish_submit_btn')));
    await tester.tap(find.byKey(const ValueKey('budget_publish_submit_btn')));
    await tester.pumpAndSettle();

    // Verify exact live wire payload (brv_/bop_ ULIDs, period boundaries, both policies).
    expect(lastPublishBody, isNotNull);
    final revId = lastPublishBody!['revisionId'] as String;
    final opId = lastPublishBody!['operationId'] as String;
    expect(revId, matches(RegExp(r'^brv_[0-9A-HJKMNP-TV-Z]{26}$')));
    expect(opId, matches(RegExp(r'^bop_[0-9A-HJKMNP-TV-Z]{26}$')));
    expect(lastPublishBody!['periodMonth'], '2027-01');
    expect(lastPublishBody!['periodStartDay'], '2027-01-01');
    expect(lastPublishBody!['periodEndDay'], '2027-01-31');
    expect(lastPublishBody!['policy'], 'BLOCKING_ESCALATE');
    expect(lastPublishBody!['executionPolicy'], 'BLOCKING_ESCALATE');
    expect(lastPublishBody!['executionLimit'], <String, Object?>{'minor': '9000000', 'currency': 'RUB'});
    expect(lastPublishBody!['expectedRevisionNo'], 1);
    expect(lastPublishBody!.containsKey('policyEpoch'), isFalse);

    // Form closes after successful publish.
    expect(find.byKey(const ValueKey('budget_publish_form')), findsNothing);

    // Returning to December v1 does NOT reopen the publish form and preserves -40 000,00 ₽.
    await tester.tap(find.byKey(const ValueKey('budget_period_2026-12')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('budget_publish_form')), findsNothing);
    expect(find.byKey(const ValueKey('budget_open_publish_form_btn')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('budget_tab_plan_fact')));
    await tester.pumpAndSettle();
    expect(find.textContaining('−40 000,00 ₽'), findsOneWidget);
  });
}
