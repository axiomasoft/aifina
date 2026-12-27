import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/bank/bank_statement_import_controller.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J000000000000000000000AA';
const _kOrgB = 'org_01J000000000000000000000BB';
const _kDay = '2026-12-21';
const _kAccS = BankAccountOption(
  accountId: 'acc_s',
  account20: '40702810400000000011',
  connectionId: 'conn_s',
  label: 'Счёт S',
  currency: 'RUB',
  lastConfirmedVersion: 'v1',
  lastConfirmedDate: '2026-12-20',
);
const _kAccB = BankAccountOption(
  accountId: 'acc_b',
  account20: '40702810400000000022',
  connectionId: 'conn_b',
  label: 'Счёт B',
  currency: 'RUB',
  lastConfirmedVersion: 'v9',
  lastConfirmedDate: '2026-12-21',
);

final class _FakePersonaTransport implements PersonaTransport {
  String activeRole = 'bank_treasury_operator';
  String permissionsVersion = 'p7';
  bool revokeOnLoad = false;

  @override
  Future<void> activate(String role) async {
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (revokeOnLoad) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.permission_denied',
        title: 'Permission denied',
        detail: 'Revoked at p8',
        status: 403,
      );
    }
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrgA,
        'orgTitle': 'Synthetic Org A',
        'period': _kDay,
        'permissionsVersion': permissionsVersion,
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'studio.bank_statements',
          'title': 'Банк и казначейство',
          'navSections': const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'bank_treasury_operator',
            'screenKey': 'studio.bank_statements',
            'title': 'Банк и казначейство',
            'navSections': const <String>['statements', 'payment_drafts', 'calendar', 'requests'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'orgTitle': 'Synthetic Org A',
      'role': activeRole,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'bank_statements',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': kBankStatementsScreenId,
            'title': 'Выписки',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
      'sectionEndpoints': <String, Object?>{
        'statements': '/api/v2/bank/statements/capabilities',
      },
    };
  }
}

final class _Z208BankSource implements BankStatementImportDataSource {
  List<BankAccountOption> accounts = const <BankAccountOption>[];
  Future<List<BankAccountOption>> Function(String orgId)? onListAccounts;
  int acceptCalls = 0;
  int readReceiptCalls = 0;
  int stageCalls = 0;
  int ledgerPostings = 0;
  bool failAcceptWithDrop = false;
  BankAcceptanceReceipt? committedReceipt;
  String? committedSha256;

  @override
  Future<List<BankAccountOption>> listAccounts({required String orgId}) =>
      onListAccounts != null ? onListAccounts!(orgId) : Future<List<BankAccountOption>>.value(accounts);

  @override
  Future<BankStatementPreview> stageFile({
    required String orgId,
    required BankAccountOption account,
    required BankPickedFile file,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) async {
    stageCalls++;
    final content = utf8.decode(base64Decode(file.base64Bytes));
    if (content.contains('7000001')) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:payload_mismatch',
        code: 'aifina.bank.payload_mismatch',
        title: 'Payload mismatch',
        detail: 'Изменённая сумма для существующего ключа удержана.',
        status: 409,
      );
    }
    final isDuplicateReplay = committedSha256 != null && committedSha256 == file.base64Bytes;
    final disp = isDuplicateReplay ? BankEntryDisposition.duplicate : BankEntryDisposition.newEntry;
    return BankStatementPreview(
      contractVersion: kBankImportContractVersion,
      attemptId: isDuplicateReplay ? 'att_dup' : 'att_z208',
      intentKey: intentKey,
      previewVersion: 1,
      sourceSha256: 'a' * 64,
      connectionId: account.connectionId,
      accountId: account.accountId,
      account20: account.account20,
      currency: 'RUB',
      periodStart: periodStart,
      periodEnd: periodEnd,
      coverage: BankCoverageStatus.complete,
      lines: <BankAttemptLine>[
        BankAttemptLine(
          lineIndex: 0,
          disposition: disp,
          selected: !isDuplicateReplay,
          amount: const BankMoney(minor: '7000000', currency: 'RUB'),
          isCredit: false,
          bookingDate: _kDay,
          purpose: 'R',
        ),
        BankAttemptLine(
          lineIndex: 1,
          disposition: disp,
          selected: !isDuplicateReplay,
          amount: const BankMoney(minor: '7000000', currency: 'RUB'),
          isCredit: false,
          bookingDate: _kDay,
          purpose: 'U',
        ),
      ],
      totalsByCurrency: <String, BankCurrencyTotals>{
        'RUB': BankCurrencyTotals(
          currency: 'RUB',
          newInflowMinor: '0',
          newOutflowMinor: isDuplicateReplay ? '0' : '14000000',
          duplicateInflowMinor: '0',
          duplicateOutflowMinor: isDuplicateReplay ? '14000000' : '0',
        ),
      },
    );
  }

  @override
  Future<BankSyncJobStatus> requestSync({
    required String orgId,
    required BankAccountOption account,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) async =>
      throw UnimplementedError();

  @override
  Future<BankSyncJobStatus> lookupByIntent({
    required String orgId,
    required String intentKey,
  }) async =>
      BankSyncJobStatus(
        intentKey: intentKey,
        status: committedReceipt != null ? 'ACCEPTED' : 'NOT_FOUND',
        mode: 'REVIEW_ONLY',
        periodStart: _kDay,
        periodEnd: _kDay,
      );

  @override
  Future<BankAcceptanceReceipt> acceptSelection({
    required String orgId,
    required BankStatementPreview preview,
    required List<int> selectedIndices,
    required String intentKey,
  }) async {
    acceptCalls++;
    final allDuplicates =
        preview.lines.every((l) => l.disposition == BankEntryDisposition.duplicate);
    if (!allDuplicates) {
      committedSha256 = base64Encode(utf8.encode('R=7000000;U=7000000'));
      committedReceipt = BankAcceptanceReceipt(
        receiptId: 'rcpt_z208_01',
        importId: 'imp_z208_01',
        contractVersion: kBankImportContractVersion,
        intentKey: intentKey,
        accountId: preview.accountId,
        previewVersion: preview.previewVersion,
        lastConfirmedVersion: 2,
        addedIds: const <String>['tx_r', 'tx_u'],
        duplicateIds: const <String>[],
        addedCount: 2,
        duplicateCount: 0,
        pendingCount: 0,
        rejectedCount: 0,
        replayed: false,
      );
    } else {
      return BankAcceptanceReceipt(
        receiptId: 'rcpt_z208_01',
        importId: 'imp_z208_01',
        contractVersion: kBankImportContractVersion,
        intentKey: intentKey,
        accountId: preview.accountId,
        previewVersion: preview.previewVersion,
        lastConfirmedVersion: 2,
        addedIds: const <String>[],
        duplicateIds: const <String>['tx_r', 'tx_u'],
        addedCount: 0,
        duplicateCount: 2,
        pendingCount: 0,
        rejectedCount: 0,
        replayed: true,
      );
    }
    if (failAcceptWithDrop) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        title: 'Timeout',
        detail: 'Response lost after commit',
        status: 504,
        retryable: true,
      );
    }
    return committedReceipt!;
  }

  @override
  Future<BankAcceptanceReceipt?> readReceipt({
    required String orgId,
    required String intentKey,
  }) async {
    readReceiptCalls++;
    return committedReceipt?.intentKey == intentKey ? committedReceipt : null;
  }

  @override
  Future<List<BankUnprocessedItem>> readUnprocessed({
    required String orgId,
    required String intentKey,
  }) async =>
      const <BankUnprocessedItem>[];
}

void main() {
  testWidgets('Empty state shows Выбрать счёт и файл and filled state shows Загрузить выписку', (t) async {
    final source = _Z208BankSource();
    final transport = _FakePersonaTransport();
    t.view.physicalSize = const Size(1366, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'statements',
          bankStatementsSource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_empty_cue')), findsOneWidget);
    expect(find.text('Выбрать счёт и файл'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_reload_accounts_btn')), findsOneWidget);

    source.accounts = const <BankAccountOption>[_kAccS];
    await t.tap(find.byKey(const ValueKey('bank_import_reload_accounts_btn')));
    await t.pumpAndSettle();

    expect(find.text('Загрузить выписку'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_prev_confirmed_date')), findsOneWidget);

    // Check 1367 px stays wide with rail visible.
    t.view.physicalSize = const Size(1367, 900);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_nav_statements')), findsOneWidget);
  });

  test('Z208: drop after accept R+U=14000000, read-only recovery, same-bytes replay=2 dup/0 add, changed 7000001 held', () async {
    final source = _Z208BankSource()
      ..accounts = const <BankAccountOption>[_kAccS]
      ..failAcceptWithDrop = true;
    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrgA, role: 'bank_treasury_operator', allowNewSubmission: true);
    await ctrl.loadAccounts(source, onChanged: () {});

    final rawBytes = utf8.encode('R=7000000;U=7000000');
    final staged = await ctrl.pickAndStageFile(
      source,
      () async => BankPickedFile(
        name: 'stmt_ru.txt',
        base64Bytes: base64Encode(rawBytes),
        byteLength: rawBytes.length,
      ),
      intentKeyOverride: 'z208-ru-01',
      onChanged: () {},
    );
    expect(staged, isTrue);
    expect(ctrl.preview?.totalsByCurrency['RUB']?.newOutflowMinor, '14000000');
    expect(source.ledgerPostings, 0);

    // Drop response after server commit -> pendingUnknownOutcome stays true.
    await ctrl.acceptSelected(source, onChanged: () {});
    expect(ctrl.hasPendingOutcome, isTrue);
    expect(ctrl.activeIntentKey, 'z208-ru-01');
    expect(source.acceptCalls, 1);

    // Read-only recovery finds the ONE receipt (0 extra accept POST calls).
    await ctrl.recoverByIntent(source, onChanged: () {});
    expect(ctrl.stage, BankImportStage.accepted);
    expect(ctrl.receipt?.receiptId, 'rcpt_z208_01');
    expect(ctrl.receipt?.addedCount, 2);
    expect(source.acceptCalls, 1);
    expect(source.readReceiptCalls, 1);

    // Re-upload the SAME bytes -> 2 duplicates, 0 added.
    final replayStaged = await ctrl.pickAndStageFile(
      source,
      () async => BankPickedFile(
        name: 'stmt_ru.txt',
        base64Bytes: base64Encode(rawBytes),
        byteLength: rawBytes.length,
      ),
      intentKeyOverride: 'z208-ru-02',
      onChanged: () {},
    );
    expect(replayStaged, isTrue);
    expect(ctrl.preview?.countBy(BankEntryDisposition.duplicate), 2);
    expect(ctrl.preview?.countBy(BankEntryDisposition.newEntry), 0);
    await ctrl.acceptSelected(source, onChanged: () {});
    expect(ctrl.receipt?.duplicateCount, 2);
    expect(ctrl.receipt?.addedCount, 0);
    expect(source.ledgerPostings, 0);

    // Changed amount r = 7000001 under same intent -> held with 409 mismatch, 0 postings.
    final changedBytes = utf8.encode('r=7000001');
    final changedOk = await ctrl.pickAndStageFile(
      source,
      () async => BankPickedFile(
        name: 'stmt_changed.txt',
        base64Bytes: base64Encode(changedBytes),
        byteLength: changedBytes.length,
      ),
      intentKeyOverride: 'z208-ru-01',
      onChanged: () {},
    );
    expect(changedOk, isFalse);
    expect(ctrl.errorCode, 'aifina.bank.payload_mismatch');
    expect(source.ledgerPostings, 0);
  });

  test('Org switch mid-read discards stale org A response without clobbering org B busy state', () async {
    final orgACompleter = Completer<List<BankAccountOption>>();
    final orgBCompleter = Completer<List<BankAccountOption>>();
    final source = _Z208BankSource()
      ..onListAccounts = (orgId) =>
          orgId == _kOrgA ? orgACompleter.future : orgBCompleter.future;

    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrgA, role: 'bank_treasury_operator', allowNewSubmission: true);
    ctrl.lastConfirmedVersion = 'v1-org-a';

    final loadA = ctrl.loadAccounts(source, onChanged: () {});
    expect(ctrl.busy, isTrue);

    // Switch org A -> org B while A is still in flight.
    ctrl.bindContext(orgId: _kOrgB, role: 'bank_treasury_operator', allowNewSubmission: true);
    expect(ctrl.lastConfirmedVersion, isEmpty);
    final loadB = ctrl.loadAccounts(source, onChanged: () {});
    expect(ctrl.busy, isTrue);

    // Stale org A finishes first: must be discarded AND must NOT reset org B's busy flag.
    orgACompleter.complete(const <BankAccountOption>[_kAccS]);
    await loadA;
    expect(ctrl.busy, isTrue);
    expect(ctrl.accounts, isEmpty);

    // Org B finishes: only org B account appears.
    orgBCompleter.complete(const <BankAccountOption>[_kAccB]);
    await loadB;
    expect(ctrl.busy, isFalse);
    expect(ctrl.accounts, hasLength(1));
    expect(ctrl.accounts.single.accountId, 'acc_b');
    expect(ctrl.lastConfirmedVersion, 'v9');
  });

  testWidgets('System back returns from preview to same account; p8 revocation clears cached state', (t) async {
    final rawBytes = utf8.encode('R=7000000;U=7000000');
    final source = _Z208BankSource()..accounts = const <BankAccountOption>[_kAccS];
    final transport = _FakePersonaTransport();
    t.view.physicalSize = const Size(1366, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'statements',
          bankStatementsSource: source,
          bankFilePicker: () async => BankPickedFile(
            name: 'stmt_ru.txt',
            base64Bytes: base64Encode(rawBytes),
            byteLength: rawBytes.length,
          ),
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_preview_stage')), findsOneWidget);

    // System back pops preview back to accounts stage with the same account S.
    final popResult = await t.binding.handlePopRoute();
    expect(popResult, isTrue);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_accounts_stage')), findsOneWidget);
    expect(find.textContaining('Счёт S'), findsWidgets);

    // Revoke at p8 via lifecycle resume -> shell clears cached statement fields cleanly.
    transport
      ..permissionsVersion = 'p8'
      ..revokeOnLoad = true;
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_root')), findsNothing);
    expect(find.byKey(const ValueKey('bank_import_preview_stage')), findsNothing);
    expect(find.textContaining('Счёт S'), findsNothing);
  });
}
