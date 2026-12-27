import 'dart:async';

import 'package:aifina_client/src/bank/bank_history_controller.dart';
import 'package:aifina_client/src/bank/bank_settlement_controller.dart';
import 'package:aifina_client/src/bank/bank_statement_import_models.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrg = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const _kDay = '2026-12-21';

class _ShellTransport implements PersonaTransport {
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
        'orgTitle': 'Org Synthetic',
        'period': _kDay,
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'studio.bank_statements',
          'title': 'Казначей',
          'navSections': const <String>['statements', 'calendar'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'bank_treasury_operator',
            'screenKey': 'studio.bank_statements',
            'title': 'Казначей',
            'navSections': const <String>['statements', 'calendar'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': _kOrg,
      'orgTitle': 'Org Synthetic',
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

class _FakeHistory implements BankHistoryDataSource {
  _FakeHistory(this.items);
  final List<BankHistoryMovement> items;

  @override
  Future<BankHistoryPage> loadMovements({
    required String orgId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    String attemptKeySearch = '',
    String? cursor,
    int limit = 50,
  }) async =>
      BankHistoryPage(
        orgId: orgId,
        accountId: 'pay_acc_s_001',
        periodStart: _kDay,
        periodEnd: _kDay,
        snapshotVersion: 1,
        lastConfirmedVersion: 1,
        totalMatching: items.length,
        hasMore: false,
        items: items,
      );

  @override
  Future<BankHistoryMovement> saveArticleRevision({
    required String orgId,
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankHistoryMovement> decideDispute({
    required String orgId,
    required String disputeId,
    required String txId,
    required int expectedRevision,
    required String decisionKind,
    String? targetTxId,
    String? bankEvidenceRef,
    required String reason,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankHistoryMovement> rereadMovement({required String orgId, required String txId}) async =>
      items.firstWhere((r) => r.id == txId);
}

BankPaymentRequestSummary _rentRequest({
  String paid = '0',
  String remaining = '18000000',
  String used = '0',
  int version = 1,
  List<String> allocated = const <String>[],
}) =>
    BankPaymentRequestSummary(
      requestId: 'req_rent_001',
      title: 'Аренда (заявка)',
      basisKind: 'RENT',
      payeeInn: '7701000001',
      payeeAccount: '40702810400000000099',
      orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
      amount: const BankMoney(minor: '18000000', currency: 'RUB'),
      paid: BankMoney(minor: paid, currency: 'RUB'),
      reserveRemaining: BankMoney(minor: remaining, currency: 'RUB'),
      usedAmount: BankMoney(minor: used, currency: 'RUB'),
      version: version,
      allocatedTxIds: allocated,
    );

class _FakeSettlementSource implements BankSettlementDataSource {
  int settleCalls = 0;
  int recoverCalls = 0;
  bool dropNextSettle = false;
  bool revokeAccess = false;
  final Map<String, BankSettlementReceipt> byIntent = <String, BankSettlementReceipt>{};
  List<BankPaymentRequestSummary> current = <BankPaymentRequestSummary>[_rentRequest()];

  @override
  Future<List<BankPaymentRequestSummary>> listRequests({required String orgId}) async {
    if (revokeAccess) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:access_denied',
        title: 'Access denied',
        status: 403,
        code: 'aifina.authz.access_denied',
        detail: 'revoked',
      );
    }
    return current;
  }

  @override
  Future<BankSettlementReceipt> settleDebit({
    required String orgId,
    required String requestId,
    required String txId,
    required int expectedRequestVersion,
    required String intentKey,
  }) async {
    if (revokeAccess) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:access_denied',
        title: 'Access denied',
        status: 403,
        code: 'aifina.authz.access_denied',
        detail: 'revoked',
      );
    }
    if (byIntent.containsKey(intentKey)) {
      final prev = byIntent[intentKey]!;
      return BankSettlementReceipt(
        intentKey: prev.intentKey,
        requestId: prev.requestId,
        txId: prev.txId,
        settledAmount: prev.settledAmount,
        updatedRequest: prev.updatedRequest,
        idempotencyReplayed: true,
      );
    }
    settleCalls++;
    final updated = _rentRequest(
      paid: '7000000',
      remaining: '11000000',
      used: '7000000',
      version: expectedRequestVersion + 1,
      allocated: <String>[txId],
    );
    final receipt = BankSettlementReceipt(
      intentKey: intentKey,
      requestId: requestId,
      txId: txId,
      settledAmount: const BankMoney(minor: '7000000', currency: 'RUB'),
      updatedRequest: updated,
    );
    byIntent[intentKey] = receipt;
    current = <BankPaymentRequestSummary>[updated];
    if (dropNextSettle) {
      dropNextSettle = false;
      throw TimeoutException('B31 response dropped');
    }
    return receipt;
  }

  @override
  Future<BankSettlementReceipt?> readAllocationByIntent({
    required String orgId,
    required String intentKey,
  }) async {
    recoverCalls++;
    return byIntent[intentKey];
  }
}

BankHistoryMovement _tx({
  required String id,
  required String basisKind,
  required String basisLabel,
  bool basisAvailable = true,
  String amountMinor = '7000000',
  String status = 'POSTED_SETTLED',
}) =>
    BankHistoryMovement(
      id: id,
      accountId: 'pay_acc_s_001',
      bookingDate: _kDay,
      isCredit: false,
      amount: BankMoney(minor: amountMinor, currency: 'RUB'),
      purpose: basisLabel,
      counterpartyInn: '7701000001',
      disposition: BankEntryDisposition.newEntry,
      version: 1,
      basisKind: basisKind,
      basisLabel: basisLabel,
      basisAvailable: basisAvailable,
      movementStatus: status,
      sources: const <MovementSourceRef>[],
      articleRevisions: const <BankArticleRevision>[],
    );

void main() {
  testWidgets('Z123/Z124 settle R (18000000 -> 11000000), drop recovery, block U same INN, open calendar', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });

    final transport = _ShellTransport();
    final history = _FakeHistory(<BankHistoryMovement>[
      _tx(id: 'tx_r', basisKind: 'RENT', basisLabel: 'Договор аренды'),
      _tx(id: 'tx_u', basisKind: 'ONE_OFF_SERVICE', basisLabel: 'Разовая услуга вне плана'),
    ]);
    final settlement = _FakeSettlementSource()..dropNextSettle = true;
    BankPaymentRequestSummary? calendarOpened;

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: history,
          bankSettlementSource: settlement,
          onOpenTreasuryCalendar: (r) => calendarOpened = r,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // First verify U with same INN is blocked without confirmation.
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_u')));
    await t.pumpAndSettle();
    final matchUBtn = find.byKey(const ValueKey('bank_settlement_match_btn_tx_u'));
    await t.ensureVisible(matchUBtn);
    await t.tap(matchUBtn);
    await t.pumpAndSettle();
    expect(settlement.settleCalls, 0);
    expect(find.byKey(const ValueKey('bank_settlement_warning')), findsOneWidget);

    // Now settle R -> drop response -> recover allocation by key -> remaining 11000000.
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_r')));
    await t.pumpAndSettle();
    final matchRBtn = find.byKey(const ValueKey('bank_settlement_match_btn_tx_r'));
    await t.ensureVisible(matchRBtn);
    await t.tap(matchRBtn);
    await t.pumpAndSettle();
    expect(settlement.settleCalls, 1);
    expect(find.byKey(const ValueKey('bank_settlement_pending_notice')), findsOneWidget);

    final recoverBtn = find.byKey(const ValueKey('bank_settlement_recover_btn'));
    await t.ensureVisible(recoverBtn);
    await t.tap(recoverBtn);
    await t.pumpAndSettle();
    expect(settlement.recoverCalls, 1);
    expect(settlement.settleCalls, 1);
    expect(find.textContaining('Оплачено: 7000000'), findsOneWidget);
    expect(find.textContaining('Остаток заявки/резерва: 11000000'), findsOneWidget);
    expect(find.textContaining('Использовано: 7000000'), findsOneWidget);

    final calBtn = find.byKey(const ValueKey('bank_settlement_calendar_btn_req_rent_001'));
    await t.ensureVisible(calBtn);
    await t.tap(calBtn);
    await t.pumpAndSettle();
    expect(calendarOpened?.reserveRemaining.minor, '11000000');
  });

  test('Z123/Z124/Z118 replay, reuse blocked, missing basis, hold, overpay, 403 revocation, rollback', () async {
    final source = _FakeSettlementSource();
    final ctrl = BankSettlementController()
      ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewMatching: true, canSettleForRole: true);
    await ctrl.loadRequests(source, onChanged: () {});

    // Missing basis -> blocked.
    final noBasis = _tx(id: 'tx_no', basisKind: '', basisLabel: '', basisAvailable: false);
    expect(await ctrl.settle(source, movement: noBasis, request: ctrl.requests.single, onChanged: () {}), isNull);

    // Hold -> blocked.
    final hold = _tx(id: 'tx_hold', basisKind: 'RENT', basisLabel: 'Удержание', status: 'HOLD');
    expect(await ctrl.settle(source, movement: hold, request: ctrl.requests.single, onChanged: () {}), isNull);

    // Overpay -> blocked.
    final overpay = _tx(id: 'tx_big', basisKind: 'RENT', basisLabel: 'Превышение', amountMinor: '18000001');
    expect(await ctrl.settle(source, movement: overpay, request: ctrl.requests.single, onChanged: () {}), isNull);
    expect(source.settleCalls, 0);

    // Replay with same key consumes 0 extra balance.
    final r = _tx(id: 'tx_r', basisKind: 'RENT', basisLabel: 'Аренда');
    final first = await ctrl.settle(
      source,
      movement: r,
      request: ctrl.requests.single,
      explicitIntentKey: 'fixed-key-1',
      onChanged: () {},
    );
    expect(first?.updatedRequest.reserveRemaining.minor, '11000000');
    final replay = await ctrl.settle(
      source,
      movement: r,
      request: ctrl.requests.single,
      explicitIntentKey: 'fixed-key-1',
      onChanged: () {},
    );
    expect(replay?.idempotencyReplayed, isTrue);
    expect(source.settleCalls, 1);

    // Reuse R in a second request -> blocked.
    const secondReq = BankPaymentRequestSummary(
      requestId: 'req_rent_002',
      title: 'Вторая заявка',
      basisKind: 'RENT',
      payeeInn: '7701000001',
      payeeAccount: '40702810400000000099',
      orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
      amount: const BankMoney(minor: '18000000', currency: 'RUB'),
      paid: const BankMoney(minor: '0', currency: 'RUB'),
      reserveRemaining: const BankMoney(minor: '18000000', currency: 'RUB'),
      usedAmount: const BankMoney(minor: '0', currency: 'RUB'),
      version: 1,
    );
    expect(await ctrl.settle(source, movement: r, request: secondReq, onChanged: () {}), isNull);

    // Revocation 403 hides request data.
    source.revokeAccess = true;
    await ctrl.loadRequests(source, onChanged: () {});
    expect(ctrl.accessDenied, isTrue);
    expect(ctrl.requests, isEmpty);

    // Rollback disables new matching while keeping history/breakdown intact.
    ctrl.bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewMatching: false, canSettleForRole: true);
    expect(await ctrl.settle(source, movement: r, request: secondReq, onChanged: () {}), isNull);
    expect(ctrl.allocationsByTx['tx_r']?.settledAmount.minor, '7000000');
  });

  testWidgets('B35e-BLK-02: UI switches between two requests and handles 409 version conflict', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });
    final transport = _ShellTransport();
    final history = _FakeHistory(<BankHistoryMovement>[
      _tx(id: 'tx_r', basisKind: 'RENT', basisLabel: 'Договор аренды'),
    ]);
    final settlement = _MultiRequestConflictSource();
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: history,
          bankSettlementSource: settlement,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_r')));
    await t.pumpAndSettle();

    // Switch to second request via UI selector button.
    final selectBtn = find.byKey(const ValueKey('bank_settlement_select_req_req_rent_002'));
    expect(selectBtn, findsOneWidget);
    await t.ensureVisible(selectBtn);
    await t.tap(selectBtn);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_settlement_req_req_rent_002')), findsOneWidget);

    // Attempt settle -> 409 version conflict -> refreshes confirmed v2 without overwriting.
    final sw = Stopwatch()..start();
    final matchBtn = find.byKey(const ValueKey('bank_settlement_match_btn_tx_r'));
    await t.ensureVisible(matchBtn);
    await t.tap(matchBtn);
    await t.pumpAndSettle();
    sw.stop();
    expect(find.byKey(const ValueKey('bank_settlement_version_conflict')), findsOneWidget);
    expect(find.textContaining('подтверждено ядром v2'), findsOneWidget);
    // ignore: avoid_print
    print('B35E_CONFLICT_RECOVERY_SECS=${(sw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
  });
}

final class _MultiRequestConflictSource implements BankSettlementDataSource {
  int _version = 1;

  List<BankPaymentRequestSummary> _list() => <BankPaymentRequestSummary>[
        BankPaymentRequestSummary(
          requestId: 'req_rent_001',
          title: 'Аренда 1',
          basisKind: 'RENT',
          payeeInn: '7701000001',
          payeeAccount: '40702810400000000099',
          orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
          amount: const BankMoney(minor: '18000000', currency: 'RUB'),
          paid: const BankMoney(minor: '0', currency: 'RUB'),
          reserveRemaining: const BankMoney(minor: '18000000', currency: 'RUB'),
          usedAmount: const BankMoney(minor: '0', currency: 'RUB'),
          version: _version,
        ),
        BankPaymentRequestSummary(
          requestId: 'req_rent_002',
          title: 'Аренда 2',
          basisKind: 'RENT',
          payeeInn: '7701000001',
          payeeAccount: '40702810400000000099',
          orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
          amount: const BankMoney(minor: '18000000', currency: 'RUB'),
          paid: const BankMoney(minor: '0', currency: 'RUB'),
          reserveRemaining: const BankMoney(minor: '18000000', currency: 'RUB'),
          usedAmount: const BankMoney(minor: '0', currency: 'RUB'),
          version: _version,
        ),
      ];

  @override
  Future<List<BankPaymentRequestSummary>> listRequests({required String orgId}) async => _list();

  @override
  Future<BankSettlementReceipt> settleDebit({
    required String orgId,
    required String requestId,
    required String txId,
    required int expectedRequestVersion,
    required String intentKey,
  }) async {
    _version = 2;
    throw const ProblemDetails(
      type: 'urn:aifina:problem:bank:version-conflict',
      code: 'aifina.bank.version_conflict',
      status: 409,
      title: 'Request version conflict',
      detail: 'Concurrent update from another device',
    );
  }

  @override
  Future<BankSettlementReceipt?> readAllocationByIntent({
    required String orgId,
    required String intentKey,
  }) async =>
      null;
}
