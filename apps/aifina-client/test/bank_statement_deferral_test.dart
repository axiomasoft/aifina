import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

final class _NoopTransport implements AifinaTransport {
  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async => throw UnimplementedError();
  @override
  Future<void> dispose() async {}
  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async => throw UnimplementedError();
  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async => throw UnimplementedError();
  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async => throw UnimplementedError();
  @override
  Future<void> resumeStorage() async {}
  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async => null;
  @override
  Future<ShutdownReport?> suspendStorage() async => null;
  @override
  Stream<IntentEvent> watchIntents() => const Stream<IntentEvent>.empty();
}

final class _FakePersona implements PersonaTransport {
  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async => <String, Object?>{
        'orgId': _orgA,
        'active': const <String, Object?>{
          'role': 'owner',
          'screenKey': 'studio.owner_cockpit',
          'title': 'Руководитель',
          'navSections': <String>['cockpit', 'statements'],
          'rowHeightPx': 40,
        },
        'destinations': const <Object?>[
          <String, Object?>{
            'role': 'owner',
            'screenKey': 'studio.owner_cockpit',
            'title': 'Руководитель',
            'navSections': <String>['cockpit', 'statements'],
            'rowHeightPx': 40,
          },
          <String, Object?>{
            'role': 'bank_treasury_operator',
            'screenKey': 'studio.bank_workbench',
            'title': 'Оператор банка',
            'navSections': <String>['statements'],
            'rowHeightPx': 36,
          },
        ],
      };

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};
}

BootstrappedAifinaClient _sessionFor(String orgId) => BootstrappedAifinaClient(
      orgId: orgId,
      transport: _NoopTransport(),
      personaTransport: _FakePersona(),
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

final class _CompanyStore implements LocalStoreAdapter {
  _CompanyStore({required this.orgId, required this.branch});
  final String orgId;
  final String branch;

  @override
  Future<BootstrappedAifinaClient> openExisting({
    required AifinaLaunchConfig config,
    required String orgId,
    required KeystoreUnlockCredential credential,
  }) async =>
      _sessionFor(orgId);

  @override
  Future<({BootstrappedAifinaClient session, String recoveryMnemonic24Words, PersonaJson profile})> createNew({
    required AifinaLaunchConfig config,
    required String orgId,
    required String branch,
    required String masterPassword,
  }) async =>
      (
        session: _sessionFor(orgId),
        recoveryMnemonic24Words: 'alpha beta gamma',
        profile: <String, Object?>{'regimes': <String>['ОСНО'], 'regimeVersion': 'v1'},
      );

  @override
  Future<PersonaJson> readOnboardingState(BootstrappedAifinaClient session, String orgId) async => <String, Object?>{
        'orgId': orgId,
        'branch': branch,
        'persona': 'owner',
        'name': 'ООО «Альфа»',
        'taxId': '7707083893',
        'regime': 'ОСНО',
        'regimeVersion': 'v1',
        'confirmed': true,
        'confirmedRegime': 'ОСНО',
        'confirmedAt': 1700000000000,
        'confirmedBy': 'usr_owner',
        'entryCount': 0,
        'hasFinancialData': false,
        'nextTask': 'bank_statement_import',
      };

  @override
  Future<PersonaJson> loadOnboardingProfile(BootstrappedAifinaClient session) async => <String, Object?>{
        'regimes': <String>['ОСНО'],
        'regimeVersion': 'v1',
      };

  @override
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    PersonaJson payload,
    String cmdId,
  ) async {}
}

File _statementFile(String dir, String orgId) {
  final bytes = utf8.encode(orgId);
  final hex = bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
  return File('$dir/statement-step-$hex.json');
}

void main() {
  test('StatementStepState validates org scope, legacy shape, and rejects secrets', () {
    final legacy = StatementStepState.tryParse(
      jsonEncode(<String, Object?>{'status': 'deferred', 'selectedAccountId': 'acc_51'}),
      expectedOrgId: _orgA,
    );
    expect(legacy, isNotNull);
    expect(legacy!.status, 'deferred');
    expect(legacy.selectedAccountId, 'acc_51');
    expect(legacy.isUploaded, isFalse);

    expect(
      StatementStepState.tryParse(
        jsonEncode(<String, Object?>{'schemaVersion': 1, 'orgId': _orgB, 'status': 'deferred'}),
        expectedOrgId: _orgA,
      ),
      isNull,
    );
    expect(
      StatementStepState.tryParse(
        jsonEncode(<String, Object?>{'schemaVersion': 1, 'orgId': _orgA, 'accessToken': 'secret'}),
        expectedOrgId: _orgA,
      ),
      isNull,
    );
    expect(
      StatementStepState.tryParse(
        jsonEncode(<String, Object?>{'schemaVersion': 1, 'orgId': _orgA, 'fileBytes': 'raw'}),
        expectedOrgId: _orgA,
      ),
      isNull,
    );
    expect(StatementStepState.tryParse('{broken', expectedOrgId: _orgA), isNull);
  });

  testWidgets('F14: owner without permission defers keeping role & naming responsible; authorized returns from menu, selects account, cancels file picker with zero uploads', (t) async {
    final dir = Directory.systemTemp.createTempSync('a13_f14_');
    addTearDown(() => dir.deleteSync(recursive: true));
    final dbDir = '${dir.path}/db';
    Directory(dbDir).createSync(recursive: true);
    File('$dbDir/active-org').writeAsStringSync(_orgA);
    File('$dbDir/standalone.aifina').writeAsBytesSync(const <int>[1]);
    File('$dbDir/standalone.aifina.keystore').writeAsBytesSync(const <int>[1]);

    bool authorized = false;
    int uploadCalls = 0;
    String? nextPickedFile;
    int accessCalls = 0;
    bool throw503 = false;
    bool throw403 = false;
    bool throwUploadError = false;

    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${dir.path}/seal');
    final store = _CompanyStore(orgId: _orgA, branch: 'company');

    await t.pumpWidget(
      AfAppRoot(
        home: AppLaunchGate(
          config: config,
          localStore: store,
          statementAccessLoader: (session, orgId, role) async {
            accessCalls++;
            if (throw503) {
              throw const ProblemDetails(
                type: 'urn:aifina:problem:service_unavailable',
                code: 'aifina.service.unavailable',
                status: 503,
                title: 'Unavailable',
                detail: 'Bank service unavailable',
              );
            }
            if (throw403) {
              throw const ProblemDetails(
                type: 'urn:aifina:problem:authz:forbidden',
                code: 'aifina.authz.access_denied',
                status: 403,
                title: 'Forbidden',
                detail: 'Missing bank.statement.import_match',
                hint: 'Анна Соколова (главбух)',
              );
            }
            if (!authorized) {
              return const StatementAccessState(
                canImport: false,
                responsibleLabel: 'Анна Соколова (главбух)',
              );
            }
            return const StatementAccessState(
              canImport: true,
              responsibleLabel: 'Анна Соколова (главбух)',
              accounts: <StatementAccountOption>[
                StatementAccountOption(id: 'acc_51', label: 'Р/с 40702…0051 (Основной)'),
                StatementAccountOption(id: 'acc_52', label: 'Р/с 40702…0052 (Резервный)'),
              ],
            );
          },
          statementFilePicker: (account) async => nextPickedFile,
          onStatementSelected: (account, path) async {
            uploadCalls++;
            if (throwUploadError) {
              throw const ProblemDetails(
                type: 'urn:aifina:problem:service_unavailable',
                code: 'aifina.service.unavailable',
                status: 503,
                title: 'Unavailable',
                detail: 'Upload interrupted',
              );
            }
          },
        ),
      ),
    );
    await t.pumpAndSettle();

    // Unlock existing company into workspace (where menu return banner appears).
    await t.tap(find.text('Продолжить'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_menu_return_banner')), findsOneWidget);

    // 1. Owner opens statement step without bank.statement.import_match.
    await t.tap(find.byKey(const ValueKey('statement_return_from_menu_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_no_permission_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('statement_responsible_label')), findsOneWidget);
    expect(find.textContaining('Анна Соколова (главбух)'), findsWidgets);
    expect(find.text('Текущая роль: owner'), findsOneWidget);
    expect(find.byKey(const ValueKey('statement_pick_file_btn')), findsNothing);
    expect(uploadCalls, 0);

    // Defer step -> enters workspace with return banner and deferred status on disk.
    await t.tap(find.byKey(const ValueKey('statement_defer_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_menu_return_banner')), findsOneWidget);
    expect(find.textContaining('Выписка отложена'), findsOneWidget);
    final deferredRaw = _statementFile(dbDir, _orgA).readAsStringSync();
    expect(StatementStepState.tryParse(deferredRaw, expectedOrgId: _orgA)?.status, 'deferred');

    // 2. Authorized employee returns via menu -> sees accounts, selects acc_51, cancels file picker.
    authorized = true;
    await t.tap(find.byKey(const ValueKey('statement_return_from_menu_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_account_acc_51')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('statement_account_acc_51')));
    await t.pumpAndSettle();

    nextPickedFile = null; // Cancelled!
    await t.tap(find.byKey(const ValueKey('statement_pick_file_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Выбор файла отменён'), findsOneWidget);
    expect(find.byKey(const ValueKey('statement_uploaded_badge')), findsNothing);
    expect(uploadCalls, 0);
    final afterCancel = StatementStepState.tryParse(_statementFile(dbDir, _orgA).readAsStringSync(), expectedOrgId: _orgA);
    expect(afterCancel?.status, 'account_selected');
    expect(afterCancel?.selectedAccountId, 'acc_51');

    // 3. Defer and return from menu again -> acc_51 choice is preserved!
    await t.tap(find.byKey(const ValueKey('statement_defer_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('statement_return_from_menu_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Возврат к выбранному счёту: Р/с 40702…0051 (Основной)'), findsOneWidget);

    // 4. Negative: 503 on access re-check keeps step open with retry button and no false upload.
    throw503 = true;
    await t.tap(find.byKey(const ValueKey('statement_defer_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('statement_return_from_menu_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_unavailable_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('statement_retry_access_btn')), findsOneWidget);

    // 5. Negative: 403 on retry preserves role & responsible label.
    throw503 = false;
    throw403 = true;
    await t.tap(find.byKey(const ValueKey('statement_retry_access_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('statement_no_permission_notice')), findsOneWidget);
    expect(find.text('Текущая роль: owner'), findsOneWidget);
    expect(find.textContaining('Анна Соколова (главбух)'), findsWidgets);

    // 6. Negative: upload interrupted (503) leaves step open without uploaded badge.
    throw403 = false;
    throwUploadError = true;
    nextPickedFile = '/tmp/sample.txt';
    await t.tap(find.byKey(const ValueKey('statement_defer_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('statement_return_from_menu_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('statement_pick_file_btn')));
    await t.pumpAndSettle();
    expect(uploadCalls, 1);
    expect(find.byKey(const ValueKey('statement_uploaded_badge')), findsNothing);
    expect(find.textContaining('Импорт выписки не выполнен (503)'), findsOneWidget);

    // 7. Successful upload marks uploaded and clears menu return banner after entering workspace.
    throwUploadError = false;
    await t.tap(find.byKey(const ValueKey('statement_pick_file_btn')));
    await t.pumpAndSettle();
    expect(uploadCalls, 2);
    expect(find.byKey(const ValueKey('statement_uploaded_badge')), findsOneWidget);
    expect(StatementStepState.tryParse(_statementFile(dbDir, _orgA).readAsStringSync(), expectedOrgId: _orgA)?.isUploaded, isTrue);
    expect(accessCalls, greaterThanOrEqualTo(5));
  });

  testWidgets('Joint A15a+A13: migration branch disables workspace transition until reconciliation and profile decision', (t) async {
    final dir = Directory.systemTemp.createTempSync('a15a_a13_gate_');
    addTearDown(() => dir.deleteSync(recursive: true));
    final dbDir = '${dir.path}/db';
    Directory(dbDir).createSync(recursive: true);
    File('$dbDir/active-org').writeAsStringSync(_orgA);
    File('$dbDir/standalone.aifina').writeAsBytesSync(const <int>[1]);
    File('$dbDir/standalone.aifina.keystore').writeAsBytesSync(const <int>[1]);
    final config = AifinaLaunchConfig(appDataDir: dbDir, authoritySealDir: '${dir.path}/seal');
    final store = _CompanyStore(orgId: _orgA, branch: 'migration');

    await t.pumpWidget(
      AfAppRoot(home: AppLaunchGate(config: config, localStore: store)),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Продолжить'));
    await t.pumpAndSettle();

    final enterBtn = t.widget<AfButton>(find.byKey(const ValueKey('migration_enter_workspace_btn')));
    expect(enterBtn.onPressed, isNull);
    expect(find.byKey(const ValueKey('migration_gate_blocked_notice')), findsOneWidget);
  });
}
