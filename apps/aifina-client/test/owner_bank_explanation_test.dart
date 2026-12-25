import 'package:aifina_client/src/cockpit/af_owner_cockpit_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

MoneyDto rub(String minor) => MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

OwnerCashDaySnapshot makeSnapshot({
  required String id,
  required String asOfDay,
  required String startMinor,
  required String minMinor,
  required String firstGapDay,
  required List<OwnerDayPoint> series,
  required List<OwnerDayFlowLine> trace,
  String permissionsVersion = 'perm-v1',
  String orgId = 'org_01JTEST0000000000000000001',
}) {
  return OwnerCashDaySnapshot(
    id: id,
    asOfDay: asOfDay,
    horizonDays: 30,
    currency: 'RUB',
    freeCashB0: rub(startMinor),
    ensUpcomingReserve: rub('0'),
    minBalanceP50: rub(minMinor),
    firstGapP50Day: firstGapDay,
    dailySeries: series,
    drilldownTrace: trace,
    narrativeSummaryRu: 'Синтетический сценарий сверки.',
    orgId: orgId,
    permissionsVersion: permissionsVersion,
  );
}

Widget wrap(Widget child, {double width = 900}) {
  return Directionality(
    textDirection: TextDirection.ltr,
    child: AfTheme(
      data: const AfThemeData(),
      child: SingleChildScrollView(
        child: SizedBox(width: width, child: child),
      ),
    ),
  );
}

void main() {
  testWidgets('reconciliation variance warns until book matches bank (Z120)', (tester) async {
    final snap = makeSnapshot(
      id: 'snap_z120_v1',
      asOfDay: '2026-12-21',
      startMinor: '28000000',
      minMinor: '-19000000',
      firstGapDay: '2026-12-28',
      series: [OwnerDayPoint(day: '2026-12-28', p50: rub('-19000000'))],
      trace: const [],
    );

    await tester.pumpWidget(
      wrap(
        AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snap,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: rub('28000000'),
            bookClosing: rub('35000000'),
            movementVariance: rub('0'),
            bookVariance: rub('-7000000'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsOneWidget);
    expect(find.textContaining('280'), findsWidgets);
    expect(find.textContaining('350'), findsWidgets);

    // After separate accounting check updates GL book to 28000000, variance clears.
    await tester.pumpWidget(
      wrap(
        AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snap,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: rub('28000000'),
            bookClosing: rub('28000000'),
            movementVariance: rub('0'),
            bookVariance: rub('0'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsNothing);
  });

  testWidgets('movement variance and continuity gap block confident forecast (Z121)', (tester) async {
    final snap = makeSnapshot(
      id: 'snap_z121_v1',
      asOfDay: '2026-12-21',
      startMinor: '28000001',
      minMinor: '-18999999',
      firstGapDay: '2026-12-28',
      series: [OwnerDayPoint(day: '2026-12-28', p50: rub('-18999999'))],
      trace: const [],
    );

    await tester.pumpWidget(
      wrap(
        AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snap,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: rub('28000001'),
            bookClosing: rub('28000001'),
            movementVariance: rub('-1'),
            bookVariance: rub('0'),
            continuityGapMessage: '2026-12-21: закрытие 28000001, открытие 2026-12-22 отсутствует',
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('owner_day_continuity_gap')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsOneWidget);
  });

  testWidgets('Z125 breakdown distinguishes R rent and future outflows with exact minimum', (tester) async {
    final snap = makeSnapshot(
      id: 'snap_z125_v2',
      asOfDay: '2026-12-21',
      startMinor: '28000000',
      minMinor: '-19000000',
      firstGapDay: '2026-12-28',
      series: [
        OwnerDayPoint(day: '2026-12-21', p50: rub('28000000')),
        OwnerDayPoint(day: '2026-12-28', p50: rub('-19000000')),
      ],
      trace: [
        OwnerDayFlowLine(day: '2026-12-28', reason: 'rent', amount: rub('-11000000'), sourceId: 'doc_r_rent'),
        OwnerDayFlowLine(
          day: '2026-12-28',
          reason: 'supplier_payment',
          amount: rub('-36000000'),
          sourceId: 'doc_sup_36',
        ),
      ],
    );

    OwnerDayFlowLine? opened;
    await tester.pumpWidget(
      wrap(
        AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snap,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: rub('28000000'),
            restrictedAmount: rub('0'),
            remainingRent: rub('11000000'),
            futureOutflowsTotal: rub('47000000'),
            lastConfirmedVersion: 'snap_z125_v2',
          ),
          onOpenBasis: (flow) => opened = flow,
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('owner_day_first_gap')), findsOneWidget);
    expect(find.textContaining('2026-12-28'), findsWidgets);
    expect(find.byKey(const ValueKey('owner_day_remaining_rent')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_future_outflows')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_1')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('owner_day_open_basis_0')));
    expect(opened?.sourceId, 'doc_r_rent');

    // Rollback mode hides detailed lines while keeping permitted summary with date.
    await tester.pumpWidget(
      wrap(
        AfOwnerDayPaymentsView(
          selectedDay: '2026-12-28',
          snapshot: snap,
          showBreakdown: false,
          reconciliationBasis: OwnerBankReconciliationBasis(
            bankClosing: rub('28000000'),
            remainingRent: rub('11000000'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_day_rollback_summary')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_remaining_rent')), findsNothing);
  });

  testWidgets('Z126 scenarios keep E9-part, E9-full and E7 distinct', (tester) async {
    for (final (id, start, gapDay, minVal) in [
      ('snap_e9_part', '35000000', '2026-12-28', '-12000000'),
      ('snap_e9_full', '24000000', '2026-12-28', '-12000000'),
      ('snap_e7', '28000000', '2026-12-26', '-12000000'),
    ]) {
      final snap = makeSnapshot(
        id: id,
        asOfDay: '2026-12-21',
        startMinor: start,
        minMinor: minVal,
        firstGapDay: gapDay,
        series: [
          OwnerDayPoint(day: '2026-12-26', p50: rub('-2000000')),
          OwnerDayPoint(day: '2026-12-28', p50: rub(minVal)),
        ],
        trace: const [],
      );
      await tester.pumpWidget(wrap(AfOwnerDayPaymentsView(selectedDay: gapDay, snapshot: snap)));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsOneWidget);
      expect(find.textContaining(id), findsOneWidget);
      expect(find.textContaining(gapDay), findsWidgets);
    }
  });

  testWidgets('Z128 revocation hides basis, keeps confirmed version, offers access request, preserves day across resize & restores focus', (tester) async {
    final dayFocus = FocusNode(debugLabel: 'selected_day_trigger');
    addTearDown(dayFocus.dispose);
    var requestedAccess = false;
    final snap = makeSnapshot(
      id: 'snap_z128_v2',
      asOfDay: '2026-12-21',
      startMinor: '28000000',
      minMinor: '-19000000',
      firstGapDay: '2026-12-28',
      series: [OwnerDayPoint(day: '2026-12-28', p50: rub('-19000000'))],
      trace: [OwnerDayFlowLine(day: '2026-12-28', reason: 'rent', amount: rub('-11000000'), sourceId: 'secret_doc_r')],
    );

    // Out-of-order / mismatched snapshot version rejected fail-closed.
    expect(
      snap.validateMatches(
        expectedOrgId: 'org_01JTEST0000000000000000001',
        expectedSnapshotId: 'snap_z128_v3',
        expectedAsOfDay: '2026-12-21',
        expectedCurrency: 'RUB',
        expectedPermissionsVersion: 'perm-v1',
        expectedHorizonDays: 30,
      ),
      isNotNull,
    );

    // Access revoked: zero basis IDs, zero amounts, last confirmed version visible, request access offered.
    await tester.pumpWidget(
      wrap(
        Column(
          children: [
            AfButton(
              key: const ValueKey('day_trigger_btn'),
              focusNode: dayFocus,
              onPressed: () {},
              child: const Text('28 декабря'),
            ),
            AfOwnerDayPaymentsView(
              selectedDay: '2026-12-28',
              snapshot: snap,
              authDenied: true,
              lastConfirmedVersion: 'snap_z128_v1',
              reconciliationBasis: OwnerBankReconciliationBasis(
                bankClosing: rub('28000000'),
                remainingRent: rub('11000000'),
              ),
              onRequestAccess: () => requestedAccess = true,
              onBackToSignal: () => dayFocus.requestFocus(),
            ),
          ],
        ),
        width: 360,
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_bank_closing')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_remaining_rent')), findsNothing);
    expect(find.textContaining('secret_doc_r'), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_last_confirmed_version')), findsOneWidget);
    expect(find.textContaining('snap_z128_v1'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('owner_day_request_access_btn')));
    expect(requestedAccess, isTrue);

    // Resize narrow -> wide keeps selectedDay and restores focus on back.
    await tester.pumpWidget(
      wrap(
        Column(
          children: [
            AfButton(
              key: const ValueKey('day_trigger_btn'),
              focusNode: dayFocus,
              onPressed: () {},
              child: const Text('28 декабря'),
            ),
            AfOwnerDayPaymentsView(
              selectedDay: '2026-12-28',
              snapshot: snap,
              authDenied: true,
              lastConfirmedVersion: 'snap_z128_v1',
              onBackToSignal: () => dayFocus.requestFocus(),
            ),
          ],
        ),
        width: 1024,
      ),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('2026-12-28'), findsWidgets);

    await tester.tap(find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
    await tester.pumpAndSettle();
    expect(dayFocus.hasFocus, isTrue);
  });
}
