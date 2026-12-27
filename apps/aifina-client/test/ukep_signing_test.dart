import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/docs/edo_history_models.dart';
import 'package:aifina_client/src/docs/ukep_signing_controller.dart';
import 'package:aifina_client/src/docs/ukep_signing_http_source.dart';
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
    String certThumbprint = '',
    PersonaJson? binding,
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
    int ttlSeconds = 60,
    String challengeJwsCompact = '',
    String? approvalSignature,
    int? signedAtEpochSeconds,
    PersonaJson? binding,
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

  test('HttpUkepSigningDataSource matches live routes/ukep.rs & action_results.rs wire contract (B62A-01)', () async {
    final recorded = <({String method, String path, Map<String, String> headers, Map<String, Object?>? body})>[];
    String clientVer = '1.0';
    bool returnNoSignerOnPrepare = false;
    String actionResultMode = 'accepted';
    String actionResultOrg = _kOrgA;

    final host = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18080'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        final decoded = bodyJson == null
            ? null
            : jsonDecode(bodyJson) as Map<String, Object?>;
        recorded.add((method: method, path: uri.path + (uri.hasQuery ? '?${uri.query}' : ''), headers: Map<String, String>.from(headers), body: decoded));

        if (method == 'GET' && uri.path == '/api/v1/edo/envelopes') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <PersonaJson>[
                <String, Object?>{
                  'id': _kEnv1,
                  'operator_code': 'DIADOC',
                  'box_id': 'box_1',
                  'document_id': 'doc_01J00000000000000000001511',
                  'counterparty_participant_id': 'party_cp_1',
                  'message_id': 'msg_1',
                  'entity_id': 'ent_1',
                  'edo_state': 'IN_RECEIVED_RAW',
                  'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                },
              ],
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/mchd') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <PersonaJson>[
                <String, Object?>{
                  'id': 'doc_01J00000000000000000000323',
                  'mchd_guid': 'mandate-guid-1',
                  'representative_vault_id': 'vlt_1',
                  'status': 'ACTIVE',
                },
              ],
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/edo/envelopes/$_kEnv1/prepare-sign') {
          if (returnNoSignerOnPrepare) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'type': 'urn:aifina:problem:authz',
                'code': 'aifina.authz.access_denied',
                'title': 'Forbidden',
                'detail': 'Interactive signing device approval required',
                'instance': jsonEncode(<String, Object?>{
                  'restrictedNoSigner': true,
                  'draftPath': '/edo/envelopes/$_kEnv1',
                  'reason': 'no_enrolled_signing_device',
                }),
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'aggregateId': _kEnv1,
                'payloadB64': 'PFVQRC8+',
                'signingIntent': 'intent.jws.compact',
                'challenge': <String, Object?>{
                  'challengeId': 'chl_live_001',
                  'issuedAtEpochSeconds': 1766700100,
                  'ttlSeconds': 60,
                  'jwsCompact': 'chl.jws.compact',
                },
                'signingContext': <String, Object?>{
                  'orgId': _kOrgA,
                  'actorId': 'usr_signer_1',
                  'envelopeId': _kEnv1,
                  'recipient': 'party_cp_1',
                  'signedOriginalRef': 'cas://orig/$_kEnv1.xml',
                  'certThumbprint': _kCert2,
                  'mandateId': 'doc_01J00000000000000000000323',
                  'mandateGuid': 'mandate-guid-1',
                  'amount': <String, Object?>{'minor': '10001', 'currency': 'USD'},
                },
              },
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/edo/envelopes/$_kEnv1/submit-signature') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'aggregateId': _kEnv1,
                'status': 'CADES_X_LONG_TYPE1',
                'signedOriginalRef': 'cas://orig/$_kEnv1.xml',
                'payloadStreebog256': 'aa' * 32,
                'certThumbprint': _kCert2,
                'mandateId': 'doc_01J00000000000000000000323',
              },
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/signatures') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <PersonaJson>[
                <String, Object?>{
                  'id': 'sig_001',
                  'envelope_id': _kEnv1,
                  'actor_id': 'usr_signer_1',
                  'challenge_id': 'chl_live_001',
                  'signer_vault_id': 'vlt_1',
                  'mchd_id': 'doc_01J00000000000000000000323',
                  'payload_streebog256': 'aa' * 32,
                  'cades_level': 'CADES_X_LONG_TYPE1',
                  'inspection_jcs': jsonEncode(<String, Object?>{'certThumbprint': _kCert2}),
                  'signed_original_refs_jcs': jsonEncode(<String>['cas://orig/$_kEnv1.xml']),
                },
              ],
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/actions/ukep-attempt-1/result') {
          if (actionResultMode == 'missing') {
            return (statusCode: 404, body: <String, Object?>{'code': 'aifina.not_found', 'detail': 'absent'});
          }
          if (actionResultMode == 'unknown') {
            return (
              statusCode: 200,
              body: <String, Object?>{
                'orgId': actionResultOrg,
                'objectId': _kEnv1,
                'result': 'unknown_outcome',
                'effects': 0,
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': actionResultOrg,
              'objectId': _kEnv1,
              'receiptId': 'rcp_live_1',
              'result': 'accepted',
              'effects': 1,
              'policyEpoch': 7,
              'signatureStatus': 'CADES_X_LONG_TYPE1',
              'signedOriginalRef': 'cas://orig/$_kEnv1.xml',
              'payloadStreebog256': 'aa' * 32,
              'certThumbprint': _kCert2,
              'mandateId': 'doc_01J00000000000000000000323',
              'idempotencyReplayed': true,
            },
          );
        }
        return (statusCode: 404, body: <String, Object?>{'code': 'not_found', 'detail': uri.path});
      },
    );

    final httpPersona = HttpPersonaTransport(host);
    final adapter = HttpUkepSigningDataSource(
      httpPersona,
      clientVersionProvider: () => clientVer,
      humanActorProofProvider: () => 'proof-token-1',
      originProvider: () => 'https://sign.test',
      signingDeviceKeyProvider: () => 'dev-pub-b64url',
    );

    final envs = await adapter.listEnvelopes(orgId: _kOrgA);
    expect(envs, hasLength(1));
    expect(envs.first.envelopeId, _kEnv1);
    expect(envs.first.recipient, 'party_cp_1');
    expect(envs.first.signedOriginalRef, 'cas://orig/$_kEnv1.xml');

    // Missing envelope must throw 404 (never auto-substitute).
    await expectLater(
      adapter.loadContext(orgId: _kOrgA, envelopeId: 'env_missing'),
      throwsA(isA<UkepSignProblem>().having((p) => p.status, 'status', 404)),
    );

    final ctx = await adapter.loadContext(orgId: _kOrgA, envelopeId: _kEnv1);
    expect(ctx.mandateId, 'doc_01J00000000000000000000323');
    expect(ctx.mandateVersion, 'mandate-guid-1');

    // 403 restrictedNoSigner parses ProblemDetails.instance JSON.
    returnNoSignerOnPrepare = true;
    await expectLater(
      adapter.prepareSign(
        orgId: _kOrgA,
        envelopeId: _kEnv1,
        expectedRevision: 'IN_RECEIVED_RAW',
        attemptKey: 'ukep-prep-nosigner',
        certThumbprint: _kCert2,
      ),
      throwsA(
        isA<UkepSignProblem>()
            .having((p) => p.status, 'status', 403)
            .having((p) => p.restrictedNoSigner, 'restrictedNoSigner', isTrue)
            .having((p) => p.draftPath, 'draftPath', '/edo/envelopes/$_kEnv1'),
      ),
    );
    returnNoSignerOnPrepare = false;

    final prepared = await adapter.prepareSign(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      expectedRevision: 'IN_RECEIVED_RAW',
      attemptKey: 'ukep-prep-1',
      certThumbprint: _kCert2,
    );
    expect(prepared.signingIntentJws, 'intent.jws.compact');
    expect(prepared.challengeJwsCompact, 'chl.jws.compact');
    final prepReq = recorded.last;
    expect(prepReq.headers['Idempotency-Key'], 'ukep-prep-1');
    expect(prepReq.headers['X-Aifina-Client-Version'], '1.0');
    expect(prepReq.headers['X-Human-Actor-Proof'], 'proof-token-1');
    expect(prepReq.headers['Origin'], 'https://sign.test');
    expect(prepReq.headers['X-Signing-Device'], 'dev-pub-b64url');
    expect(prepReq.body?.keys.toSet(), <String>{'envelopeId', 'certThumbprint'});

    final submitted = await adapter.submitSignature(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      certThumbprint: _kCert2,
      challengeId: prepared.challengeId,
      issuedAtEpochSeconds: prepared.issuedAtEpochSeconds,
      ttlSeconds: prepared.ttlSeconds,
      challengeJwsCompact: prepared.challengeJwsCompact,
      signingIntentJws: prepared.signingIntentJws,
      cmsBytes: base64Encode(const <int>[98, 101, 115]),
      approvalSignature: 'approval-sig-b64url',
      signedAtEpochSeconds: 1766700105,
      attemptKey: 'ukep-attempt-1',
    );
    expect(submitted.verified, isTrue);
    expect(submitted.effects, 1);
    final subReq = recorded.last;
    expect(subReq.headers['X-Signing-Intent'], 'intent.jws.compact');
    expect(subReq.headers['X-Signing-Approval'], 'approval-sig-b64url');
    expect(subReq.body?.keys.toSet(), <String>{'envelopeId', 'challenge', 'signature', 'certThumbprint'});
    final sigBody = subReq.body!['signature']! as Map<String, Object?>;
    expect(sigBody.keys.toSet(), <String>{'cmsBytes', 'certThumbprintStribog', 'signedAtEpochSeconds'});
    expect(sigBody['cmsBytes'], const <int>[98, 101, 115]);

    // Snake_case signatures projection parsing.
    final sigs = await adapter.listSignatures(orgId: _kOrgA, envelopeId: _kEnv1);
    expect(sigs, hasLength(1));
    expect(sigs.first.verified, isTrue);
    expect(sigs.first.certThumbprint, _kCert2);
    expect(sigs.first.signedOriginalRef, 'cas://orig/$_kEnv1.xml');

    // ActionResult recovery: accepted, unknown_outcome, missing (404), cross-org (403).
    final okReceipt = await adapter.readReceiptByAttemptKey(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      attemptKey: 'ukep-attempt-1',
    );
    expect(okReceipt?.verified, isTrue);
    expect(okReceipt?.idempotencyReplayed, isTrue);
    expect(recorded.last.path, '/api/v1/actions/ukep-attempt-1/result?commandKey=edo.document.sign_ukep');

    actionResultMode = 'unknown';
    final unkReceipt = await adapter.readReceiptByAttemptKey(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      attemptKey: 'ukep-attempt-1',
    );
    expect(unkReceipt?.verified, isFalse);
    expect(unkReceipt?.effects, 0);

    actionResultMode = 'missing';
    final missingReceipt = await adapter.readReceiptByAttemptKey(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      attemptKey: 'ukep-attempt-1',
    );
    expect(missingReceipt, isNull);

    actionResultMode = 'accepted';
    actionResultOrg = _kOrgB;
    clientVer = '0.9';
    await expectLater(
      adapter.readReceiptByAttemptKey(
        orgId: _kOrgA,
        envelopeId: _kEnv1,
        attemptKey: 'ukep-attempt-1',
      ),
      throwsA(isA<UkepSignProblem>().having((p) => p.status, 'status', 403)),
    );
    expect(recorded.last.headers['X-Aifina-Client-Version'], '0.9');
  });

  testWidgets('AifinaApp wires HttpUkepSigningDataSource automatically for chief_accountant edo (B62A-01)', (tester) async {
    final host = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18080'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Организация А',
              'period': '2026-12',
              'permissionsVersion': 'p7',
              'destinations': <PersonaJson>[
                <String, Object?>{
                  'role': 'chief_accountant',
                  'title': 'Главный бухгалтер',
                  'screenKey': 'studio.accountant',
                  'permissionsVersion': 'p7',
                  'navSections': <String>['ledger', 'primary_docs', 'edo'],
                },
              ],
              'active': <String, Object?>{
                'role': 'chief_accountant',
                'title': 'Главный бухгалтер',
                'screenKey': 'studio.accountant',
                'permissionsVersion': 'p7',
                'navSections': <String>['ledger', 'primary_docs', 'edo'],
              },
            },
          );
        }
        if (uri.path == '/api/v1/edo/envelopes') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <PersonaJson>[
                <String, Object?>{
                  'id': _kEnv1,
                  'document_id': 'УПД № 151',
                  'counterparty_participant_id': 'ООО Поставщик',
                  'edo_state': 'IN_RECEIVED_RAW',
                  'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                },
              ],
            },
          );
        }
        if (uri.path == '/api/v1/edo/mchd') {
          return (statusCode: 200, body: <String, Object?>{'data': const <Object?>[]});
        }
        if (uri.path == '/api/v1/edo/signatures') {
          return (statusCode: 200, body: <String, Object?>{'data': const <Object?>[]});
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'orgId': _kOrgA,
            'role': 'chief_accountant',
            'permissionsVersion': 'p7',
            'screen': <String, Object?>{
              'document': <String, Object?>{
                'formKey': 'accountant_home',
                'version': 1,
                'schemaSha256': '0' * 64,
                'schemaJson': <String, Object?>{
                  'schemaVersion': 'aifina.ui/v2',
                  'schemaId': 'studio.accountant',
                  'title': 'Бухгалтерия',
                  'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': const <Object?>[]},
                },
              },
            },
          },
        );
      },
    );

    final schema = UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'ledger.manual_memo',
      'title': 'Мемо',
      'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': const <Object?>[]},
    });
    final dev = _FakeUkepDevice(available: false);

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: _kOrgA,
            initialSchema: schema,
            personaTransport: HttpPersonaTransport(host),
          ),
          initialSection: 'edo',
          // NO ukepSigningSource injected — must auto-derive HttpUkepSigningDataSource!
          ukepDevice: dev,
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('ukep_signing_root')), findsOneWidget);
    expect(find.byKey(const ValueKey('ukep_no_device_card')), findsOneWidget);
    expect(find.byKey(const ValueKey('ukep_open_draft_btn')), findsOneWidget);
  });

  testWidgets('AfDualPersonaShell chief_accountant edo switches cleanly between B62a sign and B64a history without losing state (B62A-02)', (tester) async {
    final ukepSrc = _FakeUkepSource(dropNextSubmitResponse: true);
    final ukepDev = _FakeUkepDevice();
    final edoSrc = _MinimalEdoHistorySource();
    final api = _ChiefAccountantEdoPersonaTransport();

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('Chief'),
          initialSection: 'edo',
          ukepSigningSource: ukepSrc,
          ukepDevice: ukepDev,
          edoHistorySource: edoSrc,
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Switcher must be visible on single real `edo` section from persona_masks.rs.
    expect(find.byKey(const ValueKey('edo_subsection_switcher')), findsOneWidget);
    expect(find.byKey(const ValueKey('ukep_signing_root')), findsOneWidget);

    // Trigger lost response in B62a signing subsection.
    await tester.tap(find.byKey(const ValueKey('ukep_cert_$_kCert2')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('ukep_sign_submit_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_pending_recovery_banner')), findsOneWidget);

    // Switch to B64a history subsection and verify EdoHistoryView renders.
    await tester.tap(find.byKey(const ValueKey('edo_subsection_history_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_history_root')), findsOneWidget);

    // Resize narrow while on history, then switch back to sign — pending attempt MUST survive!
    await tester.binding.setSurfaceSize(const Size(480, 900));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('edo_subsection_sign_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ukep_pending_recovery_banner')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('ukep_recover_receipt_btn')));
    await tester.pumpAndSettle();
    expect(ukepSrc.submitCalls, 1);
  });
}

final class _ChiefAccountantEdoPersonaTransport implements PersonaTransport {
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
            'role': 'chief_accountant',
            'title': 'Главный бухгалтер',
            'screenKey': 'studio.accountant',
            'permissionsVersion': 'p7',
            'navSections': <String>['ledger', 'primary_docs', 'edo'],
          },
        ],
        'active': <String, Object?>{
          'role': 'chief_accountant',
          'title': 'Главный бухгалтер',
          'screenKey': 'studio.accountant',
          'permissionsVersion': 'p7',
          'navSections': <String>['ledger', 'primary_docs', 'edo'],
        },
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'role': 'chief_accountant',
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'accountant_edo',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.accountant',
            'title': 'ЭДО',
            'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': const <Object?>[]},
          },
        },
      },
    };
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

final class _MinimalEdoHistorySource implements EdoHistoryDataSource {
  @override
  Future<List<EdoExchangeEnvelope>> listHistory({
    required String orgId,
    String? documentId,
  }) async => const <EdoExchangeEnvelope>[
    EdoExchangeEnvelope(
      envelopeId: _kEnv1,
      documentId: 'doc_01J00000000000000000001511',
      documentDate: '2026-12-20',
      operatorCode: 'DIADOC',
      boxId: 'box_org_a',
      recipient: 'ООО Поставщик',
      titleSeller: 'Титул продавца v1',
      titleBuyer: 'Титул покупателя v1',
      operatorState: 'OPERATOR_ACCEPTED',
      lastSyncAt: '2026-12-20T10:15:00Z',
    ),
  ];

  @override
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId}) async =>
      const <EdoDeliveryRecord>[];

  @override
  Future<EdoDeliveryRecord?> getDeliveryByKey({
    required String orgId,
    required String deliveryKey,
  }) async => null;

  @override
  Future<String> checkMailboxConnection({required String orgId}) async =>
      '2026-12-20T10:15:00Z';

  @override
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async => EdoDeliveryRecord(
    deliveryKey: 'dlv_$attemptKey',
    envelopeId: envelopeId,
    operatorState: 'QUEUED',
    queued: true,
    effects: 0,
    attemptKey: attemptKey,
  );
}
