import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/tax_return_export_controller.dart';
import 'package:aifina_client/src/shell/tax_return_filing_http_source.dart';
import 'package:aifina_client/src/shell/tax_return_filing_models.dart';
import 'package:aifina_client/src/shell/tax_return_submit_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _returnR2 = 'tax_01J000000000000000000000R2';
const _returnR3 = 'tax_01J000000000000000000000R3';
const _subS2 = 'tax_01J000000000000000000000S2';
const _shaR2 = '2222222222222222222222222222222222222222222222222222222222222222';
const _shaR3 = '3333333333333333333333333333333333333333333333333333333333333333';
const _digestR2 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const _cert2 = 'cert-thumb-002';

TaxReturnSignedPayload _signed({
  String returnId = _returnR2,
  String sha = _shaR2,
  String authorityCode = '7701',
}) => TaxReturnSignedPayload(
  returnId: returnId,
  contentSha256: sha,
  digestToSign: _digestR2,
  authorityCode: authorityCode,
  certThumbprint: _cert2,
  certLabel: 'Второй сертификат',
  signatureB64: base64Encode(utf8.encode('cades-bes-bytes')),
  signedAtMs: 1_700_000_000_000,
);

TaxReturnSnapshotItem _snapshotR2() => const TaxReturnSnapshotItem(
  returnId: _returnR2,
  label: 'R2',
  orgId: _orgA,
  formKnd: '1151001',
  formVersion: '5.12',
  reportingPeriod: '2026-12',
  monthSlice: 'M2',
  ruleRevision: 'r1',
  status: TaxReturnStatus.readyForSign,
  contentSha256: _shaR2,
  baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
  taxAmount: TaxReturnMoney(minor: '102400', currency: 'RUB'),
  receiptId: '',
  registers: <TaxReturnRegisterLink>[],
);

final class _FakeSubmitSource implements TaxReturnSubmitDataSource {
  _FakeSubmitSource({
    required this.onSubmit,
    required this.onLookup,
  });

  final Future<TaxReturnSubmitResult> Function({
    required String orgId,
    required String returnId,
    required String submissionId,
    required String attemptKey,
    required String authorityCode,
    required String signatureB64,
    required String humanProofToken,
    TaxReturnMchdAttachment? mchd,
  }) onSubmit;

  final Future<TaxReturnReceiptLookup> Function({
    required String orgId,
    required String attemptKey,
  }) onLookup;

  int submitCalls = 0;
  int lookupCalls = 0;
  final List<String> seenKeys = <String>[];

  @override
  Future<TaxReturnSubmitResult> submitSignedReturn({
    required String orgId,
    required String returnId,
    required String submissionId,
    required String attemptKey,
    required String authorityCode,
    required String signatureB64,
    required String humanProofToken,
    TaxReturnMchdAttachment? mchd,
  }) {
    submitCalls++;
    seenKeys.add(attemptKey);
    return onSubmit(
      orgId: orgId,
      returnId: returnId,
      submissionId: submissionId,
      attemptKey: attemptKey,
      authorityCode: authorityCode,
      signatureB64: signatureB64,
      humanProofToken: humanProofToken,
      mchd: mchd,
    );
  }

  @override
  Future<TaxReturnReceiptLookup> lookupReceiptByKey({
    required String orgId,
    required String attemptKey,
  }) {
    lookupCalls++;
    return onLookup(orgId: orgId, attemptKey: attemptKey);
  }
}

final class _FakeExportSource implements TaxReturnExportDataSource {
  @override
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  }) async => orgId == _orgA ? <TaxReturnSnapshotItem>[_snapshotR2()] : const <TaxReturnSnapshotItem>[];

  @override
  Future<Map<String, Object?>> exportReturn({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String attemptKey,
    required String permissionsVersion,
  }) async => throw UnimplementedError();

  @override
  Future<Map<String, Object?>?> reconcileExport({
    required String orgId,
    required String attemptKey,
    required String permissionsVersion,
  }) async => null;

  @override
  Future<TaxReturnArchiveSummary> inspectArchive({
    required String orgId,
    required String permissionsVersion,
  }) async => throw UnimplementedError();
}

final class _FakeFilingSource implements TaxReturnFilingDataSource, TaxReturnSubmitDataSource {
  _FakeFilingSource(this.submitDelegate);
  final _FakeSubmitSource submitDelegate;

  @override
  Future<TaxReturnPrepareContext> prepareForSigning({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    String authorityCode = '',
  }) async => TaxReturnPrepareContext(
    aggregateId: _returnR2,
    status: TaxReturnStatus.readyForSign,
    contentSha256: _shaR2,
    formKnd: '1151001',
    formVersion: '5.12',
    xmlB64: base64Encode(utf8.encode('<return/>')),
    digestToSign: _digestR2,
    authorityCode: authorityCode.isEmpty ? '7701' : authorityCode,
    amount: const TaxReturnMoney(minor: '102400', currency: 'RUB'),
    periodLabel: '2026-12',
  );

  @override
  Future<TaxReturnSubmitResult> submitSignedReturn({
    required String orgId,
    required String returnId,
    required String submissionId,
    required String attemptKey,
    required String authorityCode,
    required String signatureB64,
    required String humanProofToken,
    TaxReturnMchdAttachment? mchd,
  }) => submitDelegate.submitSignedReturn(
    orgId: orgId,
    returnId: returnId,
    submissionId: submissionId,
    attemptKey: attemptKey,
    authorityCode: authorityCode,
    signatureB64: signatureB64,
    humanProofToken: humanProofToken,
    mchd: mchd,
  );

  @override
  Future<TaxReturnReceiptLookup> lookupReceiptByKey({
    required String orgId,
    required String attemptKey,
  }) => submitDelegate.lookupReceiptByKey(orgId: orgId, attemptKey: attemptKey);
}

final class _FakeSigner implements TaxReturnSignerPort {
  int signCalls = 0;

  @override
  bool get available => true;

  @override
  String get providerLabel => 'Test Crypto Provider';

  @override
  Future<List<TaxReturnCertificate>> listCertificates({required String orgId}) async =>
      const <TaxReturnCertificate>[
        TaxReturnCertificate(
          thumbprint: _cert2,
          subjectLabel: 'Второй сертификат',
          issuerLabel: 'УЦ-2',
          validUntil: '2028-06-01',
        ),
      ];

  @override
  Future<String> signDigest({
    required String orgId,
    required String returnId,
    required String contentSha256,
    required String digestToSign,
    required String certThumbprint,
  }) async {
    signCalls++;
    return base64Encode(utf8.encode('sig-$returnId-$certThumbprint'));
  }
}

final class _MinimalPersonaApi implements PersonaTransport {
  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    const owner = <String, Object?>{
      'role': 'owner',
      'screenKey': 'studio.owner_cockpit',
      'title': 'Руководитель',
      'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
      'rowHeightPx': 36,
    };
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО «Север»',
        'period': '2026-12',
        'freshness': 'Снимок p7',
        'permissionsVersion': 'p7',
        'active': owner,
        'destinations': <PersonaJson>[owner],
        'help': <String>['Помощь'],
      };
    }
    return <String, Object?>{
      'orgId': _orgA,
      'orgTitle': 'ООО «Север»',
      'role': 'owner',
      'period': '2026-12',
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'studio.owner_cockpit',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.owner_cockpit',
            'title': 'Руководитель',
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
  Future<PersonaJson> postDraft(PersonaJson draft) async => throw UnimplementedError();
}

void main() {
  test('Z175: blocks substitution, bad TaxId, missing proof; locks retry on lost response; recovers by Q2', () async {
    final queueEvents = <bool>[];
    const submitMode = 'lost';
    var lookupMode = 'unknown';

    final src = _FakeSubmitSource(
      onSubmit: ({
        required orgId,
        required returnId,
        required submissionId,
        required attemptKey,
        required authorityCode,
        required signatureB64,
        required humanProofToken,
        mchd,
      }) async {
        if (submitMode == 'lost') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:transport:timeout',
            code: 'aifina.transport.timeout',
            status: 503,
            title: 'Timeout',
            detail: 'response lost after commit',
            retryable: true,
          );
        }
        return TaxReturnSubmitResult(
          aggregateId: submissionId,
          attemptKey: attemptKey,
          returnId: returnId,
          artifactSha256: _shaR2,
          status: 'QUEUED',
          deliveryConfirmed: false,
          operatorVerified: false,
          cmdReceiptId: 'rcpt_01',
          idempotencyReplayed: false,
        );
      },
      onLookup: ({required orgId, required attemptKey}) async {
        if (lookupMode == 'unknown') {
          return TaxReturnReceiptLookup(
            result: TaxReceiptLookupResult.notFound,
            attemptKey: attemptKey,
            submissionId: '',
            returnId: '',
            deliveryConfirmed: false,
            operatorVerified: false,
            retryAllowed: false,
            cancelAllowed: false,
            receiptId: '',
            effects: 0,
            code: 'aifina.action.not_found',
          );
        }
        return TaxReturnReceiptLookup(
          result: TaxReceiptLookupResult.queued,
          attemptKey: attemptKey,
          submissionId: _subS2,
          returnId: _returnR2,
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: 'rcpt_q2_01',
          effects: 1,
          code: 'QUEUED',
        );
      },
    );

    final ctrl = TaxReturnSubmitController(idGenerator: () => _subS2);
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');

    // Substituted report blocked before POST
    await ctrl.submitSigned(
      src,
      signed: _signed(returnId: _returnR3, sha: _shaR3),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      onQueueChanged: queueEvents.add,
    );
    expect(ctrl.errorCode, 'aifina.tax.return_binding_mismatch');
    expect(src.submitCalls, 0);

    // Bad submissionId blocked before POST
    await ctrl.submitSigned(
      src,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      submissionIdOverride: 'not-a-tax-id',
      onQueueChanged: queueEvents.add,
    );
    expect(ctrl.errorCode, 'aifina.validation.invalid_payload');
    expect(src.submitCalls, 0);

    // Missing HumanActorProof blocked before POST
    await ctrl.submitSigned(
      src,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: '',
      onQueueChanged: queueEvents.add,
    );
    expect(ctrl.errorCode, 'aifina.auth.ai_execution_forbidden');
    expect(src.submitCalls, 0);

    // Lost response freezes Q2/S2 and blocks retry
    await ctrl.submitSigned(
      src,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      attemptKeyOverride: 'Q2-fixed',
      onQueueChanged: queueEvents.add,
    );
    expect(ctrl.status, TaxSubmitStatus.unknownOutcome);
    expect(ctrl.pendingSubmission!.attemptKey, 'Q2-fixed');
    expect(ctrl.pendingSubmission!.submissionId, _subS2);
    expect(ctrl.canSubmit(_signed(), selectedReturnId: _returnR2, expectedSha256: _shaR2, authorityCode: '7701'), isFalse);

    // Retry from unknown outcome is refused (submitCalls stays 1)
    await ctrl.submitSigned(
      src,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      attemptKeyOverride: 'Q2-second',
      onQueueChanged: queueEvents.add,
    );
    expect(src.submitCalls, 1);
    expect(ctrl.errorCode, 'aifina.tax.outcome_unknown_retry_blocked');

    // Empty lookup keeps lock
    await ctrl.reconcilePending(src, onQueueChanged: queueEvents.add);
    expect(ctrl.status, TaxSubmitStatus.unknownOutcome);
    expect(ctrl.pendingSubmission, isNotNull);

    // Real Q2 lookup finds QUEUED S2 with deliveryConfirmed=false and zero extra submit calls
    lookupMode = 'queued';
    await ctrl.reconcilePending(src, onQueueChanged: queueEvents.add);
    expect(ctrl.status, TaxSubmitStatus.queuedOnly);
    expect(ctrl.queuedReceipt!.aggregateId, _subS2);
    expect(ctrl.queuedReceipt!.attemptKey, 'Q2-fixed');
    expect(ctrl.queuedReceipt!.deliveryConfirmed, isFalse);
    expect(ctrl.queuedReceipt!.operatorVerified, isFalse);
    expect(src.submitCalls, 1);
    expect(queueEvents, <bool>[true]);
  });

  test('Z182: role change drops in-flight submit, 403 lookup keeps Q2 key, old client 0.9 reads Q2 only', () async {
    final gate = Completer<TaxReturnSubmitResult>();
    final src = _FakeSubmitSource(
      onSubmit: ({
        required orgId,
        required returnId,
        required submissionId,
        required attemptKey,
        required authorityCode,
        required signatureB64,
        required humanProofToken,
        mchd,
      }) => gate.future,
      onLookup: ({required orgId, required attemptKey}) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:authz:denied',
        code: 'aifina.authz.access_denied',
        status: 403,
        title: 'Forbidden',
        detail: kTaxFilingMsgForbidden,
      ),
    );

    final ctrl = TaxReturnSubmitController(idGenerator: () => _subS2);
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');
    final inflight = ctrl.submitSigned(
      src,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      attemptKeyOverride: 'Q2-stale',
    );
    ctrl.bindContext(orgId: _orgA, roleId: 'external_auditor', permissionsVersion: 'p7');
    gate.complete(
      const TaxReturnSubmitResult(
        aggregateId: _subS2,
        attemptKey: 'Q2-stale',
        returnId: _returnR2,
        artifactSha256: _shaR2,
        status: 'QUEUED',
        deliveryConfirmed: false,
        operatorVerified: false,
        cmdReceiptId: 'rcpt_stale',
        idempotencyReplayed: false,
      ),
    );
    await inflight;
    expect(ctrl.queuedReceipt, isNull);
    expect(ctrl.status, TaxSubmitStatus.idle);

    // 503 submit_disabled + old client 0.9 read-only lookup path + 403 keeps Q2 key
    final disabledSrc = _FakeSubmitSource(
      onSubmit: ({
        required orgId,
        required returnId,
        required submissionId,
        required attemptKey,
        required authorityCode,
        required signatureB64,
        required humanProofToken,
        mchd,
      }) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:tax:submit_disabled',
        code: 'aifina.tax.return_submit_disabled',
        status: 503,
        title: 'Disabled',
        detail: 'closed',
        retryable: true,
      ),
      onLookup: src.onLookup,
    );
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');
    await ctrl.submitSigned(
      disabledSrc,
      signed: _signed(),
      selectedReturnId: _returnR2,
      expectedSha256: _shaR2,
      authorityCode: '7701',
      humanProofToken: 'proof_tok',
      attemptKeyOverride: 'Q2-disabled',
    );
    expect(ctrl.errorMessage, kTaxFilingMsgSubmitDisabled);
    expect(ctrl.pendingSubmission!.attemptKey, 'Q2-disabled');

    ctrl.bindContext(
      orgId: _orgA,
      roleId: 'chief_accountant',
      permissionsVersion: 'p7',
      clientVersion: '0.9',
    );
    expect(
      ctrl.canSubmit(_signed(), selectedReturnId: _returnR2, expectedSha256: _shaR2, authorityCode: '7701'),
      isFalse,
    );
    await ctrl.reconcilePending(src);
    expect(ctrl.status, TaxSubmitStatus.forbidden);
    expect(ctrl.pendingSubmission!.attemptKey, 'Q2-disabled');

    // Org switch clears pendingSubmission completely
    ctrl.bindContext(orgId: _orgB, roleId: 'chief_accountant', permissionsVersion: 'p7');
    expect(ctrl.pendingSubmission, isNull);
  });

  testWidgets('Shell J29c: lost submit survives narrow->wide resize and Q2 lookup restores QUEUED without re-sign', (tester) async {
    tester.view.physicalSize = const Size(1024, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final signer = _FakeSigner();
    var lost = true;
    final submitSrc = _FakeSubmitSource(
      onSubmit: ({
        required orgId,
        required returnId,
        required submissionId,
        required attemptKey,
        required authorityCode,
        required signatureB64,
        required humanProofToken,
        mchd,
      }) async {
        if (lost) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:transport:lost',
            code: 'aifina.transport.timeout',
            status: 503,
            title: 'Lost',
            detail: 'lost response',
            retryable: true,
          );
        }
        throw StateError('submit must not be called twice');
      },
      onLookup: ({required orgId, required attemptKey}) async => TaxReturnReceiptLookup(
        result: TaxReceiptLookupResult.queued,
        attemptKey: attemptKey,
        submissionId: _subS2,
        returnId: _returnR2,
        deliveryConfirmed: false,
        operatorVerified: false,
        retryAllowed: false,
        cancelAllowed: false,
        receiptId: 'rcpt_q2_shell',
        effects: 1,
        code: 'QUEUED',
      ),
    );
    final filingSrc = _FakeFilingSource(submitSrc);

    await tester.pumpWidget(
      WidgetsApp(
        color: const Color(0xFFFFFFFF),
        builder: (_, _) => AfDualPersonaShell(
          api: _MinimalPersonaApi(),
          orgId: _orgA,
          initialOwnerRoute: 'taxes',
          account: const SizedBox.shrink(),
          taxReturnExportSource: _FakeExportSource(),
          taxReturnFilingSource: filingSrc,
          taxReturnSigner: signer,
          taxReturnSubmitSource: submitSrc,
          taxReturnHumanProofProvider: () => 'opaque.proof_digest',
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('tax_return_select_$_returnR2')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('tax_return_prepare_btn')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_cert_$_cert2')));
    await tester.tap(find.byKey(const ValueKey('tax_return_cert_$_cert2')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_consent_toggle')));
    await tester.tap(find.byKey(const ValueKey('tax_return_consent_toggle')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_sign_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_sign_btn')));
    await tester.pumpAndSettle();
    expect(signer.signCalls, 1);

    // Click submit -> lost response -> pending Q2 banner
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_submit_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_submit_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_pending_q2_banner')), findsOneWidget);
    expect(submitSrc.submitCalls, 1);

    // Resize narrow -> wide preserves pending Q2 banner
    tester.view.physicalSize = const Size(1440, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_pending_q2_banner')), findsOneWidget);

    // Reconcile via Q2 without re-signing or re-submitting
    lost = false;
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_reconcile_q2_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_reconcile_q2_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_queued_banner')), findsOneWidget);
    expect(find.textContaining('Внешняя передача: НЕ подтверждена'), findsOneWidget);
    expect(signer.signCalls, 1);
    expect(submitSrc.submitCalls, 1);
    expect(submitSrc.lookupCalls, 1);
  });

  test('HttpTaxReturnFilingDataSource posts exact submit wire body/headers and handles 404/org mismatch on Q2 lookup', () async {
    final seen = <({String method, Uri uri, Map<String, String> headers, String? body})>[];
    var replyCode = 201;
    var replyBody = <String, Object?>{};

    final ws = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:0'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        seen.add((method: method, uri: uri, headers: headers, body: bodyJson));
        return (statusCode: replyCode, body: replyBody);
      },
    );
    final http = HttpTaxReturnFilingDataSource(HttpPersonaTransport(ws));

    replyBody = <String, Object?>{
      'data': <String, Object?>{
        'aggregateId': _subS2,
        'attemptKey': 'Q2-http',
        'returnId': _returnR2,
        'artifactSha256': _shaR2,
        'status': 'QUEUED',
        'deliveryConfirmed': true, // Even if server ever sent true, client enforces false on 201
        'operatorVerified': true,
      },
      'meta': <String, Object?>{'cmdReceiptId': 'rcpt_http', 'idempotencyReplayed': false},
    };
    final res = await http.submitSignedReturn(
      orgId: _orgA,
      returnId: _returnR2,
      submissionId: _subS2,
      attemptKey: 'Q2-http',
      authorityCode: '7701',
      signatureB64: base64Encode(utf8.encode('sig')),
      humanProofToken: 'opaque.digest',
    );
    expect(seen.last.method, 'POST');
    expect(seen.last.uri.path, '/api/v1/tax/returns/$_returnR2/submit');
    expect(seen.last.headers['Idempotency-Key'], 'Q2-http');
    expect(seen.last.headers['X-Human-Actor-Proof'], 'opaque.digest');
    final sentBody = jsonDecode(seen.last.body!) as Map<String, Object?>;
    expect(sentBody['submissionId'], _subS2);
    expect(sentBody['authorityCode'], '7701');
    expect(res.deliveryConfirmed, isFalse);
    expect(res.operatorVerified, isFalse);

    // 404 on Q2 lookup -> notFound
    replyCode = 404;
    replyBody = <String, Object?>{
      'code': 'aifina.action.not_found',
      'detail': 'missing',
      'status': 404,
    };
    final nf = await http.lookupReceiptByKey(orgId: _orgA, attemptKey: 'Q2-missing');
    expect(seen.last.uri.path, '/api/v1/actions/Q2-missing/result');
    expect(nf.result, TaxReceiptLookupResult.notFound);

    // Org mismatch on Q2 lookup -> 403
    replyCode = 200;
    replyBody = <String, Object?>{
      'data': <String, Object?>{'orgId': _orgB, 'result': 'queued', 'effects': 1},
    };
    await expectLater(
      () => http.lookupReceiptByKey(orgId: _orgA, attemptKey: 'Q2-foreign'),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
    );
  });
}
