import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _workingOrg = 'org_01J0000000000000000000000A';

final class _NoopTransport implements AifinaTransport {
  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async =>
      throw UnimplementedError();

  @override
  Future<void> dispose() async {}

  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async =>
      throw UnimplementedError();

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      throw UnimplementedError();

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async =>
      throw UnimplementedError();

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async => null;

  @override
  Future<ShutdownReport?> suspendStorage() async => null;

  @override
  Stream<IntentEvent> watchIntents() => const Stream<IntentEvent>.empty();
}

final class _StubPersona implements PersonaTransport {
  _StubPersona(this.orgId, {this.role = 'owner'});
  final String orgId;
  final String role;

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async => <String, Object?>{
        'orgId': orgId,
        'active': <String, Object?>{
          'role': role,
          'screenKey': 'studio.owner_cockpit',
          'title': 'Руководитель',
          'navSections': const <String>['cockpit'],
          'rowHeightPx': 40,
        },
        'destinations': <Object?>[
          <String, Object?>{
            'role': role,
            'screenKey': 'studio.owner_cockpit',
            'title': 'Руководитель',
            'navSections': const <String>['cockpit'],
            'rowHeightPx': 40,
          },
        ],
      };

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};
}

BootstrappedAifinaClient _makeSession(String orgId, {String role = 'owner'}) => BootstrappedAifinaClient(
      orgId: orgId,
      transport: _NoopTransport(),
      personaTransport: _StubPersona(orgId, role: role),
      initialSchema: UiSchemaV2.fromValidatedJson(const <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'ledger.manual_memo',
        'revisionId': 'rev_1',
        'title': 'Документ',
        'entityRef': 'docs.primary',
        'root': <String, Object?>{
          'id': 'root_page',
          'component': 'AfPage',
          'children': <Object?>[
            <String, Object?>{'id': 'sec_main', 'component': 'AfSection'},
          ],
        },
      }),
    );

final class _TestLocalStore implements LocalStoreAdapter {
  _TestLocalStore({this.createError});

  Object? createError;
  int workingDocs = 3;
  int workingBalanceMinor = 450000;
  int openCalls = 0;
  int createDemoCalls = 0;
  String? lastDemoOrg;

  @override
  Future<BootstrappedAifinaClient> openExisting({
    required AifinaLaunchConfig config,
    required String orgId,
    required KeystoreUnlockCredential credential,
  }) async {
    openCalls += 1;
    return _makeSession(orgId);
  }

  @override
  Future<({BootstrappedAifinaClient session, String recoveryMnemonic24Words, PersonaJson profile})> createNew({
    required AifinaLaunchConfig config,
    required String orgId,
    required String branch,
    required String masterPassword,
  }) async {
    if (branch == 'demo') createDemoCalls += 1;
    if (createError != null) throw createError!;
    lastDemoOrg = orgId;
    return (
      session: _makeSession(orgId),
      recoveryMnemonic24Words: '',
      profile: const <String, Object?>{
        'currency': 'RUB',
        'jurisdiction': 'RU',
        'regimes': <String>['ОСНО', 'УСН'],
      },
    );
  }

  @override
  Future<PersonaJson> readOnboardingState(BootstrappedAifinaClient session, String orgId) async =>
      <String, Object?>{
        'branch': 'company',
        'persona': 'owner',
        'orgId': orgId,
        'entryCount': workingDocs,
        'balanceMinor': workingBalanceMinor.toString(),
      };

  @override
  Future<PersonaJson> loadOnboardingProfile(BootstrappedAifinaClient session) async =>
      const <String, Object?>{'currency': 'RUB', 'regimes': <String>['ОСНО']};

  @override
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    PersonaJson payload,
    String cmdId,
  ) async {}
}

final class _TestDemoGateway implements DemoGateway {
  _TestDemoGateway({
    this.legacyState = false,
    this.externalResult,
    this.invoiceError,
    this.stateOverride,
  });

  bool legacyState;
  Object? externalResult;
  Object? invoiceError;
  PersonaJson? stateOverride;
  Completer<PersonaJson>? pendingRead;

  int entryCount = 0;
  int demoOps = 0;
  bool archived = false;
  int readCalls = 0;
  int resetCalls = 0;
  int externalCalls = 0;
  final List<String> invoiceKeys = <String>[];
  final List<String> resetKeys = <String>[];

  @override
  Future<PersonaJson> readDemoState(BootstrappedAifinaClient session, String orgId) async {
    readCalls += 1;
    if (pendingRead != null) {
      final c = pendingRead!;
      pendingRead = null;
      return c.future;
    }
    if (stateOverride != null) return stateOverride!;
    if (legacyState) {
      return const <String, Object?>{
        'branch': 'demo',
        'persona': 'owner',
      };
    }
    return <String, Object?>{
      'onboardingId': 'onb_01JDEMO0000000000000000001',
      'branch': 'demo',
      'persona': 'owner',
      'isDemo': true,
      'demoLabel': 'ДЕМО-РЕЖИМ',
      'demoOps': demoOps,
      'demoEntryCount': entryCount,
      'demoArchived': archived,
      'demoArchivedAt': archived ? 1766812800000 : null,
      'externalActionsAllowed': false,
    };
  }

  @override
  Future<PersonaJson> createDemoInvoice(BootstrappedAifinaClient session, String orgId, String cmdId) async {
    invoiceKeys.add(cmdId);
    if (invoiceError != null) throw invoiceError!;
    if (archived) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:onboarding:demo_archived',
        code: 'aifina.onboarding.demo_archived',
        status: 409,
        title: 'Demo archived',
        detail: 'demo context has been reset and archived',
      );
    }
    entryCount += 1;
    demoOps += 1;
    return <String, Object?>{
      'aggregateId': 'doc_01JDEMOENTRY0000000000001',
      'cmdReceiptId': 'rcp_01JDEMO000000000000000001',
    };
  }

  @override
  Future<PersonaJson> resetDemo(BootstrappedAifinaClient session, String orgId, String cmdId) async {
    resetCalls += 1;
    resetKeys.add(cmdId);
    archived = true;
    demoOps = 0;
    return <String, Object?>{
      'onboardingId': 'onb_01JDEMO0000000000000000001',
      'isDemo': true,
      'demoLabel': 'ДЕМО-РЕЖИМ',
      'demoArchived': true,
      'demoArchivedAt': 1766812800000,
      'demoOps': 0,
      'demoEntryCount': entryCount,
      'externalActionsAllowed': false,
    };
  }

  @override
  Future<PersonaJson> attemptExternalAction(BootstrappedAifinaClient session, String orgId, String cmdId) async {
    externalCalls += 1;
    if (externalResult is Map<String, Object?>) return externalResult! as PersonaJson;
    if (externalResult != null) throw externalResult!;
    throw const ProblemDetails(
      type: 'urn:aifina:problem:onboarding:demo_restricted',
      code: 'aifina.onboarding.demo_restricted',
      status: 403,
      title: 'Demo restricted',
      detail: 'External operations disabled',
    );
  }

  @override
  Future<PersonaJson> exportOsv(BootstrappedAifinaClient session, String orgId, String kind) async =>
      const <String, Object?>{'content': ''};
}

String _seedWorkingBase(Directory root) {
  final dbDir = '${root.path}/db';
  Directory(dbDir).createSync(recursive: true);
  File('$dbDir/active-org').writeAsStringSync(_workingOrg);
  File('$dbDir/standalone.aifina').writeAsBytesSync(const <int>[1, 2, 3]);
  File('$dbDir/standalone.aifina.keystore').writeAsBytesSync(const <int>[4, 5, 6]);
  return dbDir;
}

void main() {
  testWidgets('F11: open demo from working base, create invoice, reread, reject external send, reset, and return unchanged', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_flow_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal');
    final store = _TestLocalStore();
    final demo = _TestDemoGateway();

    await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store, demoGateway: demo)));
    await t.pumpAndSettle();

    // Unlock working base first.
    await t.tap(find.byKey(const ValueKey('local_continue_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('open_demo_from_work_btn')), findsOneWidget);
    expect(File('$dbDir/active-org').readAsStringSync(), _workingOrg);

    // Enter demo from active working base.
    await t.tap(find.byKey(const ValueKey('open_demo_from_work_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_mode_banner')), findsOneWidget);
    expect(find.textContaining('ДЕМО-РЕЖИМ'), findsOneWidget);
    expect(find.textContaining('Внешняя отправка недоступна'), findsOneWidget);
    expect(find.textContaining(_workingOrg), findsOneWidget);
    expect(find.textContaining('Учебных записей: 0'), findsOneWidget);
    expect(File('$dbDir/active-org').readAsStringSync(), _workingOrg);

    // Create one demo invoice and verify re-read shows 1 record.
    await t.tap(find.byKey(const ValueKey('demo_create_invoice_btn')));
    await t.pumpAndSettle();
    expect(demo.invoiceKeys.length, 1);
    expect(find.textContaining('Учебных записей: 1'), findsOneWidget);
    expect(find.textContaining('doc_01JDEMOENTRY0000000000001'), findsOneWidget);

    // Explicit re-read keeps the single demo record.
    final readsBefore = demo.readCalls;
    await t.tap(find.byKey(const ValueKey('demo_reread_state_btn')));
    await t.pumpAndSettle();
    expect(demo.readCalls, greaterThan(readsBefore));
    expect(find.textContaining('Учебных записей: 1'), findsOneWidget);

    // Attempt external action -> rejected with 403 and zero external effects.
    await t.tap(find.byKey(const ValueKey('demo_external_action_btn')));
    await t.pumpAndSettle();
    expect(demo.externalCalls, 1);
    expect(find.textContaining('403 aifina.onboarding.demo_restricted'), findsOneWidget);
    expect(find.textContaining('эффектов: 0'), findsWidgets);

    // Reset demo -> archived badge shown, invoice creation disabled.
    await t.tap(find.byKey(const ValueKey('demo_reset_btn')));
    await t.pumpAndSettle();
    expect(demo.resetCalls, 1);
    expect(find.byKey(const ValueKey('demo_archived_badge')), findsOneWidget);
    final invoiceBtn = t.widget<AfButton>(find.byKey(const ValueKey('demo_create_invoice_btn')));
    expect(invoiceBtn.onPressed, isNull);

    // Return to working base -> pointer, docs, and balance remain unchanged.
    await t.tap(find.byKey(const ValueKey('demo_exit_to_work_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_mode_banner')), findsNothing);
    expect(find.byKey(const ValueKey('open_demo_from_work_btn')), findsOneWidget);
    expect(File('$dbDir/active-org').readAsStringSync(), _workingOrg);
    expect(store.workingDocs, 3);
    expect(store.workingBalanceMinor, 450000);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: real-data collision withdraws demo and returns to working base', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_collision_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal');
    final store = _TestLocalStore();
    final demo = _TestDemoGateway(
      invoiceError: const ProblemDetails(
        type: 'urn:aifina:problem:onboarding:demo_scope_collision',
        code: 'aifina.onboarding.demo_scope_collision',
        status: 409,
        title: 'Demo scope collision',
        detail: 'demo state shares database with real organization state',
      ),
    );

    await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store, demoGateway: demo)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_mode_banner')), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('demo_create_invoice_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_mode_banner')), findsNothing);
    expect(find.byKey(const ValueKey('demo_withdrawn_notice')), findsOneWidget);
    // Demo entry withdrawn from unlock screen.
    expect(find.byKey(const ValueKey('open_demo_from_unlock_btn')), findsNothing);
    expect(File('$dbDir/active-org').readAsStringSync(), _workingOrg);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: legacy bridge response fails closed with demo marking and external send disabled', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_legacy_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal');
    final demo = _TestDemoGateway(legacyState: true);

    await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: _TestLocalStore(), demoGateway: demo)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('demo_mode_label')), findsOneWidget);
    expect(find.byKey(const ValueKey('demo_external_unavailable_badge')), findsOneWidget);
    expect(find.byKey(const ValueKey('demo_legacy_notice')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: unknown invoice outcome survives resize and retries with the same idempotency key', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_retry_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal');
    final demo = _TestDemoGateway(invoiceError: TimeoutException('lost reply'));

    await t.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => t.binding.setSurfaceSize(null));

    await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: _TestLocalStore(), demoGateway: demo)));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();

    await t.tap(find.byKey(const ValueKey('demo_create_invoice_btn')));
    await t.pumpAndSettle();
    expect(demo.invoiceKeys.length, 1);
    final firstKey = demo.invoiceKeys.first;
    expect(find.byKey(const ValueKey('demo_invoice_unknown_notice')), findsOneWidget);
    expect(t.widget<AfButton>(find.byKey(const ValueKey('demo_create_invoice_btn'))).onPressed, isNull);

    // Resize must preserve pending key and unknown-outcome state (stored in _Launch, not child widget).
    await t.binding.setSurfaceSize(const Size(820, 700));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_invoice_unknown_notice')), findsOneWidget);
    expect(find.textContaining(firstKey), findsWidgets);

    // Re-read confirms zero records -> enables same-key retry.
    await t.tap(find.byKey(const ValueKey('demo_reread_state_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_retry_invoice_btn')), findsOneWidget);

    demo.invoiceError = null;
    await t.tap(find.byKey(const ValueKey('demo_retry_invoice_btn')));
    await t.pumpAndSettle();
    expect(demo.invoiceKeys, <String>[firstKey, firstKey]);
    expect(find.textContaining('Учебных записей: 1'), findsOneWidget);
    expect(find.byKey(const ValueKey('demo_invoice_unknown_notice')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: non-demo onboarding.state and unexpected external success both withdraw demo', (t) async {
    final root1 = Directory.systemTemp.createTempSync('demo_f11_non_demo_');
    addTearDown(() => root1.deleteSync(recursive: true));
    final db1 = _seedWorkingBase(root1);
    final demo1 = _TestDemoGateway(
      stateOverride: const <String, Object?>{'branch': 'company', 'isDemo': false},
    );
    await t.pumpWidget(
      AfAppRoot(
        home: AppLaunchGate(
          config: AifinaLaunchConfig(appDataDir: db1, authoritySealDir: '${root1.path}/seal'),
          localStore: _TestLocalStore(),
          demoGateway: demo1,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_withdrawn_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('demo_mode_banner')), findsNothing);

    final root2 = Directory.systemTemp.createTempSync('demo_f11_ext_leak_');
    addTearDown(() => root2.deleteSync(recursive: true));
    final db2 = _seedWorkingBase(root2);
    final demo2 = _TestDemoGateway(externalResult: const <String, Object?>{'status': 'sent'});
    await t.pumpWidget(
      AfAppRoot(
        key: UniqueKey(),
        home: AppLaunchGate(
          config: AifinaLaunchConfig(appDataDir: db2, authoritySealDir: '${root2.path}/seal'),
          localStore: _TestLocalStore(),
          demoGateway: demo2,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('demo_external_action_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_withdrawn_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('open_demo_from_unlock_btn')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: late reread response after exiting demo is ignored', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_stale_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final demo = _TestDemoGateway();

    await t.pumpWidget(
      AfAppRoot(
        home: AppLaunchGate(
          config: AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal'),
          localStore: _TestLocalStore(),
          demoGateway: demo,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();

    final staleRead = Completer<PersonaJson>();
    demo.pendingRead = staleRead;
    await t.tap(find.byKey(const ValueKey('demo_reread_state_btn')));
    await t.pump();

    // Exit before stale read completes.
    await t.tap(find.byKey(const ValueKey('demo_exit_to_work_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('open_demo_from_unlock_btn')), findsOneWidget);

    // Late collision payload must NOT corrupt or withdraw the working base after exit.
    staleRead.complete(const <String, Object?>{'branch': 'company', 'isDemo': false});
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_withdrawn_notice')), findsNothing);
    expect(find.byKey(const ValueKey('open_demo_from_unlock_btn')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('F11: collision on start and archived invoice error both fail safely', (t) async {
    final root = Directory.systemTemp.createTempSync('demo_f11_start_col_');
    addTearDown(() => root.deleteSync(recursive: true));
    final dbDir = _seedWorkingBase(root);
    final store = _TestLocalStore(
      createError: const ProblemDetails(
        type: 'urn:aifina:problem:onboarding:demo_scope_collision',
        code: 'aifina.onboarding.demo_scope_collision',
        status: 409,
        title: 'Collision',
        detail: 'cannot start demo inside a database with existing organizations',
      ),
    );
    await t.pumpWidget(
      AfAppRoot(
        home: AppLaunchGate(
          config: AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${root.path}/seal'),
          localStore: store,
          demoGateway: _TestDemoGateway(),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('open_demo_from_unlock_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('demo_withdrawn_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('open_demo_from_unlock_btn')), findsNothing);
    expect(File('$dbDir/active-org').readAsStringSync(), _workingOrg);
    expect(t.takeException(), isNull);
  });
}
