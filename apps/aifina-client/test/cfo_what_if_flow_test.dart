import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/cfo_what_if_controller.dart';
import 'package:aifina_client/src/shell/cfo_what_if_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

PersonaJson _cfoShell(
  String orgId, {
  String permissionsVersion = 'p7',
  List<String> navSections = const <String>[
    'treasury',
    'bdds',
    'consolidation',
    'mgmt_pnl',
    'what_if',
  ],
}) {
  final cfo = <String, Object?>{
    'role': 'cfo',
    'screenKey': 'cfo',
    'title': 'CFO',
    'navSections': List<String>.of(navSections),
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Альфа»',
    'period': '2026-12',
    'permissionsVersion': permissionsVersion,
    'active': cfo,
    'destinations': <PersonaJson>[cfo],
    'help': <String>['Помощь сценариев.'],
  };
}

PersonaJson _cfoPage(String orgId) => <String, Object?>{
  'orgId': orgId,
  'role': 'cfo',
  'permissionsVersion': 'p7',
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'cfo',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'cfo',
        'title': 'CFO',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

HttpPersonaTransport _makeTransport(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

final class _FakeWhatIfSource implements CfoWhatIfDataSource {
  _FakeWhatIfSource({
    required this.onList,
    required this.onCalc,
    required this.onReread,
  });

  final Future<CfoWhatIfListResponse> Function({required String orgId, String? cursor}) onList;
  final Future<CfoWhatIfScenarioResult> Function({
    required String orgId,
    required String basePlanId,
    required String baseVersionLabel,
    required String deltaExpenseMinor,
    required String attemptKey,
  }) onCalc;
  final Future<CfoWhatIfScenarioResult?> Function({
    required String orgId,
    required String attemptKey,
    String basePlanId,
  }) onReread;

  @override
  Future<CfoWhatIfListResponse> listBasePlans({
    required String orgId,
    String? cursor,
    int limit = 25,
  }) => onList(orgId: orgId, cursor: cursor);

  @override
  Future<CfoWhatIfScenarioResult> calculateVariant({
    required String orgId,
    required String basePlanId,
    required String baseVersionLabel,
    required String deltaExpenseMinor,
    required String attemptKey,
  }) => onCalc(
    orgId: orgId,
    basePlanId: basePlanId,
    baseVersionLabel: baseVersionLabel,
    deltaExpenseMinor: deltaExpenseMinor,
    attemptKey: attemptKey,
  );

  @override
  Future<CfoWhatIfScenarioResult?> rereadVariant({
    required String orgId,
    required String attemptKey,
    String basePlanId = '',
  }) => onReread(orgId: orgId, attemptKey: attemptKey, basePlanId: basePlanId);
}

void main() {
  testWidgets('unconfigured what_if fails closed without owner fallback', (tester) async {
    tester.view.physicalSize = const Size(1367, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _cfoShell(_orgA));
      }
      return (statusCode: 200, body: _cfoPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_what_if_unconfigured')), findsOneWidget);
    expect(find.textContaining('standalone_owner'), findsNothing);
    expect(
      tester.widget<AfButton>(find.byKey(const ValueKey('cfo_make_scenario_btn'))).onPressed,
      isNull,
    );
  });

  testWidgets('Z195 variant +2000000 -> 12000000 kopeks, lost response reread, v2 does not mutate v1, 0 writes', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var calcCalls = 0;
    var rereadCalls = 0;
    var capturedKey = '';

    final source = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) async => CfoWhatIfListResponse(
        orgId: orgId,
        canReadMgmt: true,
        canModel: true,
        complete: true,
        permissionsVersion: 'p7',
        plans: const <CfoWhatIfBasePlan>[
          CfoWhatIfBasePlan(
            planId: 'plan_v1',
            orgId: _orgA,
            versionLabel: 'v1',
            period: '2026-12',
            baseExpenseMinor: '10000000',
          ),
          CfoWhatIfBasePlan(
            planId: 'plan_jan_v2',
            orgId: _orgA,
            versionLabel: 'v2',
            period: '2027-01',
            baseExpenseMinor: '12000000',
          ),
        ],
      ),
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async {
        calcCalls++;
        capturedKey = attemptKey;
        expect(baseVersionLabel, 'v1');
        expect(deltaExpenseMinor, '2000000');
        throw const ProblemDetails(
          status: 504,
          type: 'urn:aifina:problem:timeout',
          code: 'aifina.net.timeout',
          title: 'Timeout',
          detail: 'timeout',
          retryable: true,
        );
      },
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async {
        rereadCalls++;
        expect(attemptKey, capturedKey);
        return const CfoWhatIfScenarioResult(
          orgId: _orgA,
          scenarioId: 'scn_1',
          basePlanId: 'plan_v1',
          baseVersionLabel: 'v1',
          baseExpenseMinor: '10000000',
          deltaExpenseMinor: '2000000',
          variantExpenseMinor: '12000000',
          attemptKey: 'whatif_1_plan_v1',
          ledgerWriteCount: '0',
          reserveWriteCount: '0',
        );
      },
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _cfoShell(_orgA));
      }
      return (statusCode: 200, body: _cfoPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        cfoWhatIfSource: source,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('cfo_make_scenario_btn')));
    await tester.pumpAndSettle();
    expect(calcCalls, 1);
    expect(find.byKey(const ValueKey('cfo_what_if_unknown_outcome')), findsOneWidget);

    tester.view.physicalSize = const Size(1367, 900);
    await tester.pumpAndSettle();
    expect(find.textContaining(capturedKey), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('cfo_what_if_reread_btn')));
    await tester.pumpAndSettle();
    expect(rereadCalls, 1);
    expect(find.byKey(const ValueKey('cfo_scenario_result_scn_1')), findsOneWidget);
    expect(find.textContaining('12000000 коп.'), findsWidgets);
    expect(find.textContaining('+2000000 коп.'), findsWidgets);
    expect(find.textContaining('Записей в журнал: 0'), findsWidgets);
    expect(find.textContaining('Записей в резервы: 0'), findsWidgets);

    // System back closes the scenario result panel without leaving the section.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_scenario_result_scn_1')), findsNothing);
    expect(find.byKey(const ValueKey('cfo_what_if_view')), findsOneWidget);
  });

  test('base lost closes comparison, stale org discarded, and p8 revocation wipes fields', () async {
    final controller = CfoWhatIfController();
    final stale = Completer<CfoWhatIfListResponse>();
    var phase = 'ok';
    final source = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) {
        if (phase == 'ok') {
          return Future.value(
            const CfoWhatIfListResponse(
              orgId: _orgA,
              canReadMgmt: true,
              canModel: true,
              complete: true,
              permissionsVersion: 'p7',
              plans: <CfoWhatIfBasePlan>[
                CfoWhatIfBasePlan(
                  planId: 'plan_v1',
                  orgId: _orgA,
                  versionLabel: 'v1',
                  period: '2026-12',
                  baseExpenseMinor: '10000000',
                ),
              ],
            ),
          );
        }
        return stale.future;
      },
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async => const CfoWhatIfScenarioResult(
        orgId: _orgA,
        scenarioId: 'scn_lost',
        basePlanId: 'plan_v1',
        baseVersionLabel: 'v1',
        baseExpenseMinor: '10000000',
        deltaExpenseMinor: '2000000',
        variantExpenseMinor: '12000000',
        attemptKey: 'k',
        baseStillAvailable: false,
      ),
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async => null,
    );

    await controller.loadPlans(source, orgId: _orgA, permissionsVersion: 'p7', onChanged: () {});
    await controller.calculateVariant(
      source,
      orgId: _orgA,
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.calcStatus, CfoWhatIfCalcStatus.baseLost);
    expect(controller.activeScenario, isNull);
    expect(controller.selectedPlanId, isEmpty);

    phase = 'stale';
    final inflight = controller.loadPlans(
      source,
      orgId: _orgA,
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    controller.clearOnContextChange(orgId: _orgB, permissionsVersion: 'p8');
    stale.complete(
      const CfoWhatIfListResponse(
        orgId: _orgA,
        canReadMgmt: true,
        canModel: true,
        complete: true,
        permissionsVersion: 'p7',
        plans: <CfoWhatIfBasePlan>[],
      ),
    );
    await inflight;
    expect(controller.boundOrgId, _orgB);
    controller.clearOnRevocation();
    expect(controller.status, CfoWhatIfStatus.forbidden);
  });

  testWidgets('empty state opens and closes base selector panel only when canReadMgmt is true', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) async => CfoWhatIfListResponse(
        orgId: orgId,
        canReadMgmt: true,
        canModel: true,
        complete: true,
        permissionsVersion: 'p7',
        plans: const <CfoWhatIfBasePlan>[],
      ),
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async => throw Exception('unused'),
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async => null,
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _cfoShell(_orgA));
      }
      return (statusCode: 200, body: _cfoPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        cfoWhatIfSource: source,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_what_if_empty')), findsOneWidget);
    final selectBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('cfo_what_if_select_base_btn')),
    );
    expect(selectBtn.onPressed, isNotNull);

    await tester.tap(find.byKey(const ValueKey('cfo_what_if_select_base_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_what_if_base_selector_panel')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('cfo_what_if_base_selector_close_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_what_if_base_selector_panel')), findsNothing);

    await tester.tap(find.byKey(const ValueKey('cfo_what_if_select_base_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_what_if_base_selector_panel')), findsOneWidget);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_what_if_base_selector_panel')), findsNothing);

    final deniedController = CfoWhatIfController()
      ..status = CfoWhatIfStatus.empty
      ..canReadMgmt = false;
    final deltaCtrl = TextEditingController();
    final focusNode = FocusNode();
    addTearDown(deltaCtrl.dispose);
    addTearDown(focusNode.dispose);

    await tester.pumpWidget(
      AfTheme(
        data: const AfThemeData(),
        child: WidgetsApp(
          color: const Color(0xFFFFFFFF),
          pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
            settings: settings,
            pageBuilder: (context, _, _) => builder(context),
          ),
          home: Directionality(
            textDirection: TextDirection.ltr,
            child: CfoWhatIfView(
              controller: deniedController,
              deltaController: deltaCtrl,
              makeScenarioFocus: focusNode,
              onDeltaChanged: (_) {},
              onReload: () {},
              onLoadMore: () {},
              onOpenBaseSelector: () {},
              onSelectBasePlan: (_) {},
              onCalculateVariant: () {},
              onRereadPending: () {},
              onClosePanel: () {},
              onOpenHelp: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final disabledBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('cfo_what_if_select_base_btn')),
    );
    expect(disabledBtn.onPressed, isNull);
  });

  testWidgets('incomplete snapshot banner and basisAllowed false block calculation', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) async => CfoWhatIfListResponse(
        orgId: orgId,
        canReadMgmt: true,
        canModel: true,
        complete: false,
        nextCursor: 'cur_2',
        permissionsVersion: 'p7',
        plans: const <CfoWhatIfBasePlan>[
          CfoWhatIfBasePlan(
            planId: 'plan_denied',
            orgId: _orgA,
            versionLabel: 'v1',
            period: '2026-12',
            baseExpenseMinor: '10000000',
            basisAllowed: false,
          ),
        ],
      ),
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async => const CfoWhatIfScenarioResult(
        orgId: _orgA,
        scenarioId: 'scn_denied',
        basePlanId: 'plan_denied',
        baseVersionLabel: 'v1',
        baseExpenseMinor: '10000000',
        deltaExpenseMinor: '2000000',
        variantExpenseMinor: '12000000',
        attemptKey: 'k',
        basisAllowed: false,
      ),
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async => null,
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _cfoShell(_orgA));
      }
      return (statusCode: 200, body: _cfoPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        cfoWhatIfSource: source,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_what_if_incomplete_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('cfo_what_if_delta_field')), findsNothing);
    expect(find.textContaining('основание скрыто'), findsOneWidget);
    expect(
      tester.widget<AfButton>(find.byKey(const ValueKey('cfo_make_scenario_btn'))).onPressed,
      isNull,
    );

    // Also verify calculateVariant handles basisAllowed: false returned from source.
    final ctrl = CfoWhatIfController();
    final calcSource = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) async => CfoWhatIfListResponse(
        orgId: orgId,
        canReadMgmt: true,
        canModel: true,
        complete: true,
        permissionsVersion: 'p7',
        plans: const <CfoWhatIfBasePlan>[
          CfoWhatIfBasePlan(
            planId: 'plan_v1',
            orgId: _orgA,
            versionLabel: 'v1',
            period: '2026-12',
            baseExpenseMinor: '10000000',
          ),
        ],
      ),
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async => const CfoWhatIfScenarioResult(
        orgId: _orgA,
        scenarioId: 'scn_denied',
        basePlanId: 'plan_v1',
        baseVersionLabel: 'v1',
        baseExpenseMinor: '10000000',
        deltaExpenseMinor: '2000000',
        variantExpenseMinor: '12000000',
        attemptKey: 'k',
        basisAllowed: false,
      ),
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async => null,
    );
    await ctrl.loadPlans(calcSource, orgId: _orgA, permissionsVersion: 'p7', onChanged: () {});
    await ctrl.calculateVariant(calcSource, orgId: _orgA, permissionsVersion: 'p7', onChanged: () {});
    expect(ctrl.calcStatus, CfoWhatIfCalcStatus.basisDenied);
    expect(ctrl.calcMessage, kCfoWhatIfBasisDeniedMsg);
    expect(ctrl.activeScenario, isNull);
  });

  testWidgets('revoking only what_if in rail blocks old link and clears route', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final navSections = <String>['treasury', 'bdds', 'consolidation', 'mgmt_pnl', 'what_if'];
    var listCalls = 0;

    final source = _FakeWhatIfSource(
      onList: ({required orgId, cursor}) async {
        listCalls++;
        return CfoWhatIfListResponse(
          orgId: orgId,
          canReadMgmt: true,
          canModel: true,
          complete: true,
          permissionsVersion: 'p7',
          plans: const <CfoWhatIfBasePlan>[
            CfoWhatIfBasePlan(
              planId: 'plan_v1',
              orgId: _orgA,
              versionLabel: 'v1',
              period: '2026-12',
              baseExpenseMinor: '10000000',
            ),
          ],
        );
      },
      onCalc: ({
        required orgId,
        required basePlanId,
        required baseVersionLabel,
        required deltaExpenseMinor,
        required attemptKey,
      }) async => throw Exception('unused'),
      onReread: ({required orgId, required attemptKey, basePlanId = ''}) async => null,
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _cfoShell(_orgA, navSections: navSections));
      }
      return (statusCode: 200, body: _cfoPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        cfoWhatIfSource: source,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_base_plan_plan_v1')), findsOneWidget);
    expect(listCalls, 1);

    // Disable only what_if while keeping neighboring sections (bdds is rail.first).
    navSections
      ..clear()
      ..addAll(<String>['bdds', 'treasury', 'consolidation', 'mgmt_pnl']);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_what_if_view')), findsNothing);
    expect(find.byKey(const ValueKey('cfo_base_plan_plan_v1')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_what_if')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_mgmt_pnl')), findsOneWidget);
    expect(listCalls, 1);

    // Cold start with old initialSection='what_if' stays blocked.
    await tester.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('what_if_revoked_shell'),
        api: transport,
        orgId: _orgA,
        cfoWhatIfSource: source,
        initialSection: 'what_if',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_what_if_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_what_if')), findsNothing);
    expect(listCalls, 1);
  });
}
