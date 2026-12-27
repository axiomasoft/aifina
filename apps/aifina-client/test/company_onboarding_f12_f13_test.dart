import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _actorA = 'usr_01J0000000000000000000000A';
const _ver1 = 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const _ver2 = 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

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

final class _CompanyLocalStore implements LocalStoreAdapter {
  _CompanyLocalStore({
    PersonaJson? profile,
    this.onboardingState = const <String, Object?>{},
  }) : profile = profile ??
            <String, Object?>{
              'regimes': <String>['ОСНО', 'УСН', 'АУСН'],
              'regimeVersion': _ver1,
            };

  PersonaJson profile;
  PersonaJson onboardingState;
  int readCalls = 0;
  int profileCalls = 0;
  int submitCalls = 0;
  final List<String> submittedCmdIds = <String>[];
  final List<PersonaJson> submittedPayloads = <PersonaJson>[];
  Future<void> Function(String orgId, PersonaJson payload, String cmdId)? onSubmit;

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
        recoveryMnemonic24Words: 'word1 word2',
        profile: profile,
      );

  @override
  Future<PersonaJson> readOnboardingState(BootstrappedAifinaClient session, String orgId) async {
    readCalls++;
    return onboardingState;
  }

  @override
  Future<PersonaJson> loadOnboardingProfile(BootstrappedAifinaClient session) async {
    profileCalls++;
    return profile;
  }

  @override
  Future<void> submitOnboardingStart(
    BootstrappedAifinaClient session,
    String orgId,
    PersonaJson payload,
    String cmdId,
  ) async {
    submitCalls++;
    submittedCmdIds.add(cmdId);
    submittedPayloads.add(Map<String, Object?>.from(payload));
    if (onSubmit != null) {
      await onSubmit!(orgId, payload, cmdId);
      return;
    }
    onboardingState = _committedSnapshot(orgId: orgId, payload: payload, cmdId: cmdId);
  }
}

PersonaJson _committedSnapshot({
  required String orgId,
  required PersonaJson payload,
  required String cmdId,
  String? overrideName,
  String? overrideRegime,
  String nameSource = 'manual',
}) =>
    <String, Object?>{
      'onboardingId': 'onb_01J00000000000000000000001',
      'orgId': orgId,
      'persona': payload['persona'] ?? 'owner',
      'branch': 'company',
      'name': overrideName ?? payload['name'],
      'nameSource': nameSource,
      'taxId': payload['taxId'],
      'regime': overrideRegime ?? payload['regime'],
      'regimeVersion': payload['regimeVersion'] ?? _ver1,
      'currentRegimeVersion': payload['regimeVersion'] ?? _ver1,
      'confirmed': payload['confirmed'] == true,
      'confirmedRegime': overrideRegime ?? payload['confirmedRegime'] ?? payload['regime'],
      'confirmedAt': 1767000000000,
      'confirmedBy': _actorA,
      'creationKey': cmdId,
      'pending': payload['enriched'] != true,
      'hasFinancialData': false,
      'entryCount': 0,
      'nextTask': 'bank_statement_import',
    };

void _seedStore(String dir, {LocalOnboardingDraft? draft}) {
  Directory(dir).createSync(recursive: true);
  File('$dir/standalone.aifina').writeAsStringSync('stub-encrypted-db', flush: true);
  File('$dir/standalone.aifina.keystore').writeAsStringSync('stub-keystore', flush: true);
  File('$dir/active-org').writeAsStringSync(_orgA, flush: true);
  if (draft != null) {
    File('$dir/onboarding-draft.json').writeAsStringSync(jsonEncode(draft.toJson()), flush: true);
  }
}

Finder _editableInside(String key) => find.descendant(
      of: find.byKey(ValueKey(key)),
      matching: find.byType(EditableText),
    );

Future<void> _openCompanySetup(WidgetTester t, String appDir, _CompanyLocalStore store, {Future<String?> Function(String)? lookup}) async {
  final config = AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '$appDir/seal');
  await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config, localStore: store, lookup: lookup)));
  await t.pumpAndSettle();
  await t.tap(find.byKey(const ValueKey('local_continue_btn')));
  await t.pumpAndSettle();
}

void main() {
  testWidgets(
    'A12a/F12: distinct lookup failure reasons, manual source badge, and suggested name confirmation',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12a_reasons');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();

      // 1. No provider configured (`lookup == null`).
      await _openCompanySetup(t, appDir, store, lookup: null);
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.enterText(_editableInside('company_name_field'), 'Лён');
      await t.pumpAndSettle();
      expect(find.textContaining('введено вручную'), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Автозаполнение не подключено'), findsOneWidget);
      expect(find.textContaining('Администратор'), findsOneWidget);
      expect(find.textContaining('not_configured'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 2. Offline (`SocketException`).
      Future<String?> Function(String) mode = (_) async => throw const SocketException('network down');
      await t.pumpWidget(
        AfAppRoot(
          home: AppLaunchGate(
            config: AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '$appDir/seal'),
            localStore: store,
            lookup: (inn) => mode(inn),
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Нет связи со справочником'), findsOneWidget);
      expect(find.textContaining('offline'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 3. Timeout must NOT claim offline.
      mode = (_) async => throw TimeoutException('slow');
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('не подтверждает отсутствие сети'), findsOneWidget);
      expect(find.textContaining('timeout'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 4. Rate limit (429).
      mode = (_) async => throw const ProblemDetails(
            type: 'urn:aifina:problem:lookup:rate_limit',
            code: 'aifina.lookup.rate_limited',
            status: 429,
            title: 'Too many requests',
            detail: 'Rate limit exceeded',
            hint: 'Повторите через 60 секунд.',
          );
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Превышен лимит запросов'), findsOneWidget);
      expect(find.textContaining('Повторите через 60 секунд'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 5. Provider error (502) keeps text and shows reference traceId.
      mode = (_) async => throw const ProblemDetails(
            type: 'urn:aifina:problem:lookup:upstream',
            code: 'aifina.lookup.upstream_error',
            status: 502,
            title: 'Upstream failure',
            detail: 'Bad gateway',
            traceId: 'req-ref-42',
          );
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Ошибка справочника'), findsOneWidget);
      expect(find.textContaining('req-ref-42'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 6. Lookup returns value while manual name is already present -> manual preserved.
      mode = (_) async => 'ООО «Справочник»';
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Ручное название сохранено'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Лён');

      // 7. Clear name and accept suggestion -> labeled as suggested, requires confirmation before submit.
      await t.enterText(_editableInside('company_name_field'), '');
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('company_lookup_btn')));
      await t.pumpAndSettle();
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'ООО «Справочник»');
      expect(find.textContaining('предложено справочником'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('company_regime_chip_ОСНО')));
      await t.pumpAndSettle();
      final confirmRegime = find.byKey(const ValueKey('company_confirm_regime_chip'));
      await t.ensureVisible(confirmRegime);
      await t.tap(confirmRegime);
      await t.pumpAndSettle();
      expect(find.text('Создать компанию'), findsNothing);

      final confirmName = find.byKey(const ValueKey('company_confirm_suggested_name_btn'));
      await t.ensureVisible(confirmName);
      await t.tap(confirmName);
      await t.pumpAndSettle();
      expect(find.textContaining('справочник (подтверждено)'), findsOneWidget);
      expect(find.text('Создать компанию'), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12a/F12: late lookup response never overwrites manual "Маяк" and INN change resets confirmation',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12a_stale');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();
      final slowFirst = Completer<String?>();
      final slowSecond = Completer<String?>();
      var callIdx = 0;

      await _openCompanySetup(
        t,
        appDir,
        store,
        lookup: (_) {
          callIdx++;
          return callIdx == 1 ? slowFirst.future : slowSecond.future;
        },
      );

      // Select INN, pick regime, and confirm.
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_ОСНО')));
      await t.pumpAndSettle();
      final confirmRegime = find.byKey(const ValueKey('company_confirm_regime_chip'));
      await t.ensureVisible(confirmRegime);
      await t.tap(confirmRegime);
      await t.pumpAndSettle();
      expect(find.text('Создать компанию'), findsOneWidget);

      // Trigger slow lookup for INN 1 (stays pending while user keeps editing!).
      final lookupBtn = find.byKey(const ValueKey('company_lookup_btn'));
      await t.ensureVisible(lookupBtn);
      await t.tap(lookupBtn);
      await t.pump();
      expect(find.byKey(const ValueKey('company_lookup_progress')), findsOneWidget);

      // Change INN -> resets confirmation and invalidates in-flight lookup.
      await t.enterText(_editableInside('company_tax_id_field'), '7736207543');
      await t.pumpAndSettle();
      expect(find.text('Создать компанию'), findsNothing);

      // Enter manual "Маяк".
      await t.enterText(_editableInside('company_name_field'), 'Маяк');
      await t.pumpAndSettle();

      // Late response arrives for "Лён" -> MUST be ignored!
      slowFirst.complete('ООО «Лён»');
      await t.pumpAndSettle();
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'Маяк');
      expect(find.textContaining('введено вручную'), findsOneWidget);
      expect(find.text('Создать компанию'), findsNothing);

      // Also verify edit-version guard when INN is reverted back to the original value.
      await t.enterText(_editableInside('company_name_field'), '');
      await t.pumpAndSettle();
      await t.tap(lookupBtn);
      await t.pump();
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.pump();
      await t.enterText(_editableInside('company_tax_id_field'), '7736207543');
      await t.pump();
      slowSecond.complete('ООО «Устаревшее»');
      await t.pumpAndSettle();
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, '');
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12c/F13: regime change requires reconfirmation, binds version and key, and rereads committed company card',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12c_f13_main');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();

      await _openCompanySetup(t, appDir, store);
      expect(find.byKey(const ValueKey('company_regime_version')), findsOneWidget);
      expect(find.textContaining(_ver1), findsOneWidget);

      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.enterText(_editableInside('company_name_field'), 'ООО Маяк');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_ОСНО')));
      await t.pumpAndSettle();
      final confirmChip = find.byKey(const ValueKey('company_confirm_regime_chip'));
      await t.ensureVisible(confirmChip);
      await t.tap(confirmChip);
      await t.pumpAndSettle();
      expect(find.text('Создать компанию'), findsOneWidget);

      // Change regime before saving -> confirmation resets and explicit notice appears.
      final usnChip = find.byKey(const ValueKey('company_regime_chip_УСН'));
      await t.ensureVisible(usnChip);
      await t.tap(usnChip);
      await t.pumpAndSettle();
      expect(find.text('Создать компанию'), findsNothing);
      expect(find.byKey(const ValueKey('company_regime_change_notice')), findsOneWidget);
      expect(find.textContaining('ОСНО → УСН'), findsOneWidget);

      // Switch role while keeping draft fields intact.
      final chiefChip = find.byKey(const ValueKey('company_role_chip_chief_accountant'));
      await t.ensureVisible(chiefChip);
      await t.tap(chiefChip);
      await t.pumpAndSettle();

      // Reconfirm new regime and submit.
      await t.ensureVisible(confirmChip);
      await t.tap(confirmChip);
      await t.pumpAndSettle();
      final submitBtn = find.text('Создать компанию');
      await t.ensureVisible(submitBtn);
      await t.tap(submitBtn);
      await t.pumpAndSettle();

      expect(store.submitCalls, 1);
      expect(store.readCalls, 2); // initial resume read + post-commit reread
      final sent = store.submittedPayloads.single;
      final cmdId = store.submittedCmdIds.single;
      expect(sent['name'], 'ООО Маяк');
      expect(sent['persona'], 'chief_accountant');
      expect(sent['regime'], 'УСН');
      expect(sent['previousRegime'], 'ОСНО');
      expect(sent['regimeChanged'], true);
      expect(sent['confirmed'], true);
      expect(sent['confirmedRegime'], 'УСН');
      expect(sent['regimeVersion'], _ver1);
      expect(sent['confirmedRegimeVersion'], _ver1);
      expect(sent['creationKey'], cmdId);

      // Committed card matches name, new regime, author, confirmation, empty-DB next task.
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(find.textContaining('ООО Маяк (введено вручную)'), findsOneWidget);
      expect(find.textContaining('Действующий режим: УСН'), findsOneWidget);
      expect(find.textContaining('Автор подтверждения: $_actorA'), findsOneWidget);
      expect(find.textContaining('подтверждено'), findsWidgets);
      expect(find.textContaining('пока нет (0 проводок)'), findsOneWidget);
      expect(find.textContaining('загрузка банковской выписки'), findsOneWidget);
      expect(File('$appDir/onboarding-draft.json').existsSync(), isFalse);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12c/F13: 422 field error and 409 regime_version_mismatch preserve draft and creationKey',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12c_f13_errors');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();

      store.onSubmit = (orgId, payload, cmdId) async {
        if (store.submitCalls == 1) {
          throw ProblemDetails(
            type: 'urn:aifina:problem:onboarding:invalid',
            code: 'aifina.onboarding.invalid',
            status: 422,
            title: 'Invalid taxId',
            detail: 'taxId checksum invalid',
            hint: jsonEncode(<String, Object?>{
              'action': 'fix_field',
              'reason': 'taxId',
              'draft': <String, Object?>{
                'taxId': payload['taxId'],
                'name': payload['name'],
                'regime': payload['regime'],
                'creationKey': cmdId,
              },
            }),
            fieldErrors: const <FieldViolationDto>[
              FieldViolationDto(fieldPointer: '/taxId', code: 'invalid_tax_id', message: 'Неверный контрольный разряд ИНН'),
            ],
          );
        }
        if (store.submitCalls == 2) {
          store.profile = const <String, Object?>{
            'regimes': <String>['ОСНО', 'УСН'],
            'regimeVersion': _ver2,
          };
          throw ProblemDetails(
            type: 'urn:aifina:problem:onboarding:regime_version_mismatch',
            code: 'aifina.onboarding.regime_version_mismatch',
            status: 409,
            title: 'Regime version mismatch',
            detail: 'Profile changed',
            hint: jsonEncode(<String, Object?>{
              'action': 'reconfirm_regime',
              'reason': 'regime profile version changed; reconfirmation required',
              'expectedRegimeVersion': _ver2,
              'draft': <String, Object?>{
                'taxId': payload['taxId'],
                'name': payload['name'],
                'regime': payload['regime'],
                'creationKey': cmdId,
              },
            }),
            fieldErrors: const <FieldViolationDto>[
              FieldViolationDto(
                fieldPointer: '/regimeVersion',
                code: 'regime_version_mismatch',
                message: 'Версия профиля режимов устарела',
              ),
            ],
          );
        }
        store.onboardingState = _committedSnapshot(orgId: orgId, payload: payload, cmdId: cmdId);
      };

      await _openCompanySetup(t, appDir, store);
      await t.enterText(_editableInside('company_tax_id_field'), '0000000000');
      await t.enterText(_editableInside('company_name_field'), 'ООО Маяк');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_УСН')));
      await t.pumpAndSettle();
      final confirmChip = find.byKey(const ValueKey('company_confirm_regime_chip'));
      await t.ensureVisible(confirmChip);
      await t.tap(confirmChip);
      await t.pumpAndSettle();

      // 1st attempt: 422 invalid taxId -> draft preserved, field error shown.
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();
      expect(find.text('Неверный контрольный разряд ИНН'), findsOneWidget);
      expect(t.widget<EditableText>(_editableInside('company_name_field')).controller.text, 'ООО Маяк');
      expect(File('$appDir/onboarding-draft.json').existsSync(), isTrue);

      // Fix taxId, reconfirm, 2nd attempt: 409 regime_version_mismatch -> reloads _ver2, resets confirmation, keeps key.
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.pumpAndSettle();
      await t.ensureVisible(confirmChip);
      await t.tap(confirmChip);
      await t.pumpAndSettle();
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('company_regime_version_notice')), findsOneWidget);
      expect(find.byKey(const ValueKey('company_regime_version_error')), findsOneWidget);
      expect(find.textContaining(_ver2), findsOneWidget);
      expect(find.text('Создать компанию'), findsNothing);

      // Reconfirm against _ver2 and submit -> exact same creationKey!
      await t.ensureVisible(confirmChip);
      await t.tap(confirmChip);
      await t.pumpAndSettle();
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();
      expect(store.submitCalls, 3);
      expect(store.submittedCmdIds[0], store.submittedCmdIds[1]);
      expect(store.submittedCmdIds[1], store.submittedCmdIds[2]);
      expect(store.submittedPayloads[2]['confirmedRegimeVersion'], _ver2);
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12c/F13: lost response after commit recovers single card via recheck and via restart without duplicate creation',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12c_f13_lost_after');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();
      store.onSubmit = (orgId, payload, cmdId) async {
        // Commit succeeded in storage, then response dropped!
        store.onboardingState = _committedSnapshot(orgId: orgId, payload: payload, cmdId: cmdId);
        throw TimeoutException('response lost after commit');
      };

      await _openCompanySetup(t, appDir, store);
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.enterText(_editableInside('company_name_field'), 'ООО Маяк');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_УСН')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.tap(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();

      // Banner shown, draft persisted with pendingOutcomeUnknown=true, no second submit.
      expect(find.byKey(const ValueKey('company_unknown_outcome_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('company_retry_same_key_btn')), findsNothing);
      expect(find.text('Создать компанию'), findsNothing);
      final draft = LocalOnboardingDraft.tryParse(File('$appDir/onboarding-draft.json').readAsStringSync());
      expect(draft?.pendingOutcomeUnknown, isTrue);
      expect(draft?.pendingCmdId, store.submittedCmdIds.single);

      // In-session recheck recovers single committed card without second submit.
      final inSessionRecheck = find.byKey(const ValueKey('company_recheck_state_btn'));
      await t.ensureVisible(inSessionRecheck);
      await t.tap(inSessionRecheck);
      await t.pumpAndSettle();
      expect(store.submitCalls, 1);
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(find.textContaining('восстановлена по сохранённой ссылке'), findsOneWidget);
      expect(File('$appDir/onboarding-draft.json').existsSync(), isFalse);

      // Also verify full restart recovery with pendingOutcomeUnknown=true on disk.
      _seedStore(appDir, draft: draft);
      await t.pumpWidget(
        AfAppRoot(
          key: const ValueKey('restarted_root'),
          home: AppLaunchGate(
            config: AifinaLaunchConfig(appDataDir: appDir, authoritySealDir: '$appDir/seal'),
            localStore: store,
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('local_continue_btn')));
      await t.pumpAndSettle();

      // Single card restored from committed state without calling submit again!
      expect(store.submitCalls, 1);
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(find.textContaining('восстановлена по сохранённой ссылке'), findsOneWidget);
      expect(find.textContaining('Действующий режим: УСН'), findsOneWidget);
      expect(find.textContaining('Автор подтверждения: $_actorA'), findsOneWidget);
      expect(find.textContaining('загрузка банковской выписки'), findsOneWidget);
      expect(File('$appDir/onboarding-draft.json').existsSync(), isFalse);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12c/F13: lost response before commit allows same-key retry and 409 already_exists opens committed card',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12c_f13_lost_before');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      _seedStore(appDir, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store = _CompanyLocalStore();
      store.onSubmit = (orgId, payload, cmdId) async {
        if (store.submitCalls == 1) {
          throw TimeoutException('dropped before commit');
        }
        store.onboardingState = _committedSnapshot(orgId: orgId, payload: payload, cmdId: cmdId);
      };

      await _openCompanySetup(t, appDir, store);
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.enterText(_editableInside('company_name_field'), 'ООО Маяк');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_УСН')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.tap(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();

      // Retry stays hidden while outcome is unknown.
      expect(find.byKey(const ValueKey('company_retry_same_key_btn')), findsNothing);

      // Recheck sees empty state -> keeps draft and offers retry with same key.
      final recheckBtn = find.byKey(const ValueKey('company_recheck_state_btn'));
      await t.ensureVisible(recheckBtn);
      await t.tap(recheckBtn);
      await t.pumpAndSettle();
      expect(find.textContaining('пока не подтверждена в базе'), findsOneWidget);
      expect(File('$appDir/onboarding-draft.json').existsSync(), isTrue);

      // Retry reuses the exact same creationKey.
      final retryBtn = find.byKey(const ValueKey('company_retry_same_key_btn'));
      await t.ensureVisible(retryBtn);
      await t.tap(retryBtn);
      await t.pumpAndSettle();
      expect(store.submitCalls, 2);
      expect(store.submittedCmdIds[0], store.submittedCmdIds[1]);
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);

      // Separately verify 409 already_exists opens committed card and flags mismatch if regime differs.
      final root2 = Directory.systemTemp.createTempSync('a12c_f13_exists');
      addTearDown(() => root2.deleteSync(recursive: true));
      final appDir2 = '${root2.path}/db';
      _seedStore(appDir2, draft: const LocalOnboardingDraft(orgId: _orgA, branch: 'company'));
      final store2 = _CompanyLocalStore();
      store2.onSubmit = (orgId, payload, cmdId) async {
        store2.onboardingState = _committedSnapshot(
          orgId: orgId,
          payload: payload,
          cmdId: 'cmd_original_key',
          overrideRegime: 'ОСНО',
          nameSource: 'legacy_unknown',
        );
        throw ProblemDetails(
          type: 'urn:aifina:problem:onboarding:already_exists',
          code: 'aifina.onboarding.already_exists',
          status: 409,
          title: 'Already exists',
          detail: 'Company already exists',
          hint: jsonEncode(<String, Object?>{'action': 'open_existing', 'existing': store2.onboardingState}),
        );
      };
      await t.pumpWidget(
        AfAppRoot(
          key: const ValueKey('exists_root'),
          home: AppLaunchGate(
            config: AifinaLaunchConfig(appDataDir: appDir2, authoritySealDir: '$appDir2/seal'),
            localStore: store2,
          ),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('local_continue_btn')));
      await t.pumpAndSettle();
      await t.enterText(_editableInside('company_tax_id_field'), '7707083893');
      await t.enterText(_editableInside('company_name_field'), 'ООО Маяк');
      await t.tap(find.byKey(const ValueKey('company_regime_chip_УСН')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.tap(find.byKey(const ValueKey('company_confirm_regime_chip')));
      await t.pumpAndSettle();
      await t.ensureVisible(find.text('Создать компанию'));
      await t.tap(find.text('Создать компанию'));
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(find.textContaining('Действующий режим: ОСНО'), findsOneWidget);
      expect(find.textContaining('прежняя запись'), findsOneWidget);
      expect(find.byKey(const ValueKey('company_snapshot_mismatch')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'A12c/F13: legacy draft & legacy onboarding.state compatibility plus secret rejection',
    (t) async {
      final root = Directory.systemTemp.createTempSync('a12c_f13_legacy');
      addTearDown(() => root.deleteSync(recursive: true));
      final appDir = '${root.path}/db';
      final legacyDraftJson = jsonEncode(<String, Object?>{
        'schemaVersion': 1,
        'orgId': _orgA,
        'branch': 'company',
        'persona': 'owner',
        'taxId': '7707083893',
        'name': 'ООО Старое',
        'regime': 'ОСНО',
        'pendingCmdId': 'cmd_legacy_01',
      });
      final parsedLegacy = LocalOnboardingDraft.tryParse(legacyDraftJson);
      expect(parsedLegacy, isNotNull);
      expect(parsedLegacy!.pendingOutcomeUnknown, isFalse);
      expect(parsedLegacy.regimeVersion, isEmpty);

      // Secret field inside draft must be rejected.
      expect(
        LocalOnboardingDraft.tryParse(
          jsonEncode(<String, Object?>{
            'schemaVersion': 1,
            'orgId': _orgA,
            'branch': 'company',
            'masterPassword': 'secret',
          }),
        ),
        isNull,
      );

      // Legacy onboarding.state without nameSource/regimeVersion/creationKey recovers cleanly.
      _seedStore(appDir, draft: parsedLegacy);
      final store = _CompanyLocalStore(
        onboardingState: const <String, Object?>{
          'branch': 'company',
          'persona': 'owner',
          'regime': 'ОСНО',
          'name': '7707083893',
          'confirmed': true,
          'confirmedAt': 1767000000000,
          'confirmedBy': _actorA,
          'hasFinancialData': false,
          'entryCount': 0,
          'nextTask': 'bank_statement_import',
        },
      );
      await _openCompanySetup(t, appDir, store);
      expect(find.byKey(const ValueKey('company_created_card')), findsOneWidget);
      expect(find.textContaining('7707083893 (прежняя запись)'), findsOneWidget);
      expect(find.textContaining('Действующий режим: ОСНО'), findsOneWidget);
      expect(find.byKey(const ValueKey('company_snapshot_mismatch')), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );
}
