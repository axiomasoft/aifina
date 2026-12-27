import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/primary_recon_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

PersonaJson _primaryShell(
  String orgId, {
  String permissionsVersion = 'p7',
  List<String> navSections = const <String>[
    'primary_docs',
    'bank_statements',
    'parties',
    'recon',
  ],
}) {
  final p = <String, Object?>{
    'role': 'primary_accountant',
    'screenKey': 'primary_accountant',
    'title': 'Primary Accountant',
    'navSections': List<String>.of(navSections),
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Альфа»',
    'period': '2026-12',
    'permissionsVersion': permissionsVersion,
    'active': p,
    'destinations': <PersonaJson>[p],
    'help': <String>['Помощь сверки.'],
  };
}

PersonaJson _primaryPage(String orgId) => <String, Object?>{
  'orgId': orgId,
  'role': 'primary_accountant',
  'permissionsVersion': 'p7',
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'primary_accountant',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'primary_accountant',
        'title': 'Primary Accountant',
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

final class _FakeReconSource implements PrimaryReconDataSource {
  _FakeReconSource(this.onCompare);

  final Future<PrimaryReconResponse> Function({
    required String orgId,
    required String period,
    String counterpartyFilter,
    String? cursor,
  }) onCompare;

  @override
  Future<PrimaryReconResponse> comparePeriod({
    required String orgId,
    required String period,
    String counterpartyFilter = '',
    String? cursor,
    int limit = 25,
  }) => onCompare(
    orgId: orgId,
    period: period,
    counterpartyFilter: counterpartyFilter,
    cursor: cursor,
  );
}

void main() {
  testWidgets('unconfigured primary recon fails closed without owner fallback', (tester) async {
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
        return (statusCode: 200, body: _primaryShell(_orgA));
      }
      return (statusCode: 200, body: _primaryPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('primary_recon_unconfigured')), findsOneWidget);
    expect(find.textContaining('standalone_owner'), findsNothing);
    expect(
      tester.widget<AfButton>(find.byKey(const ValueKey('primary_recon_compare_btn'))).onPressed,
      isNull,
    );
  });

  testWidgets('Z207 confirmed R reduces rent 18000000 -> 11000000, service U separate, disputed keeps total unconfirmed', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var disputed = false;
    final source = _FakeReconSource(
      ({required orgId, required period, counterpartyFilter = '', cursor}) async =>
          PrimaryReconResponse(
            orgId: orgId,
            period: period,
            contractId: 'cnt_rent',
            contractDebtMinor: '18000000',
            canReadParty: true,
            canReadPrimaryDoc: true,
            canReadBankStatement: true,
            complete: true,
            permissionsVersion: 'p7',
            lines: <PrimaryReconLine>[
              PrimaryReconLine(
                lineId: 'pay_r',
                orgId: orgId,
                contractId: 'cnt_rent',
                counterpartyLabel: 'Арендодатель',
                label: 'Платёж R',
                kind: 'payment',
                amountMinor: '7000000',
                basisConfirmed: !disputed,
                disputed: disputed,
                basisRef: 'req_rent',
              ),
              PrimaryReconLine(
                lineId: 'pay_u',
                orgId: orgId,
                contractId: 'cnt_rent',
                counterpartyLabel: 'Подрядчик',
                label: 'Услуга U',
                kind: 'service',
                amountMinor: '7000000',
                basisConfirmed: true,
                separateFromContract: true,
                basisRef: 'srv_u',
              ),
            ],
          ),
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _primaryShell(_orgA));
      }
      return (statusCode: 200, body: _primaryPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        primaryReconSource: source,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.textContaining('зачтено 7000000 коп.'), findsOneWidget);
    expect(find.textContaining('остаток 11000000 коп.'), findsOneWidget);
    expect(find.textContaining('итог подтверждён'), findsOneWidget);
    expect(find.textContaining('Отдельно от аренды'), findsOneWidget);

    disputed = true;
    await tester.tap(find.byKey(const ValueKey('primary_recon_compare_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('итог не подтверждён'), findsOneWidget);
    expect(find.textContaining('долг не уменьшен'), findsOneWidget);
  });

  test('incomplete snapshot, stale org switch, and p8 revocation', () async {
    final controller = PrimaryReconController();
    final stale = Completer<PrimaryReconResponse>();
    var first = true;
    final source = _FakeReconSource(
      ({required orgId, required period, counterpartyFilter = '', cursor}) {
        if (first) {
          first = false;
          return Future.value(
            const PrimaryReconResponse(
              orgId: _orgA,
              period: '2026-12',
              contractId: 'cnt_rent',
              contractDebtMinor: '18000000',
              canReadParty: true,
              canReadPrimaryDoc: true,
              canReadBankStatement: true,
              complete: false,
              nextCursor: 'cur_2',
              permissionsVersion: 'p7',
              lines: <PrimaryReconLine>[],
            ),
          );
        }
        return stale.future;
      },
    );

    await controller.comparePeriod(
      source,
      orgId: _orgA,
      period: '2026-12',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, PrimaryReconStatus.empty);
    expect(controller.isIncompleteSnapshot, isTrue);
    expect(controller.totalConfirmed, isFalse);

    final inflight = controller.comparePeriod(
      source,
      orgId: _orgA,
      period: '2026-12',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    controller.clearOnContextChange(orgId: _orgB, period: '2026-12', permissionsVersion: 'p8');
    stale.complete(
      const PrimaryReconResponse(
        orgId: _orgA,
        period: '2026-12',
        contractId: 'cnt_rent',
        contractDebtMinor: '18000000',
        canReadParty: true,
        canReadPrimaryDoc: true,
        canReadBankStatement: true,
        complete: true,
        permissionsVersion: 'p7',
        lines: <PrimaryReconLine>[],
      ),
    );
    await inflight;
    expect(controller.boundOrgId, _orgB);
    controller.clearOnRevocation();
    expect(controller.status, PrimaryReconStatus.forbidden);
  });

  testWidgets('basisAllowed false hides basisRef and keeps total unconfirmed', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    const secretRef = 'СЕКРЕТНОЕ_ОСНОВАНИЕ_R_Z207';
    final source = _FakeReconSource(
      ({required orgId, required period, counterpartyFilter = '', cursor}) async =>
          PrimaryReconResponse(
            orgId: orgId,
            period: period,
            contractId: 'cnt_rent',
            contractDebtMinor: '18000000',
            canReadParty: true,
            canReadPrimaryDoc: true,
            canReadBankStatement: true,
            complete: true,
            permissionsVersion: 'p7',
            lines: <PrimaryReconLine>[
              PrimaryReconLine(
                lineId: 'pay_denied',
                orgId: orgId,
                contractId: 'cnt_rent',
                counterpartyLabel: 'Арендодатель',
                label: 'Платёж R',
                kind: 'payment',
                amountMinor: '7000000',
                basisConfirmed: true,
                basisAllowed: false,
                basisRef: secretRef,
              ),
            ],
          ),
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _primaryShell(_orgA));
      }
      return (statusCode: 200, body: _primaryPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        primaryReconSource: source,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.textContaining('итог не подтверждён'), findsOneWidget);
    expect(find.textContaining(kPrimaryReconBasisDeniedMsg), findsOneWidget);
    expect(find.textContaining(secretRef), findsNothing);

    // Open line detail and close via system back.
    await tester.tap(find.byKey(const ValueKey('primary_recon_open_pay_denied')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_detail_pay_denied')), findsOneWidget);
    expect(find.textContaining(secretRef), findsNothing);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_detail_pay_denied')), findsNothing);
    expect(find.byKey(const ValueKey('primary_recon_view')), findsOneWidget);
  });

  testWidgets('empty state enables filter button by permissions and system back closes filter panel', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakeReconSource(
      ({required orgId, required period, counterpartyFilter = '', cursor}) async =>
          PrimaryReconResponse(
            orgId: orgId,
            period: period,
            contractId: '',
            contractDebtMinor: '0',
            canReadParty: true,
            canReadPrimaryDoc: true,
            canReadBankStatement: true,
            complete: true,
            permissionsVersion: 'p7',
            lines: const <PrimaryReconLine>[],
          ),
    );

    final transport = _makeTransport(({
      required method,
      required uri,
      required headers,
      bodyJson,
    }) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _primaryShell(_orgA));
      }
      return (statusCode: 200, body: _primaryPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        primaryReconSource: source,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('primary_recon_empty')), findsOneWidget);
    final enabledBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('primary_recon_filter_btn')),
    );
    expect(enabledBtn.onPressed, isNotNull);

    await tester.tap(find.byKey(const ValueKey('primary_recon_filter_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_filter_panel')), findsOneWidget);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_filter_panel')), findsNothing);
    expect(find.byKey(const ValueKey('primary_recon_view')), findsOneWidget);

    final deniedController = PrimaryReconController()
      ..status = PrimaryReconStatus.empty
      ..canReadParty = true
      ..canReadPrimaryDoc = true
      ..canReadBankStatement = false;
    final periodCtrl = TextEditingController();
    final cpCtrl = TextEditingController();
    addTearDown(periodCtrl.dispose);
    addTearDown(cpCtrl.dispose);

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
            child: PrimaryReconView(
              controller: deniedController,
              periodController: periodCtrl,
              counterpartyController: cpCtrl,
              onPeriodChanged: (_) {},
              onCounterpartyChanged: (_) {},
              onCompare: () {},
              onLoadMore: () {},
              onOpenFilter: () {},
              onOpenLine: (_) {},
              onClosePanel: () {},
              onOpenHelp: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final disabledBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('primary_recon_filter_btn')),
    );
    expect(disabledBtn.onPressed, isNull);
  });

  testWidgets('revoking only recon in rail blocks old link and clears route', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final navSections = <String>['primary_docs', 'bank_statements', 'parties', 'recon'];
    var compareCalls = 0;

    final source = _FakeReconSource(
      ({required orgId, required period, counterpartyFilter = '', cursor}) async {
        compareCalls++;
        return PrimaryReconResponse(
          orgId: orgId,
          period: period,
          contractId: 'cnt_rent',
          contractDebtMinor: '18000000',
          canReadParty: true,
          canReadPrimaryDoc: true,
          canReadBankStatement: true,
          complete: true,
          permissionsVersion: 'p7',
          lines: <PrimaryReconLine>[
            PrimaryReconLine(
              lineId: 'pay_live',
              orgId: orgId,
              contractId: 'cnt_rent',
              counterpartyLabel: 'Арендодатель',
              label: 'Платёж R',
              kind: 'payment',
              amountMinor: '7000000',
              basisConfirmed: true,
              basisRef: 'req_rent',
            ),
          ],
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
        return (statusCode: 200, body: _primaryShell(_orgA, navSections: navSections));
      }
      return (statusCode: 200, body: _primaryPage(_orgA));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: transport,
        orgId: _orgA,
        primaryReconSource: source,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_row_pay_live')), findsOneWidget);
    expect(compareCalls, 1);

    // Disable only recon while keeping neighboring sections (bank_statements is rail.first).
    navSections
      ..clear()
      ..addAll(<String>['bank_statements', 'primary_docs', 'parties']);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('primary_recon_view')), findsNothing);
    expect(find.byKey(const ValueKey('primary_recon_row_pay_live')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_recon')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_parties')), findsOneWidget);
    expect(compareCalls, 1);

    // Cold start with old initialSection='recon' stays blocked.
    await tester.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('recon_revoked_shell'),
        api: transport,
        orgId: _orgA,
        primaryReconSource: source,
        initialSection: 'recon',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('primary_recon_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_recon')), findsNothing);
    expect(compareCalls, 1);
  });
}
