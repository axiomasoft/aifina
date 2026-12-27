import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _pendingCmd = 'cmd_01J00000000000000000000010';

final class _FakeLocalTransport implements AifinaTransport {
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
          'navSections': <String>['cockpit'],
          'rowHeightPx': 40,
        },
        'destinations': const <Object?>[
          <String, Object?>{
            'role': 'owner',
            'screenKey': 'studio.owner_cockpit',
            'title': 'Руководитель',
            'navSections': <String>['cockpit'],
            'rowHeightPx': 40,
          },
          <String, Object?>{
            'role': 'chief_accountant',
            'screenKey': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
            'navSections': <String>['ledger'],
            'rowHeightPx': 36,
          },
        ],
      };

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};
}

BootstrappedAifinaClient _sessionFor(String orgId) => BootstrappedAifinaClient(
      orgId: orgId,
      transport: _FakeLocalTransport(),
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

final class _FakeLocalStore implements LocalStoreAdapter {
  _FakeLocalStore({
    this.onboardingState = const <String, Object?>{},
    this.openProblem,
  });

  PersonaJson onboardingState;
  ProblemDetails? openProblem;
  int openCalls = 0;
  int createCalls = 0;
  int submitCalls = 0;
  String? lastOpenedDir;
  String? lastOpenedOrg;
  String? lastSubmittedCmdId;
  PersonaJson? lastSubmittedPayload;

  @override
  Future<BootstrappedAifinaClient> openExisting({
    required AifinaLaunchConfig config,
    required String orgId,
    required KeystoreUnlockCredential credential,
  }) async {
    openCalls++;
    lastOpenedDir = config.appDataDir;
    lastOpenedOrg = orgId;
    if (openProblem != null) {
      return BootstrappedAifinaClient(unlockProblem: openProblem);
    }
    return _sessionFor(orgId);
  }

  @override
  Future<({BootstrappedAifinaClient session, String recoveryMnemonic24Words, PersonaJson profile})> createNew({
    required AifinaLaunchConfig config,
    required String orgId,
    required String branch,
    required String masterPassword,
  }) async {
    createCalls++;
    return (
      session: _sessionFor(orgId),
      recoveryMnemonic24Words: 'word1 word2',
      profile: const <String, Object?>{'regimes': <String>['ОСНО', 'УСН']},
    );
  }

  @override
  Future<PersonaJson> readOnboardingState(BootstrappedAifinaClient session, String orgId) async =>
      onboardingState;

  @override
  Future<PersonaJson> loadOnboardingProfile(BootstrappedAifinaClient session) async =>
      const <String, Object?>{'regimes': <String>['ОСНО', 'УСН']};

  @override
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    PersonaJson payload,
    String cmdId,
  ) async {
    submitCalls++;
    lastSubmittedCmdId = cmdId;
    lastSubmittedPayload = payload;
  }
}

void _seedStoreFiles(String dir, {String? pointerContent, LocalOnboardingDraft? draft}) {
  Directory(dir).createSync(recursive: true);
  File('$dir/standalone.aifina').writeAsStringSync('stub-encrypted-db', flush: true);
  File('$dir/standalone.aifina.keystore').writeAsStringSync('stub-keystore', flush: true);
  if (pointerContent != null) {
    File('$dir/active-org').writeAsStringSync(pointerContent, flush: true);
  }
  if (draft != null) {
    File('$dir/onboarding-draft.json').writeAsStringSync(jsonEncode(draft.toJson()), flush: true);
  }
}

void main() {
  testWidgets(
    'F10 stop 1: missing active-org with existing store blocks overwrite, rejects failed unlock, then repairs pointer atomically',
    (t) async {
      final root = Directory.systemTemp.createTempSync('local_f10_stop1');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStoreFiles(
        appDir,
        draft: const LocalOnboardingDraft(
          orgId: _orgA,
          branch: 'company',
          persona: 'chief_accountant',
          taxId: '7707083893',
          name: 'ООО «Север»',
          regime: 'ОСНО',
        ),
      );
      // Even if a team binding exists, local DB recovery takes priority (zero auto cloud login).
      File('$appDir/team-binding.json').writeAsStringSync(
        jsonEncode(
          const TeamTargetRef(
            serverOrigin: 'https://team.aifina.example',
            orgId: _orgB,
            orgLabel: 'Облако',
            role: 'owner',
            screenKey: 'ledger.manual_memo',
          ).toJson(),
        ),
        flush: true,
      );

      final store = _FakeLocalStore(
        openProblem: const ProblemDetails(
          type: 'urn:aifina:problem:auth:unlock',
          code: 'aifina.auth.keystore_unlock_failed',
          status: 401,
          title: 'Bad password',
          detail: 'Wrong password.',
        ),
      );
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store)));
      await t.pumpAndSettle();

      expect(find.text('Обнаружено хранилище без указателя'), findsOneWidget);
      expect(find.text('Пересоздание поверх существующей базы запрещено.'), findsOneWidget);
      expect(find.textContaining(appDir), findsWidgets);
      expect(find.text('Начать с компанией'), findsNothing);
      expect(find.byKey(const ValueKey('team_resume_btn')), findsNothing);

      // Failed unlock must NOT write active-org or create a second company.
      await t.tap(find.byKey(const ValueKey('local_recovery_open_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('aifina.auth.keystore_unlock_failed'), findsOneWidget);
      expect(File('$appDir/active-org').existsSync(), isFalse);
      expect(store.createCalls, 0);

      // Successful unlock repairs active-org and restores single draft (confirmed stays false!).
      store.openProblem = null;
      await t.tap(find.byKey(const ValueKey('local_recovery_open_btn')));
      await t.pumpAndSettle();
      expect(File('$appDir/active-org').readAsStringSync(), _orgA);
      expect(store.createCalls, 0);
      expect(find.byKey(const ValueKey('local_draft_notice')), findsOneWidget);
      expect(find.text('Создать компанию'), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F10 stop 2 & 3: valid pointer with incomplete setup resumes single draft, reuses pendingCmdId, and removes draft on success',
    (t) async {
      final root = Directory.systemTemp.createTempSync('local_f10_stop2');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStoreFiles(
        appDir,
        pointerContent: '$_orgA\n', // legacy trailing newline must pass
        draft: const LocalOnboardingDraft(
          orgId: _orgA,
          branch: 'company',
          persona: 'owner',
          taxId: '7707083893',
          name: 'ООО «Маяк»',
          regime: 'УСН',
          pendingCmdId: _pendingCmd,
        ),
      );

      final store = _FakeLocalStore(onboardingState: const <String, Object?>{});
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store)));
      await t.pumpAndSettle();

      // Explicitly distinguishes setup continuation from plain unlock.
      expect(find.text('Продолжить настройку локальной базы'), findsOneWidget);
      expect(find.textContaining(appDir), findsOneWidget);
      expect(find.textContaining(_orgA), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('local_continue_btn')));
      await t.pumpAndSettle();
      expect(store.createCalls, 0);
      expect(find.textContaining('Подтвердите налоговый режим'), findsOneWidget);
      expect(find.text('Создать компанию'), findsNothing);

      // Re-confirm tax regime and submit -> MUST reuse _pendingCmd and delete draft!
      final sign = find.text('Подтверждаю налоговый режим');
      await t.ensureVisible(sign);
      await t.tap(sign);
      await t.pumpAndSettle();
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();
      expect(store.submitCalls, 1);
      expect(store.lastSubmittedCmdId, _pendingCmd);
      expect(store.lastSubmittedPayload?['name'], 'ООО «Маяк»');
      expect(File('$appDir/onboarding-draft.json').existsSync(), isFalse);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F10 missing draft lists unsaved fields, corrupt pointer blocks overwrite, and switching to another local DB works cleanly',
    (t) async {
      final root = Directory.systemTemp.createTempSync('local_f10_switch');
      addTearDown(() => root.deleteSync(recursive: true));
      final origDir = '${root.path}/orig';
      final altDir = '${root.path}/alt';
      _seedStoreFiles(origDir, pointerContent: 'not-a-valid-ulid');
      _seedStoreFiles(altDir, pointerContent: _orgB);

      final store = _FakeLocalStore(
        onboardingState: const <String, Object?>{'persona': 'chief_accountant', 'branch': 'company'},
      );
      final config = AifinaLaunchConfig(appDataDir: origDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store)));
      await t.pumpAndSettle();

      // Corrupt pointer triggers recovery mode without overwrite option.
      expect(find.text('Повреждён указатель локальной базы'), findsOneWidget);
      expect(find.text('Пересоздание поверх существующей базы запрещено.'), findsOneWidget);
      expect(find.text('Начать с компанией'), findsNothing);

      // Rejects invalid orgId during recovery.
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('local_recovery_org_field')), matching: find.byType(EditableText)),
        'bad_org',
      );
      await t.tap(find.byKey(const ValueKey('local_recovery_open_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('org_...'), findsWidgets);
      expect(store.openCalls, 0);

      // Switch to another verified database directory -> opens org B without altering orig pointer!
      await t.enterText(
        find.descendant(of: find.byKey(const ValueKey('local_alt_dir_field')), matching: find.byType(EditableText)),
        altDir,
      );
      await t.tap(find.byKey(const ValueKey('local_check_dir_btn')));
      await t.pumpAndSettle();
      expect(find.text('Разблокировка локальной базы'), findsOneWidget);
      expect(find.textContaining(altDir), findsWidgets);
      expect(find.textContaining(_orgB), findsWidgets);

      await t.tap(find.byKey(const ValueKey('local_continue_btn')));
      await t.pumpAndSettle();
      expect(store.lastOpenedDir, altDir);
      expect(store.lastOpenedOrg, _orgB);
      expect(File('$origDir/active-org').readAsStringSync(), 'not-a-valid-ulid');
      expect(find.byType(AifinaApp), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'F10 missing draft & legacy onboarding.state compatibility without crash',
    (t) async {
      final root = Directory.systemTemp.createTempSync('local_f10_legacy');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStoreFiles(appDir, pointerContent: _orgA);

      final store = _FakeLocalStore(onboardingState: const <String, Object?>{'branch': 'company'});
      final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '${root.path}/seal');

      await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store)));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('local_continue_btn')));
      await t.pumpAndSettle();

      // Missing persona in legacy/incomplete state falls back to setup with explicit unsaved-fields notice.
      expect(find.byKey(const ValueKey('local_draft_notice')), findsOneWidget);
      expect(find.textContaining('ИНН, название, налоговый режим'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  test('LocalStoreInspection classifies states and LocalOnboardingDraft rejects secrets', () {
    final root = Directory.systemTemp.createTempSync('local_inspect');
    addTearDown(() => root.deleteSync(recursive: true));

    expect(LocalStoreInspection.inspect('${root.path}/empty').status, LocalStoreStatus.empty);

    final missingFiles = '${root.path}/missing_files';
    Directory(missingFiles).createSync();
    File('$missingFiles/active-org').writeAsStringSync(_orgA);
    expect(LocalStoreInspection.inspect(missingFiles).status, LocalStoreStatus.missingStoreFiles);

    final corrupt = '${root.path}/corrupt';
    _seedStoreFiles(corrupt, pointerContent: '');
    expect(LocalStoreInspection.inspect(corrupt).status, LocalStoreStatus.corruptPointer);

    expect(
      LocalOnboardingDraft.tryParse(
        jsonEncode(<String, Object?>{
          'schemaVersion': 1,
          'orgId': _orgA,
          'branch': 'company',
          'masterPassword': 'must-reject-secret',
        }),
      ),
      isNull,
    );
    expect(
      LocalOnboardingDraft.tryParse(
        jsonEncode(<String, Object?>{
          'schemaVersion': 1,
          'orgId': _orgA,
          'branch': 'company',
          'recoveryMnemonic24Words': 'must-reject-secret',
        }),
      ),
      isNull,
    );
    final valid = LocalOnboardingDraft.tryParse(
      jsonEncode(<String, Object?>{
        'schemaVersion': 1,
        'orgId': _orgA,
        'branch': 'company',
        'taxId': '7707083893',
      }),
    );
    expect(valid, isNotNull);
    expect(valid!.missingCompanyFields, <String>['Название', 'Налоговый режим']);
  });
}
