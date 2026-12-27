/// Widget and controller tests for «Обновления правил → Влияние» (`J27a`: Z169, Z170).
library;

import 'package:aifina_client/src/shell/rule_update_impact_controller.dart';
import 'package:aifina_client/src/shell/rule_update_impact_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeRuleUpdateSource implements RuleUpdateImpactDataSource {
  PackImpactPreviewDto? previewToReturn;
  List<PackApplyLogItem> journalToReturn = const [];
  RuleUpdateApiException? failApply;
  int applyCalls = 0;

  @override
  Future<PackImpactPreviewDto> previewImpact({
    required String orgId,
    required String packCode,
  }) async =>
      previewToReturn!;

  @override
  Future<ApplyBundleReceipt> applyBundle({
    required String orgId,
    required String attemptKey,
    required String packCode,
    required String semver,
    required String contentSha256,
  }) async {
    applyCalls += 1;
    if (failApply != null) throw failApply!;
    return ApplyBundleReceipt(
      attemptKey: attemptKey,
      installId: 'tpi_01',
      packCode: packCode,
      semver: semver,
    );
  }

  @override
  Future<List<PackApplyLogItem>> loadApplyJournal({required String orgId}) async =>
      journalToReturn;
}

PackImpactPreviewDto _z169Preview({
  String orgId = 'org_A',
  String applicability = 'APPLICABLE',
  String entitlement = 'ENTITLED',
  bool canInstall = true,
}) =>
    PackImpactPreviewDto(
      orgId: orgId,
      packCode: 'RU_STAT',
      incomingSemver: '2.1.0',
      incomingSha256: 'a' * 64,
      jurisdiction: 'RU',
      channel: 'stable',
      applicabilityStatus: applicability,
      entitlementStatus: entitlement,
      canInstallNew: canInstall,
      extendsLicense: false,
      confirmsFiling: false,
      reconciliationKey: 'rk_z169',
      ruleImpacts: const [
        RuleIntervalImpactItem(
          ruleKey: 'RU_STAT/rate_dec',
          existingSource: 'r1 (1/10)',
          incomingSource: 'r2 (1/8)',
          recordedAtDate: '2027-01-05',
          retainedBefore: RuleDateRange(validFrom: '2026-12-01', validTo: '2026-12-29'),
          replaced: RuleDateRange(validFrom: '2026-12-29', validTo: '2026-12-31'),
          retainedAfter: RuleDateRange(validFrom: '2026-12-31'),
        ),
      ],
      affectedDocuments: const [
        AffectedDocumentItem(
          snapshotId: 'tax_R2',
          reportingPeriod: '2026-12',
          status: 'FILED_LOCKED',
        ),
      ],
    );

Widget _app(Widget child) => AfTheme(
  data: const AfThemeData(),
  child: WidgetsApp(
    color: const Color(0xFFFFFFFF),
    pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
      settings: settings,
      pageBuilder: (context, _, _) => builder(context),
    ),
    home: Directionality(textDirection: TextDirection.ltr, child: child),
  ),
);

void main() {
  testWidgets('Z169 shows both interval boundaries, source, date, and disables install without manage permission',
      (tester) async {
    final controller = RuleUpdateImpactController()
      ..setScope(
        orgId: 'org_A',
        role: 'chief_accountant',
        canManageRegcontent: false,
        originReturnId: 'tax_R2',
      );
    final source = _FakeRuleUpdateSource()..previewToReturn = _z169Preview();
    await controller.loadPreview(source, 'RU_STAT');

    var backCalled = false;
    await tester.pumpWidget(
      _app(
        ListenableBuilder(
          listenable: controller,
          builder: (_, __) => RuleUpdateImpactView(
            controller: controller,
            isWideOverride: true,
            onRefreshPreview: () {},
            onInstall: () => controller.applySelected(source, attemptKey: 'att-1'),
            onOpenJournal: controller.openJournalView,
            onBackToCalculation: () => backCalled = true,
          ),
        ),
      ),
    );

    expect(find.textContaining('До границы: [2026-12-01, 2026-12-29) · источник r1 (1/10)'), findsOneWidget);
    expect(find.textContaining('Заменяемый интервал: [2026-12-29, 2026-12-31) · источник r2 (1/8)'), findsOneWidget);
    expect(find.textContaining('После границы: [2026-12-31, ∞) · источник r1 (1/10)'), findsOneWidget);
    expect(find.textContaining('дата знания: 2027-01-05'), findsOneWidget);
    expect(find.textContaining('не продлевается'), findsOneWidget);
    expect(find.textContaining('не подтверждается'), findsOneWidget);
    expect(find.textContaining('FILED_LOCKED (не изменяется)'), findsOneWidget);
    expect(find.textContaining('Нет права tax.regcontent.manage'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('rule_update_install_btn')));
    await tester.pump();
    expect(source.applyCalls, 0);

    await tester.tap(find.byKey(const ValueKey('rule_update_back_btn')));
    expect(backCalled, isTrue);
  });

  test('Z170 distinguishes expired channel, scope mismatch, missing parent, and rollback', () async {
    final controller = RuleUpdateImpactController()
      ..setScope(orgId: 'org_A', role: 'org_admin', canManageRegcontent: true);
    final source = _FakeRuleUpdateSource();

    for (final (app, ent, expected) in [
      ('APPLICABLE', 'EXPIRED', 'Срок канала обновлений истёк'),
      ('SCOPE_MISMATCH', 'ENTITLED', 'другой области'),
      ('PARENT_MISSING', 'ENTITLED', 'родительский базовый пакет'),
      ('ROLLBACK_DETECTED', 'ENTITLED', 'откат на более старую версию'),
    ]) {
      source.previewToReturn = _z169Preview(
        applicability: app,
        entitlement: ent,
        canInstall: false,
      );
      await controller.loadPreview(source, 'RU_STAT');
      expect(controller.canPressInstall, isFalse);
      expect(controller.installBlockedReason, contains(expected));
    }
  });

  testWidgets('503 unknown outcome persists across resize, reconciles via journal, and org switch clears state',
      (tester) async {
    final controller = RuleUpdateImpactController()
      ..setScope(orgId: 'org_A', role: 'org_admin', canManageRegcontent: true);
    final source = _FakeRuleUpdateSource()
      ..previewToReturn = _z169Preview()
      ..failApply = const RuleUpdateApiException(
        status: 503,
        code: 'aifina.tax.unavailable',
        message: 'Связь прервана',
        unknownOutcome: true,
      );
    await controller.loadPreview(source, 'RU_STAT');
    await controller.applySelected(source, attemptKey: 'att-z169-1');
    expect(controller.pendingInstall?.unknownOutcome, isTrue);
    expect(controller.pendingInstall?.attemptKey, 'att-z169-1');

    // Render narrow viewport; pending banner stays intact and journal has explicit Back button.
    controller.openJournalView();
    await tester.pumpWidget(
      _app(
        ListenableBuilder(
          listenable: controller,
          builder: (_, __) => RuleUpdateImpactView(
            controller: controller,
            isWideOverride: false,
            onRefreshPreview: () {},
            onInstall: () {},
            onOpenJournal: controller.openJournalView,
            onBackToCalculation: () {},
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('rule_update_pending_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('rule_update_journal_back_btn')), findsOneWidget);

    // Reconcile via journal without calling apply again.
    source.journalToReturn = [
      PackApplyLogItem(
        entryId: 'log_1',
        packCode: 'RU_STAT',
        semver: '2.1.0',
        contentSha256: 'a' * 64,
        goldenPassed: true,
        recordedAtDate: '2027-01-05',
        attemptKey: 'att-z169-1',
      ),
    ];
    await controller.loadJournal(source);
    await tester.pump();
    expect(controller.pendingInstall, isNull);
    expect(controller.lastReceipt?.attemptKey, 'att-z169-1');
    expect(source.applyCalls, 1);

    // Switching organization clears previous org's preview, receipt, and journal.
    controller.setScope(orgId: 'org_B', role: 'chief_accountant', canManageRegcontent: false);
    expect(controller.preview, isNull);
    expect(controller.journal, isEmpty);
    expect(controller.lastReceipt, isNull);
  });
}
