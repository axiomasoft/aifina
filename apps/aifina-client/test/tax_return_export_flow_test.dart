import 'dart:async';

import 'package:aifina_client/src/shell/tax_return_export_controller.dart';
import 'package:aifina_client/src/shell/tax_return_export_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const String _shaR1 = '1111111111111111111111111111111111111111111111111111111111111111';
const String _shaR2 = '2222222222222222222222222222222222222222222222222222222222222222';
const String _shaR3 = '3333333333333333333333333333333333333333333333333333333333333333';

TaxReturnSnapshotItem _r1() => const TaxReturnSnapshotItem(
  returnId: 'tax_01R1',
  label: 'R1',
  orgId: 'org_01',
  formKnd: '1151001',
  formVersion: '5.12',
  reportingPeriod: '2026-12',
  monthSlice: 'M1',
  ruleRevision: 'r1',
  status: TaxReturnStatus.filedLocked,
  contentSha256: _shaR1,
  baseAmount: TaxReturnMoney(minor: '900000', currency: 'RUB'),
  taxAmount: TaxReturnMoney(minor: '90000', currency: 'RUB'),
  receiptId: 'S1',
  registers: [
    TaxReturnRegisterLink(
      registerId: 'reg_01',
      title: 'Регистр продаж',
      ruleCode: 'r1',
      periodSlice: '[2026-12-01, 2026-12-31)',
      baseAmount: TaxReturnMoney(minor: '900000', currency: 'RUB'),
      taxAmount: TaxReturnMoney(minor: '90000', currency: 'RUB'),
      operationId: 'doc_01',
      operationLabel: 'Реализация от 12.12',
    ),
  ],
);

TaxReturnSnapshotItem _r2() => const TaxReturnSnapshotItem(
  returnId: 'tax_01R2',
  label: 'R2',
  orgId: 'org_01',
  formKnd: '1151001',
  formVersion: '5.12',
  reportingPeriod: '2026-12',
  monthSlice: 'M2',
  ruleRevision: 'r1',
  status: TaxReturnStatus.readyForSign,
  contentSha256: _shaR2,
  baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
  taxAmount: TaxReturnMoney(minor: '102400', currency: 'RUB'),
  deltaFromPrevious: TaxReturnMoney(minor: '12400', currency: 'RUB'),
  receiptId: '',
  registers: [
    TaxReturnRegisterLink(
      registerId: 'reg_02',
      title: 'Регистр продаж M2',
      ruleCode: 'r1',
      periodSlice: '[2026-12-01, 2026-12-31)',
      baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
      taxAmount: TaxReturnMoney(minor: '102400', currency: 'RUB'),
      operationId: 'doc_02',
      operationLabel: 'Поздняя продажа от 30.12',
    ),
  ],
  issues: [
    TaxReturnControlIssue(
      code: 'KS_INCOMPLETE',
      kind: TaxReturnErrorKind.incompleteInputs,
      section: 'M2',
      message: 'Неполный набор частей для расчёта',
    ),
    TaxReturnControlIssue(
      code: 'KS_CRITICAL_01',
      kind: TaxReturnErrorKind.criticalRefusal,
      section: 'Раздел 3',
      message: 'Критическая ошибка контрольного соотношения',
    ),
  ],
);

TaxReturnSnapshotItem _r3() => const TaxReturnSnapshotItem(
  returnId: 'tax_01R3',
  label: 'R3',
  orgId: 'org_01',
  formKnd: '1151001',
  formVersion: '5.12',
  reportingPeriod: '2026-12',
  monthSlice: 'M2',
  ruleRevision: 'r2',
  status: TaxReturnStatus.readyForSign,
  contentSha256: _shaR3,
  baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
  taxAmount: TaxReturnMoney(minor: '105500', currency: 'RUB'),
  deltaFromPrevious: TaxReturnMoney(minor: '3100', currency: 'RUB'),
  receiptId: '',
  registers: [],
);

final class _FakeSource implements TaxReturnExportDataSource {
  List<TaxReturnSnapshotItem> items = [_r1(), _r2(), _r3()];
  Object? listError;
  Object? exportError;
  Object? archiveError;
  String? forcedExportSha;
  Completer<Map<String, Object?>>? pendingExportCompleter;
  Completer<List<TaxReturnSnapshotItem>>? pendingListCompleter;
  final Map<String, Map<String, Object?>> reconciled = {};
  final List<String> attemptKeys = [];

  @override
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  }) async {
    if (pendingListCompleter != null) return pendingListCompleter!.future;
    if (listError != null) throw listError!;
    return items;
  }

  @override
  Future<Map<String, Object?>> exportReturn({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String attemptKey,
    required String permissionsVersion,
  }) async {
    attemptKeys.add(attemptKey);
    if (pendingExportCompleter != null) return pendingExportCompleter!.future;
    if (exportError != null) throw exportError!;
    final isR1 = returnId == 'tax_01R1';
    final sha = forcedExportSha ?? expectedContentSha256;
    return <String, Object?>{
      'aggregateId': returnId,
      'status': isR1 ? 'FILED_LOCKED' : 'READY_FOR_SIGN',
      'contentSha256': sha,
      'formVersion': '5.12',
      'formKnd': '1151001',
      'xmlB64': 'PD94bWwvPg==',
      'pdfB64': 'JVBERi0xLjQ=',
      'historical': isR1,
      'signingAllowed': false,
      'archiveAccess': false,
      if (!isR1) 'digestToSign': 'aa' * 32,
    };
  }

  @override
  Future<Map<String, Object?>?> reconcileExport({
    required String orgId,
    required String attemptKey,
    required String permissionsVersion,
  }) async => reconciled[attemptKey];

  @override
  Future<TaxReturnArchiveSummary> inspectArchive({
    required String orgId,
    required String permissionsVersion,
  }) async {
    if (archiveError != null) throw archiveError!;
    return const TaxReturnArchiveSummary(
      archiveId: 'arc_Z92',
      originalCount: 3,
      totalMinor: '67600',
      currency: 'RUB',
    );
  }
}

ProblemDetails _problem(int status, String code, String detail, {String traceId = ''}) =>
    ProblemDetails(
      type: 'urn:aifina:problem:$code',
      code: code,
      title: code,
      detail: detail,
      status: status,
      traceId: traceId,
    );

void main() {
  Widget buildShell({
    required TaxReturnExportController controller,
    required _FakeSource source,
    required TextEditingController filterController,
    required Map<String, FocusNode> nodes,
    required VoidCallback rebuild,
    bool? isWide,
  }) {
    FocusNode nodeFor(String id) => nodes.putIfAbsent(id, () => FocusNode(debugLabel: id));
    return AfTheme(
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
            child: TaxReturnExportView(
              controller: controller,
              filterController: filterController,
              rowFocusFor: nodeFor,
              isWideOverride: isWide,
              onRefresh: () => controller.loadSnapshots(
                source,
                orgId: 'org_01',
                roleId: 'owner',
                permissionsVersion: 'p7',
                onChanged: rebuild,
              ),
              onFilterChanged: (v) {
                controller.setFilter(v);
                rebuild();
              },
              onSelectReturn: (id) => controller.selectReturn(id, onChanged: rebuild),
              onOpenRegister: (item, reg) =>
                  controller.openRegister(item, reg, onChanged: rebuild),
              onOpenOperation: (reg) => controller.openOperation(reg, onChanged: rebuild),
              onOpenErrors: (item) => controller.openErrors(item, onChanged: rebuild),
              onExportSelected: () => controller.exportSelected(
                source,
                attemptKey: 'exp-${controller.selectedReturnId}-${controller.exportAttempts + 1}',
                onChanged: rebuild,
              ),
              onReconcilePending: () => controller.reconcilePending(source, onChanged: rebuild),
              onOpenArchive: () => controller.openArchivePath(source, onChanged: rebuild),
              onBack: () {
                final targetId = controller.returnFocusId;
                controller.backFromDetail(onChanged: rebuild);
                if (controller.detailPanel == TaxReturnDetailPanel.none && targetId.isNotEmpty) {
                  nodes[targetId]?.requestFocus();
                }
              },
            ),
          ),
        ),
      ),
    );
  }

  testWidgets('drilldown, narrow back, focus return, filter retention, and same-snapshot export',
      (tester) async {
    final controller = TaxReturnExportController();
    final source = _FakeSource();
    final filterController = TextEditingController();
    final nodes = <String, FocusNode>{};
    addTearDown(filterController.dispose);
    addTearDown(() {
      for (final n in nodes.values) {
        n.dispose();
      }
    });

    late StateSetter setStateRef;
    var wide = false;
    await tester.pumpWidget(
      StatefulBuilder(
        builder: (_, setState) {
          setStateRef = setState;
          return buildShell(
            controller: controller,
            source: source,
            filterController: filterController,
            nodes: nodes,
            rebuild: () => setState(() {}),
            isWide: wide,
          );
        },
      ),
    );
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'owner',
      permissionsVersion: 'p7',
      onChanged: () => setStateRef(() {}),
    );
    await tester.pump();

    // Filter to M2 and select R2.
    await tester.enterText(find.byKey(const ValueKey('tax_return_filter_input')), 'R2');
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_row_tax_01R2')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_row_tax_01R1')), findsNothing);

    await tester.tap(find.byKey(const ValueKey('tax_return_select_tax_01R2')));
    await tester.pump();
    expect(find.textContaining(_shaR2), findsOneWidget);

    // Drill down: R2 -> Register -> Operation -> Narrow Back -> Register -> Back.
    final sw = Stopwatch()..start();
    await tester.tap(find.byKey(const ValueKey('tax_return_register_btn_tax_01R2')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_register_panel')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('tax_return_operation_btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_operation_panel')), findsOneWidget);
    expect(find.textContaining('doc_02'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('tax_return_back_btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_register_panel')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('tax_return_back_btn')));
    await tester.pump();
    sw.stop();
    expect(controller.detailPanel, TaxReturnDetailPanel.none);
    expect(controller.filterQuery, 'R2');
    expect(controller.selectedReturnId, 'tax_01R2');
    expect(nodes['tax_01R2']?.hasFocus, isTrue);
    expect(sw.elapsedMilliseconds, lessThan(5000));

    // Export R2: header digest matches file digest; signingAllowed=false, archiveAccess=false.
    await tester.tap(find.byKey(const ValueKey('tax_return_export_btn')));
    await tester.pump();
    expect(controller.activeExport?.contentSha256, _shaR2);
    expect(controller.activeExport?.signingAllowed, isFalse);
    expect(controller.activeExport?.archiveAccess, isFalse);
    expect(find.byKey(const ValueKey('tax_return_export_banner')), findsOneWidget);

    // Substituting M1/R1 digest for R2 fails closed with 409 mismatch.
    source.forcedExportSha = _shaR1;
    await tester.tap(find.byKey(const ValueKey('tax_return_export_btn')));
    await tester.pump();
    expect(controller.activeExport, isNull);
    expect(controller.errorCode, 'aifina.tax.return_binding_mismatch');
    source.forcedExportSha = null;

    // Errors panel distinguishes incomplete inputs vs critical refusal.
    await tester.tap(find.byKey(const ValueKey('tax_return_errors_btn_tax_01R2')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_issue_KS_INCOMPLETE')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_issue_KS_CRITICAL_01')), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(controller.detailPanel, TaxReturnDetailPanel.none);

    // Clear filter and export historical R1 without digestToSign.
    await tester.enterText(find.byKey(const ValueKey('tax_return_filter_input')), '');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('tax_return_select_tax_01R1')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('tax_return_export_btn')));
    await tester.pump();
    expect(controller.activeExport?.historical, isTrue);
    expect(controller.activeExport?.digestToSign, isNull);
    expect(controller.activeExport?.contentSha256, _shaR1);

    // Separate archive path denies when lacking doc.archive.export_93nk.
    source.archiveError = _problem(403, 'aifina.authz.access_denied', 'archive forbidden');
    await tester.tap(find.byKey(const ValueKey('tax_return_archive_btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_archive_error')), findsOneWidget);
    expect(find.textContaining('doc.archive.export_93nk'), findsWidgets);

    // Switch layout width and verify state remains in host-side controller.
    wide = true;
    setStateRef(() {});
    await tester.pump();
    expect(controller.selectedReturnId, 'tax_01R1');
    expect(controller.activeExport?.contentSha256, _shaR1);
  });

  test('negative transitions: 403/503, resize pending recovery, late drop, and vanished object',
      () async {
    final controller = TaxReturnExportController();
    final source = _FakeSource();
    void noop() {}

    // 1. 403 before entry fails closed.
    source.listError = _problem(403, 'aifina.authz.access_denied', 'denied', traceId: 'trc_01');
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'primary_accountant',
      permissionsVersion: 'p7',
      onChanged: noop,
    );
    expect(controller.status, TaxReturnViewStatus.forbidden);
    expect(controller.allSnapshots, isEmpty);
    expect(controller.supportRef, 'trc_01');

    // 2. Load ok, then 503 during export preserves attemptKey and reconciles without duplicate.
    source.listError = null;
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'owner',
      permissionsVersion: 'p7',
      onChanged: noop,
    );
    controller.selectReturn('tax_01R2', onChanged: noop);
    source.exportError = _problem(503, 'aifina.tax.export_unavailable', 'gateway down');
    await controller.exportSelected(source, attemptKey: 'exp-q2-001', onChanged: noop);
    expect(controller.pendingExport?.attemptKey, 'exp-q2-001');
    expect(controller.activeExport, isNull);
    source.exportError = null;
    source.reconciled['exp-q2-001'] = <String, Object?>{
      'aggregateId': 'tax_01R2',
      'status': 'READY_FOR_SIGN',
      'contentSha256': _shaR2,
      'formVersion': '5.12',
      'formKnd': '1151001',
      'xmlB64': 'PD94bWwvPg==',
      'pdfB64': 'JVBERi0xLjQ=',
      'historical': false,
      'signingAllowed': false,
      'archiveAccess': false,
      'digestToSign': 'aa' * 32,
    };
    await controller.reconcilePending(source, onChanged: noop);
    expect(controller.pendingExport, isNull);
    expect(controller.activeExport?.contentSha256, _shaR2);

    // 3. Vanished selected object is never auto-substituted with another version.
    source.items = [_r1(), _r3()];
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'owner',
      permissionsVersion: 'p7',
      onChanged: noop,
    );
    expect(controller.selectedReturnId, isEmpty);
    expect(controller.activeExport, isNull);
    expect(controller.errorCode, 'aifina.tax.snapshot_unavailable');

    // 4. Late response after p7 -> p8 revocation is dropped and all details wiped.
    source.items = [_r1(), _r2()];
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'owner',
      permissionsVersion: 'p7',
      onChanged: noop,
    );
    controller.selectReturn('tax_01R2', onChanged: noop);
    final inflight = Completer<Map<String, Object?>>();
    source.pendingExportCompleter = inflight;
    final expFuture = controller.exportSelected(source, attemptKey: 'exp-late', onChanged: noop);
    controller.clearOnRevocation(message: 'revoked p8');
    inflight.complete(<String, Object?>{
      'aggregateId': 'tax_01R2',
      'status': 'READY_FOR_SIGN',
      'contentSha256': _shaR2,
      'formVersion': '5.12',
      'formKnd': '1151001',
      'xmlB64': 'PD94bWwvPg==',
      'pdfB64': 'JVBERi0xLjQ=',
      'historical': false,
      'signingAllowed': false,
      'archiveAccess': false,
    });
    await expFuture;
    expect(controller.status, TaxReturnViewStatus.forbidden);
    expect(controller.activeExport, isNull);
    expect(controller.allSnapshots, isEmpty);

    // 5. Org switch clears previous org state.
    source.pendingExportCompleter = null;
    controller.clearOnContextChange(orgId: 'org_02', roleId: 'owner', permissionsVersion: 'p8');
    expect(controller.orgId, 'org_02');
    expect(controller.selectedReturnId, isEmpty);
    expect(controller.allSnapshots, isEmpty);

    // 6. reconcilePending also rejects signingAllowed/archiveAccess/historical digestToSign.
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'owner',
      permissionsVersion: 'p8',
      onChanged: noop,
    );
    controller.selectReturn('tax_01R1', onChanged: noop);
    source.exportError = _problem(503, 'aifina.tax.export_unavailable', 'gateway down');
    await controller.exportSelected(source, attemptKey: 'exp-r1-sec', onChanged: noop);
    source.exportError = null;
    source.reconciled['exp-r1-sec'] = <String, Object?>{
      'aggregateId': 'tax_01R1',
      'status': 'FILED_LOCKED',
      'contentSha256': _shaR1,
      'formVersion': '5.12',
      'formKnd': '1151001',
      'xmlB64': 'PD94bWwvPg==',
      'pdfB64': 'JVBERi0xLjQ=',
      'historical': true,
      'signingAllowed': false,
      'archiveAccess': false,
      'digestToSign': 'bb' * 32,
    };
    await controller.reconcilePending(source, onChanged: noop);
    expect(controller.activeExport, isNull);
    expect(controller.errorCode, 'aifina.tax.return_binding_mismatch');
  });

  testWidgets('Tax calculation drilldown: R2/R3 delta 3100, late part 124000, denied primary doc, empty mode/period CTA',
      (tester) async {
    final controller = TaxReturnExportController();
    final source = _FakeSource();
    final filterController = TextEditingController();
    final nodes = <String, FocusNode>{};
    addTearDown(filterController.dispose);
    addTearDown(() {
      for (final n in nodes.values) {
        n.dispose();
      }
    });

    const restrictedR2 = TaxReturnSnapshotItem(
      returnId: 'tax_01R2',
      label: 'R2',
      orgId: 'org_01',
      formKnd: '1151001',
      formVersion: '5.12',
      reportingPeriod: '2026-12',
      monthSlice: 'M2',
      ruleRevision: 'r1',
      status: TaxReturnStatus.readyForSign,
      contentSha256: _shaR2,
      baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
      taxAmount: TaxReturnMoney(minor: '102400', currency: 'RUB'),
      deltaFromPrevious: TaxReturnMoney(minor: '12400', currency: 'RUB'),
      receiptId: '',
      registers: [
        TaxReturnRegisterLink(
          registerId: 'reg_m2_late',
          title: 'Поздняя часть M2 (124000 коп.)',
          ruleCode: 'r1',
          periodSlice: '[2026-12-01, 2026-12-31)',
          baseAmount: TaxReturnMoney(minor: '124000', currency: 'RUB'),
          taxAmount: TaxReturnMoney(minor: '12400', currency: 'RUB'),
          operationId: 'doc_secret_late',
          operationLabel: 'Закрытый первичный документ',
          operationAccessible: false,
        ),
      ],
    );
    source.items = [_r1(), restrictedR2, _r3()];

    late StateSetter setStateRef;
    await tester.pumpWidget(
      StatefulBuilder(
        builder: (_, setState) {
          setStateRef = setState;
          return buildShell(
            controller: controller,
            source: source,
            filterController: filterController,
            nodes: nodes,
            rebuild: () => setState(() {}),
            isWide: true,
          );
        },
      ),
    );
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'chief_accountant',
      permissionsVersion: 'p7',
      onChanged: () => setStateRef(() {}),
    );
    await tester.pump();

    // Verify R1 preserved, R2 r1 = 102400 from 1024000, R3 r2 = 105500 with delta 3100.
    expect(find.textContaining('R1 · FILED_LOCKED'), findsOneWidget);
    expect(find.textContaining('1024000 коп. RUB'), findsWidgets);
    expect(find.textContaining('102400 коп. RUB'), findsOneWidget);
    expect(find.textContaining('105500 коп. RUB'), findsOneWidget);
    expect(find.textContaining('Дельта: 3100 коп. RUB'), findsOneWidget);

    // Open R2 register -> late part 124000 коп. visible; opening restricted primary doc hides details.
    await tester.tap(find.byKey(const ValueKey('tax_return_register_btn_tax_01R2')));
    await tester.pump();
    expect(find.textContaining('Поздняя часть M2 (124000 коп.)'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('tax_return_operation_btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_operation_denied')), findsOneWidget);
    expect(find.textContaining('doc_secret_late'), findsNothing);
    expect(find.textContaining('Закрытый первичный документ'), findsNothing);

    // Back returns to register cleanly.
    await tester.tap(find.byKey(const ValueKey('tax_return_back_btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_register_panel')), findsOneWidget);

    // Full empty answer exposes «Выбрать режим и период»; filtered empty hides it.
    source.items = const [];
    await controller.loadSnapshots(
      source,
      orgId: 'org_01',
      roleId: 'chief_accountant',
      permissionsVersion: 'p8',
      onChanged: () => setStateRef(() {}),
    );
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_select_mode_period_btn')), findsOneWidget);

    await tester.enterText(find.byKey(const ValueKey('tax_return_filter_input')), 'NO_MATCH');
    await tester.pump();
    expect(find.text('По фильтру снимки расчёта не найдены.'), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_select_mode_period_btn')), findsNothing);
  });
}
