import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/cfo_mgmt_pnl_controller.dart';
import 'package:aifina_client/src/shell/cfo_mgmt_pnl_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _dirA = 'dir_a';
const _dirB = 'dir_b';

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
    'help': <String>['Помощь CFO.'],
  };
}

PersonaJson _cfoPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'role': 'cfo',
  'permissionsVersion': permissionsVersion,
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

final class _FakePnlSource implements CfoMgmtPnlDataSource {
  _FakePnlSource({
    required this.onList,
    required this.onOpen,
    required this.onExport,
  });

  final Future<CfoMgmtPnlResponse> Function({
    required String orgId,
    required String period,
    String directionId,
    String? cursor,
  }) onList;

  final Future<CfoMgmtPnlArticleRow> Function({
    required String orgId,
    required String period,
    required String directionId,
    required String articleId,
  }) onOpen;

  final Future<void> Function({required String orgId, required String exportRef}) onExport;

  @override
  Future<CfoMgmtPnlResponse> listArticles({
    required String orgId,
    required String period,
    String directionId = '',
    String? cursor,
    int limit = 25,
  }) => onList(orgId: orgId, period: period, directionId: directionId, cursor: cursor);

  @override
  Future<CfoMgmtPnlArticleRow> openArticle({
    required String orgId,
    required String period,
    required String directionId,
    required String articleId,
  }) => onOpen(orgId: orgId, period: period, directionId: directionId, articleId: articleId);

  @override
  Future<void> requestExport({required String orgId, required String exportRef}) =>
      onExport(orgId: orgId, exportRef: exportRef);
}

void main() {
  testWidgets('unconfigured mgmt_pnl fails closed without owner fallback', (tester) async {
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
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_unconfigured')), findsOneWidget);
    expect(find.textContaining('standalone_owner'), findsNothing);
  });

  testWidgets('Z193 restricted scope A shows 30000 RUB (10%) and hides grand total, dir B, and old export', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakePnlSource(
      onList: ({required orgId, required period, directionId = '', cursor}) async =>
          CfoMgmtPnlResponse(
            orgId: orgId,
            period: '2026-12',
            canReadMgmt: true,
            restrictedScope: true,
            allowedDirectionIds: const <String>[_dirA],
            complete: true,
            revenueRubMinor: '30000000',
            grandTotalRubMinor: '26300000',
            exportRef: 'exp_old_full',
            permissionsVersion: 'p7',
            items: const <CfoMgmtPnlArticleRow>[
              CfoMgmtPnlArticleRow(
                articleId: 'art_logistics_a',
                orgId: _orgA,
                period: '2026-12',
                directionId: _dirA,
                directionLabel: 'Направление А',
                title: 'Логистика А',
                amountRubMinor: '3000000',
                shareBps: '1000',
                basisSummary: 'Акт логистики А',
              ),
              CfoMgmtPnlArticleRow(
                articleId: 'art_secret_b',
                orgId: _orgA,
                period: '2026-12',
                directionId: _dirB,
                directionLabel: 'Скрытое Б',
                title: 'Расход Б',
                amountRubMinor: '700000',
                shareBps: '233',
              ),
            ],
          ),
      onOpen: ({required orgId, required period, required directionId, required articleId}) async =>
          const CfoMgmtPnlArticleRow(
            articleId: 'art_logistics_a',
            orgId: _orgA,
            period: '2026-12',
            directionId: _dirA,
            directionLabel: 'Направление А',
            title: 'Логистика А',
            amountRubMinor: '3000000',
            shareBps: '1000',
            basisSummary: 'Акт логистики А',
          ),
      onExport: ({required orgId, required exportRef}) async {},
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
        cfoMgmtPnlSource: source,
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_pnl_row_art_logistics_a')), findsOneWidget);
    expect(find.textContaining('3000000 коп.'), findsOneWidget);
    expect(find.textContaining('10%'), findsOneWidget);
    expect(find.byKey(const ValueKey('cfo_pnl_row_art_secret_b')), findsNothing);
    expect(find.textContaining('Скрытое Б'), findsNothing);
    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_grand_total')), findsNothing);
    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_export_ref')), findsNothing);

    await tester.tap(find.byKey(const ValueKey('cfo_open_article_art_logistics_a')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_pnl_detail_art_logistics_a')), findsOneWidget);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_pnl_detail_art_logistics_a')), findsNothing);
  });

  test('export denied on restricted scope, stale org discarded, and p8 revocation wipes fields', () async {
    final controller = CfoMgmtPnlController();
    final stale = Completer<CfoMgmtPnlResponse>();
    var first = true;
    final source = _FakePnlSource(
      onList: ({required orgId, required period, directionId = '', cursor}) {
        if (first) {
          first = false;
          return Future.value(
            const CfoMgmtPnlResponse(
              orgId: _orgA,
              period: '2026-12',
              canReadMgmt: true,
              restrictedScope: true,
              allowedDirectionIds: <String>[_dirA],
              complete: false,
              nextCursor: 'cur_2',
              exportRef: 'exp_old',
              permissionsVersion: 'p7',
              items: <CfoMgmtPnlArticleRow>[],
            ),
          );
        }
        return stale.future;
      },
      onOpen: ({required orgId, required period, required directionId, required articleId}) async =>
          throw const ProblemDetails(
            status: 403,
            type: 'urn:aifina:problem:denied',
            code: 'aifina.auth.permission_denied',
            title: 'Denied',
            detail: 'dir b denied',
          ),
      onExport: ({required orgId, required exportRef}) async => throw Exception('must not call'),
    );

    await controller.loadArticles(
      source,
      orgId: _orgA,
      period: '2026-12',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.status, CfoMgmtPnlStatus.empty);
    expect(controller.isIncompleteSnapshot, isTrue);
    expect(controller.visibleExportRef, isNull);

    await controller.requestExport(
      source,
      orgId: _orgA,
      exportRefId: 'exp_old',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    expect(controller.detailMessage, kCfoMgmtPnlExportDeniedMsg);

    final inflight = controller.loadArticles(
      source,
      orgId: _orgA,
      period: '2026-12',
      permissionsVersion: 'p7',
      onChanged: () {},
    );
    controller.clearOnContextChange(orgId: _orgB, period: '2026-12', permissionsVersion: 'p8');
    stale.complete(
      const CfoMgmtPnlResponse(
        orgId: _orgA,
        period: '2026-12',
        canReadMgmt: true,
        restrictedScope: false,
        allowedDirectionIds: <String>[_dirA],
        complete: true,
        permissionsVersion: 'p7',
        items: <CfoMgmtPnlArticleRow>[
          CfoMgmtPnlArticleRow(
            articleId: 'stale',
            orgId: _orgA,
            period: '2026-12',
            directionId: _dirA,
            directionLabel: 'А',
            title: 'Stale',
            amountRubMinor: '100',
            shareBps: '100',
          ),
        ],
      ),
    );
    await inflight;
    expect(controller.visibleItems, isEmpty);

    controller.clearOnRevocation();
    expect(controller.status, CfoMgmtPnlStatus.forbidden);
  });

  testWidgets('basisAllowed false hides secret basis summary in article detail', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    const secretBasis = 'СЕКРЕТНЫЙ_АКТ_Z193_ДОКУМЕНТ';
    final source = _FakePnlSource(
      onList: ({required orgId, required period, directionId = '', cursor}) async =>
          CfoMgmtPnlResponse(
            orgId: orgId,
            period: '2026-12',
            canReadMgmt: true,
            restrictedScope: true,
            allowedDirectionIds: const <String>[_dirA],
            complete: true,
            permissionsVersion: 'p7',
            items: const <CfoMgmtPnlArticleRow>[
              CfoMgmtPnlArticleRow(
                articleId: 'art_denied_basis',
                orgId: _orgA,
                period: '2026-12',
                directionId: _dirA,
                directionLabel: 'Направление А',
                title: 'Логистика А',
                amountRubMinor: '3000000',
                shareBps: '1000',
                basisAllowed: false,
                basisSummary: secretBasis,
              ),
            ],
          ),
      onOpen: ({required orgId, required period, required directionId, required articleId}) async =>
          const CfoMgmtPnlArticleRow(
            articleId: 'art_denied_basis',
            orgId: _orgA,
            period: '2026-12',
            directionId: _dirA,
            directionLabel: 'Направление А',
            title: 'Логистика А',
            amountRubMinor: '3000000',
            shareBps: '1000',
            basisAllowed: false,
            basisSummary: secretBasis,
          ),
      onExport: ({required orgId, required exportRef}) async {},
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
        cfoMgmtPnlSource: source,
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('cfo_open_article_art_denied_basis')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_pnl_detail_art_denied_basis')), findsOneWidget);
    expect(find.textContaining(kCfoMgmtPnlBasisDeniedMsg), findsWidgets);
    expect(find.textContaining(secretBasis), findsNothing);
  });

  testWidgets('empty state enables change-period button only when canReadMgmt is true', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final source = _FakePnlSource(
      onList: ({required orgId, required period, directionId = '', cursor}) async =>
          CfoMgmtPnlResponse(
            orgId: orgId,
            period: '2026-12',
            canReadMgmt: true,
            restrictedScope: true,
            allowedDirectionIds: const <String>[_dirA],
            complete: true,
            permissionsVersion: 'p7',
            items: const <CfoMgmtPnlArticleRow>[],
          ),
      onOpen: ({required orgId, required period, required directionId, required articleId}) async =>
          throw Exception('unused'),
      onExport: ({required orgId, required exportRef}) async {},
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
        cfoMgmtPnlSource: source,
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_empty')), findsOneWidget);
    final enabledBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('cfo_mgmt_pnl_change_period_btn')),
    );
    expect(enabledBtn.onPressed, isNotNull);

    await tester.tap(find.byKey(const ValueKey('cfo_mgmt_pnl_change_period_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_period_panel')), findsOneWidget);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_period_panel')), findsNothing);

    final deniedController = CfoMgmtPnlController()
      ..status = CfoMgmtPnlStatus.empty
      ..canReadMgmt = false;
    final periodCtrl = TextEditingController();
    addTearDown(periodCtrl.dispose);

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
            child: CfoMgmtPnlView(
              controller: deniedController,
              periodController: periodCtrl,
              rowFocusFor: (_) => FocusNode(),
              onPeriodChanged: (_) {},
              onReload: () {},
              onLoadMore: () {},
              onOpenPeriodPanel: () {},
              onOpenArticle: (_) {},
              onClosePanel: () {},
              onResetFilter: () {},
              onOpenHelp: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final disabledBtn = tester.widget<AfButton>(
      find.byKey(const ValueKey('cfo_mgmt_pnl_change_period_btn')),
    );
    expect(disabledBtn.onPressed, isNull);
  });

  testWidgets('revoking only mgmt_pnl in rail blocks old link and clears route', (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final navSections = <String>['treasury', 'bdds', 'consolidation', 'mgmt_pnl', 'what_if'];
    var listCalls = 0;

    final source = _FakePnlSource(
      onList: ({required orgId, required period, directionId = '', cursor}) async {
        listCalls++;
        return CfoMgmtPnlResponse(
          orgId: orgId,
          period: '2026-12',
          canReadMgmt: true,
          restrictedScope: true,
          allowedDirectionIds: const <String>[_dirA],
          complete: true,
          permissionsVersion: 'p7',
          items: const <CfoMgmtPnlArticleRow>[
            CfoMgmtPnlArticleRow(
              articleId: 'art_live',
              orgId: _orgA,
              period: '2026-12',
              directionId: _dirA,
              directionLabel: 'Направление А',
              title: 'Логистика А',
              amountRubMinor: '3000000',
              shareBps: '1000',
            ),
          ],
        );
      },
      onOpen: ({required orgId, required period, required directionId, required articleId}) async =>
          throw Exception('unused'),
      onExport: ({required orgId, required exportRef}) async {},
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
        cfoMgmtPnlSource: source,
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_pnl_row_art_live')), findsOneWidget);
    expect(listCalls, 1);

    // Disable only mgmt_pnl while keeping neighboring sections (bdds is rail.first).
    navSections
      ..clear()
      ..addAll(<String>['bdds', 'treasury', 'consolidation', 'what_if']);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_view')), findsNothing);
    expect(find.byKey(const ValueKey('cfo_pnl_row_art_live')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_mgmt_pnl')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_what_if')), findsOneWidget);
    expect(listCalls, 1);

    // Cold start with old initialSection='mgmt_pnl' stays blocked.
    await tester.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('mgmt_pnl_revoked_shell'),
        api: transport,
        orgId: _orgA,
        cfoMgmtPnlSource: source,
        initialSection: 'mgmt_pnl',
        account: const Text('Account Card'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('cfo_mgmt_pnl_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_nav_mgmt_pnl')), findsNothing);
    expect(listCalls, 1);
  });
}
