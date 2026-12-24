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

PersonaJson _flow(String day, String reason, String minor, String sourceId, [String currency = 'RUB']) =>
    <String, Object?>{
      'day': day,
      'reason': reason,
      'sourceId': sourceId,
      'contribution': <String, Object?>{
        'p10': _money(minor, currency),
        'p50': _money(minor, currency),
        'p90': _money(minor, currency),
      },
    };

PersonaJson _dayPoint(String day, String p50Minor, [String currency = 'RUB']) => <String, Object?>{
  'day': day,
  'p10': _money(p50Minor, currency),
  'p50': _money(p50Minor, currency),
  'p90': _money(p50Minor, currency),
};

/// E7 snapshot (`s7`): opening 420 000, first deficit −20 000 on 26 Dec (−440 000),
/// minimum −120 000 on 28 Dec (−100 000 only!), recovery +230 000 on 29 Dec -> +110 000.
PersonaJson _snapshotS7E7({String orgId = _orgA, bool includeDec26 = true}) => <String, Object?>{
  'orgId': orgId,
  'id': 's7',
  'asOfDay': '2026-12-21',
  'horizonDays': 30,
  'currency': 'RUB',
  'freeCashB0': _money('42000000'),
  'ensUpcomingReserve': _money('18000000'),
  'minBalance': <String, Object?>{
    'p10': _money('-12000000'),
    'p50': _money('-12000000'),
    'p90': _money('-12000000'),
  },
  'firstGapDays': <Object?>[null, includeDec26 ? '2026-12-26' : '2026-12-28', null],
  'dailySeries': <PersonaJson>[
    if (includeDec26) _dayPoint('2026-12-26', '-2000000'),
    _dayPoint('2026-12-28', '-12000000'),
    _dayPoint('2026-12-29', '11000000'),
  ],
  'drilldownTrace': <PersonaJson>[
    if (includeDec26) _flow('2026-12-26', 'supplier_payment', '-44000000', 'doc_01J000000000000000000026'),
    _flow('2026-12-28', 'scheduled_outflow', '-10000000', 'doc_01J000000000000000000028'),
    _flow('2026-12-29', 'ar_collection', '23000000', 'doc_01J000000000000000000029'),
  ],
  'narrativeSummaryRu': 'Первый дефицит 26 декабря (−20 000 ₽), минимум 28 декабря (−120 000 ₽).',
};

/// E6 snapshot (`s8`): SAME asOfDay, currency, minBalance (−120 000 on 28 Dec),
/// but first deficit is 28 Dec and the ENTIRE outflow of 540 000 occurs on 28 Dec.
PersonaJson _snapshotS8E6({String id = 's8', String orgId = _orgA}) => <String, Object?>{
  'orgId': orgId,
  'id': id,
  'asOfDay': '2026-12-21',
  'horizonDays': 30,
  'currency': 'RUB',
  'freeCashB0': _money('42000000'),
  'ensUpcomingReserve': _money('18000000'),
  'minBalance': <String, Object?>{
    'p10': _money('-12000000'),
    'p50': _money('-12000000'),
    'p90': _money('-12000000'),
  },
  'firstGapDays': <Object?>[null, '2026-12-28', null],
  'dailySeries': <PersonaJson>[
    _dayPoint('2026-12-28', '-12000000'),
  ],
  'drilldownTrace': <PersonaJson>[
    _flow('2026-12-28', 'scheduled_outflow', '-54000000', 'doc_01J000000000000000000540'),
  ],
  'narrativeSummaryRu': 'Первый дефицит и минимум 28 декабря (−120 000 ₽).',
};

/// E11 second dataset (`s1_nov`): 310 000 − 445 000 = −135 000 ₽ on 25 Nov.
PersonaJson _snapshotNovE11({String orgId = _orgA}) => <String, Object?>{
  'orgId': orgId,
  'id': 's1_nov',
  'asOfDay': '2026-11-18',
  'horizonDays': 30,
  'currency': 'RUB',
  'freeCashB0': _money('31000000'),
  'ensUpcomingReserve': _money('0'),
  'minBalance': <String, Object?>{
    'p10': _money('-13500000'),
    'p50': _money('-13500000'),
    'p90': _money('-13500000'),
  },
  'firstGapDays': <Object?>[null, '2026-11-25', null],
  'dailySeries': <PersonaJson>[
    _dayPoint('2026-11-25', '-13500000'),
  ],
  'drilldownTrace': <PersonaJson>[
    _flow('2026-11-25', 'supplier_payment', '-44500000', 'doc_01J000000000000000000445'),
  ],
  'narrativeSummaryRu': 'Дефицит 25 ноября (−135 000 ₽).',
};

PersonaJson _makeCockpitScreen({
  required String snapshotId,
  required String asOfDay,
  required String minMinor,
  String? firstGapDay,
  String? firstGapMinor,
  String? minimumDay,
  String currency = 'RUB',
  String permissionsVersion = 'p7',
  bool legacyBare = false,
}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  final bindings = Map<String, Object?>.from(screen['bindings'] as PersonaJson);
  if (!legacyBare) {
    bindings['forecast_minimum'] = <String, Object?>{
      'kind': 'AxfSignalData',
      'intent': 'danger',
      'value': _money(minMinor, currency),
      'comparison': _money('10000000', currency),
      'snapshotId': snapshotId,
      'asOfDay': asOfDay,
      'currency': currency,
      'horizonDays': 30,
      'permissionsVersion': permissionsVersion,
      if (firstGapDay != null)
        'firstGap': <String, Object?>{
          'day': firstGapDay,
          if (firstGapMinor != null) 'balance': _money(firstGapMinor, currency),
        },
      if (minimumDay != null)
        'minimum': <String, Object?>{
          'day': minimumDay,
          'balance': _money(minMinor, currency),
        },
    };
    screen['operationContext'] = <String, Object?>{
      'snapshotId': snapshotId,
      'asOfDay': asOfDay,
      'permissionsVersion': permissionsVersion,
    };
    screen['currency'] = currency;
    screen['horizonDays'] = 30;
  }
  screen['bindings'] = bindings;
  return screen;
}

class _ForecastPersonaApi implements PersonaTransport, ForecastSnapshotApi {
  _ForecastPersonaApi({
    required this.screenBuilder,
    required this.snapshotBuilder,
    this.orgId = _orgA,
    this.orgTitle = 'ООО «Альфа»',
    this.period = '2026-12-01 — 2026-12-31',
    this.navSections = _ownerSections,
    this.selectedDay = '2026-12-28',
    this.asOfDay = '2026-12-21',
  });

  PersonaJson Function() screenBuilder;
  Future<PersonaJson> Function(String asOfDay, String currency, int horizonDays, String? expectedSnapshotId)
  snapshotBuilder;
  final String orgId;
  final String orgTitle;
  final String period;
  final List<String> navSections;
  final String selectedDay;
  final String asOfDay;
  int writes = 0;
  int forecastReads = 0;
  int shellReads = 0;
  Object? shellError;
  final List<({String asOfDay, String currency, int horizonDays, String? expectedSnapshotId})> readLog =
      <({String asOfDay, String currency, int horizonDays, String? expectedSnapshotId})>[];

  PersonaJson get _destination => <String, Object?>{
    'role': 'owner',
    'title': 'Руководитель',
    'screenKey': 'studio.owner_cockpit',
    'navSections': navSections,
  };

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      shellReads++;
      if (shellError != null) throw shellError!;
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': orgTitle,
        'period': period,
        'freshness': 'as-of $asOfDay',
        'selectedDay': selectedDay,
        'active': _destination,
        'destinations': <PersonaJson>[_destination],
      };
    }
    if (screen == 'studio.owner_cockpit') {
      return <String, Object?>{
        'orgId': orgId,
        'orgTitle': orgTitle,
        'period': period,
        'freshness': 'as-of $asOfDay',
        'selectedDay': selectedDay,
        'screen': screenBuilder(),
      };
    }
    throw ArgumentError('Unexpected screen: $screen');
  }

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) {
    forecastReads++;
    readLog.add((
      asOfDay: asOfDay,
      currency: currency,
      horizonDays: horizonDays,
      expectedSnapshotId: expectedSnapshotId,
    ));
    return snapshotBuilder(asOfDay, currency, horizonDays, expectedSnapshotId);
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes++;
    fail('unexpected bank/write command');
  }
}

Future<void> _tapVisible(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pumpAndSettle();
  await t.tap(finder);
  await t.pumpAndSettle();
}

void main() {
  testWidgets('E11 opens exact day and snapshot from overview, refreshes, returns focus, repeats on phone 320px', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() {
      t.platformDispatcher.clearTextScaleFactorTestValue();
      return t.binding.setSurfaceSize(null);
    });

    // Dataset 1: 420 000 - 540 000 = -120 000 on 2026-12-28.
    final apiDec = _ForecastPersonaApi(
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's7_dec',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) async => _snapshotS8E6(id: 's7_dec'),
    );
    await t.pumpWidget(AfDualPersonaShell(api: apiDec, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Overview -> "Показать причину" -> Cash with exact day & snapshot.
    await t.tap(find.byKey(const ValueKey('owner_primary_open_risk')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.text('Показать платежи на 28 декабря'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsOneWidget);
    expect(find.text('Снимок: s7_dec'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-28'), findsOneWidget);
    expect(find.text('Начало горизонта: 420\u00a0000,00 RUB'), findsOneWidget);
    expect(find.text('Остаток на конец дня (28 декабря): −120\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−540\u00a0000,00 RUB'), findsOneWidget);
    expect(apiDec.readLog.last.expectedSnapshotId, 's7_dec');
    expect(apiDec.writes, 0);

    // Refresh day does another pure read (0 writes, 0 bank commands).
    final readsBefore = apiDec.forecastReads;
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
    expect(apiDec.forecastReads, readsBefore + 1);
    expect(apiDec.writes, 0);

    // Back returns to cockpit AND restores focus to forecast_minimum signal card.
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    final originNode = FocusManager.instance.primaryFocus;
    expect(originNode?.debugLabel, 'owner_signal_forecast_minimum');
    expect(find.byKey(const ValueKey('owner_signal_origin_marker')), findsOneWidget);

    // Dataset 2 on phone 320x568 at 200% text scale: 310 000 - 445 000 = -135 000 on 25 Nov.
    await t.binding.setSurfaceSize(const Size(320, 568));
    t.platformDispatcher.textScaleFactorTestValue = 2.0;
    final apiNov = _ForecastPersonaApi(
      orgId: _orgB,
      orgTitle: 'ООО «Бета»',
      period: '2026-11-01 — 2026-11-30',
      selectedDay: '2026-11-25',
      asOfDay: '2026-11-18',
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's1_nov',
        asOfDay: '2026-11-18',
        minMinor: '-13500000',
        minimumDay: '2026-11-25',
      ),
      snapshotBuilder: (_, _, _, _) async => _snapshotNovE11(orgId: _orgB),
    );
    await t.pumpWidget(AfDualPersonaShell(api: apiNov, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(t.takeException(), isNull);

    final openRisk = find.byKey(const ValueKey('owner_primary_open_risk'));
    await t.ensureVisible(openRisk);
    await t.tap(openRisk);
    await t.pumpAndSettle();
    expect(t.takeException(), isNull);
    expect(find.text('Показать платежи на 25 ноября'), findsOneWidget);
    expect(find.text('Снимок: s1_nov'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-11-25'), findsOneWidget);
    expect(find.text('Начало горизонта: 310\u00a0000,00 RUB'), findsOneWidget);
    expect(find.text('Остаток на конец дня (25 ноября): −135\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−445\u00a0000,00 RUB'), findsOneWidget);
    expect(apiNov.writes, 0);
  });

  testWidgets('E21 distinguishes 26 Dec and 28 Dec on s7, syncs wide panel, and blocks s7→s8 substitution until full refresh', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var serverPublishedS8 = false;
    final api = _ForecastPersonaApi(
      screenBuilder: () => serverPublishedS8
          ? _makeCockpitScreen(
              snapshotId: 's8',
              asOfDay: '2026-12-21',
              minMinor: '-12000000',
              firstGapDay: '2026-12-28',
              firstGapMinor: '-12000000',
              minimumDay: '2026-12-28',
            )
          : _makeCockpitScreen(
              snapshotId: 's7',
              asOfDay: '2026-12-21',
              minMinor: '-12000000',
              firstGapDay: '2026-12-26',
              firstGapMinor: '-2000000',
              minimumDay: '2026-12-28',
            ),
      snapshotBuilder: (_, _, _, _) async =>
          serverPublishedS8 ? _snapshotS8E6(id: 's8') : _snapshotS7E7(),
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Both 26 Dec (first deficit) and 28 Dec (minimum) are separate actionable buttons.
    expect(find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')), findsOneWidget);
    expect(find.text('Показать первый дефицит на 26 декабря'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')), findsOneWidget);
    expect(find.text('Показать минимум на 28 декабря'), findsOneWidget);

    // 1. Open 26 Dec on s7: first deficit −20 000, outflow −440 000.
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
    expect(find.text('Снимок: s7'), findsOneWidget);
    expect(find.text('Показать платежи на 26 декабря'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-26'), findsOneWidget);
    expect(find.text('Остаток на конец дня (26 декабря): −20\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−440\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−540\u00a0000,00 RUB'), findsNothing);

    // 2. Switch sequentially to 28 Dec on s7: outflow ONLY −100 000 (not −540 000!).
    await _tapVisible(t, find.byKey(const ValueKey('owner_cash_pick_minimum_2026-12-28')));
    expect(find.text('Показать платежи на 28 декабря'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-28'), findsOneWidget);
    expect(find.text('Остаток на конец дня (28 декабря): −120\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−100\u00a0000,00 RUB'), findsOneWidget);
    expect(find.textContaining('−540\u00a0000,00 RUB'), findsNothing);

    // 3. Open wide side panel via cash primary button: label, arg, snapshot and flow stay in sync (no dup keys).
    await _tapVisible(t, find.byKey(const ValueKey('owner_primary_open_due')));
    expect(find.byKey(const ValueKey('shell_side_panel')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_inspector_day_payments_card')), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-28'), findsNWidgets(2));
    expect(find.text('Снимок: s7'), findsNWidgets(2));
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('owner_inspector_day_payments_card')),
        matching: find.textContaining('−100\u00a0000,00 RUB'),
      ),
      findsOneWidget,
    );
    expect(t.takeException(), isNull);

    // 4. Return to cockpit (on s7), then publish s8 on server BEFORE clicking detail!
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);

    serverPublishedS8 = true; // Same asOfDay, currency, minBalance (-120 000 on 28 Dec)!
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));

    // FAIL CLOSED: refuse to mix s8 rows under s7! Offer "Обновить всё".
    expect(find.byKey(const ValueKey('owner_day_error')), findsOneWidget);
    expect(find.textContaining('s7'), findsWidgets);
    expect(find.textContaining('s8'), findsWidgets);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
    expect(find.textContaining('−540\u00a0000,00 RUB'), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_refresh_all_btn')), findsOneWidget);

    // 5. Click "Обновить всё" -> reloads overview on s8; opening 28 Dec now shows s8 with −540 000.
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_all_btn')));
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')), findsOneWidget);
    expect(find.text('Показать первый дефицит на 28 декабря'), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.byKey(const ValueKey('owner_day_error')), findsNothing);
    expect(find.text('Снимок: s8'), findsOneWidget);
    expect(find.text('Первый дефицит (p50): 28 декабря (2026-12-28)'), findsOneWidget);
    expect(find.textContaining('−540\u00a0000,00 RUB'), findsOneWidget);
    expect(api.writes, 0);
  });

  testWidgets('Handles missing day, 403/503 pre and post auth, org switch race, currency mismatch and legacy response', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // 1. Missing selected day in snapshot offers recalc, preserves period and back target, no auto-substitution.
    var includeDec26 = false;
    final missingDayApi = _ForecastPersonaApi(
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's7',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        firstGapDay: '2026-12-26',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) async => _snapshotS7E7(includeDec26: includeDec26),
    );
    await t.pumpWidget(AfDualPersonaShell(api: missingDayApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_day_error')), findsOneWidget);
    expect(find.textContaining('2026-12-26'), findsWidgets);
    expect(find.textContaining('Период сохранён: 2026-12-01 — 2026-12-31'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_recalc_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);

    // Retry ("Пересчитать") once 26 Dec is present succeeds cleanly.
    includeDec26 = true;
    await t.tap(find.byKey(const ValueKey('owner_day_recalc_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_day_error')), findsNothing);
    expect(find.textContaining('−440\u00a0000,00 RUB'), findsOneWidget);

    // 2. 403 on forecast read clears data and shows safe code + support ref (no leaked rows).
    var nextFailure = const ProblemDetails(
      type: 'urn:aifina:problem:auth:denied',
      code: 'aifina.auth.permission_denied',
      status: 403,
      title: 'Forbidden',
      detail: 'No forecast access',
      traceId: 'trace-403-l09',
    );
    var failForecast = true;
    final authApi = _ForecastPersonaApi(
      orgId: _orgB,
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's7',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) async {
        if (failForecast) throw nextFailure;
        return _snapshotS7E7(orgId: _orgB);
      },
    );
    await t.pumpWidget(AfDualPersonaShell(api: authApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.text('Код обращения · trace-403-l09'), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);
    expect(find.byKey(const ValueKey('owner_day_snapshot_id')), findsNothing);

    // 3. 503 on forecast read offers Retry ("Повторить"), then recovers cleanly.
    nextFailure = const ProblemDetails(
      type: 'urn:aifina:problem:net:unavailable',
      code: 'aifina.net.service_unavailable',
      status: 503,
      title: 'Unavailable',
      detail: 'Temporary outage',
      retryable: true,
      traceId: 'trace-503-l09',
    );
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_back_to_signal_btn')));
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.text('aifina.net.service_unavailable'), findsOneWidget);
    expect(find.text('Повторить'), findsOneWidget);
    failForecast = false;
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_refresh_btn')));
    expect(find.byKey(const ValueKey('owner_day_error')), findsNothing);
    expect(find.textContaining('−100\u00a0000,00 RUB'), findsOneWidget);

    // 4. 503/403 before shell menu load shows error banner without leaking previous data.
    authApi.shellError = const ProblemDetails(
      type: 'urn:aifina:problem:net:unavailable',
      code: 'aifina.net.service_unavailable',
      status: 503,
      title: 'Unavailable',
      detail: 'Down',
      retryable: true,
    );
    await t.pumpWidget(AfDualPersonaShell(api: authApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_day_flow_0')), findsNothing);

    // 5. Restricted role without cash section cannot open day from overview.
    final noCashApi = _ForecastPersonaApi(
      orgId: _orgB,
      navSections: const <String>['cockpit'],
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's7',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) async => _snapshotS7E7(orgId: _orgB),
    );
    await t.pumpWidget(AfDualPersonaShell(api: noCashApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.byKey(const ValueKey('owner_route_error')), findsOneWidget);
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(noCashApi.forecastReads, 0);

    // 6. Delayed snapshot from orgA cannot overwrite orgB after org switch.
    final delayed = Completer<PersonaJson>();
    final slowApi = _ForecastPersonaApi(
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's7',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) => delayed.future,
    );
    await t.pumpWidget(AfDualPersonaShell(api: slowApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    await t.pump();
    final freshOrgBApi = _ForecastPersonaApi(
      orgId: _orgB,
      orgTitle: 'ООО «Бета»',
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: 's9_b',
        asOfDay: '2026-12-21',
        minMinor: '-12000000',
        minimumDay: '2026-12-28',
      ),
      snapshotBuilder: (_, _, _, _) async => _snapshotS8E6(id: 's9_b', orgId: _orgB),
    );
    await t.pumpWidget(AfDualPersonaShell(api: freshOrgBApi, orgId: _orgB, account: const SizedBox()));
    await t.pumpAndSettle();
    delayed.complete(_snapshotS7E7());
    await t.pumpAndSettle();
    expect(find.text('Компания · ООО «Бета»'), findsOneWidget);
    expect(find.text('Снимок: s7'), findsNothing);

    // 7. Layout resize preserves active day and snapshot state.
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.text('Снимок: s9_b'), findsOneWidget);
    await t.binding.setSurfaceSize(const Size(360, 640));
    await t.pumpAndSettle();
    expect(find.text('Снимок: s9_b'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-28'), findsOneWidget);
    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpAndSettle();
    expect(find.text('Снимок: s9_b'), findsOneWidget);

    // 8. Legacy bare server response renders safely with no fabricated snapshot or dates.
    final legacyApi = _ForecastPersonaApi(
      screenBuilder: () => _makeCockpitScreen(
        snapshotId: '',
        asOfDay: '',
        minMinor: '0',
        legacyBare: true,
      ),
      snapshotBuilder: (_, _, _, _) async => fail('should not request forecast without target'),
    );
    await t.pumpWidget(AfDualPersonaShell(api: legacyApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')), findsNothing);
    expect(find.byKey(const ValueKey('free_cash')), findsOneWidget);
    expect(legacyApi.forecastReads, 0);

    // 9. Mixed currency in drilldownTrace fails closed.
    final mixed = _snapshotS8E6();
    (mixed['drilldownTrace'] as List<PersonaJson>).add(
      _flow('2026-12-28', 'supplier_payment', '-1000', 'doc_01J000000000000000000EUR', 'EUR'),
    );
    expect(
      () => OwnerCashDaySnapshot.fromForecastJson(mixed),
      throwsA(isA<FormatException>()),
    );
    expect(t.takeException(), isNull);
  });

  test('HttpPersonaTransport sends only legal CashGapForecastQuery params (GET, no snapshotId leak)', () async {
    String? seenMethod;
    Uri? seenUri;
    final transport = HttpPersonaTransport(
      HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:8080'),
        httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
          seenMethod = method;
          seenUri = uri;
          return (statusCode: 200, body: <String, Object?>{'data': _snapshotS7E7()});
        },
      ),
    );
    final raw = await transport.loadForecastSnapshot(
      asOfDay: '2026-12-21',
      currency: 'RUB',
      horizonDays: 30,
      expectedSnapshotId: 's7',
    );
    expect(seenMethod, 'GET');
    expect(seenUri?.path, '/api/v1/treasury/forecast');
    expect(seenUri?.queryParameters, <String, String>{
      'asOfDay': '2026-12-21',
      'horizonDays': '30',
      'currency': 'RUB',
    });
    expect(seenUri?.queryParameters.containsKey('snapshotId'), isFalse);
    final snap = OwnerCashDaySnapshot.fromForecastJson(raw);
    expect(snap.id, 's7');
  });
}
