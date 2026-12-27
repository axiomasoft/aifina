import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/bank/payment_order_handoff_controller.dart';
import 'package:aifina_client/src/bank/treasury_calendar_day_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _rentId = 'pay_01J0000000000000000000RENT';
const _supplyId = 'pay_01J00000000000000000SUPPLY';
const _snapA = 'snp_01J0000000000000000000Z190';
const _snapB = 'snp_01J0000000000000000000ORGB';
const _snapP8 = 'snp_01J000000000000000000000P8';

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

PersonaJson _forecastPayload({
  required String orgId,
  required String id,
  required String permissionsVersion,
  String freeCash = '28000000',
  String rent = '-11000000',
  String supply = '-36000000',
  String minDay28 = '-19000000',
  String? day30,
  bool complete = true,
  bool incomplete = false,
}) => <String, Object?>{
  'orgId': orgId,
  'id': id,
  'permissionsVersion': permissionsVersion,
  'asOfDay': '2026-12-21',
  'horizonDays': 30,
  'currency': 'RUB',
  'complete': complete,
  if (incomplete) 'incomplete': true,
  'freeCashB0': _money(freeCash),
  'ensUpcomingReserve': _money('0'),
  'minBalance': <String, Object?>{
    'p10': _money(minDay28),
    'p50': _money(minDay28),
    'p90': _money(minDay28),
  },
  'firstGapDays': <Object?>[null, '2026-12-28', null],
  'dailySeries': <PersonaJson>[
    _dayPoint('2026-12-21', freeCash),
    _dayPoint('2026-12-28', minDay28),
    if (day30 != null) _dayPoint('2026-12-30', day30),
  ],
  'drilldownTrace': <PersonaJson>[
    _flow('2026-12-28', 'rent', rent, _rentId),
    _flow('2026-12-28', 'supplier_payment', supply, _supplyId),
  ],
  'narrativeSummaryRu': 'Минимум 28 декабря.',
};

PersonaJson _shellPayload({
  required String role,
  required String orgId,
  required List<String> navSections,
  required String permissionsVersion,
  String asOfDay = '2026-12-21',
  String selectedDay = '2026-12-28',
}) {
  final dest = <String, Object?>{
    'role': role,
    'screenKey': role,
    'title': role,
    'navSections': navSections,
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'asOfDay': asOfDay,
    'selectedDay': selectedDay,
    'currency': 'RUB',
    'horizonDays': 30,
    'permissionsVersion': permissionsVersion,
    'active': dest,
    'destinations': <PersonaJson>[dest],
    'help': <String>['Помощь'],
  };
}

PersonaJson _screenPayload({
  required String role,
  required String orgId,
  required String permissionsVersion,
}) => <String, Object?>{
  'orgId': orgId,
  'role': role,
  'permissionsVersion': permissionsVersion,
  'asOfDay': '2026-12-21',
  'selectedDay': '2026-12-28',
  'currency': 'RUB',
  'horizonDays': 30,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': role,
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': role,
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

final class _EmptyHandoffSource implements PaymentOrderHandoffDataSource {
  @override
  Future<List<PaymentOrderHandoffSummary>> listOrders({required String orgId}) async =>
      const <PaymentOrderHandoffSummary>[];

  @override
  Future<PaymentOrderDetail> getOrder({required String orgId, required String orderId}) =>
      throw UnimplementedError();

  @override
  Future<PaymentOrderPushAck> pushUnsignedDraft({
    required String orgId,
    required String orderId,
    required int orderVersion,
    required String humanProofToken,
    required String attemptKey,
  }) => throw UnimplementedError();

  @override
  Future<PaymentOrderReconcileOutcome> reconcileStatus({
    required String orgId,
    required String orderId,
    required String jobId,
    required String attemptKey,
    required int orderVersion,
    required PersonaJson poll,
    required String idempotencyKey,
  }) => throw UnimplementedError();
}

Future<void> _waitFor(WidgetTester tester, Finder finder, {int maxTicks = 120}) async {
  for (var i = 0; i < maxTicks; i++) {
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
    await tester.pump();
    if (finder.evaluate().isNotEmpty) return;
  }
  expect(finder, findsWidgets);
}

Future<void> _drainHttp(WidgetTester tester, {int ticks = 8}) async {
  for (var i = 0; i < ticks; i++) {
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
    await tester.pump();
  }
}

void main() {
  testWidgets(
    'L24a live HTTP shell: cfo/treasury loads Z190, handles incomplete/403/p8/mismatch, ignores stale org response, 0 writes',
    (tester) async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      final seenMethods = <String>[];
      final seenForecastQueries = <String>[];
      String activeOrg = _orgA;
      String activePerm = 'p7';
      int forecastStatus = 200;
      bool returnIncomplete = false;
      String forecastPermOverride = '';
      String forecastSnapId = _snapA;
      String forecastMin28 = '-19000000';
      String? forecastDay30;
      Completer<void>? holdFirstOrgAResponse;

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      server.listen((req) async {
        seenMethods.add('${req.method} ${req.uri.path}');
        req.response.persistentConnection = false;
        req.response.headers.contentType = ContentType.json;

        void writeJson(int status, Object body) {
          req.response.statusCode = status;
          req.response.write(jsonEncode(body));
        }

        if (req.method == 'GET' && req.uri.path == '/api/v1/ui/shell') {
          writeJson(
            200,
            _shellPayload(
              role: 'cfo',
              orgId: activeOrg,
              navSections: const <String>[
                'treasury',
                'bdds',
                'consolidation',
                'mgmt_pnl',
                'approvals',
                'what_if',
              ],
              permissionsVersion: activePerm,
            ),
          );
        } else if (req.method == 'GET' && req.uri.path == '/api/v1/ui/screens/cfo') {
          writeJson(
            200,
            _screenPayload(
              role: 'cfo',
              orgId: activeOrg,
              permissionsVersion: activePerm,
            ),
          );
        } else if (req.method == 'GET' && req.uri.path == '/api/v1/treasury/forecast') {
          final reqOrg = activeOrg;
          final reqPerm = forecastPermOverride.isNotEmpty ? forecastPermOverride : activePerm;
          final reqSnap = forecastSnapId;
          final reqMin = forecastMin28;
          final reqDay30 = forecastDay30;
          final reqIncomplete = returnIncomplete;
          final reqStatus = forecastStatus;
          seenForecastQueries.add('${req.uri.path}?${req.uri.query}');

          if (reqOrg == _orgA && holdFirstOrgAResponse != null) {
            final gate = holdFirstOrgAResponse!;
            holdFirstOrgAResponse = null;
            await gate.future;
          }

          if (reqStatus != 200) {
            writeJson(reqStatus, <String, Object?>{
              'type': 'urn:aifina:problem:aifina.auth.permission_denied',
              'code': 'aifina.auth.permission_denied',
              'status': reqStatus,
              'title': 'Forbidden',
              'detail': 'Access denied to treasury forecast',
              'traceId': 'trc_l24a_403',
            });
          } else {
            writeJson(200, <String, Object?>{
              'data': _forecastPayload(
                orgId: reqOrg,
                id: reqSnap,
                permissionsVersion: reqPerm,
                minDay28: reqMin,
                day30: reqDay30,
                complete: !reqIncomplete,
                incomplete: reqIncomplete,
              ),
            });
          }
        } else {
          writeJson(404, <String, Object?>{'code': 'aifina.http.not_found'});
        }
        await req.response.close();
      });

      final baseUri = Uri.parse('http://127.0.0.1:${server.port}');
      final api = HttpPersonaTransport(HttpWsTransport(baseUri: baseUri));
      final handoff = _EmptyHandoffSource();

      tester.view.physicalSize = const Size(1366, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      // (1) Initial load of cfo/treasury renders Z190 day without Owner cockpit drilldown.
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgA,
            initialSection: 'treasury',
            paymentOrderHandoffSource: handoff,
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kCfoTreasuryScreenId')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_supplyId')), findsOneWidget);
      expect(find.textContaining('−190\u00A0000,00'), findsWidgets);
      expect(find.textContaining('280\u00A0000,00'), findsOneWidget);
      expect(seenForecastQueries, isNotEmpty);

      // (2) Incomplete snapshot blocks sufficiency conclusion and hides day rows.
      returnIncomplete = true;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kCfoTreasuryScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_incomplete')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);
      returnIncomplete = false;

      // (3) Permission version mismatch (shell p7, forecast p8) blocks display.
      forecastPermOverride = 'p8';
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kCfoTreasuryScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_incomplete')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);
      forecastPermOverride = '';

      // (4) 403 hides all figures; p8 shell re-entry restores fresh p8 data.
      forecastStatus = 403;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kCfoTreasuryScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_denied')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);

      activePerm = 'p8';
      forecastStatus = 200;
      forecastSnapId = _snapP8;
      forecastMin28 = '-8000000';
      forecastDay30 = '-19000000';
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kCfoTreasuryScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kCfoTreasuryScreenId')));
      expect(find.textContaining(_snapP8), findsOneWidget);
      expect(find.textContaining('−80\u00A0000,00'), findsWidgets);

      // (5) Stale late response from orgA arriving after switching to orgB must be discarded.
      holdFirstOrgAResponse = Completer<void>();
      final gate = holdFirstOrgAResponse!;
      activeOrg = _orgA;
      forecastSnapId = _snapA;
      forecastMin28 = '-19000000';
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kCfoTreasuryScreenId')));
      await _drainHttp(tester, ticks: 4);

      activeOrg = _orgB;
      forecastSnapId = _snapB;
      forecastMin28 = '-5000000';
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgB,
            initialSection: 'treasury',
            paymentOrderHandoffSource: handoff,
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kCfoTreasuryScreenId')));
      expect(find.textContaining(_snapB), findsOneWidget);

      gate.complete();
      await _drainHttp(tester, ticks: 8);
      expect(find.textContaining(_snapB), findsOneWidget);
      expect(find.textContaining(_snapA), findsNothing);

      // (6) Read-only invariant: zero non-GET HTTP calls during open/reload/re-entry.
      expect(seenMethods.where((m) => !m.startsWith('GET ')), isEmpty);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'L44a live HTTP shell: bank_treasury_operator statements->calendar loads Z210 on 1366/1367, blocks incomplete/403, ignores stale org, 0 writes',
    (tester) async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      final seenMethods = <String>[];
      String activeOrg = _orgA;
      String activePerm = 'p7';
      int forecastStatus = 200;
      bool returnIncomplete = false;
      String forecastSnapId = 'snp_01J0000000000000000000Z210';
      String forecastMin28 = '-19000000';
      Completer<void>? holdOrgAResponse;

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      server.listen((req) async {
        seenMethods.add('${req.method} ${req.uri.path}');
        req.response.persistentConnection = false;
        req.response.headers.contentType = ContentType.json;

        void writeJson(int status, Object body) {
          req.response.statusCode = status;
          req.response.write(jsonEncode(body));
        }

        if (req.method == 'GET' && req.uri.path == '/api/v1/ui/shell') {
          writeJson(
            200,
            _shellPayload(
              role: 'bank_treasury_operator',
              orgId: activeOrg,
              navSections: const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
              permissionsVersion: activePerm,
            ),
          );
        } else if (req.method == 'GET' &&
            req.uri.path == '/api/v1/ui/screens/bank_treasury_operator') {
          writeJson(
            200,
            _screenPayload(
              role: 'bank_treasury_operator',
              orgId: activeOrg,
              permissionsVersion: activePerm,
            ),
          );
        } else if (req.method == 'GET' && req.uri.path == '/api/v1/treasury/forecast') {
          final reqOrg = activeOrg;
          final reqPerm = activePerm;
          final reqSnap = forecastSnapId;
          final reqMin = forecastMin28;
          final reqIncomplete = returnIncomplete;
          final reqStatus = forecastStatus;

          if (reqOrg == _orgA && holdOrgAResponse != null) {
            final gate = holdOrgAResponse!;
            holdOrgAResponse = null;
            await gate.future;
          }

          if (reqStatus != 200) {
            writeJson(reqStatus, <String, Object?>{
              'type': 'urn:aifina:problem:aifina.auth.permission_denied',
              'code': 'aifina.auth.permission_denied',
              'status': reqStatus,
              'title': 'Forbidden',
              'detail': 'Access denied to calendar forecast',
              'traceId': 'trc_l44a_403',
            });
          } else {
            writeJson(200, <String, Object?>{
              'data': _forecastPayload(
                orgId: reqOrg,
                id: reqSnap,
                permissionsVersion: reqPerm,
                minDay28: reqMin,
                complete: !reqIncomplete,
                incomplete: reqIncomplete,
              ),
            });
          }
        } else {
          writeJson(404, <String, Object?>{'code': 'aifina.http.not_found'});
        }
        await req.response.close();
      });

      final baseUri = Uri.parse('http://127.0.0.1:${server.port}');
      final api = HttpPersonaTransport(HttpWsTransport(baseUri: baseUri));

      tester.view.physicalSize = const Size(1366, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      // (1) Start on statements -> switch via rail to calendar at 1366 px.
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgA,
            initialSection: 'statements',
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await _waitFor(tester, find.byKey(const ValueKey('shell_nav_calendar')));
      await tester.tap(find.byKey(const ValueKey('shell_nav_calendar')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kBankCalendarScreenId')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_supplyId')), findsOneWidget);
      expect(find.textContaining('280\u00A0000,00'), findsOneWidget);
      expect(find.textContaining('−110\u00A0000,00'), findsOneWidget);
      expect(find.textContaining('−360\u00A0000,00'), findsOneWidget);
      expect(find.textContaining('−190\u00A0000,00'), findsWidgets);

      // Verify open_day button & resize to 1367 px.
      await tester.tap(find.byKey(const ValueKey('treasury_open_day_btn_$kBankCalendarScreenId')));
      await tester.tap(find.byKey(const ValueKey('treasury_open_day_btn_$kBankCalendarScreenId')));
      tester.view.physicalSize = const Size(1367, 900);
      await _drainHttp(tester, ticks: 4);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsOneWidget);
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_supplyId')), findsOneWidget);

      // (2) Incomplete version blocks sufficiency conclusion.
      returnIncomplete = true;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kBankCalendarScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_incomplete')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);
      returnIncomplete = false;

      // (3) 403 hides lines and summary; reload after p8 restores view.
      forecastStatus = 403;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kBankCalendarScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_denied')));
      expect(find.byKey(const ValueKey('treasury_calendar_line_$_rentId')), findsNothing);

      activePerm = 'p8';
      forecastStatus = 200;
      forecastSnapId = _snapP8;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kBankCalendarScreenId')));
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kBankCalendarScreenId')));
      expect(find.textContaining(_snapP8), findsOneWidget);

      // (4) Stale orgA late response after switching to orgB must not leak orgA data.
      holdOrgAResponse = Completer<void>();
      final gate = holdOrgAResponse!;
      activeOrg = _orgA;
      forecastSnapId = _snapA;
      await tester.tap(find.byKey(const ValueKey('treasury_calendar_reload_$kBankCalendarScreenId')));
      await _drainHttp(tester, ticks: 4);

      activeOrg = _orgB;
      forecastSnapId = _snapB;
      forecastMin28 = '-4000000';
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: api,
            orgId: _orgB,
            initialSection: 'calendar',
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await _waitFor(tester, find.byKey(const ValueKey('treasury_calendar_summary_$kBankCalendarScreenId')));
      expect(find.textContaining(_snapB), findsOneWidget);

      gate.complete();
      await _drainHttp(tester, ticks: 8);
      expect(find.textContaining(_snapB), findsOneWidget);
      expect(find.textContaining(_snapA), findsNothing);

      // (5) Read-only invariant: zero non-GET HTTP calls.
      expect(seenMethods.where((m) => !m.startsWith('GET ')), isEmpty);
      expect(tester.takeException(), isNull);
    },
  );
}
