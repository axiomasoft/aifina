import 'dart:async';

import 'package:aifina_client/src/bank/bank_draft_action_controller.dart';
import 'package:aifina_client/src/bank/bank_history_controller.dart';
import 'package:aifina_client/src/bank/bank_statement_import_models.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrg = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const _kDay = '2026-12-21';

class _ShellTransport implements PersonaTransport {
  String activeRole = 'primary_accountant';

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
          'title': 'Бухгалтер',
          'navSections': const <String>['statements'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'primary_accountant',
            'screenKey': 'studio.bank_statements',
            'title': 'Бухгалтер',
            'navSections': const <String>['statements'],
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
        snapshotVersion: 2,
        lastConfirmedVersion: 2,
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

class _FakeDraftSource implements BankDraftActionDataSource {
  int preflightCalls = 0;
  int createCalls = 0;
  int readCalls = 0;
  final Map<String, BankDraftLink> links = <String, BankDraftLink>{};
  bool dropNextCreate = false;
  bool periodClosed = false;
  bool allowCreate = true;
  bool throwAmbiguous = false;
  int articleVersion = 2;

  @override
  Future<BankDraftPreflight> checkPreflight({required String orgId, required String txId}) async {
    preflightCalls++;
    return BankDraftPreflight(
      canCreateDraft: allowCreate,
      articleVersion: articleVersion,
      periodClosed: periodClosed,
      existingDraft: links[txId],
    );
  }

  @override
  Future<BankDraftLink> createDraft({
    required String orgId,
    required String txId,
    required int expectedArticleVersion,
    required String intentKey,
  }) async {
    createCalls++;
    if (throwAmbiguous) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:ambiguous_draft_link',
        title: 'Ambiguous draft link',
        status: 409,
        code: 'aifina.bank.ambiguous_draft_link',
        detail: 'Multiple accounting drafts exist for this statement row',
      );
    }
    final link = BankDraftLink(
      draftId: 'doc_draft_$txId',
      status: 'DRAFT',
      revision: expectedArticleVersion,
      accountCode: '60.01',
    );
    links[txId] = link;
    if (dropNextCreate) {
      dropNextCreate = false;
      throw TimeoutException('response dropped after commit');
    }
    return link;
  }

  @override
  Future<BankDraftLink?> readDraftLink({required String orgId, required String txId}) async {
    readCalls++;
    return links[txId];
  }
}

BankHistoryMovement _row(String id, String purpose) => BankHistoryMovement(
      id: id,
      accountId: 'pay_acc_s_001',
      bookingDate: _kDay,
      isCredit: false,
      amount: const BankMoney(minor: '7000000', currency: 'RUB'),
      purpose: purpose,
      counterpartyInn: '7701000001',
      disposition: BankEntryDisposition.newEntry,
      version: 2,
      sources: const <MovementSourceRef>[],
      articleRevisions: const <BankArticleRevision>[
        BankArticleRevision(
          version: 2,
          articleCode: '60.01',
          articleLabel: 'Аренда',
          authorId: 'usr_acc_1',
          roleId: 'primary_accountant',
          recordedAt: '2026-12-21T10:05:00Z',
          reason: 'Исправлено',
        ),
      ],
    );

void main() {
  testWidgets('Z122 single draft for R with preflight, drop recovery, zero draft on U, and open link', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });

    final transport = _ShellTransport();
    final history = _FakeHistory(<BankHistoryMovement>[
      _row('tx_r', 'Аренда'),
      _row('tx_u', 'Разовая услуга'),
    ]);
    final drafts = _FakeDraftSource()..dropNextCreate = true;
    BankDraftLink? opened;

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrg,
          initialSection: 'statements',
          bankShowHistoryInitially: true,
          bankHistorySource: history,
          bankDraftSource: drafts,
          onOpenDraftDocument: (link) => opened = link,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_r')));
    await t.pumpAndSettle();
    final createBtn = find.byKey(const ValueKey('bank_draft_create_btn_tx_r'));
    await t.ensureVisible(createBtn);
    await t.tap(createBtn);
    await t.pumpAndSettle();

    // Response dropped -> pending notice visible, preflight ran before command.
    expect(drafts.preflightCalls, 1);
    expect(drafts.createCalls, 1);
    expect(find.byKey(const ValueKey('bank_draft_pending_notice')), findsOneWidget);

    // Re-read recovers single draft link without creating a second draft.
    final rereadBtn = find.byKey(const ValueKey('bank_draft_reread_btn_tx_r'));
    await t.ensureVisible(rereadBtn);
    await t.tap(rereadBtn);
    await t.pumpAndSettle();
    expect(drafts.readCalls, 1);
    expect(drafts.createCalls, 1);
    expect(find.byKey(const ValueKey('bank_draft_link_tx_r')), findsOneWidget);

    final openBtn = find.byKey(const ValueKey('bank_draft_open_btn_tx_r'));
    await t.ensureVisible(openBtn);
    await t.tap(openBtn);
    await t.pumpAndSettle();
    expect(opened?.draftId, 'doc_draft_tx_r');
    expect(opened?.status, 'DRAFT');
    expect(opened?.journalEntryId, isNull);

    // Row U has NO draft link.
    await t.tap(find.byKey(const ValueKey('bank_history_open_row_tx_u')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('bank_draft_absent_tx_u')), findsOneWidget);
    expect(drafts.links.containsKey('tx_u'), isFalse);
  });

  test('Z118/Z122 closed period (409), ambiguous draft link (409), read-only (403), and rollback read', () async {
    final source = _FakeDraftSource()..periodClosed = true;
    final ctrl = BankDraftActionController()
      ..bindContext(orgId: _kOrg, role: 'primary_accountant', allowDraftCreation: true, canCreateForRole: true);

    final closedRes = await ctrl.createDraftForTx(source, txId: 'tx_r', onChanged: () {});
    expect(closedRes, isNull);
    expect(ctrl.periodClosed, isTrue);
    expect(source.createCalls, 0);

    // Ambiguous link -> 409 surfaced.
    source
      ..periodClosed = false
      ..throwAmbiguous = true;
    ctrl.periodClosed = false;
    final ambRes = await ctrl.createDraftForTx(source, txId: 'tx_r', onChanged: () {});
    expect(ambRes, isNull);
    expect(ctrl.ambiguousLink, isTrue);
    expect(ctrl.errorCode, 'aifina.bank.ambiguous_draft_link');

    // Read-only role -> 403 without calling createDraft.
    final roCtrl = BankDraftActionController()
      ..bindContext(orgId: _kOrg, role: 'primary_accountant', allowDraftCreation: true, canCreateForRole: false);
    final roRes = await roCtrl.createDraftForTx(source, txId: 'tx_r', onChanged: () {});
    expect(roRes, isNull);
    expect(roCtrl.readOnlyDenied, isTrue);

    // Rollback disables create while reading existing link.
    source.links['tx_r'] = const BankDraftLink(draftId: 'doc_existing', status: 'DRAFT', revision: 1);
    final rbCtrl = BankDraftActionController()
      ..bindContext(orgId: _kOrg, role: 'primary_accountant', allowDraftCreation: false, canCreateForRole: true);
    expect(await rbCtrl.createDraftForTx(source, txId: 'tx_r', onChanged: () {}), isNull);
    final readBack = await rbCtrl.rereadDraftLink(source, txId: 'tx_r', onChanged: () {});
    expect(readBack?.draftId, 'doc_existing');
  });

  test('B35b-BLK-02: 409 version_conflict keeps periodClosed false and rereads confirmed draftLink', () async {
    final source = _VersionConflictDraftSource();
    final ctrl = BankDraftActionController()
      ..bindContext(orgId: _kOrg, role: 'primary_accountant', allowDraftCreation: true, canCreateForRole: true);
    final sw = Stopwatch()..start();
    final res = await ctrl.createDraftForTx(source, txId: 'tx_r', onChanged: () {});
    sw.stop();
    expect(res, isNull);
    expect(ctrl.periodClosed, isFalse);
    expect(ctrl.isPeriodClosedFor('tx_r'), isFalse);
    expect(ctrl.versionConflict, isTrue);
    expect(ctrl.errorCode, 'aifina.bank.version_conflict');
    expect(ctrl.linkFor('tx_r')?.draftId, 'doc_confirmed_v2');
    expect(ctrl.linkFor('tx_r')?.revision, 2);
    // ignore: avoid_print
    print('B35B_CONFLICT_RECOVERY_SECS=${(sw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
  });
}

final class _VersionConflictDraftSource implements BankDraftActionDataSource {
  @override
  Future<BankDraftPreflight> checkPreflight({required String orgId, required String txId}) async =>
      const BankDraftPreflight(canCreateDraft: true, articleVersion: 1, periodClosed: false);

  @override
  Future<BankDraftLink> createDraft({
    required String orgId,
    required String txId,
    required int expectedArticleVersion,
    required String intentKey,
  }) async {
    throw const ProblemDetails(
      type: 'urn:aifina:problem:bank:version-conflict',
      code: 'aifina.bank.version_conflict',
      status: 409,
      title: 'Version conflict',
      detail: 'Stale article revision',
    );
  }

  @override
  Future<BankDraftLink?> readDraftLink({required String orgId, required String txId}) async =>
      const BankDraftLink(draftId: 'doc_confirmed_v2', status: 'DRAFT', revision: 2, accountCode: '60.02');
}
