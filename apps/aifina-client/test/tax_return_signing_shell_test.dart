import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/tax_return_export_controller.dart';
import 'package:aifina_client/src/shell/tax_return_filing_controller.dart';
import 'package:aifina_client/src/shell/tax_return_filing_http_source.dart';
import 'package:aifina_client/src/shell/tax_return_filing_models.dart';
import 'package:aifina_client/src/shell/tax_return_filing_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart' show AfTheme, AfThemeData;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _returnR1 = 'tax_01J00000000000000000000R1';
const _returnR2 = 'tax_01J00000000000000000000R2';
const _shaR1 = '1111111111111111111111111111111111111111111111111111111111111111';
const _shaR2 = '2222222222222222222222222222222222222222222222222222222222222222';
const _digestR2 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const _cert1 = 'cert-thumb-001';
const _cert2 = 'cert-thumb-002';
const _certTest = 'cert-thumb-test';
const _certRevoked = 'cert-thumb-revoked';

TaxReturnSnapshotItem _snapshot({
  required String returnId,
  required String sha,
  String orgId = _orgA,
  TaxReturnStatus status = TaxReturnStatus.readyForSign,
  String label = 'R2',
  String taxMinor = '102400',
  List<TaxReturnControlIssue> issues = const <TaxReturnControlIssue>[],
}) => TaxReturnSnapshotItem(
  returnId: returnId,
  label: label,
  orgId: orgId,
  formKnd: '1151001',
  formVersion: '5.12',
  reportingPeriod: '2026-12',
  monthSlice: 'M2',
  ruleRevision: 'r1',
  status: status,
  contentSha256: sha,
  baseAmount: const TaxReturnMoney(minor: '1024000', currency: 'RUB'),
  taxAmount: TaxReturnMoney(minor: taxMinor, currency: 'RUB'),
  receiptId: '',
  registers: const <TaxReturnRegisterLink>[],
  issues: issues,
);

TaxReturnPrepareContext _prepareCtx({
  String aggregateId = _returnR2,
  TaxReturnStatus status = TaxReturnStatus.readyForSign,
  String sha = _shaR2,
  String digest = _digestR2,
  String authorityCode = '7701',
  TaxReturnMandate? mandate,
  int? confirmationExpiresAtMs,
  List<String> missingParts = const <String>[],
  List<TaxReturnControlIssue> controlIssues = const <TaxReturnControlIssue>[],
}) => TaxReturnPrepareContext(
  aggregateId: aggregateId,
  status: status,
  contentSha256: sha,
  formKnd: '1151001',
  formVersion: '5.12',
  xmlB64: base64Encode(utf8.encode('<return/>')),
  digestToSign: digest,
  authorityCode: authorityCode,
  amount: const TaxReturnMoney(minor: '102400', currency: 'RUB'),
  periodLabel: '2026-12',
  mandate: mandate,
  confirmationExpiresAtMs: confirmationExpiresAtMs,
  missingParts: missingParts,
  controlIssues: controlIssues,
);

final class _FakeExportSource implements TaxReturnExportDataSource {
  _FakeExportSource(this.items);
  final List<TaxReturnSnapshotItem> items;

  @override
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  }) async => items.where((i) => i.orgId == orgId).toList(growable: false);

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

final class _FakeFilingSource implements TaxReturnFilingDataSource {
  _FakeFilingSource(this.handler);
  final Future<TaxReturnPrepareContext> Function({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String authorityCode,
  }) handler;
  int calls = 0;

  @override
  Future<TaxReturnPrepareContext> prepareForSigning({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    String authorityCode = '',
  }) {
    calls++;
    return handler(
      orgId: orgId,
      returnId: returnId,
      expectedContentSha256: expectedContentSha256,
      authorityCode: authorityCode,
    );
  }
}

final class _FakeSigner implements TaxReturnSignerPort {
  _FakeSigner({
    this.available = true,
    this.signHandler,
  });

  @override
  bool available;
  final List<TaxReturnCertificate> certs = const <TaxReturnCertificate>[
    TaxReturnCertificate(
      thumbprint: _cert1,
      subjectLabel: 'Первый сертификат',
      issuerLabel: 'УЦ-1',
      validUntil: '2028-01-01',
    ),
    TaxReturnCertificate(
      thumbprint: _cert2,
      subjectLabel: 'Второй сертификат (подписант)',
      issuerLabel: 'УЦ-2',
      validUntil: '2028-06-01',
    ),
    TaxReturnCertificate(
      thumbprint: _certTest,
      subjectLabel: 'Тестовый актёр',
      issuerLabel: 'Test CA',
      validUntil: '2028-01-01',
      isTestActor: true,
    ),
    TaxReturnCertificate(
      thumbprint: _certRevoked,
      subjectLabel: 'Отозванный сертификат',
      issuerLabel: 'УЦ-1',
      validUntil: '2028-01-01',
      revoked: true,
    ),
  ];
  final Future<String> Function(String certThumbprint, String returnId, String digest)? signHandler;
  final List<String> signedCerts = <String>[];
  final List<String> signedDigests = <String>[];
  int listCalls = 0;

  @override
  String get providerLabel => 'Test Crypto Provider';

  @override
  Future<List<TaxReturnCertificate>> listCertificates({required String orgId}) async {
    listCalls++;
    if (!available) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:crypto:provider_unavailable',
        code: 'aifina.crypto.provider_unavailable',
        status: 503,
        title: 'Unavailable',
        detail: kTaxFilingMsgNoSigner,
      );
    }
    return certs;
  }

  @override
  Future<String> signDigest({
    required String orgId,
    required String returnId,
    required String contentSha256,
    required String digestToSign,
    required String certThumbprint,
  }) async {
    signedCerts.add(certThumbprint);
    signedDigests.add(digestToSign);
    if (signHandler != null) {
      return signHandler!(certThumbprint, returnId, digestToSign);
    }
    return base64Encode(utf8.encode('sig-$returnId-$certThumbprint'));
  }
}

Map<String, Object?> _ownerShellJson(String orgId) {
  const owner = <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    'rowHeightPx': 36,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': owner,
    'destinations': <PersonaJson>[owner],
    'help': <String>['Помощь'],
  };
}

Map<String, Object?> _ownerPageJson(String orgId) => <String, Object?>{
  'orgId': orgId,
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

final class _MinimalPersonaApi implements PersonaTransport {
  _MinimalPersonaApi(this.orgId);
  String orgId;

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async =>
      screen == 'studio.shell' ? _ownerShellJson(orgId) : _ownerPageJson(orgId);

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async =>
      throw UnimplementedError('no drafts expected');
}

Future<void> _pumpShell(
  WidgetTester tester, {
  required PersonaTransport api,
  required TaxReturnExportDataSource exportSource,
  required TaxReturnFilingDataSource filingSource,
  required TaxReturnSignerPort signer,
  String orgId = _orgA,
  String clientVersion = '1.0',
  String actorKind = 'human',
  bool isAssistant = false,
  Size size = const Size(1440, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);

  await tester.pumpWidget(
    WidgetsApp(
      color: const Color(0xFFFFFFFF),
      builder: (_, _) => AfDualPersonaShell(
        api: api,
        orgId: orgId,
        initialOwnerRoute: 'taxes',
        account: const SizedBox.shrink(),
        taxReturnExportSource: exportSource,
        taxReturnFilingSource: filingSource,
        taxReturnSigner: signer,
        taxReturnClientVersion: clientVersion,
        taxReturnActorKind: actorKind,
        taxReturnIsAssistant: isAssistant,
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  test('Z173: distinguishes incomplete parts, critical KS refusal, historical lock, and M1-for-R2 substitution', () async {
    final signer = _FakeSigner();
    final ctrl = TaxReturnFilingController(nowMs: () => 1_700_000_000_000);
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');

    final goodSource = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(aggregateId: returnId, sha: expectedContentSha256));

    // Incomplete parts
    await ctrl.prepareForSigning(
      goodSource,
      signer,
      snapshot: _snapshot(
        returnId: _returnR2,
        sha: _shaR2,
        issues: const <TaxReturnControlIssue>[
          TaxReturnControlIssue(
            code: 'part_missing',
            kind: TaxReturnErrorKind.incompleteInputs,
            section: 'M2',
            message: 'Missing part S',
          ),
        ],
      ),
    );
    expect(ctrl.status, TaxFilingStatus.incompleteParts);
    expect(ctrl.errorCode, 'aifina.tax.incomplete_parts');
    expect(goodSource.calls, 0);

    // Critical KS refusal
    await ctrl.prepareForSigning(
      goodSource,
      signer,
      snapshot: _snapshot(
        returnId: _returnR2,
        sha: _shaR2,
        issues: const <TaxReturnControlIssue>[
          TaxReturnControlIssue(
            code: 'ks_01',
            kind: TaxReturnErrorKind.criticalRefusal,
            section: 'KS',
            message: 'Critical formula refusal',
          ),
        ],
      ),
    );
    expect(ctrl.status, TaxFilingStatus.ksRefusal);
    expect(ctrl.errorCode, 'aifina.tax.ks_critical_refusal');
    expect(goodSource.calls, 0);

    // Historical FILED_LOCKED blocked
    await ctrl.prepareForSigning(
      goodSource,
      signer,
      snapshot: _snapshot(
        returnId: _returnR1,
        sha: _shaR1,
        status: TaxReturnStatus.filedLocked,
        label: 'R1',
      ),
    );
    expect(ctrl.status, TaxFilingStatus.historicalLocked);
    expect(goodSource.calls, 0);

    // M1-for-R2 digest substitution blocked before signing
    final mismatchSource = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(aggregateId: _returnR2, sha: _shaR1));
    await ctrl.prepareForSigning(
      mismatchSource,
      signer,
      snapshot: _snapshot(returnId: _returnR2, sha: _shaR2),
    );
    expect(ctrl.status, TaxFilingStatus.bindingMismatch);
    expect(ctrl.errorCode, 'aifina.tax.return_binding_mismatch');
    expect(signer.listCalls, 0);
    expect(signer.signedCerts, isEmpty);
    expect(ctrl.queueState, TaxFilingQueueState.notQueued);

    // Valid R2 prepares cleanly and repeat finds same snapshot without auto-selecting cert
    await ctrl.prepareForSigning(
      goodSource,
      signer,
      snapshot: _snapshot(returnId: _returnR2, sha: _shaR2),
    );
    expect(ctrl.status, TaxFilingStatus.ready);
    expect(ctrl.selectedCertThumbprint, isEmpty);
    expect(ctrl.certificates.any((c) => c.isTestActor), isFalse);
    expect(ctrl.prepareContext!.aggregateId, _returnR2);
    expect(ctrl.isQueued, isFalse);
  });

  test('Z174: explicit second cert signing, authority reset, revoked mandate, expired confirmation, AI block, missing signer', () async {
    const now = 1_700_000_000_000;
    final signer = _FakeSigner();
    final ctrl = TaxReturnFilingController(nowMs: () => now);
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');

    // AI assistant blocked
    ctrl.bindContext(
      orgId: _orgA,
      roleId: 'chief_accountant',
      permissionsVersion: 'p7',
      actorKind: 'ai_assistant',
      isAssistant: true,
    );
    final src = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(aggregateId: returnId, sha: expectedContentSha256));
    await ctrl.prepareForSigning(src, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    expect(ctrl.status, TaxFilingStatus.assistantForbidden);
    expect(src.calls, 0);
    expect(signer.signedCerts, isEmpty);

    // Restore human actor
    ctrl.bindContext(
      orgId: _orgA,
      roleId: 'chief_accountant',
      permissionsVersion: 'p7',
      actorKind: 'human',
      isAssistant: false,
    );

    // Missing signer device keeps path to same form
    final missingSigner = _FakeSigner(available: false);
    await ctrl.prepareForSigning(
      src,
      missingSigner,
      snapshot: _snapshot(returnId: _returnR2, sha: _shaR2),
    );
    expect(ctrl.status, TaxFilingStatus.noSigner);
    expect(ctrl.selectedReturnId, _returnR2);
    expect(ctrl.isQueued, isFalse);

    // Expired confirmation refused
    final expiredSrc = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(
      aggregateId: returnId,
      sha: expectedContentSha256,
      confirmationExpiresAtMs: now - 1,
    ));
    await ctrl.prepareForSigning(expiredSrc, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    expect(ctrl.status, TaxFilingStatus.mandateRevoked);
    expect(ctrl.errorCode, 'aifina.authz.confirmation_expired');
    expect(signer.signedCerts, isEmpty);

    // Revoked mandate refused
    final revokedMandateSrc = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(
      aggregateId: returnId,
      sha: expectedContentSha256,
      mandate: const TaxReturnMandate(
        mchdGuid: 'mchd-003-guid',
        formatVersion: 'EMCHD_1_003',
        validUntilEpochMs: now + 60_000,
        revoked: true,
        holderLabel: 'Представитель',
      ),
    ));
    await ctrl.prepareForSigning(
      revokedMandateSrc,
      signer,
      snapshot: _snapshot(returnId: _returnR2, sha: _shaR2),
    );
    expect(ctrl.status, TaxFilingStatus.mandateRevoked);
    expect(signer.signedCerts, isEmpty);

    // Normal flow: choose SECOND cert, confirm consent, sign WITHOUT queueing
    await ctrl.prepareForSigning(src, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    ctrl.selectCertificate(_certRevoked);
    expect(ctrl.selectedCertThumbprint, isEmpty);
    ctrl.selectCertificate(_cert2);
    expect(ctrl.selectedCertThumbprint, _cert2);
    expect(ctrl.canSign, isFalse); // consent not yet given
    ctrl.setConsentConfirmed(true);
    expect(ctrl.canSign, isTrue);

    await ctrl.signSelected(signer);
    expect(ctrl.status, TaxFilingStatus.signedNotQueued);
    expect(ctrl.signedPayload!.certThumbprint, _cert2);
    expect(ctrl.signedPayload!.returnId, _returnR2);
    expect(ctrl.signedPayload!.authorityCode, '7701');
    expect(ctrl.queueState, TaxFilingQueueState.notQueued);
    expect(ctrl.isQueued, isFalse);

    // Changing recipient resets consent and signature
    ctrl.setAuthorityCode('7702');
    expect(ctrl.signedPayload, isNull);
    expect(ctrl.consentConfirmed, isFalse);
    expect(ctrl.notice, kTaxFilingMsgConsentReset);
    expect(ctrl.queueState, TaxFilingQueueState.notQueued);
  });

  test('Z182: role change discards in-flight sign response, org switch and 403 wipe state, old client blocked', () async {
    final gate = Completer<String>();
    final signer = _FakeSigner(signHandler: (_, _, _) => gate.future);
    final src = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(aggregateId: returnId, sha: expectedContentSha256));

    final ctrl = TaxReturnFilingController();
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');
    await ctrl.prepareForSigning(src, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    ctrl.selectCertificate(_cert2);
    ctrl.setConsentConfirmed(true);

    final inflight = ctrl.signSelected(signer);
    // Role changes mid-flight!
    ctrl.bindContext(orgId: _orgA, roleId: 'external_auditor', permissionsVersion: 'p7');
    gate.complete(base64Encode(utf8.encode('stale-sig')));
    await inflight;

    expect(ctrl.signedPayload, isNull);
    expect(ctrl.prepareContext, isNull);
    expect(ctrl.selectedReturnId, isEmpty);
    expect(ctrl.queueState, TaxFilingQueueState.notQueued);

    // 403 revocation hides confirmation
    final authSrc = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => throw const ProblemDetails(
      type: 'urn:aifina:problem:authz:denied',
      code: 'aifina.authz.access_denied',
      status: 403,
      title: 'Forbidden',
      detail: kTaxFilingMsgForbidden,
    ));
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p8');
    await ctrl.prepareForSigning(authSrc, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    expect(ctrl.status, TaxFilingStatus.forbidden);
    expect(ctrl.signedPayload, isNull);
    expect(ctrl.prepareContext, isNull);

    // Old client 0.9 blocks signing
    ctrl.bindContext(
      orgId: _orgA,
      roleId: 'chief_accountant',
      permissionsVersion: 'p8',
      clientVersion: '0.9',
    );
    await ctrl.prepareForSigning(src, signer, snapshot: _snapshot(returnId: _returnR2, sha: _shaR2));
    expect(ctrl.status, TaxFilingStatus.incompatibleClient);
    expect(ctrl.signedPayload, isNull);
  });

  testWidgets('Shell J29a: narrow back/Escape, second cert selection, no-signer return, resize keeps state', (tester) async {
    final signer = _FakeSigner();
    final exportSource = _FakeExportSource(<TaxReturnSnapshotItem>[
      _snapshot(returnId: _returnR2, sha: _shaR2),
    ]);
    final filingSource = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(
      aggregateId: returnId,
      sha: expectedContentSha256,
      authorityCode: authorityCode.isEmpty ? '7701' : authorityCode,
    ));

    await _pumpShell(
      tester,
      api: _MinimalPersonaApi(_orgA),
      exportSource: exportSource,
      filingSource: filingSource,
      signer: signer,
      size: const Size(1024, 900), // narrow viewport
    );

    await tester.tap(find.byKey(const ValueKey('tax_return_select_$_returnR2')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('tax_return_prepare_btn')));
    await tester.pumpAndSettle();

    // Neither cert auto-selected
    expect(find.byKey(const ValueKey('tax_return_prepare_summary')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_signed_banner')), findsNothing);
    expect(find.textContaining('NOT_QUEUED'), findsNothing);
    expect(find.textContaining('Не поставлено в очередь'), findsOneWidget);

    // Explicitly pick SECOND cert, confirm consent, sign without queueing
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_cert_$_cert2')));
    await tester.tap(find.byKey(const ValueKey('tax_return_cert_$_cert2')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_consent_toggle')));
    await tester.tap(find.byKey(const ValueKey('tax_return_consent_toggle')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_sign_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_sign_btn')));
    await tester.pumpAndSettle();

    expect(signer.signedCerts, <String>[_cert2]);
    expect(find.byKey(const ValueKey('tax_return_signed_banner')), findsOneWidget);
    expect(find.textContaining('Очередь: пуста (NOT_QUEUED)'), findsOneWidget);

    // Resize narrow -> wide preserves signed state
    tester.view.physicalSize = const Size(1440, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_signed_banner')), findsOneWidget);

    // Explicit Back button closes detail panel
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_filing_back_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_filing_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_filing_back_btn')), findsNothing);
  });

  testWidgets('Shell J29a: missing signer device shows return button without queueing', (tester) async {
    final signer = _FakeSigner(available: false);
    final exportSource = _FakeExportSource(<TaxReturnSnapshotItem>[
      _snapshot(returnId: _returnR2, sha: _shaR2),
    ]);
    final filingSource = _FakeFilingSource(({
      required orgId,
      required returnId,
      required expectedContentSha256,
      required authorityCode,
    }) async => _prepareCtx(aggregateId: returnId, sha: expectedContentSha256));

    await _pumpShell(
      tester,
      api: _MinimalPersonaApi(_orgA),
      exportSource: exportSource,
      filingSource: filingSource,
      signer: signer,
      size: const Size(1024, 900),
    );
    await tester.tap(find.byKey(const ValueKey('tax_return_select_$_returnR2')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('tax_return_prepare_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('tax_return_no_signer_return_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_signed_banner')), findsNothing);
    await tester.ensureVisible(find.byKey(const ValueKey('tax_return_no_signer_return_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_return_no_signer_return_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_filing_back_btn')), findsNothing);
  });

  test('HttpTaxReturnFilingDataSource calls real ru.tks.prepare wire contract and rejects foreign returnId', () async {
    final seenUris = <Uri>[];
    var responseBody = <String, Object?>{};
    final ws = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:0'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        seenUris.add(uri);
        return (statusCode: 200, body: <String, Object?>{'data': responseBody});
      },
    );
    final httpSource = HttpTaxReturnFilingDataSource(HttpPersonaTransport(ws));

    responseBody = <String, Object?>{
      'aggregateId': _returnR2,
      'status': 'READY_FOR_SIGN',
      'contentSha256': _shaR2,
      'formVersion': '5.12',
      'formKnd': '1151001',
      'xmlB64': base64Encode(utf8.encode('<return/>')),
      'digestToSign': _digestR2,
      'authorityCode': '7701',
    };
    final ctx = await httpSource.prepareForSigning(
      orgId: _orgA,
      returnId: _returnR2,
      expectedContentSha256: _shaR2,
      authorityCode: '7701',
    );
    expect(seenUris.single.path, '/api/v1/metadata/views/ru.tks.prepare');
    final filters = jsonDecode(seenUris.single.queryParameters['filters']!) as Map<String, Object?>;
    expect(filters['returnId'], _returnR2);
    expect(filters['expectedContentSha256'], _shaR2);
    expect(filters['authorityCode'], '7701');
    expect(ctx.aggregateId, _returnR2);
    expect(ctx.digestToSign, _digestR2);
    expect(ctx.authorityCode, '7701');

    // Foreign returnId rejected (rc != 0 / ProblemDetails 409)
    responseBody = <String, Object?>{
      ...responseBody,
      'aggregateId': _returnR1,
    };
    await expectLater(
      () => httpSource.prepareForSigning(
        orgId: _orgA,
        returnId: _returnR2,
        expectedContentSha256: _shaR2,
      ),
      throwsA(
        isA<ProblemDetails>().having((e) => e.code, 'code', 'aifina.tax.return_binding_mismatch'),
      ),
    );
  });

  testWidgets('TaxReturnFilingView Escape key triggers onBack', (tester) async {
    var backCalls = 0;
    final ctrl = TaxReturnFilingController();
    ctrl.openPanel(returnFocusId: _returnR2);
    final authCtrl = TextEditingController();
    final panelFocus = FocusNode();
    addTearDown(authCtrl.dispose);
    addTearDown(panelFocus.dispose);

    await tester.pumpWidget(
      AfTheme(
        data: const AfThemeData(),
        child: WidgetsApp(
          color: const Color(0xFFFFFFFF),
          builder: (_, _) => TaxReturnFilingView(
            controller: ctrl,
            authorityController: authCtrl,
            isWide: false,
            focusNode: panelFocus,
            onPrepare: () {},
            onAuthorityChanged: (_) {},
            onSelectCert: (_) {},
            onToggleConsent: (_) {},
            onSign: () {},
            onBack: () => backCalls++,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    panelFocus.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(backCalls, 1);
  });
}
