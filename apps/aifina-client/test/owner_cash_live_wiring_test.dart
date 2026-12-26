import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];

MoneyDto _rubDto(String minor) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

PersonaJson _money(String minor) => <String, Object?>{
  'minor': minor,
  'currency': 'RUB',
};

PersonaJson _flow(String day, String reason, String minor, String sourceId) =>
    <String, Object?>{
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

PersonaJson _ownerScreen({
  required String snapshotId,
  required String asOfDay,
  required String minMinor,
  String? firstGapDay,
  String? minimumDay,
  bool emptySignals = false,
}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  final bindings = emptySignals
      ? <String, Object?>{}
      : Map<String, Object?>.from(screen['bindings'] as PersonaJson);
  if (!emptySignals) {
    bindings['forecast_minimum'] = <String, Object?>{
      'kind': 'AxfSignalData',
      'intent': 'danger',
      'value': _money(minMinor),
      'comparison': _money('10000000'),
      'snapshotId': snapshotId,
      'asOfDay': asOfDay,
      'currency': 'RUB',
      'horizonDays': 30,
      'permissionsVersion': 'p7',
      if (firstGapDay != null)
        'firstGap': <String, Object?>{'day': firstGapDay},
      if (minimumDay != null)
        'minimum': <String, Object?>{'day': minimumDay, 'balance': _money(minMinor)},
    };
  }
  screen['operationContext'] = <String, Object?>{
    'snapshotId': snapshotId,
    'asOfDay': asOfDay,
    'permissionsVersion': 'p7',
  };
  screen['currency'] = 'RUB';
  screen['horizonDays'] = 30;
  screen['bindings'] = bindings;
  return screen;
}

class _LiveCashStubServer {
  _LiveCashStubServer({required this.orgId});
  final String orgId;
  late HttpServer server;
  final List<Uri> requests = <Uri>[];
  int forecastStatus = 200;
  int dayCompStatus = 200;
  PersonaJson? forecastBody;
  PersonaJson? dayCompBody;

  Future<void> start() async {
    server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((req) async {
      requests.add(req.uri);
      req.response.headers.contentType = ContentType.json;
      if (req.uri.path == '/api/v1/treasury/forecast') {
        req.response.statusCode = forecastStatus;
        req.response.write(jsonEncode(
          forecastStatus == 200
              ? <String, Object?>{'data': forecastBody}
              : <String, Object?>{
                  'status': forecastStatus,
                  'code': forecastStatus == 404
                      ? 'aifina.treasury.forecast_missing'
                      : 'aifina.auth.permission_denied',
                  'title': 'Forecast denied or missing',
                  'detail': 'no secret leaked',
                },
        ));
      } else if (req.uri.path == '/api/v1/treasury/forecast/day-composition') {
        req.response.statusCode = dayCompStatus;
        req.response.write(jsonEncode(
          dayCompStatus == 200
              ? <String, Object?>{'data': dayCompBody}
              : <String, Object?>{
                  'status': dayCompStatus,
                  'code': switch (dayCompStatus) {
                    409 => 'aifina.treasury.snapshot_version_changed',
                    422 => 'aifina.treasury.snapshot_pin_required',
                    404 => 'aifina.treasury.forecast_day_missing',
                    _ => 'aifina.authz.access_denied',
                  },
                  'title': 'Composition refused',
                  'detail': 'no secret leaked',
                },
        ));
      } else {
        req.response.statusCode = 404;
        req.response.write(jsonEncode(<String, Object?>{'status': 404, 'code': 'not_found'}));
      }
      await req.response.close();
    });
  }

  Future<void> close() => server.close(force: true);
}

class _ShellCashApi implements PersonaTransport, ForecastSnapshotApi {
  _ShellCashApi({
    required this.screen,
    required this.snapshot,
  });

  final PersonaJson screen;
  final PersonaJson snapshot;
  int writes = 0;

  @override
  Future<PersonaJson> load(String screenKey, [String term = '']) async {
    if (screenKey == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО «Альфа»',
        'period': '2026-12-01 — 2026-12-31',
        'active': <String, Object?>{
          'role': 'owner',
          'title': 'Руководитель',
          'screenKey': 'studio.owner_cockpit',
          'navSections': _ownerSections,
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'owner',
            'title': 'Руководитель',
            'screenKey': 'studio.owner_cockpit',
            'navSections': _ownerSections,
          },
        ],
        'selectedDay': '2026-12-28',
        'asOfDay': '2026-12-21',
        'permissionsVersion': 'p7',
      };
    }
    return <String, Object?>{'screen': screen};
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes += 1;
    throw StateError('read-only flow must not write');
  }

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) async {
    return <String, Object?>{'data': snapshot};
  }
}

Future<void> _tapVisible(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pumpAndSettle();
  await t.tap(finder);
  await t.pumpAndSettle();
}

void main() {
  test('HttpPersonaTransport sends pinned snapshotId and day-composition guards over real loopback HTTP', () async {
    final prevOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
    addTearDown(() => HttpOverrides.global = prevOverrides);

    final srv = _LiveCashStubServer(orgId: _orgA);
    await srv.start();
    addTearDown(srv.close);

    final snap = <String, Object?>{
      'id': 'snap_z186_r',
      'orgId': _orgA,
      'permissionsVersion': 'p7',
      'policyEpoch': 7,
      'asOfDay': '2026-12-21',
      'horizonDays': 30,
      'currency': 'RUB',
      'freeCashB0': _money('28000000'),
      'ensUpcomingReserve': _money('0'),
      'minBalance': <String, Object?>{
        'p10': _money('-19000000'),
        'p50': _money('-19000000'),
        'p90': _money('-19000000'),
      },
      'firstGapDays': <Object?>[null, '2026-12-28', null],
      'dailySeries': <PersonaJson>[_dayPoint('2026-12-28', '-19000000')],
      'drilldownTrace': <PersonaJson>[
        _flow('2026-12-28', 'rent', '-11000000', 'doc_01J000000000000000000110'),
        _flow('2026-12-28', 'supplier_payment', '-36000000', 'doc_01J000000000000000000360'),
      ],
      'narrativeSummaryRu': 'Z125 R+U минимум −190 000 ₽.',
    };
    srv.forecastBody = snap;
    srv.dayCompBody = <String, Object?>{
      'snapshotId': 'snap_z186_r',
      'orgId': _orgA,
      'permissionsVersion': 'p7',
      'policyEpoch': 7,
      'day': '2026-12-28',
      'totalCount': 2,
      'offset': 0,
      'endOffset': 1,
      'limit': 1,
      'hasMore': true,
      'complete': false,
      'items': <PersonaJson>[
        _flow('2026-12-28', 'rent', '-11000000', 'doc_01J000000000000000000110'),
      ],
    };

    final transport = HttpPersonaTransport(
      HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${srv.server.port}')),
    );

    final forecastRes = await transport.loadForecastSnapshot(
      asOfDay: '2026-12-21',
      currency: 'RUB',
      horizonDays: 30,
      expectedSnapshotId: 'snap_z186_r',
    );
    expect(srv.requests.last.path, '/api/v1/treasury/forecast');
    expect(srv.requests.last.queryParameters['snapshotId'], 'snap_z186_r');
    expect(OwnerCashDaySnapshot.fromForecastJson(forecastRes).id, 'snap_z186_r');

    final compRes = await transport.loadDayComposition(
      asOfDay: '2026-12-21',
      currency: 'RUB',
      day: '2026-12-28',
      horizonDays: 30,
      snapshotId: 'snap_z186_r',
      expectedOrgId: _orgA,
      expectedPolicyEpoch: 7,
      expectedScope: '*',
      offset: 0,
      limit: 1,
    );
    final compUri = srv.requests.last;
    expect(compUri.path, '/api/v1/treasury/forecast/day-composition');
    expect(compUri.queryParameters['snapshotId'], 'snap_z186_r');
    expect(compUri.queryParameters['expectedOrgId'], _orgA);
    expect(compUri.queryParameters['expectedPolicyEpoch'], '7');
    expect(compUri.queryParameters['expectedScope'], '*');
    expect(compUri.queryParameters['expectedPurpose'], 'cash_day_composition');
    expect(compUri.queryParameters['expectedScenario'], 'p50');
    expect((compRes['data'] as PersonaJson)['complete'], isFalse);

    // Negative: 403 / 404 / 409 / 422 propagate cleanly without silent fallback.
    for (final status in <int>[403, 404, 409, 422]) {
      srv.dayCompStatus = status;
      await expectLater(
        () => transport.loadDayComposition(
          asOfDay: '2026-12-21',
          currency: 'RUB',
          day: '2026-12-28',
          snapshotId: 'snap_z186_r',
          offset: 1,
          limit: 1,
        ),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', status)),
      );
    }
    srv.forecastStatus = 404;
    await expectLater(
      () => transport.loadForecastSnapshot(
        asOfDay: '2026-12-21',
        currency: 'RUB',
        expectedSnapshotId: 'snap_gone',
      ),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 404)),
    );
    // Foreign org check fails closed client-side even if server responds 200.
    srv.forecastStatus = 200;
    final parsed = OwnerCashDaySnapshot.fromForecastJson(forecastRes);
    expect(
      parsed.validateMatches(
        expectedOrgId: _orgB,
        expectedSnapshotId: 'snap_z186_r',
        expectedAsOfDay: '2026-12-21',
        expectedCurrency: 'RUB',
        expectedPermissionsVersion: 'p7',
        expectedHorizonDays: 30,
      ),
      isNotNull,
    );
  });

  testWidgets('AfDualPersonaShell wires reconciliationBasis, onOpenBasis, Z125 values and PopScope back', (t) async {
    t.view.physicalSize = const Size(1367, 900);
    t.view.devicePixelRatio = 1.0;
    addTearDown(t.view.reset);

    OwnerDayFlowLine? openedBasis;
    final snap = <String, Object?>{
      'id': 'snap_z125_ru',
      'orgId': _orgA,
      'permissionsVersion': 'p7',
      'asOfDay': '2026-12-21',
      'horizonDays': 30,
      'currency': 'RUB',
      'freeCashB0': _money('28000000'),
      'ensUpcomingReserve': _money('0'),
      'minBalance': <String, Object?>{
        'p10': _money('-19000000'),
        'p50': _money('-19000000'),
        'p90': _money('-19000000'),
      },
      'firstGapDays': <Object?>[null, '2026-12-28', null],
      'dailySeries': <PersonaJson>[_dayPoint('2026-12-28', '-19000000')],
      'drilldownTrace': <PersonaJson>[
        _flow('2026-12-28', 'rent', '-11000000', 'doc_01J000000000000000000110'),
        _flow('2026-12-28', 'supplier_payment', '-36000000', 'doc_01J000000000000000000360'),
      ],
      'narrativeSummaryRu': 'Аренда 110 000 ₽ после R, с U минимум −190 000 ₽.',
    };
    final api = _ShellCashApi(
      screen: _ownerScreen(
        snapshotId: 'snap_z125_ru',
        asOfDay: '2026-12-21',
        minMinor: '-19000000',
        firstGapDay: '2026-12-28',
        minimumDay: '2026-12-28',
      ),
      snapshot: snap,
    );
    await t.pumpWidget(
      AfTheme(
        data: const AfThemeData(),
        child: WidgetsApp(
          color: const Color(0xFFFFFFFF),
          builder: (_, _) => AfDualPersonaShell(
            api: api,
            orgId: _orgA,
            account: const Text('Отчёт'),
            reconciliationBasis: OwnerBankReconciliationBasis(
              bankClosing: _rubDto('28000000'),
              bookClosing: _rubDto('28000000'),
              remainingRent: _rubDto('11000000'),
              futureOutflowsTotal: _rubDto('47000000'),
              movementVariance: _rubDto('0'),
              bookVariance: _rubDto('0'),
              lastConfirmedVersion: 'snap_z125_ru',
            ),
            onOpenBasis: (flow) => openedBasis = flow,
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Open cash day drilldown from cockpit.
    await _tapVisible(t, find.byKey(const ValueKey('owner_signal_open_minimum_forecast_minimum')));
    expect(find.byKey(const ValueKey('owner_section_cash')), findsOneWidget);
    expect(find.textContaining('110\u00a0000,00 RUB'), findsWidgets);
    expect(find.textContaining('−190\u00a0000,00 RUB'), findsWidgets);

    // Trigger onOpenBasis forwarded through AfOwnerSectionView.
    await _tapVisible(t, find.byKey(const ValueKey('owner_day_open_basis_0')));
    expect(openedBasis?.sourceId, 'doc_01J000000000000000000110');

    // Open wide inspector (1367 px) and verify onOpenBasis + reconciliationBasis there too.
    openedBasis = null;
    await _tapVisible(t, find.byKey(const ValueKey('owner_primary_open_due')));
    await _tapVisible(t, find.byKey(const ValueKey('owner_inspector_day_open_basis_0')));
    expect(openedBasis?.sourceId, 'doc_01J000000000000000000110');

    // Close inspector panel, then verify system back (PopScope) pops ownerBackStack from cash -> cockpit.
    final nav = Navigator.of(t.element(find.byKey(const ValueKey('owner_section_cash'))));
    await nav.maybePop();
    await t.pumpAndSettle();
    await nav.maybePop();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(api.writes, 0);
  });
}
