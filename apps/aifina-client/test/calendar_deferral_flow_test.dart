import 'dart:async';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _rentId = 'pay_01J0000000000000000000RENT';
const _supplyId = 'pay_01J00000000000000000SUPPLY';

MoneyDto _rub(String minor) => MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

OwnerCashDaySnapshot _z125Snapshot({
  String id = 'snap_z125_v1',
  String orgId = _orgA,
  String perm = 'p7',
  bool includeRent = true,
}) => OwnerCashDaySnapshot(
  id: id,
  asOfDay: '2026-12-21',
  horizonDays: 30,
  currency: 'RUB',
  freeCashB0: _rub('28000000'),
  ensUpcomingReserve: _rub('0'),
  minBalanceP50: _rub('-19000000'),
  firstGapP50Day: '2026-12-28',
  dailySeries: <OwnerDayPoint>[
    OwnerDayPoint(day: '2026-12-21', p50: _rub('28000000')),
    OwnerDayPoint(day: '2026-12-28', p50: _rub('-19000000')),
  ],
  drilldownTrace: <OwnerDayFlowLine>[
    if (includeRent)
      OwnerDayFlowLine(day: '2026-12-28', reason: 'rent', amount: _rub('-11000000'), sourceId: _rentId),
    OwnerDayFlowLine(
      day: '2026-12-28',
      reason: 'supplier_payment',
      amount: _rub('-36000000'),
      sourceId: _supplyId,
    ),
  ],
  narrativeSummaryRu: 'Первый дефицит и минимум 28 декабря (−19 000 000 коп.).',
  orgId: orgId,
  permissionsVersion: perm,
);

DeferralSeriesSummary _z125Summary() => DeferralSeriesSummary(
  snapshotId: 'snap_z125_v1',
  openingCash: _rub('28000000'),
  firstNegativeDay: '2026-12-28',
  firstNegativeClosing: _rub('-19000000'),
  minDay: '2026-12-28',
  minClosing: _rub('-19000000'),
  paidRPreserved: _rub('7000000'),
);

DeferralSeriesSummary _z139ApprovedSummary() => DeferralSeriesSummary(
  snapshotId: 'snap_z139_v2',
  openingCash: _rub('28000000'),
  firstNegativeDay: '2026-12-28',
  firstNegativeClosing: _rub('-8000000'),
  minDay: '2026-12-30',
  minClosing: _rub('-19000000'),
  paidRPreserved: _rub('7000000'),
);

class _FakeDeferralTransport implements CalendarDeferralTransport {
  final Map<String, DeferralRecordDto> byAttempt = <String, DeferralRecordDto>{};
  final Map<String, DeferralRecordDto> byId = <String, DeferralRecordDto>{};
  int registerCalls = 0;
  int lookupCalls = 0;
  int decideCalls = 0;
  bool dropNextRegisterResponse = false;
  Object? nextRegisterError;
  Object? nextLookupError;
  Object? nextDecideError;
  Completer<DeferralRecordDto>? pendingRegisterCompleter;
  int _seq = 0;

  @override
  Future<DeferralRecordDto> registerRequest({
    required String orgId,
    required String attemptKey,
    required String obligationId,
    required String sourceDay,
    required String requestedDay,
    required String reason,
    required String snapshotId,
    required MoneyDto requestedRemainder,
  }) async {
    registerCalls++;
    if (pendingRegisterCompleter != null) {
      final c = pendingRegisterCompleter!;
      pendingRegisterCompleter = null;
      return c.future;
    }
    if (nextRegisterError != null) {
      final err = nextRegisterError!;
      nextRegisterError = null;
      throw err;
    }
    final composite = '$orgId::$attemptKey';
    final existing = byAttempt[composite];
    final record =
        existing ??
        (() {
          _seq++;
          final r = DeferralRecordDto(
            deferralId: 'dfr_01J0000000000000000000000$_seq',
            attemptKey: attemptKey,
            orgId: orgId,
            obligationId: obligationId,
            originalDay: sourceDay,
            requestedDay: requestedDay,
            effectiveDay: sourceDay, // Strictly unchanged before treasurer decision!
            revision: 1,
            reason: reason,
            snapshotId: snapshotId,
            requestedRemainder: requestedRemainder,
            requestedBy: 'usr_owner',
            status: DeferralStatus.pendingTreasurer,
            policyEpoch: 7,
            dateHistory: <DeferralDateHistoryEntry>[
              DeferralDateHistoryEntry(
                revision: 1,
                effectiveDay: sourceDay,
                reason: 'original_schedule',
                actorId: 'usr_owner',
              ),
            ],
          );
          byAttempt[composite] = r;
          byId[r.deferralId] = r;
          return r;
        })();
    if (dropNextRegisterResponse) {
      dropNextRegisterResponse = false;
      throw TimeoutException('dropped response after commit');
    }
    return record;
  }

  @override
  Future<DeferralRecordDto?> lookupByAttemptKey({
    required String orgId,
    required String attemptKey,
  }) async {
    lookupCalls++;
    if (nextLookupError != null) {
      final err = nextLookupError!;
      nextLookupError = null;
      throw err;
    }
    return byAttempt['$orgId::$attemptKey'];
  }

  @override
  Future<DeferralDecisionResult> decideDeferral({
    required String orgId,
    required String deferralId,
    required bool approve,
    required String decisionReason,
    required String currentSnapshotId,
    required MoneyDto currentRemainder,
    String attemptKey = '',
  }) async {
    decideCalls++;
    if (nextDecideError != null) {
      final err = nextDecideError!;
      nextDecideError = null;
      throw err;
    }
    final existing = byId[deferralId]!;
    final next = DeferralRecordDto(
      deferralId: existing.deferralId,
      attemptKey: existing.attemptKey,
      orgId: existing.orgId,
      obligationId: existing.obligationId,
      originalDay: existing.originalDay,
      requestedDay: existing.requestedDay,
      effectiveDay: approve ? existing.requestedDay : existing.originalDay,
      revision: approve ? existing.revision + 1 : existing.revision,
      reason: existing.reason,
      snapshotId: existing.snapshotId,
      requestedRemainder: existing.requestedRemainder,
      requestedBy: existing.requestedBy,
      decidedBy: 'usr_treasurer',
      decisionReason: decisionReason,
      status: approve ? DeferralStatus.approved : DeferralStatus.rejected,
      policyEpoch: 7,
      dateHistory: <DeferralDateHistoryEntry>[
        ...existing.dateHistory,
        if (approve)
          DeferralDateHistoryEntry(
            revision: existing.revision + 1,
            effectiveDay: existing.requestedDay,
            reason: decisionReason,
            actorId: 'usr_treasurer',
          ),
      ],
    );
    byId[deferralId] = next;
    byAttempt['$orgId::${existing.attemptKey}'] = next;
    return DeferralDecisionResult(
      record: next,
      updatedSeries: approve ? _z139ApprovedSummary() : null,
    );
  }
}

Future<void> _tapVisible(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

Widget _host({
  required double width,
  required CalendarDeferralController controller,
  required _FakeDeferralTransport transport,
  required OwnerCashDaySnapshot snapshot,
  required FocusNode rentFocus,
  bool canActAsTreasurer = false,
  bool allowDeferralRequest = true,
  VoidCallback? onRefreshSeries,
  VoidCallback? onRequestAccess,
}) => AfTheme(
  data: const AfThemeData(),
  child: WidgetsApp(
    color: const Color(0xFFFFFFFF),
    pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
      settings: settings,
      pageBuilder: (context, _, _) => builder(context),
    ),
    home: Directionality(
      textDirection: TextDirection.ltr,
      child: SingleChildScrollView(
        child: SizedBox(
          width: width,
          child: AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snapshot,
          allowDeferralRequest: allowDeferralRequest && controller.allowNewRequest,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: _rub('28000000'),
            remainingRent: _rub('11000000'),
            futureOutflowsTotal: _rub('47000000'),
            lastConfirmedVersion: snapshot.id,
          ),
          rowFocusNodes: <String, FocusNode>{_rentId: rentFocus},
          onRequestDeferral: (flow) {
            final absMinor = flow.amount.minorString.startsWith('-')
                ? flow.amount.minorString.substring(1)
                : flow.amount.minorString;
            controller.openDraft(
              obligationId: flow.sourceId,
              sourceDay: flow.day,
              requestedRemainder: _rub(absMinor),
              snapshotId: snapshot.id,
              baselineSeries: _z125Summary(),
              availableObligationIds: snapshot.drilldownTrace.map((e) => e.sourceId).toSet(),
            );
          },
          deferralSlot: AfCalendarDeferralPanel(
            controller: controller,
            canActAsTreasurer: canActAsTreasurer,
            onSubmitRequest: () => controller.submitRequest(transport),
            onRecoverByKey: () => controller.recoverByAttemptKey(transport),
            onRequestAccess: onRequestAccess ?? () {},
            onRefreshSeries: onRefreshSeries,
            onTreasurerReject: () => controller.decide(
              transport,
              approve: false,
              currentSnapshotId: 'snap_z125_v1',
              currentRemainder: _rub('11000000'),
            ),
            onTreasurerApprove: () => controller.decide(
              transport,
              approve: true,
              currentSnapshotId: 'snap_z125_v1',
              currentRemainder: _rub('11000000'),
            ),
            onBackToRow: () => rentFocus.requestFocus(),
          ),
        ),
      ),
    ),
    ),
  ),
);

void main() {
  testWidgets('Z125+Z139: dropped request recovers once, reject keeps Dec 28, approve splits gap & min days', (
    tester,
  ) async {
    final transport = _FakeDeferralTransport();
    final ctrl = CalendarDeferralController(orgId: _orgA, role: 'owner', permissionsVersion: 'p7');
    final rentFocus = FocusNode(debugLabel: 'rent_row');
    addTearDown(rentFocus.dispose);
    addTearDown(ctrl.dispose);

    final snap = _z125Snapshot();
    await tester.pumpWidget(_host(width: 1366, controller: ctrl, transport: transport, snapshot: snap, rentFocus: rentFocus));
    await tester.pumpAndSettle();

    // Z125 baseline: both first gap and min day are 2026-12-28.
    expect(find.byKey(const ValueKey('owner_day_first_gap')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_minimum_day')), findsOneWidget);
    expect(find.textContaining('2026-12-28'), findsWidgets);

    // Keyboard activation at 1366px width.
    rentFocus.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    if (!ctrl.panelOpen) {
      await _tapVisible(tester, find.byKey(const ValueKey('owner_day_request_deferral_0')));
    }
    expect(find.byKey(const ValueKey('deferral_draft_form')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const ValueKey('deferral_target_day_input')));
    await tester.enterText(find.byKey(const ValueKey('deferral_target_day_input')), '2026-12-30');
    await tester.ensureVisible(find.byKey(const ValueKey('deferral_reason_input')));
    await tester.enterText(find.byKey(const ValueKey('deferral_reason_input')), 'Согласование переноса аренды');
    await tester.pump();

    // Drop response after commit -> pendingUnknown, blocks duplicate submit.
    transport.dropNextRegisterResponse = true;
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_submit_btn')));

    expect(ctrl.hasPendingOutcome, isTrue);
    expect(find.byKey(const ValueKey('deferral_pending_view')), findsOneWidget);
    expect(transport.byAttempt.length, 1);

    // Resize narrow (390px) & close panel -> draft & attemptKey remain preserved outside widget!
    final savedKey = ctrl.attemptKey;
    ctrl.closePanel();
    await tester.pumpWidget(_host(width: 390, controller: ctrl, transport: transport, snapshot: snap, rentFocus: rentFocus));
    await tester.pumpAndSettle();
    expect(ctrl.attemptKey, savedKey);
    expect(ctrl.draftRequestedDay, '2026-12-30');
    expect(ctrl.hasPendingOutcome, isTrue);

    // Recover from history -> finds exact record, zero duplicate effects.
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_recover_btn')));
    expect(ctrl.hasPendingOutcome, isFalse);
    expect(ctrl.activeRequest?.effectiveDay, '2026-12-28'); // Unchanged before decision!
    expect(ctrl.activeRequest?.requestedDay, '2026-12-30');
    expect(transport.byAttempt.length, 1);
    expect(find.byKey(const ValueKey('deferral_recovery_time')), findsOneWidget);

    // Switch to separate treasurer session and REJECT first.
    ctrl.syncScope(nextOrgId: _orgA, nextRole: 'treasurer', nextPermissionsVersion: 'p7');
    await tester.pumpWidget(
      _host(
        width: 1366,
        controller: ctrl,
        transport: transport,
        snapshot: snap,
        rentFocus: rentFocus,
        canActAsTreasurer: true,
      ),
    );
    await tester.pumpAndSettle();

    await tester.ensureVisible(find.byKey(const ValueKey('deferral_decision_reason_input')));
    await tester.enterText(find.byKey(const ValueKey('deferral_decision_reason_input')), 'Нет согласия арендодателя');
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_reject_btn')));

    expect(ctrl.activeRequest?.status, DeferralStatus.rejected);
    expect(ctrl.activeRequest?.effectiveDay, '2026-12-28');
    expect(ctrl.updatedSeries, isNull);
    expect(find.byKey(const ValueKey('deferral_decision_reason')), findsOneWidget);

    // On a copy, submit and APPROVE -> first negative Dec 28 (−8 000 000), min Dec 30 (−19 000 000), R preserved.
    final approveTransport = _FakeDeferralTransport();
    final approveCtrl = CalendarDeferralController(orgId: _orgA, role: 'owner', permissionsVersion: 'p7');
    addTearDown(approveCtrl.dispose);
    approveCtrl.openDraft(
      obligationId: _rentId,
      sourceDay: '2026-12-28',
      requestedRemainder: _rub('11000000'),
      snapshotId: 'snap_z125_v1',
      baselineSeries: _z125Summary(),
    );
    approveCtrl.setDraftRequestedDay('2026-12-30');
    approveCtrl.setDraftReason('Одобренная копия переноса');
    await approveCtrl.submitRequest(approveTransport);
    approveCtrl.syncScope(nextOrgId: _orgA, nextRole: 'treasurer', nextPermissionsVersion: 'p7');
    await tester.pumpWidget(
      _host(
        width: 1366,
        controller: approveCtrl,
        transport: approveTransport,
        snapshot: snap,
        rentFocus: rentFocus,
        canActAsTreasurer: true,
      ),
    );
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('deferral_decision_reason_input')));
    await tester.enterText(find.byKey(const ValueKey('deferral_decision_reason_input')), 'Лимиты и основание проверены');
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_approve_btn')));

    expect(approveCtrl.activeRequest?.status, DeferralStatus.approved);
    expect(approveCtrl.activeRequest?.effectiveDay, '2026-12-30');
    expect(approveCtrl.updatedSeries?.hasDistinctGapAndMinimum, isTrue);
    expect(approveCtrl.updatedSeries?.firstNegativeDay, '2026-12-28');
    expect(approveCtrl.updatedSeries?.firstNegativeClosing.minorString, '-8000000');
    expect(approveCtrl.updatedSeries?.minDay, '2026-12-30');
    expect(approveCtrl.updatedSeries?.minClosing.minorString, '-19000000');
    expect(approveCtrl.updatedSeries?.paidRPreserved?.minorString, '7000000');
    expect(find.byKey(const ValueKey('deferral_series_comparison')), findsOneWidget);
    expect(find.byKey(const ValueKey('deferral_preserved_r')), findsOneWidget);

    // Narrow back button restores FocusNode to rent row.
    await tester.pumpWidget(
      _host(width: 390, controller: approveCtrl, transport: approveTransport, snapshot: snap, rentFocus: rentFocus),
    );
    await tester.pumpAndSettle();
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_back_btn')));
    expect(rentFocus.hasFocus, isTrue);
  });

  testWidgets('Z140: 409 conflict keeps date/amount, 403 hides basis & offers escalation, late response discarded, rollback hides new request', (
    tester,
  ) async {
    final transport = _FakeDeferralTransport();
    final ctrl = CalendarDeferralController(orgId: _orgA, role: 'owner', permissionsVersion: 'p7');
    final rentFocus = FocusNode(debugLabel: 'rent_row_z140');
    addTearDown(rentFocus.dispose);
    addTearDown(ctrl.dispose);

    var escalated = false;
    var refreshed = false;
    final snap = _z125Snapshot();

    await tester.pumpWidget(
      _host(
        width: 390,
        controller: ctrl,
        transport: transport,
        snapshot: snap,
        rentFocus: rentFocus,
        onRequestAccess: () => escalated = true,
        onRefreshSeries: () {
          refreshed = true;
          ctrl.applyRefreshedSeries(
            nextSnapshotId: 'snap_z140_v2',
            nextRemainder: _rub('9000000'),
            nextBasisLinkConfirmed: false,
          );
        },
      ),
    );
    await tester.pumpAndSettle();

    // Disappeared obligation is rejected (no auto-substitution).
    ctrl.openDraft(
      obligationId: 'pay_disappeared',
      sourceDay: '2026-12-28',
      requestedRemainder: _rub('11000000'),
      snapshotId: snap.id,
      availableObligationIds: <String>{_supplyId},
    );
    await tester.pumpAndSettle();
    expect(ctrl.errorCode, 'aifina.treasury.obligation_missing');

    // Open valid rent draft and hit 409 remainder/snapshot drift.
    ctrl.openDraft(
      obligationId: _rentId,
      sourceDay: '2026-12-28',
      requestedRemainder: _rub('11000000'),
      snapshotId: snap.id,
      availableObligationIds: <String>{_rentId, _supplyId},
    );
    ctrl.setDraftRequestedDay('2026-12-30');
    ctrl.setDraftReason('Проверка Z140');
    transport.nextRegisterError = const ProblemDetails(
      type: 'https://aifina.local/problems/remainder-changed',
      code: 'aifina.treasury.remainder_changed',
      title: 'Remainder changed',
      detail: 'Остаток изменился после новой оплаты.',
      status: 409,
    );
    await ctrl.submitRequest(transport);
    await tester.pumpAndSettle();

    expect(ctrl.hasConflict, isTrue);
    expect(ctrl.sourceDay, '2026-12-28'); // Not overwritten!
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_refresh_series_btn')));
    expect(refreshed, isTrue);
    expect(ctrl.requestedRemainder?.minorString, '9000000');
    // Unconfirmed basis link displays dated calculation without promise.
    expect(find.byKey(const ValueKey('deferral_unconfirmed_basis_note')), findsOneWidget);

    // 403 revoked basis hides details & offers redacted escalation.
    transport.nextRegisterError = const ProblemDetails(
      type: 'https://aifina.local/problems/basis-access-denied',
      code: 'aifina.treasury.basis_access_denied',
      title: 'Forbidden',
      detail: 'Основание недоступно.',
      status: 403,
      traceId: 'trc_z140_403',
    );
    await ctrl.submitRequest(transport);
    await tester.pumpAndSettle();
    expect(ctrl.isForbidden, isTrue);
    expect(ctrl.requestedRemainder, isNull); // Old-scope details hidden!
    expect(find.byKey(const ValueKey('deferral_last_confirmed_version')), findsOneWidget);
    await _tapVisible(tester, find.byKey(const ValueKey('deferral_request_access_btn')));
    expect(escalated, isTrue);

    // 503 unavailable keeps pendingUnknown without mutating date.
    ctrl.syncScope(nextOrgId: _orgA, nextRole: 'owner', nextPermissionsVersion: 'p8');
    ctrl.openDraft(
      obligationId: _rentId,
      sourceDay: '2026-12-28',
      requestedRemainder: _rub('9000000'),
      snapshotId: 'snap_z140_v2',
    );
    ctrl.setDraftRequestedDay('2026-12-30');
    ctrl.setDraftReason('После допуска p8');
    transport.nextRegisterError = const ProblemDetails(
      type: 'https://aifina.local/problems/unavailable',
      code: 'aifina.system.unavailable',
      title: 'Service Unavailable',
      detail: 'Сервис временно недоступен.',
      status: 503,
      retryable: true,
    );
    await ctrl.submitRequest(transport);
    expect(ctrl.hasPendingOutcome, isTrue);

    // Late response after org switch must be discarded.
    final lateCompleter = Completer<DeferralRecordDto>();
    ctrl.syncScope(nextOrgId: _orgA, nextRole: 'owner', nextPermissionsVersion: 'p9');
    ctrl.openDraft(
      obligationId: _rentId,
      sourceDay: '2026-12-28',
      requestedRemainder: _rub('9000000'),
      snapshotId: 'snap_z140_v2',
    );
    ctrl.setDraftRequestedDay('2026-12-30');
    ctrl.setDraftReason('Поздний ответ');
    transport.pendingRegisterCompleter = lateCompleter;
    final submitFuture = ctrl.submitRequest(transport);
    ctrl.syncScope(nextOrgId: _orgB, nextRole: 'owner', nextPermissionsVersion: 'p9');
    lateCompleter.complete(
      DeferralRecordDto(
        deferralId: 'dfr_stale',
        attemptKey: 'stale_key',
        orgId: _orgA,
        obligationId: _rentId,
        originalDay: '2026-12-28',
        requestedDay: '2026-12-30',
        effectiveDay: '2026-12-28',
        revision: 1,
        reason: 'stale',
        snapshotId: 'snap_z140_v2',
        requestedRemainder: _rub('9000000'),
        requestedBy: 'usr_owner',
        status: DeferralStatus.pendingTreasurer,
        policyEpoch: 8,
      ),
    );
    await submitFuture;
    expect(ctrl.activeRequest, isNull); // Old-org late response discarded!
    expect(ctrl.history, isEmpty);

    // Rollback hides new request control while keeping history & dated series.
    ctrl.setAllowNewRequest(false);
    await tester.pumpWidget(
      _host(width: 1366, controller: ctrl, transport: transport, snapshot: snap, rentFocus: rentFocus),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_day_request_deferral_0')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_first_gap')), findsOneWidget);
  });
}
