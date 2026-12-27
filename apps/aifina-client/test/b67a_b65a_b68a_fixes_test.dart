import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/bank/batch_posting_controller.dart';
import 'package:aifina_client/src/bank/batch_posting_view.dart';
import 'package:aifina_client/src/bank/bulk_decision_controller.dart';
import 'package:aifina_client/src/bank/bulk_decision_view.dart';
import 'package:aifina_client/src/bank/payment_order_handoff_controller.dart';
import 'package:aifina_client/src/bank/payment_order_handoff_view.dart';
import 'package:aifina_client/src/docs/edo_history_controller.dart';
import 'package:aifina_client/src/docs/edo_history_view.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const String _orgA = 'org_01J0000000000000000000000A';
const List<String> _chiefNavFromPersonaMasks = <String>[
  'ledger',
  'primary_docs',
  'edo',
  'bank_statements',
  'taxes',
  'assets_stock',
  'close',
  'reports',
];

final class _ChiefLiveMenuTransport implements PersonaTransport {
  _ChiefLiveMenuTransport({required this.abilities});

  final List<String> abilities;

  PersonaJson get _dest => <String, Object?>{
        'role': 'chief_accountant',
        'title': 'Главный бухгалтер',
        'screenKey': 'studio.chief',
        'navSections': _chiefNavFromPersonaMasks,
        'abilities': abilities,
      };

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО Синтетика',
        'period': '2026-12',
        'freshness': 'as-of 2026-12-27',
        'permissionsVersion': 'p8',
        'active': _dest,
        'destinations': <PersonaJson>[_dest],
      };
    }
    return <String, Object?>{
      'orgId': _orgA,
      'orgTitle': 'ООО Синтетика',
      'role': 'chief_accountant',
      'permissionsVersion': 'p8',
      'abilities': abilities,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'bank_statements',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': const <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'bank.statements',
            'title': 'Выписки',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': <Object?>[],
            },
          },
        },
      },
    };
  }

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson d) async => <String, Object?>{};
}

final class _StubBulkQueueSource implements BulkDecisionDataSource {
  @override
  Future<SelectionReviewSnapshot> createReview({
    required String orgId,
    required String connectionId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    required String criterion,
    required String intentKey,
    required List<BulkRowProposal> proposals,
    required int createdAtMs,
  }) =>
      throw UnimplementedError();

  @override
  Future<ReviewComparisonReport> compareReview({
    required String orgId,
    required String reviewId,
    required List<BulkRowProposal> currentProposals,
  }) =>
      throw UnimplementedError();

  @override
  Future<SelectionAcceptRecord> acceptSelection({
    required String orgId,
    required String reviewId,
    required String expectedSnapshotDigest,
    required String intentKey,
    List<String>? selectedTxIds,
    required List<BulkRowProposal> currentProposals,
    bool? batchEnabled,
    required int decidedAtMs,
  }) =>
      throw UnimplementedError();

  @override
  Future<SelectionAcceptRecord> readAcceptStatus({
    required String orgId,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<PostingQueueRecord> enqueuePostingQueue({
    required String orgId,
    required String intentKey,
    required List<String> acceptIntentKeys,
    List<String>? selectedTxIds,
    Map<String, String>? expectedDraftIds,
    bool? queueEnabled,
    required int queuedAtMs,
  }) =>
      throw UnimplementedError();

  @override
  Future<PostingQueueRecord> readPostingQueueStatus({
    required String orgId,
    required String intentKey,
  }) async =>
      PostingQueueRecord(
        version: 1,
        orgId: orgId,
        connectionId: 'conn_1',
        intentKey: intentKey,
        acceptIntentKeys: const <String>['acc_1'],
        actorId: 'usr_chief',
        roleId: 'chief_accountant',
        policyEpoch: 8,
        lastConfirmedVersion: 1,
        queuedAtMs: 1700000000000,
        items: const <PostingQueueItem>[
          PostingQueueItem(
            itemLinkKey: 'lnk_1',
            txId: 'tx_1',
            sourceAcceptIntentKey: 'acc_1',
            sourceReviewId: 'rev_1',
            status: PostingQueueItemStatus.linked,
            draftId: 'doc_1',
            documentRevision: 1,
            acceptedArticle: '41.01',
            draftAccountCode: '41.01',
            amountMinor: '10000',
            currency: 'RUB',
            isCredit: false,
          ),
        ],
        linkedCount: 1,
        openCount: 0,
        linkedByCurrency: const <String, CurrencyBucketTotals>{},
        openByCurrency: const <String, CurrencyBucketTotals>{},
        openExclusions: const <SnapshotExclusion>[],
        exclusionsByCurrency: const <String, CurrencyBucketTotals>{},
        journalGroupsCreated: 0,
        replayed: false,
      );
}

final class _StubBatchSource implements BatchPostingDataSource {
  @override
  Future<PostingBatchRecord> readBatchStatus({
    required String orgId,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<PostingBatchRecord> postConfirmedBatch({
    required String orgId,
    required String intentKey,
    required String queueIntentKey,
    String? priorBatchIntentKey,
    required List<ConfirmedQueueItem> confirmedItems,
    required String confirmedDigest,
    bool? postingEnabled,
    required int postedAtMs,
  }) async =>
      PostingBatchRecord(
        version: 1,
        orgId: orgId,
        connectionId: 'conn_1',
        intentKey: intentKey,
        queueIntentKey: queueIntentKey,
        confirmedDigest: confirmedDigest,
        actorId: 'usr_chief',
        roleId: 'chief_accountant',
        policyEpoch: 8,
        lastConfirmedVersion: 1,
        postedAtMs: postedAtMs,
        rows: const <PostingBatchRow>[
          PostingBatchRow(
            txId: 'tx_1',
            draftId: 'doc_1',
            expectedRevision: 1,
            accountCode: '41.01',
            attemptKey: 'post_tx_1_v1',
            postingDate: '2026-12-27',
            amountMinor: '10000',
            currency: 'RUB',
            isCredit: false,
            outcome: BatchRowOutcome(
              kind: BatchRowOutcomeKind.posted,
              postingGroupId: 'pgrp_1',
              journalEntryId: 'jrn_1',
              sealedEntryCount: 1,
              postedRevision: 1,
            ),
          ),
        ],
        postedGroupCount: 1,
        refusedCount: 0,
        openCount: 0,
        postedByCurrency: const <String, CurrencyBucketTotals>{},
        paymentOrdersCreated: 0,
        replayed: false,
      );
}

final class _StubOcrSource implements OcrReviewDataSource {
  @override
  Future<OcrSaveResultDto> uploadFile({
    required String orgId,
    required String fileName,
    required String sha256Hex,
    required String mimeType,
    required String attemptKey,
    String? replaceDocId,
  }) async =>
      throw const ProblemDetails(
        type: 'urn:aifina:problem:contract:incompatible',
        code: 'aifina.contract.incompatible_version',
        status: 426,
        title: 'Upgrade Required',
        detail: 'Unsupported client version',
      );

  @override
  Future<OcrDocumentSnapshotDto> readDocument({
    required String orgId,
    required String docId,
  }) async =>
      throw UnimplementedError();

  @override
  Future<OcrSaveResultDto?> recoverByAttemptKey({
    required String orgId,
    required String attemptKey,
  }) async =>
      null;

  @override
  Future<OcrSaveResultDto> confirmLineCorrection({
    required String orgId,
    required String docId,
    required String lineId,
    required MoneyDto confirmedAmount,
    required String expectedRevision,
    required String attemptKey,
  }) async =>
      throw const ProblemDetails(
        type: 'urn:aifina:problem:contract:incompatible',
        code: 'aifina.contract.incompatible_version',
        status: 426,
        title: 'Upgrade Required',
        detail: 'Unsupported client version',
      );

  @override
  Future<OcrSaveResultDto> resolveMatchBasis({
    required String orgId,
    required String docId,
    required String chosenArtifactId,
    required String expectedRevision,
    required String attemptKey,
  }) async =>
      throw UnimplementedError();

  @override
  Future<OcrSaveResultDto> postDocument({
    required String orgId,
    required String docId,
    required String expectedRevision,
    required String attemptKey,
  }) async =>
      throw UnimplementedError();
}

final class _StubEdoSource implements EdoHistoryDataSource {
  @override
  Future<List<EdoExchangeEnvelope>> listHistory({
    required String orgId,
    String? documentId,
  }) async =>
      const <EdoExchangeEnvelope>[];

  @override
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId}) async =>
      const <EdoDeliveryRecord>[];

  @override
  Future<EdoDeliveryRecord?> getDeliveryByKey({
    required String orgId,
    required String deliveryKey,
  }) async =>
      null;

  @override
  Future<String> checkMailboxConnection({required String orgId}) async => '2026-12-27T12:00:00Z';

  @override
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async =>
      throw const EdoHistoryProblem(
        status: 426,
        code: 'aifina.contract.incompatible_version',
        message: 'Upgrade Required',
      );
}

void main() {
  testWidgets(
    'B67A-BLK-01: chief_accountant accesses bank_statements posting queue from live persona_masks navSections and enforces ability_mask',
    (tester) async {
      tester.view.physicalSize = const Size(1400, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      // 1. Without doc.primary.post ability, batch posting button is disabled by live ability mask.
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            api: _ChiefLiveMenuTransport(
              abilities: const <String>['bank.statement.read', 'bank.statement.post'],
            ),
            orgId: _orgA,
            bulkDecisionSource: _StubBulkQueueSource(),
            batchPostingSource: _StubBatchSource(),
            account: const Text('Account'),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(
        find.descendant(
          of: find.byKey(const ValueKey('shell_wide_rail')),
          matching: find.text('Выписки'),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('bank_mode_posting_btn')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const ValueKey('batch_posting_queue_input')), 'q_z146');
      await tester.tap(find.byKey(const ValueKey('batch_posting_load_queue_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('batch_posting_execute_btn')), findsNothing);

      // 2. With live doc.primary.post ability (no synthetic navSections override), posting executes.
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('chief_with_post'),
            api: _ChiefLiveMenuTransport(
              abilities: const <String>[
                'bank.statement.read',
                'bank.statement.post',
                'doc.primary.post',
              ],
            ),
            orgId: _orgA,
            bulkDecisionSource: _StubBulkQueueSource(),
            batchPostingSource: _StubBatchSource(),
            account: const Text('Account'),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(
        find.descendant(
          of: find.byKey(const ValueKey('shell_wide_rail')),
          matching: find.text('Выписки'),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('bank_mode_posting_btn')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const ValueKey('batch_posting_queue_input')), 'q_z146');
      await tester.tap(find.byKey(const ValueKey('batch_posting_load_queue_btn')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('batch_posting_execute_btn')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Принято (групп): 1'), findsOneWidget);
    },
  );

  test(
    'B67A-BLK-02 & B67A-BLK-03: live loopback HttpBulkDecisionDataSource & HttpBatchPostingDataSource send X-Aifina-Client-Version, recover after 502 with measured seconds, and block writes on 426',
    () async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      final seenVersions = <String>[];
      int batchCalls = 0;

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      final batchPayload = <String, Object?>{
        'version': 1,
        'orgId': _orgA,
        'connectionId': 'conn_1',
        'intentKey': 'bat_live_1',
        'queueIntentKey': 'q_live_1',
        'confirmedDigest': 'sha256:conf',
        'actorId': 'usr_chief',
        'roleId': 'chief_accountant',
        'policyEpoch': 8,
        'lastConfirmedVersion': 1,
        'postedAtMs': 1700000000000,
        'rows': <Object?>[
          <String, Object?>{
            'txId': 'tx_1',
            'draftId': 'doc_1',
            'expectedRevision': 1,
            'accountCode': '41.01',
            'attemptKey': 'post_tx_1_v1',
            'postingDate': '2026-12-27',
            'amountMinor': '10000',
            'currency': 'RUB',
            'isCredit': false,
            'outcome': <String, Object?>{
              'kind': 'posted',
              'posting_group_id': 'pgrp_1',
              'journal_entry_id': 'jrn_1',
              'sealed_entry_count': 1,
              'posted_revision': 1,
            },
          },
        ],
        'postedGroupCount': 1,
        'refusedCount': 0,
        'openCount': 0,
        'postedByCurrency': <String, Object?>{},
        'paymentOrdersCreated': 0,
        'replayed': false,
      };

      server.listen((req) async {
        req.response.persistentConnection = false;
        req.response.headers.contentType = ContentType.json;
        try {
          final rawBody = req.method == 'GET' ? '' : await utf8.decodeStream(req);
          final ver = req.headers.value('X-Aifina-Client-Version') ?? '';
          seenVersions.add('${req.method} ${req.uri.path}=$ver');

          if (ver == '0.1') {
            req.response.statusCode = 426;
            req.response.write(jsonEncode(<String, Object?>{
              'type': 'urn:aifina:problem:contract:incompatible_version',
              'code': 'aifina.contract.incompatible_version',
              'status': 426,
              'title': 'Upgrade Required',
              'detail': 'Client version unsupported',
            }));
          } else if (req.method == 'POST' &&
              req.uri.path == '/api/v1/bank/statements/posting-batches') {
            if (rawBody.isEmpty) throw StateError('empty body');
            batchCalls++;
            if (batchCalls == 1) {
              req.response.statusCode = 502;
              req.response.write(jsonEncode(<String, Object?>{
                'code': 'aifina.infra.upstream_unavailable',
                'status': 502,
                'title': 'Bad Gateway',
                'detail': 'Interrupted after commit',
                'retryable': true,
              }));
            } else {
              req.response.statusCode = 200;
              req.response.write(jsonEncode(<String, Object?>{'data': batchPayload}));
            }
          } else if (req.method == 'GET' &&
              req.uri.path.startsWith('/api/v1/bank/statements/posting-batches/')) {
            req.response.statusCode = 200;
            req.response.write(jsonEncode(<String, Object?>{'data': batchPayload}));
          } else if (req.method == 'POST' &&
              req.uri.path == '/api/v1/bank/statements/selection-reviews') {
            req.response.statusCode = 426;
            req.response.write(jsonEncode(<String, Object?>{
              'code': 'aifina.contract.incompatible_version',
              'status': 426,
              'title': 'Upgrade Required',
              'detail': 'Client version unsupported',
            }));
          } else {
            req.response.statusCode = 404;
            req.response.write('{}');
          }
        } catch (err) {
          req.response.statusCode = 500;
          req.response.write(jsonEncode(<String, Object?>{'error': err.toString()}));
        } finally {
          await req.response.close();
        }
      });

      var clientVer = '1.0';
      final ws = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
      final api = HttpPersonaTransport(ws);
      final bulkHttp = HttpBulkDecisionDataSource.fromPersonaTransport(
        api,
        clientVersionProvider: () => clientVer,
      );
      final batchHttp = HttpBatchPostingDataSource.fromPersonaTransport(
        api,
        clientVersionProvider: () => clientVer,
      );

      final batchCtrl = BatchPostingController()
        ..bindContext(
          orgId: _orgA,
          role: 'chief_accountant',
          policyEpoch: 8,
          canPostForRole: true,
          postingEnabled: true,
          clientVersion: clientVer,
        );

      // 1. Live HTTP post drops with 502 -> unknown outcome retains key.
      await batchCtrl.postConfirmedBatch(
        batchHttp,
        intentKey: 'bat_live_1',
        queueIntentKey: 'q_live_1',
        confirmedItems: const <ConfirmedQueueItem>[
          ConfirmedQueueItem(
            txId: 'tx_1',
            draftId: 'doc_1',
            expectedRevision: 1,
            accountCode: '41.01',
            attemptKey: 'post_tx_1_v1',
          ),
        ],
        confirmedDigest: 'sha256:conf',
      );
      expect(batchCtrl.pendingUnknownOutcome, isTrue);

      // 2. Recover over live HTTP and measure elapsed seconds.
      final sw = Stopwatch()..start();
      await batchCtrl.readHistory(batchHttp, intentKey: 'bat_live_1');
      sw.stop();
      final recoverySecs = sw.elapsedMicroseconds / 1000000.0;
      // ignore: avoid_print
      print('B67A_Z146_RECOVERY_SECS=${recoverySecs.toStringAsFixed(6)}');
      expect(
        batchCtrl.batchRecord?.postedGroupCount,
        1,
        reason: 'code=${batchCtrl.errorCode} msg=${batchCtrl.errorMessage}',
      );
      expect(batchCtrl.pendingUnknownOutcome, isFalse);

      // 3. Incompatible version (426) blocks writes while preserving loaded batch history.
      clientVer = '0.1';
      await batchCtrl.postConfirmedBatch(
        batchHttp,
        intentKey: 'bat_live_2',
        queueIntentKey: 'q_live_1',
        confirmedItems: const <ConfirmedQueueItem>[
          ConfirmedQueueItem(
            txId: 'tx_1',
            draftId: 'doc_1',
            expectedRevision: 1,
            accountCode: '41.01',
            attemptKey: 'post_tx_1_v1',
          ),
        ],
        confirmedDigest: 'sha256:conf',
      );
      expect(batchCtrl.incompatibleReadOnly, isTrue);
      expect(
        batchCtrl.batchRecord?.postedGroupCount,
        1,
        reason: 'code=${batchCtrl.errorCode} msg=${batchCtrl.errorMessage}',
      );
      expect(batchCtrl.canExecuteBatchPost, isFalse);

      final bulkCtrl = BulkDecisionController()
        ..bindContext(
          orgId: _orgA,
          role: 'primary_accountant',
          policyEpoch: 8,
          canDecideForRole: true,
          canQueueForRole: true,
          clientVersion: '1.0',
        );
      await bulkCtrl.createReview(
        bulkHttp,
        connectionId: 'conn_1',
        accountId: 'acc_1',
        periodStart: '2026-12-01',
        periodEnd: '2026-12-31',
        criterion: 'Однозначная статья',
        proposals: const <BulkRowProposal>[],
      );
      expect(bulkCtrl.incompatibleReadOnly, isTrue);
      expect(seenVersions.any((entry) => entry.contains('=1.0')), isTrue);
      expect(seenVersions.any((entry) => entry.contains('=0.1')), isTrue);
    },
  );

  testWidgets(
    'B67A-BLK-02 UI: Z155 426 banners in BatchPostingView and BulkDecisionView',
    (tester) async {
      final batchCtrl = BatchPostingController()
        ..bindContext(
          orgId: _orgA,
          role: 'chief_accountant',
          policyEpoch: 8,
          canPostForRole: true,
          postingEnabled: true,
          clientVersion: '0.1',
        );
      final bulkCtrl = BulkDecisionController()
        ..bindContext(
          orgId: _orgA,
          role: 'primary_accountant',
          policyEpoch: 8,
          canDecideForRole: true,
          canQueueForRole: true,
          clientVersion: '0.1',
        );
      final intentCtrl = TextEditingController(text: 'bat_live_1');
      addTearDown(intentCtrl.dispose);
      await tester.pumpWidget(
        AfAppRoot(
          home: SingleChildScrollView(
            child: Column(
              children: [
                BatchPostingView(
                  controller: batchCtrl,
                  rowFocusFor: (_) => FocusNode(),
                  intentController: intentCtrl,
                  onReadHistory: (_) {},
                  onPostBatch: () {},
                  onFilterChanged: (_) {},
                  onSelectRow: (_) {},
                  onCloseDetail: () {},
                ),
                BulkDecisionView(
                  controller: bulkCtrl,
                  rowFocusFor: (_) => FocusNode(),
                  onToggleRow: (_) {},
                  onSelectRow: (_) {},
                  onCloseDetail: () {},
                  onSwitchView: (_) {},
                  onCompare: () {},
                  onReselectUnchanged: () {},
                  onConfirm: () {},
                  onHandoffQueue: () {},
                  onRereadQueue: (_) {},
                  onRestoreAccept: (_) {},
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('batch_posting_compat_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('bulk_decision_compat_banner')), findsOneWidget);
    },
  );

  testWidgets(
    'B65A-BLK-02 & B68A-BLK-02: Z155 426 banners and write blocking in B49a, B50a, B60a, and B64a',
    (tester) async {
      // B49a PaymentOrderHandoffController
      final handoffCtrl = PaymentOrderHandoffController()
        ..bindContext(
          orgId: _orgA,
          role: 'bank_treasury_operator',
          isAssistantActor: false,
          policyEpoch: 8,
          allowDraftHandoff: true,
          clientVersion: '0.1',
        );
      expect(handoffCtrl.incompatibleReadOnly, isTrue);
      expect(handoffCtrl.canShowPushAction, isFalse);

      // B50a CalendarDeferralController
      final deferralCtrl = CalendarDeferralController(orgId: _orgA, role: 'owner')
        ..syncScope(
          nextOrgId: _orgA,
          nextRole: 'owner',
          nextPermissionsVersion: 'p8',
          nextClientVersion: '0.1',
        )
        ..panelOpen = true;
      expect(deferralCtrl.incompatibleReadOnly, isTrue);

      // B60a OcrReviewController (426 from provider)
      final ocrCtrl = OcrReviewController()
        ..resetForScope(orgId: _orgA, role: 'primary_accountant', permissionsVersion: 'p8');
      await ocrCtrl.upload(
        source: _StubOcrSource(),
        fileName: 'inv.pdf',
        sha256Hex: 'a' * 64,
        mimeType: 'application/pdf',
        newAttemptKey: 'ocr_426',
      );
      expect(ocrCtrl.incompatibleReadOnly, isTrue);

      // B64a EdoHistoryController (426 from provider)
      final edoCtrl = EdoHistoryController()
        ..bindContext(
          orgId: _orgA,
          role: 'primary_accountant',
          policyEpoch: 8,
          canRead: true,
          allowEdoSend: true,
        )
        ..envelopes = const <EdoExchangeEnvelope>[
          EdoExchangeEnvelope(
            envelopeId: 'env_1',
            documentId: 'doc_1',
            documentDate: '2026-12-27',
            operatorCode: 'diadoc',
            boxId: 'box_1',
            recipient: 'ООО Синтетика',
            titleSeller: 'УПД №1',
            titleBuyer: 'Титул покупателя',
            operatorState: 'DELIVERED',
            lastSyncAt: '2026-12-27T12:00:00Z',
            scanRef: 'scan_1',
            originalRef: 'orig_1',
            printedViewRef: 'pdf_1',
          ),
        ]
        ..selectEnvelope('env_1');
      await edoCtrl.sendReply(
        _StubEdoSource(),
        envelopeId: 'env_1',
        attemptKey: 'edo_426',
        reasonText: 'reply',
      );
      expect(edoCtrl.incompatibleReadOnly, isTrue);

      final proofCtrl = TextEditingController();
      addTearDown(proofCtrl.dispose);

      await tester.pumpWidget(
        AfAppRoot(
          home: SingleChildScrollView(
            child: Column(
              children: [
                PaymentOrderHandoffView(
                  controller: handoffCtrl,
                  isWide: true,
                  rowFocusNodes: const <String, FocusNode>{},
                  proofController: proofCtrl,
                  onReloadOrders: () {},
                  onSelectOrder: (_) {},
                  onBackToList: () {},
                  onPushDraft: () {},
                  onAttemptCancel: () {},
                  onReconcile: () {},
                  onSelectTab: (_) {},
                  onProofChanged: (_) {},
                ),
                AfCalendarDeferralPanel(
                  controller: deferralCtrl,
                  onSubmitRequest: () {},
                  onRecoverByKey: () {},
                ),
                AfOcrMatchPanel(
                  controller: ocrCtrl,
                  onUpload: () {},
                  onReplaceFile: () {},
                  onSaveCorrection: () {},
                  onRecover: () {},
                  onOpenMatch: () {},
                  onConfirmBasis: () {},
                  onPost: () {},
                  onRefresh: () {},
                ),
                EdoHistoryView(
                  controller: edoCtrl,
                  isWide: true,
                  rowFocusNodes: const <String, FocusNode>{},
                  onReload: () {},
                  onCheckConnection: () {},
                  onSelectEnvelope: (_) {},
                  onSelectTab: (_) {},
                  onBackToList: () {},
                  onOpenArtifact: (_) {},
                  onCheckQueue: () {},
                  onOpenCorrection: () {},
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('payment_handoff_compat_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('deferral_compat_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('ocr_compat_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('edo_compat_banner')), findsOneWidget);
    },
  );
}
