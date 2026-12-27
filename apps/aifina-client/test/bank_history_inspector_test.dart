import 'dart:async';

import 'package:aifina_client/src/bank/bank_history_controller.dart';
import 'package:aifina_client/src/bank/bank_statement_import_models.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const _kOrgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const _kAccS = 'pay_acc_s_001';
const _kDay = '2026-12-21';

class _ShellTransport implements PersonaTransport {
  String activeRole = 'bank_treasury_operator';
  String orgId = _kOrgA;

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
        'orgId': orgId,
        'orgTitle': 'Org Synthetic',
        'period': _kDay,
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'studio.bank_statements',
          'title': 'Оператор банка',
          'navSections': const <String>['statements', 'payment_drafts', 'calendar'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'bank_treasury_operator',
            'screenKey': 'studio.bank_statements',
            'title': 'Оператор банка',
            'navSections': const <String>['statements', 'payment_drafts', 'calendar'],
          },
          <String, Object?>{
            'role': 'primary_accountant',
            'screenKey': 'studio.bank_statements',
            'title': 'Бухгалтер',
            'navSections': const <String>['statements', 'payment_drafts', 'calendar'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': orgId,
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

class _FakeHistorySource implements BankHistoryDataSource {
  int loadCalls = 0;
  int decideCalls = 0;
  int rereadCalls = 0;
  int articleCalls = 0;
  String? lastCursor;
  String? lastAttemptSearch;
  Future<BankHistoryPage> Function(String orgId, String? cursor)? onLoad;
  Future<BankHistoryMovement> Function(String txId, int expectedVersion, String code)? onSaveArticle;
  Future<BankHistoryMovement> Function(String disputeId, String kind, String? evidence)? onDecide;
  Future<BankHistoryMovement> Function(String orgId, String txId)? onReread;

  @override
  Future<BankHistoryPage> loadMovements({
    required String orgId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    String attemptKeySearch = '',
    String? cursor,
    int limit = 50,
  }) {
    loadCalls++;
    lastCursor = cursor;
    lastAttemptSearch = attemptKeySearch;
    return onLoad!(orgId, cursor);
  }

  @override
  Future<BankHistoryMovement> saveArticleRevision({
    required String orgId,
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required String intentKey,
  }) {
    articleCalls++;
    return onSaveArticle!(txId, expectedVersion, articleCode);
  }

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
  }) {
    decideCalls++;
    return onDecide!(disputeId, decisionKind, bankEvidenceRef);
  }

  @override
  Future<BankHistoryMovement> rereadMovement({required String orgId, required String txId}) {
    rereadCalls++;
    return onReread!(orgId, txId);
  }
}

BankHistoryMovement _txR({int version = 1, List<MovementSourceRef>? sources}) => BankHistoryMovement(
      id: 'tx_r',
      accountId: _kAccS,
      bookingDate: _kDay,
      isCredit: false,
      amount: const BankMoney(minor: '7000000', currency: 'RUB'),
      purpose: 'Аренда помещения',
      counterpartyInn: '7701000001',
      disposition: BankEntryDisposition.newEntry,
      version: version,
      attemptKey: 'att-z117',
      sources: sources ??
          const <MovementSourceRef>[
            MovementSourceRef(
              sourceKind: 'FILE',
              sourceRefId: 'rcp_file_1',
              sourceSha256: 'abc',
              lineIndex: 0,
              externalEntryId: 'ext-mut-1',
              sbpTrxId: 'r-stable',
              bookingDate: _kDay,
              isCredit: false,
              amountMinor: '7000000',
              currency: 'RUB',
              replay: false,
            ),
            MovementSourceRef(
              sourceKind: 'API_POLL',
              sourceRefId: 'rcp_api_1',
              sourceSha256: 'def',
              lineIndex: 1,
              externalEntryId: 'ext-mut-99',
              sbpTrxId: 'r-stable',
              bookingDate: _kDay,
              isCredit: false,
              amountMinor: '7000000',
              currency: 'RUB',
              replay: true,
              providerTxIdMutable: true,
            ),
          ],
      articleRevisions: const <BankArticleRevision>[
        BankArticleRevision(
          version: 1,
          articleCode: 'RENT_OFFICE',
          articleLabel: 'Аренда',
          authorId: 'usr_acc_1',
          roleId: 'primary_accountant',
          recordedAt: '2026-12-21T10:00:00Z',
          reason: 'Автоподбор',
        ),
      ],
      basisKind: 'RENT',
      basisLabel: 'Договор аренды',
    );

BankHistoryMovement _txU({String? disputeId}) => BankHistoryMovement(
      id: 'tx_u',
      accountId: _kAccS,
      bookingDate: _kDay,
      isCredit: false,
      amount: const BankMoney(minor: '7000000', currency: 'RUB'),
      purpose: 'Разовая услуга вне плана',
      counterpartyInn: '7701000001',
      disposition: BankEntryDisposition.newEntry,
      version: 1,
      attemptKey: 'att-z117',
      disputeId: disputeId,
      disputeKind: disputeId != null ? BankDisputeKind.ambiguousMatch : null,
      disputeStatus: disputeId != null ? BankDisputeStatus.open : null,
      sources: const <MovementSourceRef>[
        MovementSourceRef(
          sourceKind: 'FILE',
          sourceRefId: 'rcp_file_1',
          sourceSha256: 'abc',
          lineIndex: 1,
          externalEntryId: 'ext-u-1',
          sbpTrxId: 'u-stable',
          bookingDate: _kDay,
          isCredit: false,
          amountMinor: '7000000',
          currency: 'RUB',
          replay: false,
        ),
      ],
      basisKind: 'ONE_OFF_SERVICE',
      basisLabel: 'Акт разовой услуги',
      articleRevisions: const <BankArticleRevision>[],
    );

BankHistoryMovement _txUsd() => const BankHistoryMovement(
      id: 'tx_usd_125',
      accountId: 'pay_acc_usd',
      bookingDate: _kDay,
      isCredit: false,
      amount: BankMoney(minor: '125', currency: 'USD'),
      purpose: 'Сервисный платёж USD',
      counterpartyInn: '',
      disposition: BankEntryDisposition.newEntry,
      version: 2,
      sources: <MovementSourceRef>[],
      articleRevisions: <BankArticleRevision>[
        BankArticleRevision(
          version: 1,
          articleCode: 'SUGGESTED_IT',
          articleLabel: 'Предложено ИТ',
          authorId: 'sys_rules',
          roleId: 'system',
          recordedAt: '2026-12-21T09:00:00Z',
          reason: 'Правило',
        ),
        BankArticleRevision(
          version: 2,
          articleCode: 'CLOUD_INFRA',
          articleLabel: 'Облачная инфраструктура',
          authorId: 'usr_acc_1',
          roleId: 'primary_accountant',
          recordedAt: '2026-12-21T10:30:00Z',
          reason: 'Исправление статьи',
        ),
      ],
    );

void main() {
  test('Z116 exact BigInt HALF_EVEN FX math leaves USD raw 125 cents immutable and separates totals', () {
    final out = convertRationalMinor(
      amountMinor: BigInt.from(125),
      rateNum: BigInt.from(9050),
      rateDen: BigInt.from(100),
      rounding: BankRoundingMode.halfEven,
    );
    expect(out, BigInt.from(11312));

    final ctrl = BankHistoryController();
    ctrl.items = <BankHistoryMovement>[_txR(), _txUsd()];
    expect(ctrl.fxValuationFor(_txUsd()), isNull);

    ctrl.fxQuotes = const <BankFxRateQuote>[
      BankFxRateQuote(
        fromCurrency: 'USD',
        toCurrency: 'RUB',
        rateDate: _kDay,
        rateNum: '9050',
        rateDen: '100',
        source: 'CBR_FIXTURE',
        rounding: BankRoundingMode.halfEven,
      ),
    ];
    final val = ctrl.fxValuationFor(_txUsd());
    expect(val, isNotNull);
    expect(val!.convertedAmount.minor, '11312');
    expect(val.convertedAmount.currency, 'RUB');
    expect(val.source, 'CBR_FIXTURE');
    expect(val.rounding, BankRoundingMode.halfEven);
    expect(ctrl.totalsByCurrency['RUB']?.minor, '7000000');
    expect(ctrl.totalsByCurrency['USD']?.minor, '125');
  });

  test('Z113 ambiguous match requires bank evidence ref and preserves open state without proof', () async {
    final source = _FakeHistorySource();
    final disputed = _txU(disputeId: 'dsp_z113');
    source.onDecide = (disputeId, kind, evidence) async => disputed.copyWith(
          disputeStatus:
              kind == 'LINK_EXISTING' ? BankDisputeStatus.linkedExisting : BankDisputeStatus.open,
        );
    final ctrl = BankHistoryController()
      ..orgId = _kOrgA
      ..activeRole = 'bank_treasury_operator'
      ..items = <BankHistoryMovement>[disputed];

    await ctrl.decideDispute(
      source,
      movement: disputed,
      decisionKind: 'LINK_EXISTING',
      targetTxId: 'tx_u_2',
      bankEvidenceRef: '',
      reason: 'Без доказательства',
      onChanged: () {},
    );
    expect(source.decideCalls, 0);
    expect(ctrl.errorCode, 'aifina.bank.missing_evidence');

    await ctrl.decideDispute(
      source,
      movement: disputed,
      decisionKind: 'LINK_EXISTING',
      targetTxId: 'tx_u_2',
      bankEvidenceRef: 'bank-proof-2nd-occ',
      reason: 'Подтверждено банком',
      onChanged: () {},
    );
    expect(source.decideCalls, 1);
    expect(ctrl.items.single.disputeStatus, BankDisputeStatus.linkedExisting);
  });

  test('Z118 two-device conflict shows field diff, keeps bank amount immutable, hides on 403, restores on re-admit', () async {
    final source = _FakeHistorySource();
    final rV1 = _txR(version: 1);
    final rV2 = rV1.copyWith(
      version: 2,
      articleRevisions: const <BankArticleRevision>[
        BankArticleRevision(
          version: 1,
          articleCode: 'RENT_OFFICE',
          articleLabel: 'Аренда',
          authorId: 'usr_1',
          roleId: 'primary_accountant',
          recordedAt: '2026-12-21T10:00:00Z',
          reason: 'Автоподбор',
        ),
        BankArticleRevision(
          version: 2,
          articleCode: 'RENT_HQ',
          articleLabel: 'Аренда офиса',
          authorId: 'usr_device_1',
          roleId: 'primary_accountant',
          recordedAt: '2026-12-21T10:05:00Z',
          reason: 'Устройство 1',
        ),
      ],
    );
    source.onSaveArticle = (_, _, _) async =>
        throw const ProblemDetails(
          type: 'urn:aifina:problem:version_conflict',
          title: 'Version conflict',
          status: 409,
          code: 'aifina.bank.version_conflict',
          detail: 'conflict',
        );
    source.onReread = (_, _) async => rV2;

    final ctrl = BankHistoryController()
      ..orgId = _kOrgA
      ..activeRole = 'primary_accountant'
      ..accountId = _kAccS
      ..items = <BankHistoryMovement>[rV1]
      ..focusedTxId = 'tx_r';

    ctrl.stageLocalProposal(
      movement: rV1,
      proposedArticle: 'RENT_OFFICE',
      proposedPurpose: 'Аренда (исправлено устройством 2)',
      proposedAmountMinor: '6999999',
      onChanged: () {},
    );
    await ctrl.saveArticleRevision(
      source,
      txId: 'tx_r',
      expectedVersion: 1,
      articleCode: 'RENT_OFFICE',
      articleLabel: 'Аренда',
      reason: 'Устройство 2',
      onChanged: () {},
    );
    expect(ctrl.conflictVisible, isTrue);
    expect(ctrl.conflictDiffs.length, 3);
    expect(ctrl.conflictDiffs.any((d) => d.immutable && d.confirmedValue == '7000000'), isTrue);

    // Revoke access (403) -> hide data & keep snapshot for same-org re-admission.
    source.onLoad = (_, _) async =>
        throw const ProblemDetails(
          type: 'urn:aifina:problem:access_denied',
          title: 'Access denied',
          status: 403,
          code: 'aifina.authz.access_denied',
          detail: 'revoked',
        );
    await ctrl.loadMovements(source, onChanged: () {});
    expect(ctrl.accessDenied, isTrue);
    expect(ctrl.items, isEmpty);
    expect(ctrl.conflictDiffs, isEmpty);

    // Re-admit with closed period -> decision v2 and unsaved proposal restored, period not rewritten.
    source.onLoad = (_, _) async => BankHistoryPage(
          orgId: _kOrgA,
          accountId: _kAccS,
          periodStart: _kDay,
          periodEnd: _kDay,
          snapshotVersion: 2,
          lastConfirmedVersion: 2,
          totalMatching: 1,
          hasMore: false,
          items: <BankHistoryMovement>[rV2],
          periodClosed: true,
        );
    await ctrl.loadMovements(source, onChanged: () {});
    expect(ctrl.accessDenied, isFalse);
    expect(ctrl.periodClosed, isTrue);
    expect(ctrl.focusedTxId, 'tx_r');
    expect(ctrl.pendingProposal, isNotNull);
    expect(ctrl.items.single.latestArticle?.articleCode, 'RENT_HQ');

    // Attempt write on closed period -> blocked without calling backend.
    final beforeCalls = source.articleCalls;
    await ctrl.saveArticleRevision(
      source,
      txId: 'tx_r',
      expectedVersion: 2,
      articleCode: 'RENT_OTHER',
      articleLabel: 'Другая',
      reason: 'Попытка в закрытом периоде',
      onChanged: () {},
    );
    expect(source.articleCalls, beforeCalls);
  });

  testWidgets('Z112/Z117/Z127 shell history, exceptions, page 2, stale org drop, narrow Escape + focus return', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });

    final transport = _ShellTransport();
    final source = _FakeHistorySource();
    final delayedPage2 = Completer<BankHistoryPage>();
    var moneyOpened = false;

    source.onLoad = (orgId, cursor) async {
      if (cursor == 'cursor_p2') return delayedPage2.future;
      if (orgId == _kOrgB) {
        return BankHistoryPage(
          orgId: orgId,
          accountId: _kAccS,
          periodStart: _kDay,
          periodEnd: _kDay,
          snapshotVersion: 1,
          lastConfirmedVersion: 1,
          totalMatching: 0,
          hasMore: false,
          items: const <BankHistoryMovement>[],
        );
      }
      return BankHistoryPage(
        orgId: orgId,
        accountId: _kAccS,
        periodStart: _kDay,
        periodEnd: _kDay,
        snapshotVersion: 3,
        lastConfirmedVersion: 3,
        totalMatching: 3,
        nextCursor: 'cursor_p2',
        hasMore: true,
        items: <BankHistoryMovement>[_txR(), _txUsd()],
        fxQuotes: const <BankFxRateQuote>[
          BankFxRateQuote(
            fromCurrency: 'USD',
            toCurrency: 'RUB',
            rateDate: _kDay,
            rateNum: '9050',
            rateDen: '100',
            source: 'CBR_FIXTURE',
            rounding: BankRoundingMode.halfEven,
          ),
        ],
        unprocessed: const <BankUnprocessedItem>[
          BankUnprocessedItem(lineIndex: 3, disposition: BankEntryDisposition.pendingReview, reasonCode: 'AMBIGUOUS_MATCH', availableAction: 'Сверить', purpose: 'Спорная строка'),
          BankUnprocessedItem(lineIndex: 4, disposition: BankEntryDisposition.pendingReview, reasonCode: 'MISSING_ARTICLE', availableAction: 'Указать статью', purpose: 'Без статьи'),
          BankUnprocessedItem(lineIndex: 5, disposition: BankEntryDisposition.rejected, reasonCode: 'INVALID_DATE', availableAction: 'Исправить', purpose: 'Ошибка даты'),
        ],
        addedCount: 2,
        duplicateCount: 1,
        pendingCount: 2,
        rejectedCount: 1,
        disputedDaysOpen: true,
      );
    };

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: source,
          bankAllowHistoryEditing: false,
          onOpenMoneyMovements: () => moneyOpened = true,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Russian layout, separate RUB/USD totals, counts, disputed days badge, rollback banner.
    expect(find.byKey(const ValueKey('bank_history_readonly_mode_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_disputed_days_open')), findsOneWidget);
    expect(find.textContaining('Добавлено: 2 · Повтор: 1 · Ожидают: 2 · Отклонено: 1'), findsOneWidget);
    expect(find.textContaining('Итого RUB: 7000000 коп.'), findsOneWidget);
    expect(find.textContaining('Итого USD: 125 коп.'), findsOneWidget);

    // Search by attempt key preserved in rollback mode and sent on reload.
    await t.enterText(find.byKey(const ValueKey('bank_history_attempt_search')), 'att-z117');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_history_reload_btn')));
    await t.pumpAndSettle();
    expect(source.lastAttemptSearch, 'att-z117');

    // Open «Деньги → Движения».
    await t.tap(find.byKey(const ValueKey('bank_history_open_money_btn')));
    await t.pumpAndSettle();
    expect(moneyOpened, isTrue);

    // Open exceptions report (3 items).
    await t.tap(find.byKey(const ValueKey('bank_history_tab_exceptions')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_history_exception_3')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_exception_4')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_exception_5')), findsOneWidget);

    // Back to movements, inspect USD row -> raw 125 cents immutable + 11312 Half-Even + both revisions.
    await t.tap(find.byKey(const ValueKey('bank_history_tab_movements')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_usd_125')));
    await t.pumpAndSettle();
    expect(find.textContaining('125 (USD)'), findsWidgets);
    expect(find.textContaining('11312 коп.'), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_article_tx_usd_125_v1')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_article_tx_usd_125_v2')), findsOneWidget);

    // Narrow window: PopScope exists, Escape closes inspector back to list and restores focus.
    t.view.physicalSize = const Size(520, 800);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_history_back_to_list_btn')), findsOneWidget);
    expect(find.byType(PopScope<Object?>), findsWidgets);
    final scopeNode = FocusScope.of(t.element(find.byKey(const ValueKey('bank_history_narrow_scope_tx_usd_125'))));
    scopeNode.requestFocus();
    await t.pump();
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_history_movements_list')), findsOneWidget);
    final rowEl = t.element(find.byKey(const ValueKey('bank_history_row_tx_usd_125')));
    expect(Focus.of(rowEl).hasFocus, isTrue);

    // Request page 2, then switch org while in flight -> stale response must be dropped!
    final loadMoreBtn = find.byKey(const ValueKey('bank_history_load_more_btn'));
    await t.ensureVisible(loadMoreBtn);
    await t.tap(loadMoreBtn);
    await t.pump();
    transport.orgId = _kOrgB;
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgB,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    delayedPage2.complete(BankHistoryPage(
      orgId: _kOrgA,
      accountId: _kAccS,
      periodStart: _kDay,
      periodEnd: _kDay,
      snapshotVersion: 3,
      lastConfirmedVersion: 3,
      totalMatching: 3,
      hasMore: false,
      items: <BankHistoryMovement>[_txU()],
    ));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_history_row_tx_u')), findsNothing);
    expect(find.byKey(const ValueKey('bank_history_row_tx_r')), findsNothing);
  });

  testWidgets('Z113/Z116/Z118/Z117/Z127 UI article edit, LINK_EXISTING/CONFIRM_SEPARATE, and restart snapshot', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });
    final transport = _ShellTransport();
    final source = _FakeHistorySource();
    final store = InMemoryPrimaryDocHandoffStore();
    String? lastKind;
    String? lastEv;
    const txAmb = BankHistoryMovement(
      id: 'tx_amb',
      accountId: _kAccS,
      bookingDate: _kDay,
      isCredit: false,
      amount: BankMoney(minor: '150000', currency: 'RUB'),
      purpose: 'Неоднозначная строка Z113',
      counterpartyInn: '7701000001',
      disposition: BankEntryDisposition.pendingReview,
      version: 1,
      disputeId: 'disp_z113',
      disputeKind: BankDisputeKind.ambiguousMatch,
      disputeStatus: BankDisputeStatus.open,
      sources: <MovementSourceRef>[],
      articleRevisions: <BankArticleRevision>[],
    );
    source.onLoad = (orgId, cursor) async => BankHistoryPage(
          orgId: orgId,
          accountId: _kAccS,
          periodStart: _kDay,
          periodEnd: _kDay,
          snapshotVersion: 2,
          lastConfirmedVersion: 2,
          totalMatching: 3,
          hasMore: false,
          items: <BankHistoryMovement>[_txR(), _txU(), txAmb],
        );
    source.onSaveArticle = (txId, expectedVersion, code) async => _txR().copyWith(
          version: expectedVersion + 1,
          articleRevisions: <BankArticleRevision>[
            ..._txR().articleRevisions,
            BankArticleRevision(
              version: expectedVersion + 1,
              articleCode: code,
              articleLabel: 'Авансы аренды',
              authorId: 'usr_acc_1',
              roleId: 'primary_accountant',
              recordedAt: _kDay,
              reason: 'Правка из UI',
            ),
          ],
        );
    source.onDecide = (disputeId, kind, evidence) async {
      lastKind = kind;
      lastEv = evidence;
      return txAmb.copyWith(
        version: 2,
        disputeStatus: kind == 'LINK_EXISTING'
            ? BankDisputeStatus.linkedExisting
            : BankDisputeStatus.confirmedSeparate,
      );
    };

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: source,
          bankHistorySnapshotStore: store,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Z127: R and U visible simultaneously in one complete page.
    expect(find.byKey(const ValueKey('bank_history_row_tx_r')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_history_row_tx_u')), findsOneWidget);

    // Z116/Z118: Edit article & stage local proposal through real UI widgets.
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_r')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('bank_history_article_code_field')), '60.02');
    await t.enterText(find.byKey(const ValueKey('bank_history_article_label_field')), 'Авансы аренды');
    await t.tap(find.byKey(const ValueKey('bank_history_stage_proposal_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_history_conflict_diff')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('bank_history_article_save_btn')));
    await t.pumpAndSettle();
    expect(source.articleCalls, 1);
    expect(find.byKey(const ValueKey('bank_history_article_tx_r_v2')), findsOneWidget);

    // Z113: Resolve dispute with LINK_EXISTING via UI fields (requires bankEvidenceRef).
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_amb')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('bank_history_dispute_target_tx_field')), 'tx_r');
    await t.enterText(find.byKey(const ValueKey('bank_history_dispute_evidence_field')), 'bank-confirm-002');
    await t.tap(find.byKey(const ValueKey('bank_history_dispute_link_existing_btn')));
    await t.pumpAndSettle();
    expect(source.decideCalls, 1);
    expect(lastKind, 'LINK_EXISTING');
    expect(lastEv, 'bank-confirm-002');
    expect(find.textContaining('Привязан как повтор'), findsOneWidget);

    // Also verify CONFIRM_SEPARATE button calls decideDispute.
    final separateBtn = find.byKey(const ValueKey('bank_history_dispute_confirm_separate_btn'));
    await t.ensureVisible(separateBtn);
    await t.tap(separateBtn);
    await t.pumpAndSettle();
    expect(source.decideCalls, 2);
    expect(lastKind, 'CONFIRM_SEPARATE');

    // Z117/Z127: Persist search + focused row and restore after full shell unmount/remount.
    await t.enterText(find.byKey(const ValueKey('bank_history_attempt_search')), 'att-restart-1');
    await t.pumpAndSettle();
    final sw = Stopwatch()..start();
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          key: const ValueKey('restarted_history_shell'),
          api: transport,
          orgId: _kOrgA,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: source,
          bankHistorySnapshotStore: store,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();
    sw.stop();
    expect(find.byKey(const ValueKey('bank_history_inspector_tx_amb')), findsOneWidget);
    expect(find.text('att-restart-1'), findsOneWidget);
    // ignore: avoid_print
    print('B35A_WIDGET_RESTART_RECOVERY_SECS=${(sw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
  });
}
