import 'dart:async';

import 'package:aifina_client/src/bank/bank_statement_import_controller.dart';
import 'package:aifina_client/src/bank/bank_statement_import_view.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrg = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const _kDay = '2026-12-21';
const _kPrevDay = '2026-12-20';
const _kAccountS = BankAccountOption(
  accountId: 'pay_acc_s_001',
  account20: '40702810400000000001',
  connectionId: 'pay_conn_001',
  label: 'Счёт S',
  currency: 'RUB',
  lastConfirmedVersion: 'v1',
  lastConfirmedDate: _kPrevDay,
);

BankStatementPreview _makePreview({
  required String intentKey,
  required BankCoverageStatus coverage,
  int previewVersion = 1,
  BankMoney? opening,
  BankMoney? closing,
  List<String> unknownAccounts = const <String>[],
  List<BankAttemptLine> lines = const <BankAttemptLine>[],
  Map<String, BankCurrencyTotals> totals = const <String, BankCurrencyTotals>{},
}) =>
    BankStatementPreview(
      contractVersion: '2',
      attemptId: 'att_$intentKey',
      intentKey: intentKey,
      previewVersion: previewVersion,
      sourceSha256: 'a' * 64,
      accountId: _kAccountS.accountId,
      account20: _kAccountS.account20,
      currency: 'RUB',
      periodStart: _kDay,
      periodEnd: _kDay,
      coverage: coverage,
      openingBalance: opening,
      closingBalance: closing,
      previousConfirmedDate: _kPrevDay,
      unknownAccounts: unknownAccounts,
      lines: lines,
      totalsByCurrency: totals,
    );

class _FakeBankSource implements BankStatementImportDataSource {
  int stageCalls = 0;
  int syncCalls = 0;
  int acceptCalls = 0;
  int lookupCalls = 0;
  int receiptCalls = 0;
  int unprocessedCalls = 0;
  List<int> lastSelectedIndices = const <int>[];

  Future<List<BankAccountOption>> Function(String orgId)? onListAccounts;
  Future<BankStatementPreview> Function(BankPickedFile file, String intentKey)? onStageFile;
  Future<BankSyncJobStatus> Function(String intentKey)? onRequestSync;
  Future<BankSyncJobStatus> Function(String intentKey)? onLookup;
  Future<BankAcceptanceReceipt> Function(BankStatementPreview preview, List<int> selected, String intentKey)? onAccept;
  Future<BankAcceptanceReceipt?> Function(String intentKey)? onReceipt;
  Future<List<BankUnprocessedItem>> Function(String intentKey)? onUnprocessed;

  @override
  Future<List<BankAccountOption>> listAccounts({required String orgId}) =>
      onListAccounts?.call(orgId) ?? Future.value(const <BankAccountOption>[_kAccountS]);

  @override
  Future<BankStatementPreview> stageFile({
    required String orgId,
    required BankAccountOption account,
    required BankPickedFile file,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) {
    stageCalls++;
    return onStageFile!(file, intentKey);
  }

  @override
  Future<BankSyncJobStatus> requestSync({
    required String orgId,
    required BankAccountOption account,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) {
    syncCalls++;
    return onRequestSync!(intentKey);
  }

  @override
  Future<BankSyncJobStatus> lookupByIntent({required String orgId, required String intentKey}) {
    lookupCalls++;
    return onLookup!(intentKey);
  }

  @override
  Future<BankAcceptanceReceipt> acceptSelection({
    required String orgId,
    required BankStatementPreview preview,
    required List<int> selectedIndices,
    required String intentKey,
  }) {
    acceptCalls++;
    lastSelectedIndices = List<int>.of(selectedIndices);
    return onAccept!(preview, selectedIndices, intentKey);
  }

  @override
  Future<BankAcceptanceReceipt?> readReceipt({required String orgId, required String intentKey}) {
    receiptCalls++;
    return onReceipt?.call(intentKey) ?? Future.value(null);
  }

  @override
  Future<List<BankUnprocessedItem>> readUnprocessed({required String orgId, required String intentKey}) {
    unprocessedCalls++;
    return onUnprocessed?.call(intentKey) ?? Future.value(const <BankUnprocessedItem>[]);
  }
}

class _FakePersonaTransport implements PersonaTransport {
  String activeRole = 'bank_treasury_operator';

  @override
  Future<void> activate(String role) async {
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrg,
        'orgTitle': 'Synthetic Org',
        'period': _kDay,
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'studio.bank_statements',
          'title': 'Оператор банка',
          'navSections': const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'bank_treasury_operator',
            'screenKey': 'studio.bank_statements',
            'title': 'Оператор банка',
            'navSections': const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': _kOrg,
      'orgTitle': 'Synthetic Org',
      'role': activeRole,
      'permissionsVersion': 'p1',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'bank_statements',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'bank.statements',
            'title': 'Выписки',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
    };
  }
}

Widget _wrapView({
  required BankStatementImportController controller,
  required BankStatementImportDataSource source,
  required FocusNode fileFocus,
  required FocusNode syncFocus,
  BankFilePicker? picker,
  VoidCallback? onRequestAccess,
}) =>
    AfAppRoot(
      home: AfPage(
        body: SingleChildScrollView(
          child: StatefulBuilder(
            builder: (context, setState) => BankStatementImportView(
              controller: controller,
              fileButtonFocus: fileFocus,
              syncButtonFocus: syncFocus,
              onReloadAccounts: () => unawaited(controller.loadAccounts(source, onChanged: () => setState(() {}))),
              onSelectAccount: (acc) => controller.selectAccount(acc, onChanged: () => setState(() {})),
              onUploadFile: () => unawaited(
                controller
                    .pickAndStageFile(source, picker, onChanged: () => setState(() {}))
                    .then((ok) {
                  if (!ok) fileFocus.requestFocus();
                }),
              ),
              onRequestSync: () => unawaited(controller.requestBankSync(source, onChanged: () => setState(() {}))),
              onToggleLine: (idx) => controller.toggleLine(idx, onChanged: () => setState(() {})),
              onCancelPreview: () {
                controller.cancelPreview(onChanged: () => setState(() {}));
                fileFocus.requestFocus();
              },
              onAcceptSelected: () => unawaited(controller.acceptSelected(source, onChanged: () => setState(() {}))),
              onRecoverByIntent: () => unawaited(controller.recoverByIntent(source, onChanged: () => setState(() {}))),
              onOpenUnprocessed: () => unawaited(controller.openUnprocessed(source, onChanged: () => setState(() {}))),
              onBackToAccounts: () => controller.backToAccounts(onChanged: () => setState(() {})),
              onRequestAccess: onRequestAccess,
            ),
          ),
        ),
      ),
    );

void main() {
  testWidgets('Z108: zero-length file, confirmed empty day pair, missing evidence, and 403 access denial', (t) async {
    final source = _FakeBankSource();
    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewSubmission: true);
    final fileFocus = FocusNode();
    final syncFocus = FocusNode();
    addTearDown(() {
      fileFocus.dispose();
      syncFocus.dispose();
    });

    int pickStep = 0;
    Future<BankPickedFile?> picker() async {
      pickStep++;
      if (pickStep == 1) return const BankPickedFile(name: 'empty.txt', base64Bytes: '', byteLength: 0);
      return const BankPickedFile(name: 'day.txt', base64Bytes: 'AQID', byteLength: 3);
    }

    source.onStageFile = (_, intent) async {
      if (pickStep == 2) {
        return _makePreview(
          intentKey: intent,
          coverage: BankCoverageStatus.confirmedEmptyDay,
          opening: const BankMoney(minor: '42000000', currency: 'RUB'),
          closing: const BankMoney(minor: '42000000', currency: 'RUB'),
        );
      }
      if (pickStep == 3) {
        return _makePreview(intentKey: intent, coverage: BankCoverageStatus.missingEvidence);
      }
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:forbidden',
        code: 'aifina.auth.forbidden',
        title: 'Forbidden',
        detail: 'Missing bank.statement.import_match',
        status: 403,
      );
    };

    await ctrl.loadAccounts(source, onChanged: () {});
    await t.pumpWidget(_wrapView(controller: ctrl, source: source, fileFocus: fileFocus, syncFocus: syncFocus, picker: picker));
    await t.pumpAndSettle();

    // 1. Zero-length file rejected with reason.
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('ZERO_LENGTH'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_coverage_badge')), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('bank_import_accept_btn'))).onPressed, isNull);
    expect(source.stageCalls, 0);

    // 2. Confirmed empty day with 42000000 -> 42000000 pair.
    await t.tap(find.byKey(const ValueKey('bank_import_cancel_preview_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('42000000 → 42000000'), findsOneWidget);
    expect(find.textContaining(_kPrevDay), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('bank_import_accept_btn'))).onPressed, isNotNull);

    // 3. Missing evidence disables confirmation and keeps previous date separate.
    await t.tap(find.byKey(const ValueKey('bank_import_cancel_preview_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Нет подтверждения остатков'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_preview_prev_date')), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('bank_import_accept_btn'))).onPressed, isNull);

    // 4. 403 hides preview, preserves role, exposes contact hint and access request.
    bool accessRequested = false;
    await t.pumpWidget(
      _wrapView(
        controller: ctrl,
        source: source,
        fileFocus: fileFocus,
        syncFocus: syncFocus,
        picker: picker,
        onRequestAccess: () => accessRequested = true,
      ),
    );
    await t.tap(find.byKey(const ValueKey('bank_import_cancel_preview_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_forbidden_stage')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_contact_hint')), findsOneWidget);
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_last_confirmed_version')), findsOneWidget);
    expect(ctrl.preview, isNull);
    await t.tap(find.byKey(const ValueKey('bank_import_request_access_btn')));
    expect(accessRequested, isTrue);
  });

  testWidgets('Z109 & Z117: R+U preview totals, unknown account X, cancel focus return, and 6-item unprocessed report', (t) async {
    final source = _FakeBankSource();
    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewSubmission: true);
    final fileFocus = FocusNode();
    final syncFocus = FocusNode();
    addTearDown(() {
      fileFocus.dispose();
      syncFocus.dispose();
    });

    final sixLines = <BankAttemptLine>[
      const BankAttemptLine(lineIndex: 0, disposition: BankEntryDisposition.newEntry, selected: true, amount: BankMoney(minor: '7000000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'Аренда R'),
      const BankAttemptLine(lineIndex: 1, disposition: BankEntryDisposition.newEntry, selected: true, amount: BankMoney(minor: '7000000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'Услуга U'),
      const BankAttemptLine(lineIndex: 2, disposition: BankEntryDisposition.duplicate, selected: false, amount: BankMoney(minor: '7000000', currency: 'RUB'), isCredit: false, bookingDate: _kPrevDay, purpose: 'Повтор вчера'),
      const BankAttemptLine(lineIndex: 3, disposition: BankEntryDisposition.pendingReview, selected: false, amount: BankMoney(minor: '500000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'Спорное совпадение', reasonCode: 'AMBIGUOUS_MATCH'),
      const BankAttemptLine(lineIndex: 4, disposition: BankEntryDisposition.pendingReview, selected: false, amount: BankMoney(minor: '300000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'Без статьи', reasonCode: 'MISSING_ARTICLE'),
      const BankAttemptLine(lineIndex: 5, disposition: BankEntryDisposition.rejected, selected: false, amount: BankMoney(minor: '100000', currency: 'RUB'), isCredit: false, bookingDate: '2026-13-99', purpose: 'Недопустимая дата', reasonCode: 'INVALID_BOOKING_DATE'),
    ];

    source.onStageFile = (_, intent) async => _makePreview(
          intentKey: intent,
          coverage: BankCoverageStatus.partial,
          unknownAccounts: const <String>['40702810400000000999 (X)'],
          lines: sixLines,
          totals: const <String, BankCurrencyTotals>{
            'RUB': BankCurrencyTotals(
              currency: 'RUB',
              newOutflowMinor: '14000000',
              duplicateOutflowMinor: '7000000',
              totalSourceCount: 6,
            ),
          },
        );
    source.onAccept = (preview, selected, intent) async => BankAcceptanceReceipt(
          receiptId: 'rcp_z117',
          intentKey: intent,
          accountId: preview.accountId,
          previewVersion: preview.previewVersion,
          lastConfirmedVersion: 2,
          addedIds: const <String>['tx_r', 'tx_u'],
          duplicateIds: const <String>['tx_dup'],
          addedCount: 2,
          duplicateCount: 1,
          pendingCount: 2,
          rejectedCount: 1,
          linkedDocRefs: const <String, String>{'tx_r': 'doc_r_rent'},
        );
    source.onUnprocessed = (_) async => const <BankUnprocessedItem>[
          BankUnprocessedItem(lineIndex: 3, disposition: BankEntryDisposition.pendingReview, reasonCode: 'AMBIGUOUS_MATCH', availableAction: 'Сопоставить вручную', purpose: 'Спорное совпадение'),
          BankUnprocessedItem(lineIndex: 4, disposition: BankEntryDisposition.pendingReview, reasonCode: 'MISSING_ARTICLE', availableAction: 'Указать статью', purpose: 'Без статьи'),
          BankUnprocessedItem(lineIndex: 5, disposition: BankEntryDisposition.rejected, reasonCode: 'INVALID_BOOKING_DATE', availableAction: 'Исправить источник', purpose: 'Недопустимая дата'),
        ];

    await ctrl.loadAccounts(source, onChanged: () {});
    await t.pumpWidget(
      _wrapView(
        controller: ctrl,
        source: source,
        fileFocus: fileFocus,
        syncFocus: syncFocus,
        picker: () async => const BankPickedFile(name: 'six.txt', base64Bytes: 'AQID', byteLength: 3),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.text('Новых: 2'), findsOneWidget);
    expect(find.text('Повторов: 1'), findsOneWidget);
    expect(find.text('Ожидают: 2'), findsOneWidget);
    expect(find.text('Отклонённых: 1'), findsOneWidget);
    expect(find.textContaining('14000000'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_unknown_accounts')), findsOneWidget);

    // Cancel clears preview with zero accept calls and restores focus to trigger button.
    final cancelBtn = find.byKey(const ValueKey('bank_import_cancel_preview_btn'));
    await t.ensureVisible(cancelBtn);
    await t.tap(cancelBtn);
    await t.pumpAndSettle();
    expect(source.acceptCalls, 0);
    expect(ctrl.preview, isNull);
    expect(fileFocus.hasFocus, isTrue);

    // Reopen, accept R+U, inspect receipt and 3-item unprocessed report.
    final uploadBtn = find.byKey(const ValueKey('bank_import_upload_file_btn'));
    await t.ensureVisible(uploadBtn);
    await t.tap(uploadBtn);
    await t.pumpAndSettle();
    final acceptBtn = find.byKey(const ValueKey('bank_import_accept_btn'));
    await t.ensureVisible(acceptBtn);
    await t.tap(acceptBtn);
    await t.pumpAndSettle();
    expect(source.lastSelectedIndices, const <int>[0, 1]);
    expect(find.text('Добавлено: 2, повтор: 1, ожидают: 2, отклонена: 1'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_doc_link_tx_r')), findsOneWidget);
    expect(find.text('Подтверждённая версия: v2'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('bank_import_open_unprocessed_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_unprocessed_3')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_unprocessed_4')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_unprocessed_5')), findsOneWidget);
  });

  testWidgets('Z110, Z111, Z119: queued sync != movement, drop recovery by intent (read-only), stale & mismatch 409', (t) async {
    final source = _FakeBankSource();
    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewSubmission: true);
    final fileFocus = FocusNode();
    final syncFocus = FocusNode();
    addTearDown(() {
      fileFocus.dispose();
      syncFocus.dispose();
    });

    source.onRequestSync = (intent) async => BankSyncJobStatus(
          intentKey: intent,
          status: 'QUEUED',
          mode: 'REVIEW_ONLY',
          periodStart: _kDay,
          periodEnd: _kDay,
        );
    source.onLookup = (intent) async => BankSyncJobStatus(
          intentKey: intent,
          status: 'DONE',
          mode: 'REVIEW_ONLY',
          stageStatus: 'PARSED_AWAITING_REVIEW',
          periodStart: _kDay,
          periodEnd: _kDay,
          preview: _makePreview(
            intentKey: intent,
            coverage: BankCoverageStatus.complete,
            lines: const <BankAttemptLine>[
              BankAttemptLine(lineIndex: 0, disposition: BankEntryDisposition.newEntry, selected: true, amount: BankMoney(minor: '7000000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'R'),
              BankAttemptLine(lineIndex: 1, disposition: BankEntryDisposition.newEntry, selected: true, amount: BankMoney(minor: '7000000', currency: 'RUB'), isCredit: false, bookingDate: _kDay, purpose: 'U'),
            ],
          ),
        );

    int acceptAttempt = 0;
    source.onAccept = (_, _, _) async {
      acceptAttempt++;
      if (acceptAttempt == 1) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:bank:stale_preview',
          code: 'aifina.bank.stale_preview',
          title: 'Stale',
          detail: 'Preview changed',
          status: 409,
        );
      }
      if (acceptAttempt == 2) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:idempotency:payload_mismatch',
          code: 'aifina.idempotency.payload_mismatch',
          title: 'Conflict',
          detail: 'Body mismatch',
          status: 409,
        );
      }
      throw const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        title: 'Timeout',
        detail: 'Connection dropped',
        status: 504,
        retryable: true,
      );
    };

    await ctrl.loadAccounts(source, onChanged: () {});
    await t.pumpWidget(_wrapView(controller: ctrl, source: source, fileFocus: fileFocus, syncFocus: syncFocus));
    await t.pumpAndSettle();

    // Z111: queued status never shown as movement.
    await t.tap(find.byKey(const ValueKey('bank_import_request_sync_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Ожидает ответа банка (не движение)'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_accepted_stage')), findsNothing);

    // Recover staged preview by intent key (read-only).
    await t.tap(find.byKey(const ValueKey('bank_import_check_status_btn')));
    await t.pumpAndSettle();
    expect(source.syncCalls, 1);
    expect(source.lookupCalls, 1);
    expect(find.byKey(const ValueKey('bank_import_preview_stage')), findsOneWidget);

    // Z119: stale preview -> banner, payload mismatch -> error, timeout -> unknown outcome lock.
    await t.tap(find.byKey(const ValueKey('bank_import_accept_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_stale_banner')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('bank_import_accept_btn')));
    await t.pumpAndSettle();
    expect(find.text('aifina.idempotency.payload_mismatch'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('bank_import_accept_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_pending_banner')), findsOneWidget);
    expect(ctrl.hasPendingOutcome, isTrue);

    // Z110: recovery reads receipt by same intentKey with ZERO additional accept POST calls.
    source.onReceipt = (intent) async => BankAcceptanceReceipt(
          receiptId: 'rcp_recovered',
          intentKey: intent,
          accountId: _kAccountS.accountId,
          previewVersion: 1,
          lastConfirmedVersion: 2,
          addedIds: const <String>['tx_r', 'tx_u'],
          duplicateIds: const <String>[],
          addedCount: 2,
          duplicateCount: 0,
          pendingCount: 0,
          rejectedCount: 0,
        );
    final acceptsBeforeRecovery = source.acceptCalls;
    await t.tap(find.byKey(const ValueKey('bank_import_recover_btn')));
    await t.pumpAndSettle();
    expect(source.acceptCalls, acceptsBeforeRecovery);
    expect(find.byKey(const ValueKey('bank_import_accepted_stage')), findsOneWidget);
    expect(find.textContaining('rcp_recovered'), findsOneWidget);
  });

  testWidgets('Shell integration: role preservation on menu/cancel, resize, pause/resume, 503, and rollback hides submission', (t) async {
    final source = _FakeBankSource();
    final transport = _FakePersonaTransport();
    source.onRequestSync = (_) async => throw const ProblemDetails(
      type: 'urn:aifina:problem:bank:channel_unavailable',
      code: 'aifina.bank.channel_unavailable',
      title: 'Unavailable',
      detail: 'Bank sync channel temporarily unavailable',
      status: 503,
      retryable: true,
    );
    source.onLookup = (intent) async => BankSyncJobStatus(
      intentKey: intent,
      status: 'QUEUED',
      mode: 'REVIEW_ONLY',
      periodStart: _kDay,
      periodEnd: _kDay,
    );
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankStatementsSource: source,
          bankFilePicker: () async => null, // operator cancels system file dialog
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('bank_import_root')), findsOneWidget);
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);

    // Open via side menu button and keep role unchanged.
    await t.tap(find.byKey(const ValueKey('shell_nav_statements')));
    await t.pumpAndSettle();
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);

    // Cancel file dialog -> role unchanged, notice visible, focus returns to upload button.
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_cancel_notice')), findsOneWidget);
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);

    // 503 on sync -> marks pending unknown outcome with intentKey preserved across resize and pause/resume.
    await t.tap(find.byKey(const ValueKey('bank_import_request_sync_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_pending_banner')), findsOneWidget);
    final savedIntent = find.byKey(const ValueKey('bank_import_intent_key'));
    final savedIntentText = t.widget<Text>(savedIntent).data;
    expect(savedIntentText, contains('Ключ попытки:'));

    // Resize 1400 -> 360 -> 1024 without losing screen, role, or pending intentKey.
    t.view.physicalSize = const Size(360, 800);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_pending_banner')), findsOneWidget);
    t.view.physicalSize = const Size(1024, 768);
    await t.pumpAndSettle();
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('bank_import_intent_key'))).data, savedIntentText);

    // Pause and resume app lifecycle -> pending intentKey survives inside _Shell controller.
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_pending_banner')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('bank_import_intent_key'))).data, savedIntentText);

    // Recover by intent key -> read-only lookup, zero extra sync POST calls.
    final recoverBtn = find.byKey(const ValueKey('bank_import_recover_btn'));
    await t.ensureVisible(recoverBtn);
    await t.tap(recoverBtn);
    await t.pumpAndSettle();
    expect(source.syncCalls, 1);
    expect(source.lookupCalls, 1);
    expect(find.byKey(const ValueKey('bank_import_queued_stage')), findsOneWidget);

    // Rollback mode hides upload/sync buttons while keeping statements screen accessible.
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankStatementsSource: source,
          bankAllowNewSubmission: false,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_rollback_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_upload_file_btn')), findsNothing);
    expect(find.byKey(const ValueKey('bank_import_request_sync_btn')), findsNothing);
  });

  testWidgets('Shell wires onRequestAccess on 403 without changing role or version', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });

    final transport = _FakePersonaTransport();
    final source = _FakeBankSource()
      ..onStageFile = (_, _) async => throw const ProblemDetails(
            type: 'urn:aifina:problem:authz:denied',
            code: 'aifina.authz.access_denied',
            status: 403,
            title: 'Forbidden',
            detail: 'no bank.statement.import_match',
          );
    var accessRequested = 0;

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankStatementsSource: source,
          bankFilePicker: () async =>
              const BankPickedFile(name: 's.txt', base64Bytes: 'AQID', byteLength: 3),
          onBankRequestAccess: () => accessRequested++,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('bank_import_forbidden_stage')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_request_access_btn')), findsOneWidget);
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);
    expect(find.text('Подтверждённая версия: v1'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('bank_import_request_access_btn')));
    await t.pumpAndSettle();

    expect(accessRequested, 1);
    expect(find.byKey(const ValueKey('bank_import_access_requested_notice')), findsOneWidget);
    expect(find.text('Роль: bank_treasury_operator'), findsOneWidget);
    expect(find.text('Подтверждённая версия: v1'), findsOneWidget);
  });

  test('HttpBankStatementImportDataSource uses exact v2 endpoints and decimal-string money', () async {
    final calls = <(String, String, PersonaJson?, String?)>[];
    final adapter = HttpBankStatementImportDataSource(
      accountsLoader: (_) async => const <BankAccountOption>[_kAccountS],
      sendV2: (method, path, {body, idempotencyKey}) async {
        calls.add((method, path, body, idempotencyKey));
        if (path.endsWith('/sync')) return <String, Object?>{'status': 'QUEUED'};
        if (path.contains('/by-intent/')) {
          return <String, Object?>{'status': 'DONE', 'mode': 'REVIEW_ONLY', 'stageStatus': 'PARSED_AWAITING_REVIEW'};
        }
        return <String, Object?>{
          'contractVersion': '2',
          'attemptId': 'att_1',
          'intentKey': idempotencyKey ?? 'ik_1',
          'previewVersion': 1,
          'sourceKind': 'FILE',
          'period': <String, Object?>{'start': _kDay, 'end': _kDay},
          'accounts': <PersonaJson>[
            <String, Object?>{
              'accountId': _kAccountS.accountId,
              'account20': _kAccountS.account20,
              'currency': 'RUB',
              'coverage': 'COMPLETE',
              'sourceSha256': 'b' * 64,
              'items': const <PersonaJson>[],
            },
          ],
        };
      },
    );

    await adapter.stageFile(
      orgId: _kOrg,
      account: _kAccountS,
      file: const BankPickedFile(name: 's.txt', base64Bytes: 'AQID', byteLength: 3),
      periodStart: _kDay,
      periodEnd: _kDay,
      intentKey: 'ik_file_1',
    );
    await adapter.requestSync(
      orgId: _kOrg,
      account: _kAccountS,
      periodStart: _kDay,
      periodEnd: _kDay,
      intentKey: 'ik_sync_1',
    );
    await adapter.lookupByIntent(orgId: _kOrg, intentKey: 'ik_sync_1');

    expect(calls[0].$2, '/api/v2/bank/statements/attempts/stage-file');
    expect(calls[0].$3?['contractVersion'], '2');
    expect(calls[0].$4, 'ik_file_1');
    expect(calls[1].$2, '/api/v2/bank/connections/pay_conn_001/statements/attempts/sync');
    expect(calls[2].$2, '/api/v2/bank/statements/attempts/by-intent/ik_sync_1?contractVersion=2');
  });
}
