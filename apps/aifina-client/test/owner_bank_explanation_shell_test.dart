import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];

PersonaJson _money(String minor, [String currency = 'RUB']) => <String, Object?>{
  'minor': minor,
  'currency': currency,
};

PersonaJson _flow(String day, String reason, String minor, String sourceId) => <String, Object?>{
  'day': day,
  'reason': reason,
  'sourceId': sourceId,
  'contribution': <String, Object?>{
    'p10': _money(minor),
    'p50': _money(minor),
    'p90': _money(minor),
  },
};

PersonaJson _dayPoint(String day, String p50Minor) => <String, Object?>{
  'day': day,
  'p10': _money(p50Minor),
  'p50': _money(p50Minor),
  'p90': _money(p50Minor),
};

PersonaJson _makeCockpitScreen({
  required String snapshotId,
  String asOfDay = '2026-12-21',
  String firstGapDay = '2026-12-28',
  String minMinor = '-19000000',
  String permissionsVersion = 'perm-v1',
}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  final bindings = Map<String, Object?>.from(screen['bindings'] as PersonaJson);
  bindings['forecast_minimum'] = <String, Object?>{
    'kind': 'AxfSignalData',
    'intent': 'danger',
    'value': _money(minMinor),
    'comparison': _money('10000000'),
    'snapshotId': snapshotId,
    'asOfDay': asOfDay,
    'currency': 'RUB',
    'horizonDays': 30,
    'permissionsVersion': permissionsVersion,
    'firstGap': <String, Object?>{'day': firstGapDay, 'balance': _money(minMinor)},
    'minimum': <String, Object?>{'day': firstGapDay, 'balance': _money(minMinor)},
  };
  screen['operationContext'] = <String, Object?>{
    'snapshotId': snapshotId,
    'asOfDay': asOfDay,
    'permissionsVersion': permissionsVersion,
  };
  screen['currency'] = 'RUB';
  screen['horizonDays'] = 30;
  screen['bindings'] = bindings;
  return screen;
}

PersonaJson _makeSnapshot({
  required String id,
  required String orgId,
  String asOfDay = '2026-12-21',
  String startMinor = '28000000',
  String minMinor = '-19000000',
  String day = '2026-12-28',
  String permissionsVersion = 'perm-v1',
  List<PersonaJson>? flows,
  PersonaJson? reconciliationBasis,
}) {
  return <String, Object?>{
    'orgId': orgId,
    'id': id,
    'asOfDay': asOfDay,
    'horizonDays': 30,
    'currency': 'RUB',
    'permissionsVersion': permissionsVersion,
    'freeCashB0': _money(startMinor),
    'ensUpcomingReserve': _money('0'),
    'minBalance': <String, Object?>{
      'p10': _money(minMinor),
      'p50': _money(minMinor),
      'p90': _money(minMinor),
    },
    'firstGapDays': <Object?>[null, day, null],
    'dailySeries': <PersonaJson>[
      _dayPoint(asOfDay, startMinor),
      _dayPoint(day, minMinor),
    ],
    'drilldownTrace': flows ??
        <PersonaJson>[
          _flow(day, 'rent', '-11000000', 'doc_r_rent'),
          _flow(day, 'supplier_payment', '-36000000', 'doc_sup_36'),
        ],
    'narrativeSummaryRu': 'Синтетический сценарий сверки.',
    if (reconciliationBasis != null) 'reconciliationBasis': reconciliationBasis,
  };
}

class _AsyncForecastApi implements PersonaTransport, ForecastSnapshotApi {
  _AsyncForecastApi({
    required this.screenBuilder,
    required this.onLoadForecast,
  });

  PersonaJson Function() screenBuilder;
  Future<PersonaJson> Function(
    String asOfDay,
    String currency,
    int horizonDays,
    String? expectedSnapshotId,
  ) onLoadForecast;
  String orgId = _orgA;
  String orgTitle = 'ООО «Тест»';
  String permissionsVersion = 'perm-v1';
  int writes = 0;
  int forecastReads = 0;

  PersonaJson get _ownerDestination => <String, Object?>{
    'role': 'owner',
    'title': 'Руководитель',
    'screenKey': 'studio.owner_cockpit',
    'navSections': _ownerSections,
  };

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': orgTitle,
        'period': '2026-12-01 — 2026-12-31',
        'freshness': 'as-of 2026-12-21',
        'selectedDay': '2026-12-28',
        'permissionsVersion': permissionsVersion,
        'active': _ownerDestination,
        'destinations': <PersonaJson>[_ownerDestination],
      };
    }
    return <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgTitle,
      'period': '2026-12-01 — 2026-12-31',
      'freshness': 'as-of 2026-12-21',
      'selectedDay': '2026-12-28',
      'permissionsVersion': permissionsVersion,
      'navSections': _ownerSections,
      'screen': screenBuilder(),
    };
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes++;
    throw StateError('Owner explanation flow must be strictly read-only');
  }

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) {
    forecastReads++;
    return onLoadForecast(asOfDay, currency, horizonDays, expectedSnapshotId);
  }
}

Widget _appHost({
  required _AsyncForecastApi api,
  required String orgId,
  bool ownerShowBreakdown = true,
  ValueChanged<OwnerDayFlowLine>? onOwnerOpenBasis,
  VoidCallback? onOwnerRequestAccess,
}) {
  return AfTheme(
    data: const AfThemeData(),
    child: WidgetsApp(
      color: const Color(0xFFFFFFFF),
      pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
        settings: settings,
        pageBuilder: (_, _, _) => builder(WidgetsBinding.instance.rootElement!),
      ),
      home: AfDualPersonaShell(
        key: ValueKey('shell_$orgId'),
        api: api,
        orgId: orgId,
        ownerShowBreakdown: ownerShowBreakdown,
        onOwnerOpenBasis: onOwnerOpenBasis,
        onOwnerRequestAccess: onOwnerRequestAccess,
        account: const SizedBox.shrink(),
      ),
    ),
  );
}

Future<void> _setSize(WidgetTester t, double width, [double height = 900]) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, height);
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
  await t.pump();
}

Future<void> _tapVisible(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pump();
  await t.tap(finder);
}

void main() {
  testWidgets(
    'Z125 shell wires reconciliationBasis, open basis, wide inspector sync, and back focus return (B36A-01)',
    (t) async {
      await _setSize(t, 1440, 1000);
      OwnerDayFlowLine? opened;
      final api = _AsyncForecastApi(
        screenBuilder: () => _makeCockpitScreen(snapshotId: 'snap_z125_v2'),
        onLoadForecast: (_, _, _, _) async => _makeSnapshot(
          id: 'snap_z125_v2',
          orgId: _orgA,
          reconciliationBasis: <String, Object?>{
            'snapshotId': 'snap_z125_v2',
            'bankClosing': _money('28000000'),
            'bookClosing': _money('28000000'),
            'restrictedAmount': _money('0'),
            'remainingRent': _money('11000000'),
            'futureOutflowsTotal': _money('47000000'),
            'movementVariance': _money('0'),
            'bookVariance': _money('0'),
          },
        ),
      );

      await t.pumpWidget(
        _appHost(
          api: api,
          orgId: _orgA,
          onOwnerOpenBasis: (flow) => opened = flow,
        ),
      );
      await t.pumpAndSettle();

      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('owner_day_first_gap')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_bank_closing')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_remaining_rent')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_future_outflows')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_flow_0')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_flow_1')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsNothing);

      await _tapVisible(t, find.byKey(const ValueKey('owner_day_open_basis_0')));
      expect(opened?.sourceId, 'doc_r_rent');

      // Wide inspector panel receives the exact same basis and open-basis callback.
      opened = null;
      await _tapVisible(t, find.byKey(const ValueKey('owner_primary_open_due')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_inspector_day_remaining_rent')), findsOneWidget);
      await _tapVisible(t, find.byKey(const ValueKey('owner_inspector_day_open_basis_0')));
      expect(opened?.sourceId, 'doc_r_rent');

      await _tapVisible(t, find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_signal_origin_marker')), findsOneWidget);
      expect(FocusManager.instance.primaryFocus?.debugLabel, 'owner_signal_forecast_minimum');
      expect(api.writes, 0);
    },
  );

  testWidgets(
    'Z128 in-flight revocation hides basis, keeps last confirmed version, survives resize, ignores out-of-order response, restores day & logs recovery time (B36A-02)',
    (t) async {
      await _setSize(t, 360, 900);
      const currentSnapId = 'snap_z128_v1';
      var requestAccessCount = 0;
      OwnerDayFlowLine? opened;
      final pending = <String, Completer<PersonaJson>>{};
      final sw = Stopwatch();

      final api = _AsyncForecastApi(
        screenBuilder: () => _makeCockpitScreen(snapshotId: currentSnapId),
        onLoadForecast: (_, _, _, expectedId) {
          final key = expectedId ?? '';
          final c = Completer<PersonaJson>();
          pending[key] = c;
          return c.future;
        },
      );

      await t.pumpWidget(
        _appHost(
          api: api,
          orgId: _orgA,
          onOwnerOpenBasis: (flow) => opened = flow,
          onOwnerRequestAccess: () => requestAccessCount++,
        ),
      );
      await t.pumpAndSettle();

      // 1) Initial confirmed load establishes lastConfirmedVersion = snap_z128_v1.
      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
      await t.pump();
      pending['snap_z128_v1']!.complete(
        _makeSnapshot(
          id: 'snap_z128_v1',
          orgId: _orgA,
          reconciliationBasis: <String, Object?>{
            'snapshotId': 'snap_z128_v1',
            'bankClosing': _money('28000000'),
            'remainingRent': _money('11000000'),
          },
          flows: <PersonaJson>[_flow('2026-12-28', 'rent', '-11000000', 'doc_r_rent_v1')],
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsOneWidget);
      expect(find.textContaining('snap_z128_v1'), findsWidgets);
      expect(find.textContaining('doc_r_rent_v1'), findsOneWidget);

      // 2) Start an in-flight refresh; revoke access BEFORE the response resolves.
      sw.start();
      pending.clear();
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
      await t.pump();
      pending.values.last.completeError(
        const ProblemDetails(
          type: 'https://aifina.local/problems/access-denied',
          code: 'aifina.authz.access_denied',
          title: 'Forbidden',
          detail: 'Basis revoked',
          status: 403,
        ),
      );
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_bank_closing')), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_remaining_rent')), findsNothing);
      expect(find.textContaining('doc_r_rent_v1'), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_last_confirmed_version')), findsOneWidget);
      expect(find.textContaining('snap_z128_v1'), findsWidgets);

      await _tapVisible(t, find.byKey(const ValueKey('owner_day_request_access_btn')));
      expect(requestAccessCount, 1);

      // 3) Resize narrow -> wide -> narrow preserves selectedDay and last confirmed version.
      await _setSize(t, 1440, 1000);
      await _setSize(t, 360, 900);
      expect(find.textContaining('2026-12-28'), findsWidgets);
      expect(find.textContaining('snap_z128_v1'), findsWidgets);

      // 4) Restore access, reopen day, and verify out-of-order stale response is ignored.
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
      await t.pumpAndSettle();
      pending.clear();

      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
      await t.pump();
      final staleCompleter = pending.values.last;

      // Start newer request for the same day/snapshot while staleCompleter is still pending.
      pending.clear();
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
      await t.pump();
      final freshCompleter = pending.values.last;

      // Fresh response arrives FIRST.
      freshCompleter.complete(
        _makeSnapshot(
          id: 'snap_z128_v1',
          orgId: _orgA,
          reconciliationBasis: <String, Object?>{
            'snapshotId': 'snap_z128_v1',
            'bankClosing': _money('28000000'),
            'remainingRent': _money('11000000'),
          },
          flows: <PersonaJson>[_flow('2026-12-28', 'rent', '-11000000', 'doc_r_rent_restored')],
        ),
      );
      await t.pumpAndSettle();
      sw.stop();

      // Late stale response arrives AFTER fresh response and MUST be dropped.
      staleCompleter.complete(
        _makeSnapshot(
          id: 'snap_z128_v1',
          orgId: _orgA,
          flows: <PersonaJson>[_flow('2026-12-28', 'rent', '-99999999', 'secret_stale_doc')],
        ),
      );
      await t.pumpAndSettle();

      expect(find.textContaining('doc_r_rent_restored'), findsOneWidget);
      expect(find.textContaining('secret_stale_doc'), findsNothing);

      await _tapVisible(t, find.byKey(const ValueKey('owner_day_open_basis_0')));
      expect(opened?.sourceId, 'doc_r_rent_restored');
      expect(api.writes, 0);

      // ignore: avoid_print
      print(
        'B36A_Z128_METRICS recoveryMs=${sw.elapsedMilliseconds} '
        'recoverySecs=${(sw.elapsedMicroseconds / 1000000).toStringAsFixed(6)} '
        'writes=${api.writes} requestAccessCount=$requestAccessCount',
      );
    },
  );

  testWidgets(
    'Z120/Z121 variance warnings, mismatched basis snapshotId, rollback mode, and org switch reset',
    (t) async {
      await _setSize(t, 1024, 900);
      PersonaJson basis = <String, Object?>{
        'snapshotId': 'snap_z120',
        'bankClosing': _money('28000000'),
        'bookClosing': _money('35000000'),
        'movementVariance': _money('0'),
        'bookVariance': _money('-7000000'),
      };
      const snapId = 'snap_z120';

      final api = _AsyncForecastApi(
        screenBuilder: () => _makeCockpitScreen(snapshotId: snapId),
        onLoadForecast: (_, _, _, _) async => _makeSnapshot(
          id: snapId,
          orgId: _orgA,
          reconciliationBasis: basis,
        ),
      );

      await t.pumpWidget(_appHost(api: api, orgId: _orgA));
      await t.pumpAndSettle();

      await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsOneWidget);

      // Separate accounting check updates GL book -> variance clears.
      basis = <String, Object?>{
        'snapshotId': 'snap_z120',
        'bankClosing': _money('28000000'),
        'bookClosing': _money('28000000'),
        'movementVariance': _money('0'),
        'bookVariance': _money('0'),
      };
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsNothing);

      // Z121 movement variance + continuity gap.
      basis = <String, Object?>{
        'snapshotId': 'snap_z120',
        'bankClosing': _money('28000001'),
        'bookClosing': _money('28000001'),
        'movementVariance': _money('-1'),
        'bookVariance': _money('0'),
        'continuityGapMessage': '2026-12-21 -> 2026-12-22: пропуск пары',
      };
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_continuity_gap')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_reconciliation_warning')), findsOneWidget);

      // Rollback mode hides breakdown & basis lines while preserving reconciliation notice.
      await t.pumpWidget(_appHost(api: api, orgId: _orgA, ownerShowBreakdown: false));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_rollback_summary')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_bank_closing')), findsNothing);

      // Mismatched reconciliationBasis.snapshotId fails closed with refresh-all prompt.
      basis = <String, Object?>{
        'snapshotId': 'snap_other_v9',
        'bankClosing': _money('28000000'),
      };
      await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('owner_day_refresh_all_btn')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_last_confirmed_version')), findsOneWidget);
      expect(find.byKey(const ValueKey('owner_day_bank_closing')), findsNothing);

      // Switching organization clears org A's lastConfirmedVersion and basis completely.
      api.orgId = _orgB;
      api.orgTitle = 'ООО «Бетта»';
      await t.pumpWidget(_appHost(api: api, orgId: _orgB));
      await t.pumpAndSettle();
      expect(find.textContaining('snap_z120'), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_last_confirmed_version')), findsNothing);
    },
  );
}
