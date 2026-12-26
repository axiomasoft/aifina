import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _cmdId = 'cmd_01J00000000000000000000099';
const _idempKey = 'post-$_cmdId';
const _foreignCmdId = 'cmd_01J00000000000000000000077';
const _journalId = 'jrn_01J00000000000000000000099';

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _shellPayload() {
  final destinations = <PersonaJson>[
    {
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': ['primary_docs', 'ledger'],
    },
    {
      'role': 'owner',
      'screenKey': 'studio.owner_cockpit',
      'title': 'Руководитель',
      'navSections': ['cockpit', 'cash'],
    },
  ];
  return {
    'orgId': _orgA,
    'orgTitle': 'ООО «Альфа»',
    'period': '2026-12',
    'freshness': 'Снимок s7 · 2026-12-21',
    'active': destinations.first,
    'destinations': destinations,
  };
}

PersonaJson _upd184({String orgId = _orgA, String cmdId = _cmdId, String key = _idempKey}) => {
  'id': 'doc_upd_184',
  'orgId': orgId,
  'revision': 1,
  'docKind': 'УПД',
  'number': '№184',
  'date': '2026-12-20',
  'cmdId': cmdId,
  'idempotencyKey': key,
  'needsAttention': true,
  'attentionReason': 'Ошибка склада',
  'attentionLineIndex': 3,
  'resources': <String, Object?>{},
  'ocrBoxes': [
    {'field': 'doc_number', 'label': 'OCR number'},
  ],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '100000', 'currency': 'RUB'}},
    {'id': 'line_2', 'lineNo': 2, 'amount': {'minor': '200000', 'currency': 'RUB'}},
    {
      'id': 'line_3',
      'lineNo': 3,
      'amount': {'minor': '350050', 'currency': 'RUB'},
      'issueReason': 'Ошибка склада',
    },
  ],
};

PersonaJson _act42({String orgId = _orgA}) => {
  'id': 'doc_act_42',
  'orgId': orgId,
  'revision': 1,
  'docKind': 'Акт',
  'number': '№42',
  'date': '2026-12-19',
  'needsAttention': true,
  'attentionReason': 'Нет подписи',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '50000', 'currency': 'RUB'}},
  ],
};

PersonaJson _legacyDoc(int index) => {
  'id': 'doc_legacy_$index',
  'orgId': _orgA,
  'revision': 1,
  'date': '2026-12-15',
  'number': index == 1 ? '№184' : '№$index',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[],
  'lines': [
    {'id': 'line_1', 'amount': {'minor': '1250050', 'currency': 'RUB'}},
  ],
};

class _RecoveryTransport implements PersonaTransport {
  _RecoveryTransport({
    required this.onLoad,
    this.onPost,
  });

  final Future<PersonaJson> Function(String screen, String term) onLoad;
  final Future<PersonaJson> Function(PersonaJson draft)? onPost;
  int postCalls = 0;
  int journalReads = 0;
  final List<String> searchTerms = <String>[];
  final List<String> workbenchTerms = <String>[];

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.palette') searchTerms.add(term);
    if (screen == 'studio.chief_workbench') workbenchTerms.add(term);
    if (screen == 'studio.journal') journalReads++;
    return onLoad(screen, term);
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    postCalls++;
    if (onPost != null) return onPost!(draft);
    throw StateError('Unexpected postDraft');
  }
}

void main() {
  testWidgets('Role switch return after UPD 184 disappears stays in list without substituting Act 42', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var doc184Gone = false;
    var emptyRangeOnReturn = false;
    final api = _RecoveryTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.owner_cockpit' => {'orgId': _orgA, 'screen': _ownerScreen()},
        'studio.chief_workbench'
            when (term == '=doc_upd_184' || term == '=doc_act_42') && doc184Gone => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          // Emulate SQL `d.id >= $3 LIMIT 3` returning Act 42 (or empty range).
          'drafts': emptyRangeOnReturn ? <PersonaJson>[] : [_act42()],
        },
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': doc184Gone ? [_act42()] : [_upd184(), _act42()],
        },
        'studio.palette' when term == 'внимание' => {
          'orgId': _orgA,
          'items': [
            if (!doc184Gone) {'id': 'doc_upd_184', 'label': 'УПД №184'},
            {'id': 'doc_act_42', 'label': 'Акт №42'},
          ],
        },
        _ => {'orgId': _orgA, 'items': <PersonaJson>[]},
      },
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Filter queue and explicitly open UPD 184.
    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_upd_184')));
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');

    // Leave chief role for owner while UPD 184 disappears on the server.
    await t.tap(find.text('Руководитель'));
    await t.pumpAndSettle();
    doc184Gone = true;

    // Return to chief role: server answers `id >= 'doc_upd_184'` with Act 42 only.
    api.searchTerms.clear();
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_doc_missing_notice')), findsOneWidget);
    expect(find.textContaining('doc_upd_184 больше не найден'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_search_row_doc_act_42')), findsOneWidget);
    expect(api.searchTerms, ['внимание']);

    // Repeat when range query returns empty: reloads base queue and stays in list.
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_act_42')));
    await t.pumpAndSettle();
    emptyRangeOnReturn = true;
    await t.tap(find.text('Руководитель'));
    await t.pumpAndSettle();
    api.workbenchTerms.clear();
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();
    expect(api.workbenchTerms, ['=doc_act_42', '']);
    expect(find.byKey(const ValueKey('chief_doc_missing_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.textContaining('Акт №42'), findsWidgets);
    expect(t.takeException(), isNull);
  });

  testWidgets('403 clears history/filter/attempts display, discards stale search, and rejects foreign items in palette re-read', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final delayedSearch = Completer<PersonaJson>();
    var refreshMode = 'ok';
    var paletteMode = 'ok';
    var doc184Gone = false;

    final api = _RecoveryTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench') {
          if (refreshMode == '403') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: 'Forbidden',
              detail: 'Forbidden',
              traceId: 'req-403-post',
              retryable: false,
            );
          }
          if (term == '=doc_upd_184' && doc184Gone) {
            return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_act42()]};
          }
          return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_upd184(), _act42()]};
        }
        if (screen == 'studio.palette') {
          if (paletteMode == 'delay') return delayedSearch.future;
          if (paletteMode == 'foreign_item') {
            // No top-level orgId, foreign orgId only on an element in `items`.
            return {
              'items': [
                {'id': 'doc_foreign', 'label': 'Чужой документ', 'orgId': _orgB},
              ],
            };
          }
          return {
            'items': [
              {'id': 'doc_upd_184', 'label': 'УПД №184', 'orgId': _orgA},
              {'id': 'doc_act_42', 'label': 'Акт №42', 'orgId': _orgA},
            ],
          };
        }
        if (screen == 'studio.journal') {
          return {'journalEntryId': _journalId};
        }
        throw ArgumentError('$screen?$term');
      },
      onPost: (_) async {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:timeout',
          code: 'aifina.network.timeout',
          status: 504,
          title: 'Timeout',
          detail: 'Timeout',
          traceId: 'req-post-504',
          retryable: true,
        );
      },
    );

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_upd184(), _act42()]},
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Build navigation history, active filter, and an uncertain POST attempt.
    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_upd_184')));
    await t.pumpAndSettle();
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_history_back_btn')), findsOneWidget);

    // Clear transient 504 error banner via refresh so filter input is visible again,
    // keeping the uncertain POST attempt card intact.
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_filter_apply_btn')), findsOneWidget);

    // Start a delayed search, then hit 403 on refresh.
    paletteMode = 'delay';
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pump();
    refreshMode = '403';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();

    // After 403: protected filter, history buttons, queue rows, and attempt card are hidden.
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsNothing);
    expect(find.byKey(const ValueKey('chief_history_back_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_queue_filter_input')), findsNothing);
    expect(find.textContaining('doc_upd_184'), findsNothing);
    expect(find.textContaining(_idempKey), findsNothing);

    // Delayed search response arriving after 403 must be discarded.
    delayedSearch.complete({
      'items': [
        {'id': 'doc_stale_secret', 'label': 'Устаревший результат'},
      ],
    });
    await t.pumpAndSettle();
    expect(find.textContaining('doc_stale_secret'), findsNothing);
    expect(find.textContaining('Устаревший результат'), findsNothing);

    // Restore permissions via retry: reconciliation remains available with 0 extra POSTs.
    refreshMode = 'ok';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(api.postCalls, 1);

    // Foreign item in normal search triggers revocation.
    paletteMode = 'foreign_item';
    await t.enterText(filterInput, 'поиск');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
    expect(find.textContaining('Чужой документ'), findsNothing);

    // Restore, apply valid filter, then make document disappear and return foreign item on re-read.
    paletteMode = 'ok';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    doc184Gone = true;
    paletteMode = 'foreign_item';
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_upd_184')));
    await t.pumpAndSettle();
    expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);
    expect(find.textContaining('Чужой документ'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('Wide-narrow-wide resize preserves unsaved draft, selected UPD, filter, and uncertain attempt', (t) async {
    await t.binding.setSurfaceSize(const Size(1367, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _RecoveryTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[],
          'queueCount': 0,
          'queueEmptyConfirmed': true,
          'canCreateDraft': true,
        },
        _ => {'orgId': _orgA, 'items': <PersonaJson>[]},
      },
    );

    // 1. Unsaved receipt draft survives 1367 -> 1365 -> 1367 on a single shell instance.
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
    await t.pumpAndSettle();
    final numField = find.descendant(
      of: find.byKey(const ValueKey('chief_unsaved_number')),
      matching: find.byType(EditableText),
    );
    await t.enterText(numField, 'ПСТ-777');
    await t.pump();

    await t.binding.setSurfaceSize(const Size(1365, 768));
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(numField).controller.text, 'ПСТ-777');

    await t.binding.setSurfaceSize(const Size(1367, 768));
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(numField).controller.text, 'ПСТ-777');

    // 2. Selected UPD, filter, and uncertain POST outcome survive 1366 -> 1365 -> 1366.
    final queueApi = _RecoveryTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_upd184(), _act42()],
        },
        _ => {'orgId': _orgA, 'items': <PersonaJson>[]},
      },
      onPost: (_) async {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:timeout',
          code: 'aifina.network.timeout',
          status: 504,
          title: 'Timeout',
          detail: 'Timeout',
          traceId: 'req-resize-504',
          retryable: true,
        );
      },
    );
    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpWidget(
      AfDualPersonaShell(key: const ValueKey('resize_shell'), api: queueApi, orgId: _orgA, account: const SizedBox()),
    );
    await t.pumpAndSettle();
    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, '184');
    await t.pump();
    // Selected UPD + filter survive 1366 -> 1365 -> 1366.
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');
    await t.binding.setSurfaceSize(const Size(1365, 768));
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');
    expect(t.widget<EditableText>(filterInput).controller.text, '184');
    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');
    expect(t.widget<EditableText>(filterInput).controller.text, '184');

    // Separately verify uncertain POST outcome + attempt key survive 1366 -> 1365 -> 1366,
    // and filter returns unchanged once transient error is cleared.
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);

    await t.binding.setSurfaceSize(const Size(1365, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.textContaining(_idempKey), findsOneWidget);

    await t.binding.setSurfaceSize(const Size(1366, 768));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.textContaining(_idempKey), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(filterInput).controller.text, '184');
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Damaged receipt, 503 after confirmed POST, and post-cmd_ timeout reconcile cleanly with 1 committed effect', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var postMode = 'damaged';
    var journalMode = 'foreign';
    final session = ChiefWorkbenchSessionState();
    final committedKeys = <String>{};
    var committedEffects = 0;

    bool commitEffect(String key) {
      if (committedKeys.add(key)) {
        committedEffects++;
        return true;
      }
      return false;
    }

    final realApi = _RecoveryTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal') {
          if (journalMode == '503') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:unavailable',
              code: 'aifina.transport.unavailable',
              status: 503,
              title: 'Unavailable',
              detail: 'Unavailable',
              traceId: 'req-jrn-503',
              retryable: true,
            );
          }
          if (journalMode == 'foreign') {
            return {
              'orgId': _orgA,
              'cmdReceiptId': _foreignCmdId,
              'journalEntryId': 'jrn_01J00000000000000000000077',
            };
          }
          if (journalMode == 'echoed_post_key') {
            return {
              'orgId': _orgA,
              'cmdReceiptId': _cmdId,
              'idempotencyKey': _idempKey,
              'journalEntryId': _journalId,
            };
          }
          // Exact Rust `workbench.rs::journal` response shape.
          return {'journalEntryId': _journalId};
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
      },
      onPost: (draft) async {
        final key = draft['idempotencyKey'] as String;
        if (postMode == 'damaged') {
          return {'aggregateId': 'doc_other', 'cmdReceiptId': _cmdId};
        }
        commitEffect(key);
        if (postMode == 'timeout_after_commit') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Timeout',
            detail: 'Timeout',
            traceId: 'req-post-timeout',
            retryable: true,
          );
        }
        return {'aggregateId': draft['id'], 'cmdReceiptId': _cmdId};
      },
    );

    // 1. Damaged/mismatched receipt -> uncertain with reconcile button (NOT stuck in PENDING_SERVER_ACK).
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_damaged'),
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_upd184()]},
            api: realApi,
            orgId: _orgA,
            sessionState: session,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_reconcile_btn_doc_upd_184')), findsOneWidget);
    expect(find.text('doc_upd_184 PENDING_SERVER_ACK'), findsNothing);

    // Foreign journal receipt keeps uncertain status.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_doc_upd_184')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_journal_foreign_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);

    // 2. Confirmed POST + 503 reading journal keeps POSTED (never reverts to uncertain).
    session.clear();
    postMode = 'ok';
    journalMode = '503';
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_503_after_post'),
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_upd184()]},
            api: realApi,
            orgId: _orgA,
            sessionState: session,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_posted_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsNothing);
    expect(find.byKey(const ValueKey('chief_journal_retry_btn_doc_upd_184')), findsOneWidget);
    expect(committedEffects, 1);

    // 3. Timeout after commit with real `post-cmd_` key survives widget recreation and reconciles.
    session.clear();
    committedKeys.clear();
    committedEffects = 0;
    realApi.postCalls = 0;
    realApi.journalReads = 0;
    postMode = 'timeout_after_commit';
    journalMode = 'echoed_post_key';
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_timeout_1'),
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': [_upd184()]},
            api: realApi,
            orgId: _orgA,
            sessionState: session,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(realApi.postCalls, 1);
    expect(committedEffects, 1);

    // Recreate widget with same session (simulating loss of widget subtree / layout rebuild).
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_timeout_2'),
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]},
            api: realApi,
            orgId: _orgA,
            sessionState: session,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.textContaining(_idempKey), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_doc_upd_184')));
    await t.pumpAndSettle();
    expect(realApi.postCalls, 1);
    expect(committedEffects, 1);
    expect(find.text('doc_upd_184 POSTED $_journalId'), findsOneWidget);

    // Exact legacy Rust `workbench.rs::journal` response also reconciles.
    journalMode = 'legacy_rust';
    session.attempts['doc_upd_184'] = const PostAttempt(
      status: PostAttemptStatus.uncertain,
      attemptKey: _idempKey,
    );
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            key: const ValueKey('wb_timeout_3'),
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]},
            api: realApi,
            orgId: _orgA,
            sessionState: session,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_doc_upd_184')));
    await t.pumpAndSettle();
    expect(realApi.postCalls, 1);
    expect(committedEffects, 1);
    expect(find.text('doc_upd_184 POSTED $_journalId'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Legacy LIMIT 3 contract hides unconfirmed total and searches supported document number', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final docs = [_legacyDoc(1), _legacyDoc(2), _legacyDoc(3)];
    final api = _RecoveryTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.palette') {
          // Exact Rust `workbench.rs:36` predicate: LIKE on id or sellerTitle.number.
          final hits = docs
              .where(
                (d) =>
                    (d['id'] as String).contains(term) ||
                    (d['number'] as String).contains(term),
              )
              .map((d) => <String, Object?>{'id': d['id'], 'label': d['number']})
              .toList();
          return {'items': hits};
        }
        return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': docs};
      },
    );

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            page: {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': docs},
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    // Must NOT claim total queue size == 3 when server omitted queueCount.
    expect(find.byKey(const ValueKey('chief_queue_count')), findsNothing);
    expect(find.text('В очереди: 3'), findsNothing);
    expect(find.byKey(const ValueKey('chief_queue_loaded_count')), findsOneWidget);
    expect(find.text('Загружено: 3'), findsOneWidget);
    expect(find.text('Текущая страница'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attention_count')), findsNothing);
    expect(find.byKey(const ValueKey('chief_attention_loaded_count')), findsNothing);

    // Search by real supported key '184' finds doc_legacy_1.
    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, '184');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_search_row_doc_legacy_1')), findsOneWidget);

    // Search by unsupported attention text 'внимание' yields empty against real predicate.
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_filter_empty')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
}
