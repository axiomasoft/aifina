import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/routes/migration_wizard_slot.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

PersonaJson _loadCanonicalWizardSchema() {
  final file = File('../../crates/migration/src/opening/wizard.json');
  return jsonDecode(file.readAsStringSync()) as PersonaJson;
}

final class _DispatchingFakeTransport extends HttpPersonaTransport {
  _DispatchingFakeTransport({
    required this.onOperation,
    this.failSchema = false,
  }) : super(
         HttpWsTransport(
           baseUri: Uri.parse('https://migration-test.invalid'),
           httpExecutor: ({
             required String method,
             required Uri uri,
             required Map<String, String> headers,
             String? bodyJson,
           }) async => throw StateError('Real network forbidden in unit test: $method $uri'),
         ),
       );

  final Future<PersonaJson> Function(String path, PersonaJson? body, String? key) onOperation;
  final bool failSchema;
  final List<(String path, PersonaJson? body, String? key)> calls = <(String, PersonaJson?, String?)>[];

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'migration.wizard') {
      if (failSchema) throw StateError('schema unavailable');
      return _loadCanonicalWizardSchema();
    }
    return <String, Object?>{};
  }

  @override
  Future<PersonaJson> request(
    String path, {
    PersonaJson? body,
    String? key,
    Map<String, String>? extraHeaders,
  }) async {
    calls.add((path, body == null ? null : jsonDecode(jsonEncode(body)) as PersonaJson, key));
    return onOperation(path, body, key);
  }
}

PersonaJson _osvRow(String id, String account, String debitMinor, String creditMinor) => <String, Object?>{
  'id': id,
  'raw': jsonEncode(<String, Object?>{
    'role': 'CONTROL_OSV',
    'account': account,
    'analytical': false,
    'balances': <String, Object?>{
      'closing': <Object?>[
        <String, Object?>{'minor': debitMinor, 'currency': 'RUB'},
        <String, Object?>{'minor': creditMinor, 'currency': 'RUB'},
      ],
    },
  }),
};

void main() {
  test('PersistedMigrationState validates org scope, legacy shape, and rejects secrets', () {
    const orgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
    const orgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8BB';

    // Legacy minimal JSON without schemaVersion/savedEdits parses safely.
    final legacy = PersistedMigrationState.tryParse(
      jsonEncode(<String, Object?>{'batchId': 'imp_01J9Z8K4M2N6P8Q0R2S4T6V801'}),
      expectedOrgId: orgA,
    );
    expect(legacy, isNotNull);
    expect(legacy!.batchId, 'imp_01J9Z8K4M2N6P8Q0R2S4T6V801');
    expect(legacy.feedStatus, MigrationFeedStatus.idle);
    expect(legacy.canTransitionToWorkspace, isFalse);

    // Cross-org mismatch is rejected (fail closed).
    final wrongOrg = PersistedMigrationState.tryParse(
      jsonEncode(<String, Object?>{'schemaVersion': 1, 'orgId': orgB, 'batchId': 'imp_B'}),
      expectedOrgId: orgA,
    );
    expect(wrongOrg, isNull);

    // Any forbidden secret key causes rejection.
    final withSecret = PersistedMigrationState.tryParse(
      jsonEncode(<String, Object?>{
        'schemaVersion': 1,
        'orgId': orgA,
        'batchId': 'imp_A',
        'accessToken': 'should-not-be-stored',
      }),
      expectedOrgId: orgA,
    );
    expect(withSecret, isNull);

    // Corrupt JSON returns null.
    expect(PersistedMigrationState.tryParse('{broken', expectedOrgId: orgA), isNull);

    // Disk store writes atomically without leaking org A into org B.
    final dir = Directory.systemTemp.createTempSync('mig_store_test_');
    addTearDown(() => dir.deleteSync(recursive: true));
    final store = FileMigrationStateStore(dir.path);
    store.save(
      const PersistedMigrationState(
        orgId: orgA,
        batchId: 'imp_01J9Z8K4M2N6P8Q0R2S4T6V8AA',
        after: 'imr_01J9Z8K4M2N6P8Q0R2S4T6V801',
        feedStatus: MigrationFeedStatus.hasMore,
        accounts: <String>['51', '60'],
        savedEdits: <String, AccountMappingEdit>{
          '51': AccountMappingEdit(
            target: '51',
            sourceClass: 'CurrentAsset',
            targetClass: 'CurrentAsset',
            confirmed: true,
          ),
        },
      ),
    );
    expect(store.load(orgB), isNull);
    final loaded = store.load(orgA);
    expect(loaded?.batchId, 'imp_01J9Z8K4M2N6P8Q0R2S4T6V8AA');
    expect(loaded?.after, 'imr_01J9Z8K4M2N6P8Q0R2S4T6V801');
    expect(loaded?.savedEdits['51']?.confirmed, isTrue);
  });

  test('classifyMigrationBatchPage handles empty, has_more, inconsistent cursor, and foreign batchId', () {
    final empty = classifyMigrationBatchPage(
      <String, Object?>{'batchId': 'imp_1', 'rows': <Object?>[], 'after': null},
      requestedBatchId: 'imp_1',
      sentAfter: null,
      priorRowCount: 0,
    );
    expect(empty.feedStatus, MigrationFeedStatus.emptyResponse);

    final hasMore = classifyMigrationBatchPage(
      <String, Object?>{
        'data': <String, Object?>{
          'batchId': 'imp_1',
          'rows': <Object?>[_osvRow('imr_1', '51', '10000', '0')],
          'after': 'imr_1',
        },
      },
      requestedBatchId: 'imp_1',
      sentAfter: null,
      priorRowCount: 0,
    );
    expect(hasMore.feedStatus, MigrationFeedStatus.hasMore);
    expect(hasMore.after, 'imr_1');
    expect(hasMore.accounts, <String>['51']);

    final stuck = classifyMigrationBatchPage(
      <String, Object?>{'batchId': 'imp_1', 'rows': <Object?>[], 'after': 'imr_1'},
      requestedBatchId: 'imp_1',
      sentAfter: 'imr_1',
      priorRowCount: 1,
    );
    expect(stuck.feedStatus, MigrationFeedStatus.inconsistentCursor);

    final foreign = classifyMigrationBatchPage(
      <String, Object?>{'batchId': 'imp_OTHER', 'rows': <Object?>[_osvRow('imr_2', '99', '1', '0')], 'after': null},
      requestedBatchId: 'imp_1',
      sentAfter: null,
      priorRowCount: 0,
    );
    expect(foreign.mismatch, isTrue);
    expect(foreign.feedStatus, MigrationFeedStatus.forbidden);
    expect(foreign.rows, isEmpty);
  });

  testWidgets('F16: missing statement stops launch, restart preserves batch/cursor/edit, Continue jumps to first gap, gate stays closed until F42 + profile decision', (t) async {
    const org = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8F1';
    const batchId = 'imp_01J9Z8K4M2N6P8Q0R2S4T6V801';
    const runId = 'mig_01J9Z8K4M2N6P8Q0R2S4T6V801';
    const afterCursor = 'imr_01J9Z8K4M2N6P8Q0R2S4T6V850';

    final dir = Directory.systemTemp.createTempSync('mig_f16_');
    addTearDown(() => dir.deleteSync(recursive: true));
    final store = FileMigrationStateStore(dir.path);

    // Seed initial missing-statement stop (matches backend afmig_adapter.rs:175 error path).
    bool exitedToMenu = false;
    final gateHistory = <bool>[];
    final missingApi = _DispatchingFakeTransport(
      onOperation: (path, body, key) async {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:migration:invalid_import',
          code: 'aifina.migration.invalid_import',
          status: 422,
          title: 'Invalid import',
          detail: 'missing accounting donor role',
        );
      },
    );

    await t.pumpWidget(
      AfAppRoot(
        home: MigrationWizardSlot(
          api: missingApi,
          orgId: org,
          initialBatchId: batchId,
          stateStore: store,
          onWorkspaceGateChanged: gateHistory.add,
          onExitToMenu: () => exitedToMenu = true,
        ),
      ),
    );
    await t.pumpAndSettle();

    // Trigger batch read that returns missing accounting donor role -> must stop launch and record CONTROL_OSV.
    await t.tap(find.byKey(const ValueKey('migration_read_batch_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('migration_missing_files')), findsOneWidget);
    expect(find.textContaining('CONTROL_OSV'), findsWidgets);
    expect(gateHistory.last, isFalse);

    // Exit to menu and remount -> missing file stop reason persists.
    await t.tap(find.byKey(const ValueKey('migration_exit_menu_btn')));
    expect(exitedToMenu, isTrue);

    await t.pumpWidget(const SizedBox.shrink());
    await t.pumpAndSettle();

    // Now simulate supplementing package: page 1 returns accounts 51 and 60 with non-empty after cursor.
    int pageCall = 0;
    bool returnBlockedReconciliation = true;
    final api = _DispatchingFakeTransport(
      onOperation: (path, body, key) async {
        if (path == 'migration/reconciliation' && body != null && body.containsKey('batchId')) {
          pageCall++;
          if (pageCall == 1) {
            expect(body['batchId'], batchId);
            expect(body['after'], isNull);
            return <String, Object?>{
              'data': <String, Object?>{
                'batchId': batchId,
                'rows': <Object?>[
                  _osvRow('imr_01J9Z8K4M2N6P8Q0R2S4T6V810', '51', '1432050', '0'),
                  _osvRow(afterCursor, '60', '0', '1432050'),
                ],
                'after': afterCursor,
              },
            };
          }
          expect(body['batchId'], batchId);
          expect(body['after'], afterCursor);
          return <String, Object?>{
            'data': <String, Object?>{
              'batchId': batchId,
              'rows': <Object?>[
                _osvRow('imr_01J9Z8K4M2N6P8Q0R2S4T6V899', '70', '0', '0'),
              ],
              'after': null,
            },
          };
        }
        if (path == 'migration/reconciliation' && body != null && body.containsKey('runId')) {
          if (returnBlockedReconciliation) {
            return <String, Object?>{
              'data': <String, Object?>{
                'status': 'BLOCKED',
                'result': <String, Object?>{
                  'evidence': <String, Object?>{
                    'gates': <String, Object?>{
                      'gate1': <String, Object?>{'passed': false},
                      'gate2': <String, Object?>{'passed': true},
                      'gate3': <String, Object?>{'passed': true},
                    },
                    'periodCloseBlocker': <String, Object?>{
                      'role': 'MigrationSuspense',
                      'delta': <String, Object?>{'minor': '-1432050', 'currency': 'RUB'},
                    },
                  },
                },
              },
            };
          }
          return <String, Object?>{
            'data': <String, Object?>{
              'status': 'RECONCILED',
              'result': <String, Object?>{
                'evidence': <String, Object?>{
                  'gates': <String, Object?>{
                    'gate1': <String, Object?>{'passed': true},
                    'gate2': <String, Object?>{'passed': true},
                    'gate3': <String, Object?>{'passed': true},
                  },
                },
              },
            },
          };
        }
        throw StateError('Unexpected call $path $body');
      },
    );

    await t.pumpWidget(
      AfAppRoot(
        home: MigrationWizardSlot(
          api: api,
          orgId: org,
          stateStore: store,
          onWorkspaceGateChanged: gateHistory.add,
          onExitToMenu: () {},
        ),
      ),
    );
    await t.pumpAndSettle();

    // Missing file reason survived restart!
    expect(find.textContaining('CONTROL_OSV'), findsWidgets);

    // Read supplemented batch page 1 -> non-empty after cursor and accounts 51, 60 with empty classes.
    await t.tap(find.byKey(const ValueKey('migration_read_batch_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('migration_after_cursor')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('migration_after_cursor'))).data, contains('after=$afterCursor'));
    expect(store.load(org)?.missingFiles, isEmpty);

    // Go to step 2 (mapping), fill and confirm account 51, leave account 60 empty.
    await t.tap(find.byKey(const ValueKey('migration_step_1')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('migration_map_51_target')), '51');
    await t.enterText(find.byKey(const ValueKey('migration_map_51_sourceClass')), 'CurrentAsset');
    await t.enterText(find.byKey(const ValueKey('migration_map_51_targetClass')), 'CurrentAsset');
    await t.tap(find.byKey(const ValueKey('migration_save_edit_51')));
    await t.pumpAndSettle();

    // Confirm account 60 has NO invented default class!
    expect(store.load(org)?.savedEdits['60'], isNull);

    // Simulate resize + full unmount/restart!
    t.view.physicalSize = const Size(900, 700);
    t.view.devicePixelRatio = 1.0;
    addTearDown(t.view.resetPhysicalSize);
    addTearDown(t.view.resetDevicePixelRatio);
    await t.pumpAndSettle();
    await t.pumpWidget(const SizedBox.shrink());
    await t.pumpAndSettle();

    await t.pumpWidget(
      AfAppRoot(
        home: MigrationWizardSlot(
          api: api,
          orgId: org,
          stateStore: store,
          onWorkspaceGateChanged: gateHistory.add,
          onExitToMenu: () {},
        ),
      ),
    );
    await t.pumpAndSettle();

    // Same batch, cursor, confirmed edit for 51 restored.
    expect(find.textContaining(batchId), findsWidgets);
    expect(find.textContaining('after=$afterCursor'), findsOneWidget);
    expect(find.textContaining('подтверждено'), findsOneWidget);

    // Continue with non-empty after keeps same batch & returns to cursor without creating new batch.
    await t.tap(find.byKey(const ValueKey('migration_continue_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Возврат к партии $batchId'), findsOneWidget);
    expect(pageCall, 1); // Did NOT create a new batch or discard cursor!

    // Load page 2 using saved after cursor -> end_of_feed, 51 edit preserved, 70 discovered empty.
    await t.tap(find.byKey(const ValueKey('migration_load_next_btn')));
    await t.pumpAndSettle();
    expect(pageCall, 2);
    expect(find.byKey(const ValueKey('migration_after_cursor')), findsNothing);
    expect(store.load(org)?.savedEdits['51']?.confirmed, isTrue);

    // Continue now jumps to step 1 and focuses first mapping gap (account 60, sourceClass).
    await t.tap(find.byKey(const ValueKey('migration_continue_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('migration_gap_notice')), findsOneWidget);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('migration_gap_notice'))).data,
      contains('Первый пробел: счёт 60 — не заполнено поле sourceClass'),
    );
    final listScroll = find.byType(Scrollable).first;
    await t.scrollUntilVisible(
      find.byKey(const ValueKey('migration_map_60_sourceClass')),
      150,
      scrollable: listScroll,
    );
    expect(find.text('Заполните обязательное поле'), findsOneWidget);
    final gapEditable = find.descendant(
      of: find.byKey(const ValueKey('migration_map_60_sourceClass')),
      matching: find.byType(EditableText),
    );
    expect(t.widget<EditableText>(gapEditable).focusNode.hasFocus, isTrue);

    // Fill 60 and 70 completely.
    for (final (acct, cls) in const [('60', 'CurrentLiability'), ('70', 'CurrentLiability')]) {
      for (final (field, val) in [('target', acct), ('sourceClass', cls), ('targetClass', cls)]) {
        final fieldFinder = find.byKey(ValueKey('migration_map_${acct}_$field'));
        await t.scrollUntilVisible(fieldFinder, 150, scrollable: listScroll);
        await t.enterText(fieldFinder, val);
      }
      final saveFinder = find.byKey(ValueKey('migration_save_edit_$acct'));
      await t.scrollUntilVisible(saveFinder, 150, scrollable: listScroll);
      await t.tap(saveFinder);
      await t.pumpAndSettle();
    }

    // Move to step 3 (reconciliation). Scroll back up so step tabs are visible.
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_step_2')), -200, scrollable: listScroll);
    await t.tap(find.byKey(const ValueKey('migration_step_2')));
    await t.pumpAndSettle();
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_op_reconciliation')), 150, scrollable: listScroll);
    await t.tap(find.byKey(const ValueKey('migration_op_reconciliation')));
    await t.pumpAndSettle();
    final runIdField = find.byKey(const ValueKey('migration.reconciliation/runId'));
    await t.scrollUntilVisible(runIdField, 150, scrollable: listScroll);
    await t.enterText(runIdField, runId);
    final submitBtn = find.byKey(const ValueKey('migration_submit_btn'));
    await t.scrollUntilVisible(submitBtn, 150, scrollable: listScroll);
    await t.tap(submitBtn);
    await t.pumpAndSettle();
    expect(find.textContaining('MigrationSuspense'), findsOneWidget);
    expect(gateHistory.last, isFalse);

    // Trying to approve profile decision before F42 passes is rejected.
    final profileCheckbox = find.byKey(const ValueKey('migration_profile_decision_checkbox'));
    await t.scrollUntilVisible(profileCheckbox, -150, scrollable: listScroll);
    await t.tap(profileCheckbox);
    await t.pumpAndSettle();
    expect(gateHistory.last, isFalse);
    expect(find.textContaining('Нельзя подтвердить профиль до успешной сверки F42'), findsOneWidget);

    // Now server returns RECONCILED with all 3 gates passed.
    returnBlockedReconciliation = false;
    await t.scrollUntilVisible(submitBtn, 150, scrollable: listScroll);
    await t.tap(submitBtn);
    await t.pumpAndSettle();
    // Still closed until separate profile decision is approved!
    expect(gateHistory.last, isFalse);

    await t.scrollUntilVisible(profileCheckbox, -150, scrollable: listScroll);
    await t.tap(profileCheckbox);
    await t.pumpAndSettle();
    expect(gateHistory.last, isTrue);

    // Editing a mapping field invalidates reconciliation & closes gate immediately.
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_step_1')), -200, scrollable: listScroll);
    await t.tap(find.byKey(const ValueKey('migration_step_1')));
    await t.pumpAndSettle();
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_map_51_target')), 150, scrollable: listScroll);
    await t.enterText(find.byKey(const ValueKey('migration_map_51_target')), '51.01');
    await t.pumpAndSettle();
    expect(gateHistory.last, isFalse);
  });

  testWidgets('Negative guards: 403 clears visible rows, 503 preserves unknown outcome, org switch isolates data, stale response ignored, schema failure keeps resume banner', (t) async {
    const orgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
    const orgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8BB';
    const batchA = 'imp_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
    final store = MemoryMigrationStateStore();
    store.save(
      const PersistedMigrationState(
        orgId: orgA,
        batchId: batchA,
        after: 'imr_A',
        feedStatus: MigrationFeedStatus.hasMore,
        accounts: <String>['51'],
        savedEdits: <String, AccountMappingEdit>{
          '51': AccountMappingEdit(target: '51', sourceClass: 'CurrentAsset', targetClass: 'CurrentAsset', confirmed: true),
        },
      ),
    );

    final pendingRead = Completer<PersonaJson>();
    bool throw403 = false;
    bool throw503 = false;
    final api = _DispatchingFakeTransport(
      onOperation: (path, body, key) async {
        if (throw403) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:authz:forbidden',
            code: 'aifina.authz.access_denied',
            status: 403,
            title: 'Forbidden',
            detail: 'Role revoked',
          );
        }
        if (throw503) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:service_unavailable',
            code: 'aifina.service.unavailable',
            status: 503,
            title: 'Unavailable',
            detail: 'Retry later',
          );
        }
        return pendingRead.future;
      },
    );

    // 1. Start slow read for orgA, switch to orgB before it finishes -> stale reply must NOT leak into orgB!
    await t.pumpWidget(
      AfAppRoot(home: MigrationWizardSlot(api: api, orgId: orgA, stateStore: store)),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('migration_read_batch_btn')));
    await t.pump();

    await t.pumpWidget(
      AfAppRoot(home: MigrationWizardSlot(api: api, orgId: orgB, stateStore: store)),
    );
    await t.pumpAndSettle();

    pendingRead.complete(<String, Object?>{
      'data': <String, Object?>{
        'batchId': batchA,
        'rows': <Object?>[_osvRow('imr_SECRET', '51', '999999', '0')],
        'after': null,
      },
    });
    await t.pumpAndSettle();

    expect(find.textContaining(batchA), findsNothing);
    expect(find.textContaining('Партия ещё не создана'), findsOneWidget);
    expect(store.load(orgB), isNull);

    // 2. Switch back to orgA -> orgA data intact (and NOT stuck in busy). Trigger 503 on read -> keeps cursor & edits.
    throw503 = true;
    await t.pumpWidget(
      AfAppRoot(home: MigrationWizardSlot(api: api, orgId: orgA, stateStore: store)),
    );
    await t.pumpAndSettle();
    expect(find.textContaining(batchA), findsWidgets);
    await t.tap(find.byKey(const ValueKey('migration_read_batch_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('503'), findsWidgets);
    expect(store.load(orgA)?.after, 'imr_A');
    expect(store.load(orgA)?.savedEdits['51']?.confirmed, isTrue);

    // 2b. Trigger 503 on write (`confirm_mapping`) -> persists pendingOutcome='unknown' + pendingCmdId across remount.
    await t.tap(find.byKey(const ValueKey('migration_step_1')));
    await t.pumpAndSettle();
    final listScrollable = find.byType(Scrollable).first;
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_op_confirm')), 200, scrollable: listScrollable);
    await t.tap(find.byKey(const ValueKey('migration_op_confirm')));
    await t.pumpAndSettle();
    await t.scrollUntilVisible(find.byKey(const ValueKey('migration_submit_btn')), 200, scrollable: listScrollable);
    await t.tap(find.byKey(const ValueKey('migration_submit_btn')));
    await t.pumpAndSettle();
    final unknownState = store.load(orgA);
    expect(unknownState?.pendingOutcome, 'unknown');
    expect(unknownState?.pendingCmdId, isNotEmpty);
    final savedCmdId = unknownState!.pendingCmdId;

    // Remount and verify unknown outcome banner + key survive restart.
    await t.pumpWidget(const SizedBox.shrink());
    await t.pumpAndSettle();
    await t.pumpWidget(
      AfAppRoot(home: MigrationWizardSlot(api: api, orgId: orgA, stateStore: store)),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('migration_unknown_outcome')), findsOneWidget);
    expect(find.textContaining(savedCmdId), findsWidgets);

    // Return to step 0 for 403 check.
    await t.tap(find.byKey(const ValueKey('migration_step_0')));
    await t.pumpAndSettle();

    // 3. Trigger 403 -> clears visible accounts while keeping stop reason and closed gate.
    throw503 = false;
    throw403 = true;
    await t.tap(find.byKey(const ValueKey('migration_read_batch_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('403'), findsWidgets);
    expect(store.load(orgA)?.feedStatus, MigrationFeedStatus.forbidden);
    expect(store.load(orgA)?.accounts, isEmpty);

    // 4. Schema load failure rollback still displays resume banner and stop reason.
    final brokenSchemaApi = _DispatchingFakeTransport(
      failSchema: true,
      onOperation: (_, _, _) async => <String, Object?>{},
    );
    await t.pumpWidget(
      AfAppRoot(home: MigrationWizardSlot(api: brokenSchemaApi, orgId: orgA, stateStore: store)),
    );
    await t.pumpAndSettle();
    expect(find.text('Закройте мастер и повторите подключение'), findsOneWidget);
    expect(find.byKey(const ValueKey('migration_resume_banner')), findsOneWidget);
    expect(find.textContaining('403'), findsWidgets);
  });
}
