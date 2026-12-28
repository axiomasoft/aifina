import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/month_close_readiness_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _period = '2026-12';

PersonaJson _chiefShell(String orgId, {String permissionsVersion = 'p7'}) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'close', 'reports'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': _period,
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': chief,
    'destinations': <PersonaJson>[chief],
    'help': <String>['Помощь по закрытию месяца.'],
  };
}

PersonaJson _chiefPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'chief_accountant',
  'period': _period,
  'permissionsVersion': permissionsVersion,
  'drafts': const <Object?>[],
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'studio.chief_workbench',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'studio.chief_workbench',
        'title': 'Главный бухгалтер',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

HttpPersonaTransport _makeApi(String orgId, {List<String>? writePaths}) => HttpPersonaTransport(
  HttpWsTransport(
    baseUri: Uri.parse('http://127.0.0.1:18080'),
    httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
      if (method != 'GET') {
        writePaths?.add('$method ${uri.path}');
      }
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _chiefShell(orgId));
      }
      if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (statusCode: 200, body: _chiefPage(orgId));
      }
      return (statusCode: 200, body: <String, Object?>{'drafts': <Object?>[]});
    },
  ),
);

McFindingRefV2 _ledgerRef({
  String orgId = _orgA,
  String bookCode = 'RSBU',
  String sourceCode = 'MC-01',
  String displayCode = 'MC-02',
  String actionRoute = 'ledger.account.entries',
  String objectKind = 'account',
  String objectId = 'C',
  String schemaVersion = kMcSchemaVersionV2,
  String catalog = kMcLedgerCatalog,
  String revision = kMcLedgerRevision,
  bool includeTranslation = true,
  McFindingSeverity severity = McFindingSeverity.blocking,
}) => McFindingRefV2(
  schemaVersion: schemaVersion,
  origin: McFindingOriginKey(
    orgId: orgId,
    bookCode: bookCode,
    postingPeriod: _period,
    checkVersion: 'chk-h1',
    catalog: catalog,
    revision: revision,
    sourceCode: sourceCode,
    objectKind: objectKind,
    objectId: objectId,
  ),
  translation: includeTranslation
      ? McFindingTranslation(
          targetCatalog: kMcCopilotCatalog,
          targetRevision: kMcCopilotRevision,
          displayCode: displayCode,
          translationVersion: kMcTranslationVersion,
        )
      : null,
  severity: severity,
  source: McFindingSourceKind.ledgerPrecheck,
  actionRoute: actionRoute,
);

McFindingItem _mc01DocD() => McFindingItem(
  findingKey: 'l1:mc01:C',
  ruleCode: 'MC-02',
  severity: McFindingSeverity.blocking,
  objectRef: 'C / Д',
  message: 'Отрицательный остаток счёта С: -500 по документу Д',
  findingRef: _ledgerRef(),
  ownerRole: 'primary_accountant',
  originConfirmed: true,
);

McFindingItem _mc12GroupE() => McFindingItem(
  findingKey: 'l1:mc12:E',
  ruleCode: 'MC-01',
  severity: McFindingSeverity.blocking,
  objectRef: 'E',
  message: 'Дисбаланс периода 100 по группе Е',
  findingRef: _ledgerRef(
    sourceCode: 'MC-12',
    displayCode: 'MC-01',
    actionRoute: 'ledger.period.reconciliation',
    objectKind: 'period',
    objectId: _period,
  ),
  ownerRole: 'chief_accountant',
  originConfirmed: true,
);

final class _FakeMonthCloseSource implements MonthCloseReadinessDataSource {
  _FakeMonthCloseSource({
    required this.onLoad,
    required this.onDrilldown,
    this.onExport,
  });

  final Future<McReadinessSnapshot> Function(String orgId, String bookCode, String period) onLoad;
  final Future<McDrilldownDetail?> Function(
    String orgId,
    McFindingItem finding,
    String? candidateId,
  ) onDrilldown;
  final Future<McExportOutcome> Function(String orgId, String format)? onExport;

  int loadCalls = 0;
  int reconcileCalls = 0;

  @override
  Future<McReadinessSnapshot> loadReadiness({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
  }) {
    loadCalls++;
    return onLoad(orgId, bookCode, postingPeriod);
  }

  @override
  Future<McDrilldownDetail?> loadDrilldown({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required McFindingItem finding,
    String? selectedCandidateId,
  }) => onDrilldown(orgId, finding, selectedCandidateId);

  @override
  Future<McExportOutcome> exportReport({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String format,
  }) =>
      onExport?.call(orgId, format) ??
      Future<McExportOutcome>.value(
        McExportOutcome(format: format, complete: true, rowCount: 161, lastRowId: 'row_161'),
      );

  @override
  Future<McPendingRunOutcome> reconcilePendingRun({
    required String orgId,
    required String intentKey,
  }) {
    reconcileCalls++;
    return Future<McPendingRunOutcome>.value(
      McPendingRunOutcome(intentKey: intentKey, status: 'REJECTED_BY_OPERATOR', sendCount: 1),
    );
  }
}

Widget _app(Widget child) => child;

void main() {
  testWidgets('Z156: L1 MC-01->A1 MC-02 and L1 MC-12->A1 MC-01 reverse drilldown, fix D keeps E, zero writes', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final writes = <String>[];
    var fixedD = false;

    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async => McReadinessSnapshot(
        orgId: orgId,
        bookCode: bookCode,
        bookTitle: 'РСБУ',
        postingPeriod: period,
        scheduleSha256: 'abc123',
        packSha256: 'def456',
        checksEvaluated: 36,
        passed: false,
        rows: [
          if (!fixedD) _mc01DocD(),
          _mc12GroupE(),
        ],
      ),
      onDrilldown: (orgId, finding, candidateId) async {
        if (finding.findingKey == 'l1:mc01:C') {
          return McDrilldownDetail(
            orgId: orgId,
            findingKey: finding.findingKey,
            route: 'ledger.account.entries',
            title: 'Счёт С · документ Д',
            accountCode: 'С',
            documentId: 'Д',
            balanceMinor: '-500',
            currency: 'RUB',
          );
        }
        return McDrilldownDetail(
          orgId: orgId,
          findingKey: finding.findingKey,
          route: 'ledger.period.reconciliation',
          title: 'Сверка периода · группа Е',
          documentId: 'Е',
          balanceMinor: '100',
          currency: 'RUB',
        );
      },
    );

    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgA, writePaths: writes),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.textContaining('L1 MC-01 → A1 MC-02'), findsOneWidget);
    expect(find.textContaining('L1 MC-12 → A1 MC-01'), findsOneWidget);
    expect(find.text('Закрытие недоступно'), findsOneWidget);

    // Reverse order: open MC-12 first, then MC-01.
    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc12:E')));
    await t.pumpAndSettle();
    expect(find.text('Маршрут: ledger.period.reconciliation'), findsOneWidget);
    expect(find.text('Отклонение: 100 RUB'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('mc_back_btn')));
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.text('Маршрут: ledger.account.entries'), findsOneWidget);
    expect(find.text('Отклонение: -500 RUB'), findsOneWidget);

    // Fix only D and refresh: only D is removed, E and period/book remain.
    fixedD = true;
    await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('mc_row_l1:mc01:C')), findsNothing);
    expect(find.byKey(const ValueKey('mc_row_l1:mc12:E')), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_removed_notice')), findsOneWidget);
    expect(find.textContaining('2026-12'), findsWidgets);
    expect(writes, isEmpty);
  });

  testWidgets('Z157: v1 readonly, unknown revision, unmapped MC-21 kept, missing tax source separate, foreign org dropped', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final parsed = McReadinessSnapshot.fromBackendJson(
      <String, Object?>{
        'postingPeriod': _period,
        'scheduleSha256': 's1',
        'packSha256': 'p1',
        'checksEvaluated': 36,
        'passed': false,
        'fixCommand': 'ledger.month_close.run',
        'rows': <Object?>[
          <String, Object?>{
            'rule_code': 'MC-01',
            'severity': 'BLOCKING',
            'object_ref': 'C',
            'message': 'Legacy finding without v2 ref',
            'commandKey': 'forbidden.auto_fix',
          },
          <String, Object?>{
            'rule_code': 'MC-02',
            'severity': 'BLOCKING',
            'object_ref': 'C2',
            'message': 'Unknown catalog revision',
            'finding_ref': <String, Object?>{
              'schemaVersion': '2',
              'origin': <String, Object?>{
                'orgId': _orgA,
                'bookCode': 'RSBU',
                'postingPeriod': _period,
                'checkVersion': 'chk-1',
                'catalog': 'ledger_precheck',
                'revision': 'mc-99-unknown',
                'sourceCode': 'MC-01',
                'objectKind': 'account',
                'objectId': 'C2',
              },
              'severity': 'BLOCKING',
              'source': 'LEDGER_PRECHECK',
              'actionRoute': 'ledger.account.entries',
            },
          },
        ],
        'unmappedLedgerBlockers': <Object?>[
          <String, Object?>{
            'rule_code': 'MC-21',
            'severity': 'BLOCKING',
            'object_ref': 'subledger_q1',
            'message': 'Open finbridge quarantine',
            'finding_ref': <String, Object?>{
              'schemaVersion': '2',
              'origin': <String, Object?>{
                'orgId': _orgA,
                'bookCode': 'RSBU',
                'postingPeriod': _period,
                'checkVersion': 'chk-1',
                'catalog': kMcLedgerCatalog,
                'revision': kMcLedgerRevision,
                'sourceCode': 'MC-21',
                'objectKind': 'subledger',
                'objectId': 'subledger_q1',
              },
              'severity': 'BLOCKING',
              'source': 'LEDGER_PRECHECK',
              'actionRoute': 'ledger.finbridge.quarantine',
            },
          },
        ],
      },
      expectedOrgId: _orgA,
      expectedBookCode: 'RSBU',
      bookTitle: 'РСБУ',
      expectedPeriod: _period,
    );
    expect(parsed, isNotNull);
    expect(parsed!.rows[0].refreshRequired, isTrue);
    expect(parsed.rows[0].canDrillDown, isFalse);
    expect(parsed.rows[1].unknownRevision, isTrue);
    expect(parsed.rows[1].canDrillDown, isFalse);
    expect(parsed.unmappedLedgerBlockers.single.ruleCode, 'MC-21');
    expect(parsed.closeAllowed, isFalse);

    // Foreign org response rejected completely.
    final foreign = McReadinessSnapshot.fromBackendJson(
      <String, Object?>{
        'postingPeriod': _period,
        'rows': <Object?>[
          <String, Object?>{
            'rule_code': 'MC-01',
            'severity': 'BLOCKING',
            'object_ref': 'X',
            'message': 'Foreign',
            'finding_ref': <String, Object?>{
              'schemaVersion': '2',
              'origin': <String, Object?>{
                'orgId': _orgB,
                'bookCode': 'RSBU',
                'postingPeriod': _period,
                'checkVersion': 'chk-1',
                'catalog': kMcLedgerCatalog,
                'revision': kMcLedgerRevision,
                'sourceCode': 'MC-01',
                'objectKind': 'account',
                'objectId': 'X',
              },
              'severity': 'BLOCKING',
              'source': 'LEDGER_PRECHECK',
              'actionRoute': 'ledger.account.entries',
            },
          },
        ],
      },
      expectedOrgId: _orgA,
      expectedBookCode: 'RSBU',
      bookTitle: 'РСБУ',
      expectedPeriod: _period,
    );
    expect(foreign, isNull);

    // Render with source error (missing tax facts) and verify unmapped MC-21 remains visible.
    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async => McReadinessSnapshot(
        orgId: orgId,
        bookCode: bookCode,
        bookTitle: 'РСБУ',
        postingPeriod: period,
        scheduleSha256: 's1',
        packSha256: 'p1',
        checksEvaluated: 36,
        passed: false,
        rows: parsed.rows,
        unmappedLedgerBlockers: parsed.unmappedLedgerBlockers,
        sourceErrors: const [
          McSourceError(
            sourceKey: 'analytics.tax_facts',
            code: 'aifina.copilot.missing_tax_facts',
            message: 'Налоговые входы помощника отсутствуют',
          ),
        ],
      ),
      onDrilldown: (orgId, finding, candidateId) async => null,
    );

    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgA),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('mc_source_error_analytics.tax_facts')), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_unmapped_header')), findsOneWidget);
    expect(find.textContaining('L1 MC-21 (без пары A1)'), findsOneWidget);
    expect(find.textContaining('незнакомая редакция'), findsWidgets);
    expect(find.textContaining('v1 без версии'), findsWidgets);
  });

  testWidgets('Z158 & Z159: three causes with owners, H/H+1 slice, unavailable shifts != 0, 46/47, versions 125001/125000, pending key reconcile', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async => McReadinessSnapshot(
        orgId: orgId,
        bookCode: bookCode,
        bookTitle: 'РСБУ',
        postingPeriod: period,
        scheduleSha256: 'h-slice',
        packSha256: 'p-slice',
        checksEvaluated: 36,
        passed: false,
        reconciliationVersion: 'H',
        factSliceLabel: 'H+1 (требует нового среза)',
        rows: [
          McFindingItem(
            findingKey: 'j55:draft',
            ruleCode: 'MC-05',
            severity: McFindingSeverity.blocking,
            objectRef: 'draft_1',
            message: 'Непроведённый черновик',
            ownerRole: 'primary_accountant',
            findingRef: _ledgerRef(sourceCode: 'MC-05', includeTranslation: false),
            originConfirmed: true,
          ),
          McFindingItem(
            findingKey: 'j55:shift',
            ruleCode: 'MC-14',
            severity: McFindingSeverity.blocking,
            objectRef: 'shift_exp_1',
            message: 'Ожидаемая смена не закрыта',
            ownerRole: 'pos_operator',
            findingRef: _ledgerRef(sourceCode: 'MC-14', includeTranslation: false),
            originConfirmed: true,
          ),
          McFindingItem(
            findingKey: 'j55:excess',
            ruleCode: 'MC-21',
            severity: McFindingSeverity.blocking,
            objectRef: 'import_499',
            message: 'Импорт excess 499 вместо 500 (-1)',
            coverageSummary: '46 из 47 групп',
            ownerRole: 'chief_accountant',
            findingRef: _ledgerRef(sourceCode: 'MC-21', includeTranslation: false),
            originConfirmed: true,
          ),
        ],
        sourceErrors: const [
          McSourceError(
            sourceKey: 'pos.shifts',
            code: 'aifina.infra.source_unavailable',
            message: 'Источник смен недоступен',
          ),
        ],
        pendingRun: const McPendingRunOutcome(
          intentKey: 'intent_z153_001',
          status: 'UNCERTAIN',
          sendCount: 1,
        ),
      ),
      onDrilldown: (orgId, finding, candidateId) async => McDrilldownDetail(
        orgId: orgId,
        findingKey: finding.findingKey,
        route: 'ledger.finbridge.quarantine',
        title: 'Сравнение версий',
        candidates: const [
          McCandidateItem(id: 'v_125001', label: 'Версия 125001', versionTag: '125001', amountMinor: '125001'),
          McCandidateItem(id: 'v_125000', label: 'Версия 125000', versionTag: '125000', amountMinor: '125000'),
        ],
      ),
    );

    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgA),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.textContaining('pos_operator'), findsOneWidget);
    expect(find.textContaining('46 из 47 групп'), findsOneWidget);
    expect(find.textContaining('Недоступность не равна нулю, закрытие запрещено'), findsOneWidget);
    expect(find.textContaining('H+1 (требует нового среза)'), findsOneWidget);
    expect(find.text('Закрытие недоступно'), findsOneWidget);

    await t.ensureVisible(find.byKey(const ValueKey('mc_open_j55:excess')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_open_j55:excess')));
    await t.pumpAndSettle();
    expect(find.textContaining('Версия 125001'), findsOneWidget);
    expect(find.textContaining('Версия 125000'), findsOneWidget);

    await t.ensureVisible(find.byKey(const ValueKey('mc_reconcile_key_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_reconcile_key_btn')));
    await t.pumpAndSettle();
    expect(source.reconcileCalls, 1);
    expect(find.textContaining('REJECTED_BY_OPERATOR'), findsOneWidget);
  });

  testWidgets('Z165 & stateful negatives: pos 81/161, 34050->33550, export revoke no partial, narrow 1365 Back, 403 preserves filter, vanished object, org switch', (t) async {
    await t.binding.setSurfaceSize(const Size(1365, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var amount = '34050';
    var vanished = false;
    var throw403 = false;
    var revokeExport = false;

    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async {
        if (throw403) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:denied',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Forbidden',
            detail: 'Access denied',
          );
        }
        return McReadinessSnapshot(
          orgId: orgId,
          bookCode: bookCode,
          bookTitle: bookCode == 'RSBU' ? 'РСБУ' : 'Управленческая',
          postingPeriod: period,
          scheduleSha256: 'k13',
          packSha256: 'k19',
          checksEvaluated: 36,
          passed: false,
          rows: [_mc01DocD()],
        );
      },
      onDrilldown: (orgId, finding, candidateId) async {
        if (vanished) return null;
        return McDrilldownDetail(
          orgId: orgId,
          findingKey: finding.findingKey,
          route: 'ledger.account.entries',
          title: 'Счёт С · позиция 81',
          positionIndex: 81,
          totalRows: 161,
          amountMinor: amount,
          currency: 'RUB',
        );
      },
      onExport: (orgId, format) async {
        if (revokeExport) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:revoked',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Revoked',
            detail: 'Revoked mid-stream',
          );
        }
        return McExportOutcome(
          format: format,
          complete: true,
          rowCount: 161,
          lastRowId: 'row_161',
        );
      },
    );

    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgA),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Filter kept across drilldown, Back, resize 1365 -> 1367, and 403.
    await t.enterText(find.byKey(const ValueKey('mc_filter_input')), 'MC-01');
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.text('Узкое окно · возврат к списку'), findsOneWidget);
    expect(find.text('Позиция 81 из 161'), findsOneWidget);
    expect(find.text('Сумма: 34050 RUB'), findsOneWidget);

    // Narrow Back returns to list with position 81 preserved.
    await t.tap(find.byKey(const ValueKey('mc_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_saved_position')), findsOneWidget);
    expect(find.text('Позиция: 81'), findsOneWidget);

    // Resize 1365 -> 1367 switches to wide layout without losing state.
    await t.binding.setSurfaceSize(const Size(1367, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_saved_position')), findsOneWidget);

    // Export full PDF (161 rows) and then mid-stream revoked XLSX (no partial file).
    await t.tap(find.byKey(const ValueKey('mc_export_pdf_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('строк 161, последняя row_161'), findsOneWidget);

    revokeExport = true;
    await t.tap(find.byKey(const ValueKey('mc_export_xlsx_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Частичный файл не создан'), findsOneWidget);

    // Update amount 34050 -> 33550 and re-open drilldown.
    amount = '33550';
    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.text('Сумма: 33550 RUB'), findsOneWidget);

    // Keyboard Escape returns from drilldown and restores focus to the originating row.
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_detail_empty')), findsOneWidget);
    final rowFocus = Focus.of(
      t.element(find.byKey(const ValueKey('mc_row_l1:mc01:C'))),
      scopeOk: false,
    );
    expect(rowFocus.hasFocus || rowFocus.hasPrimaryFocus, isTrue);

    // Vanished object shows explicit missing notice, never auto-substitutes.
    vanished = true;
    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_detail_missing')), findsOneWidget);

    // 403 preserves filter text and hides unavailable source rows.
    throw403 = true;
    await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_error_card')), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_row_l1:mc01:C')), findsNothing);
    final filterField = t.widget<EditableText>(
      find.descendant(
        of: find.byKey(const ValueKey('mc_filter_input')),
        matching: find.byType(EditableText),
      ),
    );
    expect(filterField.controller.text, 'MC-01');
  });

  testWidgets('Stale foreign org response is discarded on org switch', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final pendingOrgA = Completer<McReadinessSnapshot>();
    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) {
        if (orgId == _orgA) return pendingOrgA.future;
        return Future<McReadinessSnapshot>.value(
          McReadinessSnapshot(
            orgId: _orgB,
            bookCode: bookCode,
            bookTitle: 'РСБУ',
            postingPeriod: period,
            scheduleSha256: 'b1',
            packSha256: 'p1',
            checksEvaluated: 36,
            passed: true,
            rows: const [],
          ),
        );
      },
      onDrilldown: (orgId, finding, candidateId) async => null,
    );

    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgA),
          orgId: _orgA,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pump();

    // Switch shell to org B before org A resolves.
    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: _makeApi(_orgB),
          orgId: _orgB,
          initialSection: 'close',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Now resolve stale org A with a blocking finding — must be ignored.
    pendingOrgA.complete(
      McReadinessSnapshot(
        orgId: _orgA,
        bookCode: 'RSBU',
        bookTitle: 'РСБУ',
        postingPeriod: _period,
        scheduleSha256: 'a1',
        packSha256: 'p1',
        checksEvaluated: 36,
        passed: false,
        rows: [_mc01DocD()],
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('mc_row_l1:mc01:C')), findsNothing);
    expect(find.byKey(const ValueKey('mc_empty_findings')), findsOneWidget);
  });

  testWidgets('Dual MC-01 (ledger vs copilot), support code on drilldown 403, versionless closed, p8 refresh, empty period CTA, rail from primary_docs', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final writes = <String>[];
    var fixedD = false;
    var revokeDrilldown = false;
    var returnEmpty = false;
    var currentPerm = 'p7';

    const copilotMc01 = McFindingItem(
      findingKey: 'analytics_copilot:mc-36-a1:MC-01:E',
      ruleCode: 'MC-01',
      severity: McFindingSeverity.blocking,
      objectRef: 'E',
      message: 'Дисбаланс группы Е: 100 коп.',
      findingRef: McFindingRefV2(
        schemaVersion: kMcSchemaVersionV2,
        origin: McFindingOriginKey(
          orgId: _orgA,
          bookCode: 'RSBU',
          postingPeriod: _period,
          checkVersion: 'chk-h1',
          catalog: kMcCopilotCatalog,
          revision: kMcCopilotRevision,
          sourceCode: 'MC-01',
          objectKind: 'group',
          objectId: 'E',
        ),
        severity: McFindingSeverity.blocking,
        source: McFindingSourceKind.copilotPredicate,
        actionRoute: 'ledger.period.reconciliation',
      ),
      ownerRole: 'chief_accountant',
      originConfirmed: true,
    );

    const versionlessMc01 = McFindingItem(
      findingKey: 'v1:MC-01:unversioned',
      ruleCode: 'MC-01',
      severity: McFindingSeverity.blocking,
      objectRef: 'legacy',
      message: 'Причина без версии происхождения',
      findingRef: null,
      originConfirmed: false,
      refreshRequired: true,
    );

    final source = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async => McReadinessSnapshot(
        orgId: orgId,
        bookCode: bookCode,
        bookTitle: 'РСБУ',
        postingPeriod: period,
        scheduleSha256: 's7',
        packSha256: 'p7',
        checksEvaluated: 36,
        passed: returnEmpty,
        rows: returnEmpty
            ? const []
            : [
                if (!fixedD) _mc01DocD(),
                copilotMc01,
                versionlessMc01,
              ],
      ),
      onDrilldown: (orgId, finding, candidateId) async {
        if (revokeDrilldown) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:denied',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Forbidden',
            detail: 'Secret doc D payload must not leak',
            traceId: 'sup-ref-z201-01',
          );
        }
        if (finding.findingKey == 'l1:mc01:C') {
          return McDrilldownDetail(
            orgId: orgId,
            findingKey: finding.findingKey,
            route: 'ledger.account.entries',
            title: 'Книга MC-01 · документ Д',
            documentId: 'Д',
            balanceMinor: '-500',
            currency: 'RUB',
          );
        }
        return McDrilldownDetail(
          orgId: orgId,
          findingKey: finding.findingKey,
          route: 'ledger.period.reconciliation',
          title: 'Помощник MC-01 · группа Е',
          documentId: 'Е',
          balanceMinor: '100',
          currency: 'RUB',
        );
      },
    );

    HttpPersonaTransport makeDynamicApi() => HttpPersonaTransport(
      HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18080'),
        httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
          if (method != 'GET') writes.add('$method ${uri.path}');
          if (uri.path == '/api/v1/ui/shell') {
            return (statusCode: 200, body: _chiefShell(_orgA, permissionsVersion: currentPerm));
          }
          if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
            return (statusCode: 200, body: _chiefPage(_orgA, permissionsVersion: currentPerm));
          }
          return (statusCode: 200, body: <String, Object?>{'drafts': <Object?>[]});
        },
      ),
    );

    // Start on primary_docs and navigate to close through rail at 1366 px.
    await t.pumpWidget(
      _app(
        AfDualPersonaShell(
          api: makeDynamicApi(),
          orgId: _orgA,
          initialSection: 'primary_docs',
          monthCloseSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.text('Закрытие месяца'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);

    // Ledger MC-01 -> Doc D (-500 RUB), Copilot MC-01 -> Group E (100 RUB).
    expect(find.textContaining('L1 MC-01 → A1 MC-02'), findsOneWidget);
    expect(find.textContaining('MC-01 (Помощник A1)'), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_readonly_badge_v1:MC-01:unversioned')), findsOneWidget);

    // Without version, drilldown is blocked read-only.
    await t.ensureVisible(find.byKey(const ValueKey('mc_open_v1:MC-01:unversioned')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_open_v1:MC-01:unversioned')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_detail_readonly_note')), findsOneWidget);

    // Resize 1366 -> 1367 px keeps readiness view intact.
    await t.binding.setSurfaceSize(const Size(1367, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_readiness_view')), findsOneWidget);

    // Open ledger MC-01 -> Doc D (-500), then copilot MC-01 -> Group E (100).
    await t.ensureVisible(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.text('Документ: Д'), findsOneWidget);
    expect(find.text('Отклонение: -500 RUB'), findsOneWidget);

    await t.ensureVisible(find.byKey(const ValueKey('mc_open_analytics_copilot:mc-36-a1:MC-01:E')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_open_analytics_copilot:mc-36-a1:MC-01:E')));
    await t.pumpAndSettle();
    expect(find.text('Документ: Е'), findsOneWidget);
    expect(find.text('Отклонение: 100 RUB'), findsOneWidget);

    // Revoke right during transition to Doc D -> support ref shown, zero document data leaked.
    revokeDrilldown = true;
    await t.ensureVisible(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_open_l1:mc01:C')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_detail_error')), findsOneWidget);
    expect(find.text('Код обращения · sup-ref-z201-01'), findsOneWidget);
    expect(find.textContaining('Secret doc D'), findsNothing);
    expect(find.text('Отклонение: -500 RUB'), findsNothing);

    // Restore after p8 and fix D -> only E remains (plus versionless), zero writes.
    revokeDrilldown = false;
    fixedD = true;
    currentPerm = 'p8';
    await t.ensureVisible(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_row_l1:mc01:C')), findsNothing);
    expect(find.byKey(const ValueKey('mc_row_analytics_copilot:mc-36-a1:MC-01:E')), findsOneWidget);

    // Full empty answer shows «Выбрать период» CTA; filtered empty hides it.
    returnEmpty = true;
    await t.ensureVisible(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('mc_empty_findings')), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_select_period_btn')), findsOneWidget);

    await t.ensureVisible(find.byKey(const ValueKey('mc_filter_input')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('mc_filter_input')), 'NO_SUCH');
    await t.pumpAndSettle();
    expect(find.text('По фильтру причин нет.'), findsOneWidget);
    expect(find.byKey(const ValueKey('mc_select_period_btn')), findsNothing);

    // Zero writes throughout the entire inspection & recovery flow.
    expect(writes, isEmpty);
  });

  testWidgets(
    'J55 (X21c): open import/draft/missed shift with owner/count/version/link, preserve filter & focus on Back, block foreign org and unavailable empty false-zero',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final writes = <String>[];
      final pendingDrilldown = Completer<McDrilldownDetail?>();
      var hangDrilldown = false;
      var returnUnavailableEmpty = false;

      final items = <McFindingItem>[
        McFindingItem(
          findingKey: 'j55:import',
          ruleCode: 'MC-21',
          severity: McFindingSeverity.blocking,
          objectRef: 'imp_01',
          message: 'Незавершённый импорт выписки',
          ownerRole: 'primary_accountant',
          count: 3,
          findingRef: _ledgerRef(sourceCode: 'MC-21', includeTranslation: false),
          originConfirmed: true,
        ),
        McFindingItem(
          findingKey: 'j55:draft',
          ruleCode: 'MC-05',
          severity: McFindingSeverity.blocking,
          objectRef: 'draft_01',
          message: 'Непроведённый черновик реализации',
          ownerRole: 'chief_accountant',
          count: 1,
          findingRef: _ledgerRef(sourceCode: 'MC-05', includeTranslation: false),
          originConfirmed: true,
        ),
        McFindingItem(
          findingKey: 'j55:shift',
          ruleCode: 'MC-14',
          severity: McFindingSeverity.blocking,
          objectRef: 'shift_01',
          message: 'Пропущенная смена S',
          ownerRole: 'pos_operator',
          count: 1,
          findingRef: _ledgerRef(sourceCode: 'MC-14', includeTranslation: false),
          originConfirmed: true,
        ),
      ];

      final source = _FakeMonthCloseSource(
        onLoad: (orgId, bookCode, period) async {
          if (returnUnavailableEmpty) {
            return McReadinessSnapshot(
              orgId: orgId,
              bookCode: bookCode,
              bookTitle: 'РСБУ',
              postingPeriod: period,
              scheduleSha256: 's-empty',
              packSha256: 'p-empty',
              checksEvaluated: 36,
              passed: true,
              rows: const <McFindingItem>[],
              sourceErrors: const <McSourceError>[
                McSourceError(
                  sourceKey: 'pos.shifts',
                  code: 'aifina.shifts.unavailable',
                  message: 'Точка продаж недоступна (503)',
                  blocksClose: true,
                ),
              ],
            );
          }
          return McReadinessSnapshot(
            orgId: orgId,
            bookCode: bookCode,
            bookTitle: 'РСБУ',
            postingPeriod: period,
            scheduleSha256: 's-j55',
            packSha256: 'p-j55',
            checksEvaluated: 36,
            passed: false,
            rows: orgId == _orgA ? items : const <McFindingItem>[],
          );
        },
        onDrilldown: (orgId, finding, candidateId) async {
          if (hangDrilldown) return pendingDrilldown.future;
          return McDrilldownDetail(
            orgId: orgId,
            findingKey: finding.findingKey,
            route: finding.actionRoute,
            title: 'Основание · ${finding.objectRef}',
            documentId: finding.objectRef,
            ownerRole: finding.ownerRole,
            itemCount: finding.count,
            originalVersion: 'orig-v2',
            linkedPartKey: finding.findingKey == 'j55:shift' ? 'S' : '',
            linkedDecisionId: finding.findingKey == 'j55:shift' ? 'drf_01JTESTD1' : '',
          );
        },
      );

      await t.pumpWidget(
        _app(
          AfDualPersonaShell(
            api: _makeApi(_orgA, writePaths: writes),
            orgId: _orgA,
            initialSection: 'close',
            monthCloseSource: source,
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();

      // Open each of the three obstacles and verify owner, count, original version, and transition.
      for (final expected in const [
        ('j55:import', 'primary_accountant', 'Количество: 3'),
        ('j55:draft', 'chief_accountant', 'Количество: 1'),
        ('j55:shift', 'pos_operator', 'Количество: 1'),
      ]) {
        await t.ensureVisible(find.byKey(ValueKey('mc_open_${expected.$1}')));
        await t.pumpAndSettle();
        await t.tap(find.byKey(ValueKey('mc_open_${expected.$1}')));
        await t.pumpAndSettle();
        final meta = t.widget<Text>(find.byKey(const ValueKey('mc_detail_meta'))).data ?? '';
        expect(meta, contains('Ответственный: ${expected.$2}'));
        expect(meta, contains(expected.$3));
        expect(find.text('Версия оригинала: orig-v2'), findsOneWidget);
        if (expected.$1 == 'j55:shift') {
          expect(find.textContaining('Часть: S'), findsOneWidget);
          expect(find.textContaining('Решение D1: drf_01JTESTD1'), findsOneWidget);
        }
        await t.tap(find.byKey(const ValueKey('mc_back_btn')));
        await t.pumpAndSettle();
        final rowFocus = Focus.of(
          t.element(find.byKey(ValueKey('mc_row_${expected.$1}'))),
          scopeOk: false,
        );
        expect(rowFocus.hasFocus || rowFocus.hasPrimaryFocus, isTrue);
      }

      // Filter preserved on Back from drilldown.
      await t.enterText(find.byKey(const ValueKey('mc_filter_input')), 'shift');
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_row_j55:import')), findsNothing);
      expect(find.byKey(const ValueKey('mc_row_j55:shift')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('mc_open_j55:shift')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('mc_back_btn')));
      await t.pumpAndSettle();
      final filterField = t.widget<EditableText>(
        find.descendant(
          of: find.byKey(const ValueKey('mc_filter_input')),
          matching: find.byType(EditableText),
        ),
      );
      expect(filterField.controller.text, 'shift');

      // Switch org before in-flight drilldown resolves — foreign doc must never render.
      hangDrilldown = true;
      await t.tap(find.byKey(const ValueKey('mc_open_j55:shift')));
      await t.pump();
      await t.pumpWidget(
        _app(
          AfDualPersonaShell(
            api: _makeApi(_orgB, writePaths: writes),
            orgId: _orgB,
            initialSection: 'close',
            monthCloseSource: source,
            account: const SizedBox.shrink(),
          ),
        ),
      );
      await t.pumpAndSettle();
      pendingDrilldown.complete(
        const McDrilldownDetail(
          orgId: _orgA,
          findingKey: 'j55:shift',
          route: 'ledger.account.entries',
          title: 'СЕКРЕТ КОМПАНИИ А',
          documentId: 'doc_secret_org_a',
        ),
      );
      await t.pumpAndSettle();
      expect(find.textContaining('СЕКРЕТ КОМПАНИИ А'), findsNothing);
      expect(find.textContaining('doc_secret_org_a'), findsNothing);

      // Unavailable POS source with empty findings must never show "no active causes" or allow close.
      returnUnavailableEmpty = true;
      await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
      await t.pumpAndSettle();
      expect(find.text(kMcSourceUnavailableEmptyMsg), findsOneWidget);
      expect(find.text('Активных причин не найдено.'), findsNothing);
      expect(find.text('Закрытие недоступно'), findsOneWidget);
      expect(writes, isEmpty);
    },
  );

  test('Direct foreign finding in openDrilldown fails closed', () async {
    final ctrl = MonthCloseReadinessController();
    ctrl.clearOnContextChange(orgId: _orgB, period: _period, permissionsVersion: 'p7');
    var called = false;
    final src = _FakeMonthCloseSource(
      onLoad: (orgId, bookCode, period) async => throw UnimplementedError(),
      onDrilldown: (orgId, finding, candidateId) async {
        called = true;
        return null;
      },
    );
    await ctrl.openDrilldown(
      src,
      orgId: _orgB,
      finding: _mc01DocD(), // belongs to _orgA
      onChanged: () {},
    );
    expect(called, isFalse);
    expect(ctrl.drilldownStatus, McDrilldownStatus.forbidden);
    expect(ctrl.drilldownError, kMcForeignOrgMsg);
    expect(ctrl.drilldown, isNull);
  });
}
