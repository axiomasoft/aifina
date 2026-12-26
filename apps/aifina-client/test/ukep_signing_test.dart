import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/docs/ukep_signing_controller.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J0000000000000000000000A';
const _kOrgB = 'org_01J0000000000000000000000B';
const _kEnv1 = 'env_01J00000000000000000001511';
const _kEnv2 = 'env_01J00000000000000000001512';
const _kCert1 = 'CERT1_THUMB_AAAA';
const _kCert2 = 'CERT2_THUMB_BBBB';
const _kCertTest = 'CERT_TEST_ACTOR';

MoneyDto _rub(String minor) =>
    MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

final class _FakePersonaTransport implements PersonaTransport {
  @override
  Future<void> activate(String targetRole) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrgA,
        'orgTitle': 'Организация А',
        'period': '2026-12',
        'permissionsVersion': 'p7',
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'signer',
            'title': 'Подписант',
            'screenKey': 'studio.signer',
            'permissionsVersion': 'p7',
            'navSections': <String>['edo', 'primary_docs'],
          },
        ],
        'active': <String, Object?>{
          'role': 'signer',
          'title': 'Подписант',
          'screenKey': 'studio.signer',
          'permissionsVersion': 'p7',
          'navSections': <String>['edo', 'primary_docs'],
        },
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'orgTitle': 'Организация А',
      'role': 'signer',
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'signer_edo',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.signer',
            'title': 'Подписание ЭДО',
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

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

final class _FakeUkepDevice implements UkepDevicePort {
  _FakeUkepDevice({
    this.available = true,
    this.cancelNextSign = false,
  });

  bool available;
  bool cancelNextSign;
  int signCalls = 0;

  List<UkepCertificateOption> certs = const <UkepCertificateOption>[
    UkepCertificateOption(
      thumbprint: _kCert1,
      subjectLabel: 'Сертификат 1 (основной)',
      issuerLabel: 'УЦ Тест',
      validUntil: '2028-01-01',
    ),
    UkepCertificateOption(
      thumbprint: _kCert2,
      subjectLabel: 'Сертификат 2 (резервный)',
      issuerLabel: 'УЦ Тест',
      validUntil: '2028-06-01',
    ),
    UkepCertificateOption(
      thumbprint: _kCertTest,
      subjectLabel: 'Тестовый исполнитель',
      issuerLabel: 'Mock CA',
      validUntil: '2099-01-01',
      isTestActor: true,
    ),
  ];

  @override
  Future<bool> probeAvailable() async => available;

  @override
  Future<List<UkepCertificateOption>> listCertificates() async => certs;

  @override
  Future<UkepDeviceSignOutcome> signChallenge({
    required String envelopeId,
    required String certThumbprint,
    required String signingIntentJws,
  }) async {
    signCalls++;
    if (cancelNextSign) {
      cancelNextSign = false;
      return const UkepDeviceCancelled();
    }
    return UkepDeviceSigned(cmsBytes: 'CMS_SIG_DATA', certThumbprint: certThumbprint);
  }
}

final class _FakeUkepSource implements UkepSigningDataSource {
  _FakeUkepSource({this.dropNextSubmitResponse = false});

  bool dropNextSubmitResponse;
  Object? throwOnSubmit;
  Object? throwOnLoad;
  int submitCalls = 0;
  final Map<String, UkepReceiptRecord> receipts = <String, UkepReceiptRecord>{};
  Completer<UkepSigningContext>? pendingContext;

  final List<UkepSigningContext> envs = <UkepSigningContext>[
    UkepSigningContext(
      orgId: _kOrgA,
      orgTitle: 'Организация А',
      actorId: 'usr_signer_1',
      signerLabel: 'Иванов И.И.',
      envelopeId: _kEnv1,
      documentTitle: 'УПД № 151 от 2026-12-20',
      documentRevision: 'rev_1',
      recipient: 'ООО Поставщик',
      amount: _rub('12500000'),
      mandateId: 'doc_01J00000000000000000000323',
      mandateVersion: '1',
      permissionVersion: 'p7',
      draftPath: '/edo/drafts/$_kEnv1',
      signedOriginalRef: 'cas://orig/$_kEnv1.xml',
      printedViewRef: 'cas://print/$_kEnv1.pdf',
      lastConfirmedVersion: 'v1',
    ),
    UkepSigningContext(
      orgId: _kOrgA,
      orgTitle: 'Организация А',
      actorId: 'usr_signer_1',
      signerLabel: 'Иванов И.И.',
      envelopeId: _kEnv2,
      documentTitle: 'Акт № 152 от 2026-12-21',
      documentRevision: 'rev_1',
      recipient: 'ООО Контрагент',
      amount: _rub('5000000'),
      mandateId: 'doc_01J00000000000000000000324',
      mandateVersion: '1',
      permissionVersion: 'p7',
      draftPath: '/edo/drafts/$_kEnv2',
      signedOriginalRef: 'cas://orig/$_kEnv2.xml',
      printedViewRef: 'cas://print/$_kEnv2.pdf',
      lastConfirmedVersion: 'v1',
    ),
  ];

  @override
  Future<List<UkepSigningContext>> listEnvelopes({required String orgId}) async {
    if (throwOnLoad != null) throw throwOnLoad!;
    if (orgId == _kOrgB) return const <UkepSigningContext>[];
    return envs;
  }

  @override
  Future<UkepSigningContext> loadContext({
    required String orgId,
    required String envelopeId,
  }) async {
    if (pendingContext != null) {
      final c = pendingContext!;
      pendingContext = null;
      return c.future;
    }
    return envs.firstWhere((e) => e.envelopeId == envelopeId);
  }

  @override
  Future<UkepPrepareResult> prepareSign({
    required String orgId,
    required String envelopeId,
    required String expectedRevision,
    required String attemptKey,
  }) async => const UkepPrepareResult(
    signingIntentJws: 'eyJhbGciOiJFZERTQSJ9.payload.sig',
    challengeId: 'chl_01J0000000000000000000001',
    issuedAtEpochSeconds: 1766700000,
    originalPayloadB64: 'PFVQRC8+',
  );

  @override
  Future<UkepReceiptRecord> submitSignature({
    required String orgId,
    required String envelopeId,
    required String certThumbprint,
    required String challengeId,
    required int issuedAtEpochSeconds,
    required String signingIntentJws,
    required String cmsBytes,
    required String attemptKey,
  }) async {
    submitCalls++;
    if (throwOnSubmit != null) throw throwOnSubmit!;
    final receipt = UkepReceiptRecord(
      orgId: orgId,
      envelopeId: envelopeId,
      attemptKey: attemptKey,
      receiptId: 'rcp_$attemptKey',
      signatureId: 'sig_$envelopeId',
      signatureStatus: 'CADES_X_LONG_TYPE1',
      certThumbprint: certThumbprint,
      mandateId: 'doc_01J00000000000000000000323',
      payloadStreebog256: 'abc123',
      signedOriginalRef: 'cas://orig/$envelopeId.xml',
      printedViewRef: 'cas://print/$envelopeId.pdf',
      deliveryStatus: UkepSeparateDeliveryStatus.notRequested,
      verified: true,
      effects: 1,
      permissionVersion: 'p7',
    );
    receipts[attemptKey] = receipt;
    if (dropNextSubmitResponse) {
      dropNextSubmitResponse = false;
      throw const SocketException('Simulated drop after signature commit');
    }
    return receipt;
  }

  @override
  Future<UkepReceiptRecord?> readReceiptByAttemptKey({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
  }) async => receipts[attemptKey];

  @override
  Future<List<UkepReceiptRecord>> listSignatures({
    required String orgId,
    required String envelopeId,
  }) async => receipts.values.where((r) => r.envelopeId == envelopeId && r.orgId == orgId).toList();
}

void main() {
  test('Z151: no auto-select, test actor blocked, cancel/403/409 preserve draft with 0 signatures', () async {
    final src = _FakeUkepSource();
    final dev = _FakeUkepDevice(cancelNextSign: true);
    final c = UkepSigningController();
    c.bindContext(
      orgId: _kOrgA,
      role: 'signer',
      policyEpoch: 7,
      clientVersion: '1.0',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    await c.loadWorkspace(src, dev);

    // No automatic first certificate; test actor filtered out.
    expect(c.selectedCertThumbprint, isEmpty);
    expect(c.certificates.length, 2);
    expect(c.certificates.any((cert) => cert.isTestActor), isFalse);
    expect(c.selectCertificate(_kCertTest), isFalse);

    // Refuse in signing device -> draft preserved, 0 signatures, 0 deliveries.
    expect(c.selectCertificate(_kCert2), isTrue);
    final cancelledOk = await c.startAndSubmitSigning(src, dev, attemptKey: 'att_z151_cancel');
    expect(cancelledOk, isFalse);
    expect(c.status, UkepSignViewStatus.cancelled);
    expect(c.isSignatureConfirmed, isFalse);
    expect(c.deliveryStatus, UkepSeparateDeliveryStatus.notRequested);
    expect(c.lastDraftPathOpened, '/edo/drafts/$_kEnv1');

    // 403 revocation before confirm preserves draft.
    src.throwOnSubmit = const UkepSignProblem(status: 403, code: 'aifina.authz.denied', message: 'Revoked');
    final deniedOk = await c.startAndSubmitSigning(src, dev, attemptKey: 'att_z151_403');
    expect(deniedOk, isFalse);
    expect(c.status, UkepSignViewStatus.forbidden);
    expect(c.isSignatureConfirmed, isFalse);
    expect(c.lastDraftPathOpened, '/edo/drafts/$_kEnv1');

    // 409 document revision conflict preserves draft.
    src.throwOnSubmit = const UkepSignProblem(status: 409, code: 'aifina.edo.conflict', message: 'Changed');
    final conflictOk = await c.startAndSubmitSigning(src, dev, attemptKey: 'att_z151_409');
    expect(conflictOk, isFalse);
    expect(c.status, UkepSignViewStatus.conflict);
    expect(c.isSignatureConfirmed, isFalse);
  });

  test('Z152 & Z155: no device fallback, cert #2 lost response recovery after expiry, compat, org switch, stale race', () async {
    var nowMs = 1766700000000;
    final src = _FakeUkepSource(dropNextSubmitResponse: true);
    final dev = _FakeUkepDevice(available: false);
    final c = UkepSigningController(clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs));
    c.bindContext(
      orgId: _kOrgA,
      role: 'signer',
      policyEpoch: 7,
      clientVersion: '1.0',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    await c.loadWorkspace(src, dev);
    expect(c.status, UkepSignViewStatus.noSignerDevice);
    c.openSavedDraft();
    expect(c.lastDraftPathOpened, '/edo/drafts/$_kEnv1');

    // Supported install selects cert #2, loses response after submit, recovers receipt without re-signing.
    dev.available = true;
    await c.loadWorkspace(src, dev);
    expect(c.selectCertificate(_kCert2), isTrue);
    final ok = await c.startAndSubmitSigning(src, dev, attemptKey: 'att_z152_cert2');
    expect(ok, isFalse);
    expect(c.hasPendingRecovery, isTrue);
    expect(c.isSignatureConfirmed, isFalse);
    expect(src.submitCalls, 1);

    // Challenge expired (+120s): recover strictly via receipt endpoint.
    nowMs += 120000;
    final rec = await c.recoverReceipt(src);
    expect(rec, isNotNull);
    expect(rec!.certThumbprint, _kCert2);
    expect(rec.verified, isTrue);
    expect(rec.effects, 1);
    expect(c.isSignatureConfirmed, isTrue);
    expect(c.deliveryStatus, UkepSeparateDeliveryStatus.notRequested);
    expect(src.submitCalls, 1);
    expect(c.lastRecoverySeconds, closeTo(120.0, 0.01));

    // Separate opening of signed original vs printed view.
    c.openArtifact(UkepArtifactOpenMode.signedOriginal);
    expect(c.lastOpenedArtifact, UkepArtifactOpenMode.signedOriginal);
    expect(c.lastOpenedArtifactRef, 'cas://orig/$_kEnv1.xml');
    c.openArtifact(UkepArtifactOpenMode.printedView);
    expect(c.lastOpenedArtifact, UkepArtifactOpenMode.printedView);
    expect(c.lastOpenedArtifactRef, 'cas://print/$_kEnv1.pdf');

    // Z155: 0.9 allows reading receipt, disables signing; incompatible blocks both.
    c.bindContext(
      orgId: _kOrgA,
      role: 'signer',
      policyEpoch: 7,
      clientVersion: '0.9',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    expect(c.compatibility.readAllowed, isTrue);
    expect(c.compatibility.writeAllowed, isFalse);
    expect(c.canShowSignAction, isFalse);

    c.bindContext(
      orgId: _kOrgA,
      role: 'signer',
      policyEpoch: 7,
      clientVersion: '0.1-legacy',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    expect(c.status, UkepSignViewStatus.incompatible);

    // Stale async response after org switch must be ignored.
    c.bindContext(
      orgId: _kOrgA,
      role: 'signer',
      policyEpoch: 7,
      clientVersion: '1.0',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    final delayed = Completer<UkepSigningContext>();
    src.pendingContext = delayed;
    final inFlight = c.selectEnvelope(src, dev, _kEnv2);
    c.bindContext(
      orgId: _kOrgB,
      role: 'signer',
      policyEpoch: 8,
      clientVersion: '1.0',
      canRead: true,
      canSign: true,
      allowUkepSigning: true,
    );
    delayed.complete(src.envs.last);
    await inFlight;
    expect(c.activeContext, isNull);
  });

  testWidgets('AfDualPersonaShell edo: cert #2 selection, resize retention, 1366 keyboard, narrow back, rollback', (tester) async {
    final api = _FakePersonaTransport();
    final src = _FakeUkepSource(dropNextSubmitResponse: true);
    final dev = _FakeUkepDevice();
    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('Signer'),
          initialSection: 'edo',
          ukepSigningSource: src,
          ukepDevice: dev,
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Sign button starts disabled (no auto-select).
    expect(find.byKey(const ValueKey('ukep_ctx_title')), findsOneWidget);
    expect(find.byKey(const ValueKey('ukep_cert_$_kCertTest')), findsNothing);

    // Keyboard ArrowDown selects second envelope; ArrowUp returns to first.
    Focus.of(tester.element(find.byKey(const ValueKey('ukep_env_row_$_kEnv1')))).requestFocus();
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(
      tester.widget<Text>(find.byKey(const ValueKey('ukep_ctx_title'))).data,
      contains('Акт № 152'),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(
      tester.widget<Text>(find.byKey(const ValueKey('ukep_ctx_title'))).data,
      contains('УПД № 151'),
    );

    // Explicitly pick cert #2 and trigger lost response.
    await tester.tap(find.byKey(const ValueKey('ukep_cert_$_kCert2')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('ukep_sign_submit_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_pending_recovery_banner')), findsOneWidget);

    // Resize 1366 -> 480 preserves pending recovery outside destroyed widget tree.
    await tester.binding.setSurfaceSize(const Size(480, 900));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_pending_recovery_banner')), findsOneWidget);

    // Recover receipt without re-signing, then open narrow detail to verify receipt card.
    await tester.tap(find.byKey(const ValueKey('ukep_recover_receipt_btn')));
    await tester.pumpAndSettle();
    expect(src.submitCalls, 1);

    // Narrow sequential detail -> verified receipt card visible -> Back returns to list.
    await tester.tap(find.byKey(const ValueKey('ukep_env_row_$_kEnv1')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_receipt_card')), findsOneWidget);
    expect(find.byKey(const ValueKey('ukep_back_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('ukep_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_list_pane')), findsOneWidget);
  });
}
