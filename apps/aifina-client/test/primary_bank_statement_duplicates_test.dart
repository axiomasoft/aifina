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
const _kAccX = '40702810900000000999';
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
  lastConfirmedVersion: 'v4',
  lastConfirmedDate: '2026-12-21',
);

final class _PrimaryBankTransport implements PersonaTransport {
  String activeRole = 'primary_accountant';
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
          'screenKey': 'primary_accountant',
          'title': 'Бухгалтер по первичке',
          'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'primary_accountant',
            'screenKey': 'primary_accountant',
            'title': 'Бухгалтер по первичке',
            'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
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
          'formKey': 'primary_accountant',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'aifina.primary_accountant.bank_statements',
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
        'bank_statements': '/api/v2/bank/statements/capabilities',
      },
    };
  }
}

final class _Z205BankSource implements BankStatementImportDataSource {
  List<BankAccountOption> accounts = const <BankAccountOption>[];
  Future<List<BankAccountOption>> Function(String orgId)? onListAccounts;
  int acceptCalls = 0;
  int ledgerPostings = 0;
  bool operatorAcceptedCorrected = false;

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
    if (!operatorAcceptedCorrected) {
      // Initial file with R, U (7000000 each), unknown account X, and invalid booking date.
      return BankStatementPreview(
        contractVersion: kBankImportContractVersion,
        attemptId: 'att_z205_bad',
        intentKey: intentKey,
        previewVersion: 1,
        sourceSha256: 'b' * 64,
        connectionId: account.connectionId,
        accountId: account.accountId,
        account20: account.account20,
        currency: 'RUB',
        periodStart: periodStart,
        periodEnd: periodEnd,
        coverage: BankCoverageStatus.partial,
        unknownAccounts: const <String>[_kAccX],
        lineErrors: const <BankLineError>[
          BankLineError(lineNumber: 3, code: 'invalid_booking_date', message: '99.13.2026'),
        ],
        lines: const <BankAttemptLine>[
          BankAttemptLine(
            lineIndex: 0,
            disposition: BankEntryDisposition.newEntry,
            selected: true,
            amount: BankMoney(minor: '7000000', currency: 'RUB'),
            isCredit: false,
            bookingDate: _kDay,
            purpose: 'R',
            statementTxId: 'r',
          ),
          BankAttemptLine(
            lineIndex: 1,
            disposition: BankEntryDisposition.newEntry,
            selected: true,
            amount: BankMoney(minor: '7000000', currency: 'RUB'),
            isCredit: false,
            bookingDate: _kDay,
            purpose: 'U',
            statementTxId: 'u',
          ),
          BankAttemptLine(
            lineIndex: 2,
            disposition: BankEntryDisposition.rejected,
            selected: false,
            amount: BankMoney(minor: '100000', currency: 'RUB'),
            isCredit: false,
            bookingDate: '99.13.2026',
            purpose: 'Broken',
            reasonCode: 'invalid_booking_date',
          ),
        ],
        totalsByCurrency: const <String, BankCurrencyTotals>{
          'RUB': BankCurrencyTotals(
            currency: 'RUB',
            newInflowMinor: '0',
            newOutflowMinor: '14000000',
            duplicateInflowMinor: '0',
            duplicateOutflowMinor: '0',
          ),
        },
      );
    }
    // After operator accepted corrected file, reading in reverse order shows 2 duplicates (u, r), X absent.
    return BankStatementPreview(
      contractVersion: kBankImportContractVersion,
      attemptId: 'att_z205_dup',
      intentKey: intentKey,
      previewVersion: 2,
      sourceSha256: 'c' * 64,
      connectionId: account.connectionId,
      accountId: account.accountId,
      account20: account.account20,
      currency: 'RUB',
      periodStart: periodStart,
      periodEnd: periodEnd,
      coverage: BankCoverageStatus.complete,
      lines: const <BankAttemptLine>[
        BankAttemptLine(
          lineIndex: 0,
          disposition: BankEntryDisposition.duplicate,
          selected: false,
          amount: BankMoney(minor: '7000000', currency: 'RUB'),
          isCredit: false,
          bookingDate: _kDay,
          purpose: 'U',
          statementTxId: 'u',
        ),
        BankAttemptLine(
          lineIndex: 1,
          disposition: BankEntryDisposition.duplicate,
          selected: false,
          amount: BankMoney(minor: '7000000', currency: 'RUB'),
          isCredit: false,
          bookingDate: _kDay,
          purpose: 'R',
          statementTxId: 'r',
        ),
      ],
      totalsByCurrency: const <String, BankCurrencyTotals>{
        'RUB': BankCurrencyTotals(
          currency: 'RUB',
          newInflowMinor: '0',
          newOutflowMinor: '0',
          duplicateInflowMinor: '0',
          duplicateOutflowMinor: '14000000',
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
        status: 'NOT_FOUND',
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
    throw StateError('no accept expected in Z205 cancel/reread flow');
  }

  @override
  Future<BankAcceptanceReceipt?> readReceipt({
    required String orgId,
    required String intentKey,
  }) async =>
      null;

  @override
  Future<List<BankUnprocessedItem>> readUnprocessed({
    required String orgId,
    required String intentKey,
  }) async =>
      const <BankUnprocessedItem>[];
}

void main() {
  testWidgets('primary_accountant bank_statements: 1366/1367 rail, Z205 cancel adds 0 rows, reverse reread shows 2 dup (r,u), p8 clears state', (t) async {
    final raw = utf8.encode('R=7000000;U=7000000;X;99.13.2026');
    final source = _Z205BankSource();
    final transport = _PrimaryBankTransport();
    t.view.physicalSize = const Size(1366, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'primary_docs',
          bankStatementsSource: source,
          bankFilePicker: () async => BankPickedFile(
            name: 'z205.txt',
            base64Bytes: base64Encode(raw),
            byteLength: raw.length,
          ),
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Navigate from primary_docs via rail to bank_statements at 1366 px.
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('shell_nav_bank_statements')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_empty_cue')), findsOneWidget);
    expect(find.text('Выбрать счёт и файл'), findsOneWidget);

    // Load account S and verify 1367 px stays wide.
    source.accounts = const <BankAccountOption>[_kAccS];
    await t.tap(find.byKey(const ValueKey('bank_import_reload_accounts_btn')));
    await t.pumpAndSettle();
    t.view.physicalSize = const Size(1367, 900);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.text('Загрузить выписку'), findsOneWidget);

    // Z205 step 1: preview file with R, U, unknown X, and date error, then cancel -> 0 writes.
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_unknown_accounts')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_line_errors')), findsOneWidget);
    expect(find.textContaining('invalid_booking_date'), findsWidgets);
    await t.tap(find.byKey(const ValueKey('bank_import_cancel_preview_btn')));
    await t.pumpAndSettle();
    expect(source.acceptCalls, 0);
    expect(source.ledgerPostings, 0);
    expect(find.byKey(const ValueKey('bank_import_accounts_stage')), findsOneWidget);

    // Z205 step 2: after operator imports corrected file, re-read in reverse order -> 2 duplicates (u, r), no X.
    source.operatorAcceptedCorrected = true;
    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(find.text('Повторов: 2'), findsOneWidget);
    expect(find.text('Новых: 0'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_unknown_accounts')), findsNothing);
    expect(source.acceptCalls, 0);
    expect(source.ledgerPostings, 0);

    // PopScope returns from preview to same account S.
    expect(await t.binding.handlePopRoute(), isTrue);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_accounts_stage')), findsOneWidget);

    // Revoke at p8 -> cached statement fields cleared.
    transport
      ..permissionsVersion = 'p8'
      ..revokeOnLoad = true;
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_import_root')), findsNothing);
    expect(find.textContaining('Счёт S'), findsNothing);
  });

  test('L39a stale org switch preserves org B busy and isolates account list', () async {
    final cA = Completer<List<BankAccountOption>>();
    final cB = Completer<List<BankAccountOption>>();
    final source = _Z205BankSource()
      ..onListAccounts = (orgId) => orgId == _kOrgA ? cA.future : cB.future;
    final ctrl = BankStatementImportController()
      ..bindContext(orgId: _kOrgA, role: 'primary_accountant', allowNewSubmission: true);
    final loadA = ctrl.loadAccounts(source, onChanged: () {});
    ctrl.bindContext(orgId: _kOrgB, role: 'primary_accountant', allowNewSubmission: true);
    final loadB = ctrl.loadAccounts(source, onChanged: () {});
    cA.complete(const <BankAccountOption>[_kAccS]);
    await loadA;
    expect(ctrl.busy, isTrue);
    expect(ctrl.accounts, isEmpty);
    cB.complete(const <BankAccountOption>[_kAccB]);
    await loadB;
    expect(ctrl.busy, isFalse);
    expect(ctrl.accounts.single.accountId, 'acc_b');
    expect(ctrl.lastConfirmedVersion, 'v4');
  });
}
