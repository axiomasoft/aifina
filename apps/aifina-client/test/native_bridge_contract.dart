part of 'thin_client_transport_test.dart';

void _nativeBridgeContract() {
  test('production_frb_native_binding_roundtrip_bootstrap_and_clone_guard', () async {
    TestWidgetsFlutterBinding.ensureInitialized();
    final String? libPath = _locateCompiledBridgeLibrary();
    expect(
      libPath,
      isNotNull,
      reason:
          'Compiled libaifina_client_bridge.{so,dylib,dll} must exist (run cargo build -p aifina-client-bridge)',
    );

    final Directory root = await Directory.systemTemp.createTemp('aifina_flutter_frb_e2e_');
    final Directory appDataDir = Directory('${root.path}${Platform.pathSeparator}app_data');
    final Directory sealDir = Directory('${root.path}${Platform.pathSeparator}external_seal');
    await appDataDir.create(recursive: true);
    await sealDir.create(recursive: true);
    await File('test/fixtures/axlic-verifying-keys.json').copy('${appDataDir.path}/axlic-verifying-keys.json');

    try {
      await initAifinaRustLib(libraryPath: libPath);
      expect(isAifinaRustLibInitialized, isTrue);

      const String orgId = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
      const String userPassword = 'FlutterNativeUserPass#2026!';

      // 1. Initialize standalone DB via real Rust C-ABI & receive 24-word BIP-39 mnemonic.
      final InitializedNativeCoreResult init =
          await FrbNativeRustBridgeInvoker.initializeLocalCore(
        appDataDir: appDataDir.path,
        orgId: orgId,
        masterPassword: userPassword,
        authoritySealDir: sealDir.path,
        osVaultMode: 'in_memory_test',
      );
      expect(init.recoveryMnemonic24Words.split(RegExp(r'\s+')).length, 24);
      expect(init.writeMode, 'ActiveWriter');

      final FrbNativeTransport transport = FrbNativeTransport(init.invoker);

      // Activate the signed aifina-testkit accounting fixture on this temporary store.
      await transport.dispatchCommand(CommandEnvelope(
        cmdId:'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8AZ',orgId:orgId,idempotencyKey:'idem_flutter_entitlement_01',
        commandType:'lic.envelope.override',payloadJcs:await File('test/fixtures/accounting-entitlement.json').readAsString(),
        actorProof:const HumanActorProofDto(challengeId:'fixture',keyId:'test',algorithm:'Ed25519',
          digestHex:'00',signatureB64:'c2ln',attestationLevel:'HardwareBacked')));
      final ack=await transport.formRequest(true,{'clientOpId':'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
        'rowId':'row_01J9Z8K4M2N6P8Q0R2S4T6V8W0','field':'amount','value':{'minor':'47','currency':'EUR'}});
      expect(ack['ackClientOpId'],'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0');

      // 2. Fetch UiSchemaV2 & dispatch real CommandBus command into encrypted sqlite3mc.
      final UiSchemaV2 schema = await transport.fetchUiSchemaV2('ledger.manual_memo');
      expect(schema.schemaVersion, 'aifina.ui/v2');

      const CommandEnvelope cmd1 = CommandEnvelope(
        cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
        idempotencyKey: 'idem_flutter_e2e_000000000001',
        orgId: orgId,
        commandType: 'register.period.open',
        payloadJcs: '{"date":"2026-03-01"}',
        expectedVersion: 0,
      );
      final CommandReceipt r1 = await transport.dispatchCommand(cmd1);
      expect(r1.idempotencyReplayed, isFalse);
      expect(r1.newVersion, 1);

      // 3. Render real zero-copy PDF/A bytes & round-trip CAS attachment via FRB v2 CST+DCO.
      final ({BinaryDocumentMeta meta, Uint8List bytes}) pdf = await transport.renderDocumentPdfA(
        templateId: 'upd_970',
        documentId: 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
        standard: 'a-2u+ua-1',
      );
      expect(pdf.meta.mimeType, 'application/pdf');
      expect(pdf.bytes.length, greaterThan(10));

      final String vaultUri = await init.invoker.storeAttachmentBytes(
        pdf.bytes,
        contentType: 'application/pdf',
        idempotencyKey: 'idem_flutter_cas_000000000001',
      );
      expect(vaultUri, startsWith('vault://sha256/'));
      final Uint8List loadedBytes = await transport.loadAttachmentBytes(vaultUri);
      expect(loadedBytes, pdf.bytes);

      // M3 over FRB v2: same idempotencyKey + payload with DIFFERENT expectedVersion -> 409!
      await expectLater(
        () => transport.dispatchCommand(
          const CommandEnvelope(
            cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W8',
            idempotencyKey: 'idem_flutter_e2e_000000000001',
            orgId: orgId,
            commandType: 'register.period.open',
            payloadJcs: '{"date":"2026-03-01"}',
            expectedVersion: 5,
          ),
        ),
        throwsA(
          isA<ProblemDetails>()
              .having((ProblemDetails p) => p.status, 'status', 409)
              .having((ProblemDetails p) => p.code, 'code', 'aifina.idempotency.payload_mismatch'),
        ),
      );

      // 4. Suspend, resume, and graceful WAL shutdown via real Rust C-ABI.
      final ShutdownReport? sus = await transport.suspendStorage();
      expect(sus?.drainedCleanly, isTrue);
      expect(sus?.openSqliteConnections, 0);
      await transport.resumeStorage();

      final ShutdownReport? sd = await transport.shutdownGraceful(timeoutMs: 2500);
      expect(sd?.drainedCleanly, isTrue);
      expect(sd?.openSqliteConnections, 0);

      // Snapshot DB at effect_seq=2 before advancing to effect_seq=3.
      final File dbFile = File('${appDataDir.path}${Platform.pathSeparator}standalone.aifina');
      final File staleCopy = File('${root.path}${Platform.pathSeparator}stale.aifina');
      await dbFile.copy(staleCopy.path);

      // 5. Reopen via production `bootstrapAifinaClient` with MasterPassword -> replay cmd1!
      final BootstrappedAifinaClient session = await bootstrapAifinaClient(
        AifinaLaunchConfig(
          appDataDir: appDataDir.path,
          authoritySealDir: sealDir.path,
          orgId: orgId,
          osVaultMode: 'in_memory_empty_test',
          nativeLibraryPath: libPath,
        ),
        credential: const MasterPasswordUnlockCredential(password: userPassword),
      );
      expect(session.unlockProblem, isNull);
      expect(session.writeMode, 'ACTIVE_WRITER');
      expect(session.initialSchema, isNotNull);

      // Replay cmd1 after restart -> MUST return original receipt with `idempotencyReplayed == true`.
      final CommandReceipt r1Replayed = await session.transport!.dispatchCommand(
        const CommandEnvelope(
          cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W9',
          idempotencyKey: 'idem_flutter_e2e_000000000001',
          orgId: orgId,
          commandType: 'register.period.open',
          payloadJcs: '{"date":"2026-03-01"}',
          expectedVersion: 0,
        ),
      );
      expect(r1Replayed.idempotencyReplayed, isTrue);
      expect(r1Replayed.cmdReceiptId, r1.cmdReceiptId);

      // Commit cmd2 (effect_seq=3 -> updates external seal.jcs) and shut down cleanly.
      await session.transport!.dispatchCommand(
        const CommandEnvelope(
          cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W2',
          idempotencyKey: 'idem_flutter_e2e_000000000002',
          orgId: orgId,
          commandType: 'register.period.open',
          payloadJcs: '{"date":"2026-04-01"}',
          expectedVersion: 1,
        ),
      );
      await session.transport!.shutdownGraceful(timeoutMs: 2500);
      session.lifecycle?.dispose();

      // 6. Restore stale DB (effect_seq=2) -> open enters CLONED_INSTANCE_READ_ONLY and rejects writes (423)!
      await staleCopy.copy(dbFile.path);
      final ({FrbNativeRustBridgeInvoker invoker, String writeMode}) cloned =
          await FrbNativeRustBridgeInvoker.openLocalCore(
        appDataDir: appDataDir.path,
        orgId: orgId,
        credential: const MasterPasswordUnlockCredential(password: userPassword),
        authoritySealDir: sealDir.path,
        osVaultMode: 'in_memory_empty_test',
      );
      expect(cloned.writeMode, 'CLONED_INSTANCE_READ_ONLY');
      final FrbNativeTransport clonedTransport = FrbNativeTransport(cloned.invoker);
      await expectLater(
        () => clonedTransport.dispatchCommand(
          const CommandEnvelope(
            cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W3',
            idempotencyKey: 'idem_flutter_e2e_000000000003',
            orgId: orgId,
            commandType: 'register.period.open',
            payloadJcs: '{"blocked":true}',
          ),
        ),
        throwsA(
          isA<ProblemDetails>()
              .having((ProblemDetails p) => p.status, 'status', 423)
              .having(
                (ProblemDetails p) => p.code,
                'code',
                'axioma.storage.cloned_instance_read_only',
              ),
        ),
      );
      await clonedTransport.shutdownGraceful(timeoutMs: 2500);
    } finally {
      await root.delete(recursive: true);
    }
  });
}

String? _locateCompiledBridgeLibrary() {
  final String fileName = Platform.isWindows
      ? 'aifina_client_bridge.dll'
      : Platform.isMacOS
          ? 'libaifina_client_bridge.dylib'
          : 'libaifina_client_bridge.so';

  final List<String> candidates = <String>[
    if (Platform.environment['AIFINA_NATIVE_BRIDGE_LIB'] case final String env?) env,
    if (Platform.environment['CARGO_TARGET_DIR'] case final String target?) ...<String>[
      '$target/debug/$fileName',
      '$target/release/$fileName',
    ],
    '/home/vostrikov/.local/state/aifina-supervisor/cargo-target/debug/$fileName',
    '/home/vostrikov/.local/state/aifina-supervisor/cargo-target/release/$fileName',
    '../../target/debug/$fileName',
    '../../target/release/$fileName',
  ];

  for (final String path in candidates) {
    if (File(path).existsSync()) {
      return path;
    }
  }
  return null;
}

final class _FakeNativeInvoker implements NativeRustBridgeInvoker {
  bool triggerPanic = false;
  ProblemDetails? forcedError;

  @override
  Future<Map<String, Object?>> dispatchCommand(
    Map<String, Object?> envelopeJson,
  ) async {
    if (triggerPanic) {
      throw const RustPanicContainedException('intentional_frb_panic: test');
    }
    if (forcedError != null) {
      throw forcedError!;
    }
    return <String, Object?>{
      'cmdReceiptId': envelopeJson['cmdId'] ?? 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'aggregateId': 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'newVersion': 1,
      'idempotencyReplayed': false,
      'committedAtUtcMs': 1796550000000,
    };
  }

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    return <String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': schemaId,
      'revisionId': 'cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'title': 'Ledger Memo',
      'entityRef': 'ledger.manual_memo',
      'root': <String, Object?>{
        'id': 'page_root',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{
            'id': 'main_form',
            'component': 'AfForm',
            'children': <Object?>[
              <String, Object?>{
                'id': 'amount_field',
                'component': 'AfField',
              },
            ],
          },
        ],
      },
    };
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List.fromList(<int>[0x25, 0x50, 0x44, 0x46]);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async =>
      (
        meta: const BinaryDocumentMeta(
          mimeType: 'application/pdf',
          pdfStandard: 'PDF/A-2u+UA-1',
          sha256Hex: '00',
          pageCount: 1,
        ),
        bytes: Uint8List.fromList(<int>[0x25, 0x50, 0x44, 0x46]),
      );

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async =>
      <String, Object?>{
        'walBusy': 0,
        'walLogFrames': 4,
        'walCheckpointedFrames': 4,
        'openSqliteConnections': 0,
        'drainedCleanly': true,
      };

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => <String, Object?>{
        'walBusy': 0,
        'walLogFrames': 2,
        'walCheckpointedFrames': 2,
        'openSqliteConnections': 0,
        'drainedCleanly': true,
      };
}
