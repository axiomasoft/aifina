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
const _secretLeak = 'СЕКРЕТ_КЛИЕНТА_ИНН_7707083893';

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

PersonaJson _shellPayload({String orgId = _orgA, String orgTitle = 'ООО «Альфа»', String period = '2026-12'}) {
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
    'orgId': orgId,
    'orgTitle': orgTitle,
    'period': period,
    'freshness': 'Снимок s7 · 2026-12-21',
    'active': destinations.first,
    'destinations': destinations,
  };
}

PersonaJson _upd184({String orgId = _orgA}) => {
  'id': 'doc_upd_184',
  'orgId': orgId,
  'revision': 1,
  'docKind': 'УПД',
  'number': '№184',
  'date': '2026-12-20',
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
  'ocrBoxes': [
    {'field': 'doc_number', 'label': 'OCR number'},
  ],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '50000', 'currency': 'RUB'}},
  ],
};

List<PersonaJson> _e16Drafts({String orgId = _orgA}) => [
  _upd184(orgId: orgId),
  _act42(orgId: orgId),
  for (var i = 3; i <= 24; i++)
    {
      'id': 'doc_reg_$i',
      'orgId': orgId,
      'revision': 1,
      'docKind': 'УПД',
      'number': '№$i',
      'date': '2026-12-18',
      'resources': <String, Object?>{},
      'ocrBoxes': <Object?>[],
      'lines': [
        {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '10000', 'currency': 'RUB'}},
      ],
    },
];

class _StubTransport implements PersonaTransport {
  _StubTransport({
    this.onLoad,
    this.onActivate,
    this.onPost,
  });

  final Future<PersonaJson> Function(String screen, String term)? onLoad;
  final Future<void> Function(String role)? onActivate;
  final Future<PersonaJson> Function(PersonaJson draft)? onPost;
  int postCalls = 0;
  int journalReads = 0;
  final searchTerms = <String>[];

  @override
  Future<void> activate(String role) async {
    if (onActivate != null) return onActivate!(role);
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.palette') searchTerms.add(term);
    if (screen == 'studio.journal') journalReads++;
    if (onLoad != null) return onLoad!(screen, term);
    throw UnimplementedError('Unexpected load($screen, $term)');
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    postCalls++;
    if (onPost != null) return onPost!(draft);
    throw StateError('Unexpected postDraft');
  }
}

void main() {
  testWidgets('Confirmed-empty queue offers unsaved receipt form; unconfirmed empty hides it', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _StubTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[],
          'queueCount': 0,
          'attentionCount': 0,
          'queueEmptyConfirmed': true,
          'canCreateDraft': true,
        },
        _ => throw ArgumentError(screen),
      },
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);
    expect(find.text('Создать поступление'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_unsaved_receipt_form')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_unsaved_badge')), findsOneWidget);
    expect(find.text('Не сохранено'), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('chief_unsaved_receipt_form')),
        matching: find.text('Компания · ООО «Альфа»'),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('chief_unsaved_receipt_form')),
        matching: find.text('Период · 2026-12'),
      ),
      findsOneWidget,
    );

    final numField = find.descendant(
      of: find.byKey(const ValueKey('chief_unsaved_number')),
      matching: find.byType(EditableText),
    );
    await t.enterText(numField, 'ПСТ-001');
    await t.pump();

    // Close and reopen preserves local unsaved input with 0 writes.
    await t.tap(find.byKey(const ValueKey('chief_unsaved_close_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_unsaved_receipt_form')), findsNothing);
    await t.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(numField).controller.text, 'ПСТ-001');
    expect(api.postCalls, 0);

    // Explicit reset clears local input.
    await t.tap(find.byKey(const ValueKey('chief_unsaved_reset_btn')));
    await t.pumpAndSettle();
    expect(t.widget<EditableText>(numField).controller.text, '');
    expect(api.postCalls, 0);

    // Unconfirmed empty cases must hide 'Создать поступление'.
    for (final page in <PersonaJson>[
      {'orgId': _orgA, 'screen': _chiefScreen()},
      {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[], 'queueEmptyConfirmed': false},
      {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[], 'queueCount': 3},
    ]) {
      await t.pumpWidget(
        AfAppRoot(
          home: AfPage(
            body: DetailSplitDocWorkbench(
              key: UniqueKey(),
              page: page,
              api: api,
              orgId: _orgA,
              active: true,
              bookmark: (_) {},
            ),
          ),
        ),
      );
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    }
    expect(t.takeException(), isNull);
  });

  testWidgets('E16: 24 docs, 2 attention, open UPD 184 line 3, return and history Back/Forward preserve filter & focus', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final allDrafts = _e16Drafts();
    final api = _StubTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.chief_workbench' when term == '=doc_upd_184' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_upd184()],
          'queueCount': 24,
          'attentionCount': 2,
        },
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': allDrafts,
          'queueCount': 24,
          'attentionCount': 2,
        },
        'studio.palette' when term == 'внимание' => {
          'orgId': _orgA,
          'items': [
            {
              'id': 'doc_upd_184',
              'label': 'УПД №184',
              'needsAttention': true,
              'attentionReason': 'Строка 3: Ошибка склада',
            },
            {
              'id': 'doc_act_42',
              'label': 'Акт №42',
              'needsAttention': true,
              'attentionReason': 'Нет подписи',
            },
          ],
        },
        'studio.palette' => {'orgId': _orgA, 'items': <PersonaJson>[]},
        _ => throw ArgumentError('$screen?$term'),
      },
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Context bar preserved.
    expect(find.byKey(const ValueKey('shell_context_company')), findsOneWidget);
    expect(
      t.widget<Text>(find.byKey(const ValueKey('shell_context_company'))).data,
      'Компания · ООО «Альфа»',
    );
    expect(
      t.widget<Text>(find.byKey(const ValueKey('shell_context_period'))).data,
      'Период · 2026-12',
    );
    expect(find.text('В очереди: 24'), findsOneWidget);
    expect(find.text('Требуют внимания: 2'), findsOneWidget);

    // Switch from detail to queue list to inspect both attention rows.
    await t.tap(find.byKey(const ValueKey('chief_back_to_queue_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_queue_row_attention_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_queue_row_attention_doc_act_42')), findsOneWidget);

    // Filter queue by 'внимание'.
    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_search_row_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_search_row_doc_act_42')), findsOneWidget);

    // Open УПД №184 explicitly (not Акт №42).
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_upd_184')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_line_issue_3'))).data, 'Ошибка склада');
    expect(find.text('line_3 3\u00a0500,50 RUB'), findsOneWidget);
    expect(find.text('doc_act_42'), findsNothing);
    // Exact issue line receives focus.
    final line3Focus = t.widget<Focus>(find.byKey(const ValueKey('chief_line_doc_upd_184_3')));
    expect(line3Focus.focusNode?.hasFocus, isTrue);

    // History Back restores queue with same filter and row focus.
    await t.tap(find.byKey(const ValueKey('chief_history_back_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(t.widget<EditableText>(filterInput).controller.text, 'внимание');
    expect(find.byKey(const ValueKey('chief_search_row_doc_upd_184')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_search_row_doc_act_42')), findsOneWidget);
    expect(
      find.ancestor(
        of: find.byKey(const ValueKey('chief_search_row_doc_upd_184')),
        matching: find.byWidgetPredicate((w) => w is Semantics && w.properties.selected == true),
      ),
      findsOneWidget,
    );
    final rowFocus = t.widget<Focus>(
      find.ancestor(
        of: find.byKey(const ValueKey('chief_search_row_doc_upd_184')),
        matching: find.byType(Focus),
      ).first,
    );
    expect(rowFocus.focusNode?.hasFocus, isTrue);

    // History Forward reopens УПД №184 line 3.
    await t.tap(find.byKey(const ValueKey('chief_history_forward_btn')));
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');
    expect(find.byKey(const ValueKey('chief_line_issue_3')), findsOneWidget);

    // Return button also restores queue with same filter & selected row.
    await t.tap(find.byKey(const ValueKey('chief_back_to_queue_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(t.widget<EditableText>(filterInput).controller.text, 'внимание');
    expect(t.takeException(), isNull);
  });

  testWidgets('Disappearing document re-reads active filter and shows remaining Act 42 without auto-substitution', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var doc184Gone = false;
    final api = _StubTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.shell' => _shellPayload(),
        'studio.chief_workbench' when term == '=doc_upd_184' && doc184Gone => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_act42()],
          'queueCount': 23,
          'attentionCount': 1,
        },
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_upd184(), _act42()],
          'queueCount': 24,
          'attentionCount': 2,
        },
        'studio.palette' when term == 'внимание' => {
          'orgId': _orgA,
          'items': [
            if (!doc184Gone)
              {'id': 'doc_upd_184', 'label': 'УПД №184', 'needsAttention': true},
            {'id': 'doc_act_42', 'label': 'Акт №42', 'needsAttention': true},
          ],
        },
        _ => {'orgId': _orgA, 'items': <PersonaJson>[]},
      },
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    final filterInput = find.descendant(
      of: find.byKey(const ValueKey('chief_queue_filter_input')),
      matching: find.byType(EditableText),
    );
    await t.enterText(filterInput, 'внимание');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(api.searchTerms, ['внимание']);

    // Document disappears before opening.
    doc184Gone = true;
    await t.tap(find.byKey(const ValueKey('chief_search_row_doc_upd_184')));
    await t.pumpAndSettle();

    // Filter was re-read; missing notice shown; Act 42 remains in list, NOT auto-opened!
    expect(api.searchTerms, ['внимание', 'внимание']);
    expect(find.byKey(const ValueKey('chief_doc_missing_notice')), findsOneWidget);
    expect(find.textContaining('УПД №184 больше не найден'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_search_row_doc_act_42')), findsOneWidget);
    expect(find.text('В очереди: 23'), findsOneWidget);
    expect(find.text('Требуют внимания: 1'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Negative transitions: 503/403 pre-login & post-login, retry recovery, role/org switch, stale response', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // 1. 503 before login -> error banner + retry recovers queue; 403 before login -> safe error without secret leak.
    var shellMode = '503';
    var queueMode = 'ok';
    Completer<PersonaJson>? staleOrgARefresh;
    final api = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.shell') {
          if (shellMode == '503') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:unavailable',
              code: 'aifina.transport.unavailable',
              status: 503,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-pre-503',
              retryable: true,
            );
          }
          if (shellMode == '403') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-pre-403',
              retryable: false,
            );
          }
          return _shellPayload();
        }
        if (screen == 'studio.chief_workbench') {
          if (queueMode == '503') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:unavailable',
              code: 'aifina.transport.unavailable',
              status: 503,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-queue-503',
              retryable: true,
            );
          }
          if (queueMode == '403') {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:forbidden',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: _secretLeak,
              detail: _secretLeak,
              traceId: 'req-queue-403',
              retryable: false,
            );
          }
          if (queueMode == 'stale') {
            staleOrgARefresh = Completer<PersonaJson>();
            return staleOrgARefresh!.future;
          }
          if (queueMode == 'mismatch') {
            return {
              'orgId': _orgB,
              'screen': _chiefScreen(),
              'drafts': [_upd184(orgId: _orgB)],
            };
          }
          return {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_upd184()],
            'queueCount': 1,
            'attentionCount': 1,
          };
        }
        if (screen == 'studio.owner_cockpit') {
          return {'orgId': _orgA, 'screen': _ownerScreen()};
        }
        throw ArgumentError(screen);
      },
      onActivate: (role) async {
        if (role == 'owner' && queueMode == 'role403') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:forbidden',
            code: 'aifina.auth.role_revoked',
            status: 403,
            title: _secretLeak,
            detail: _secretLeak,
            traceId: 'req-role-403',
            retryable: false,
          );
        }
      },
    );

    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_error_banner')), findsOneWidget);
    expect(find.text('Код обращения · req-pre-503'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // Retry recovers into queue.
    shellMode = 'ok';
    await t.tap(find.byKey(const ValueKey('shell_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');

    // 2. 503 after login during refresh -> error + retry, NEVER shows create button.
    queueMode = '503';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('req-queue-503'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    queueMode = 'ok';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'УПД №184');

    // 3. 403 after login during refresh -> clears queue & detail, shows safe code + support ref.
    queueMode = '403';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_queue_row_doc_upd_184')), findsNothing);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.textContaining('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.textContaining('req-queue-403'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);

    // 4. Org mismatch rejected.
    queueMode = 'mismatch';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.textContaining('Контекст компании не совпадает'), findsOneWidget);

    // 5. Role switch 403 clears shell context.
    queueMode = 'ok';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_queue_row_doc_upd_184')), findsOneWidget);
    queueMode = 'role403';
    await t.tap(find.text('Руководитель'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_queue_row_doc_upd_184')), findsNothing);
    expect(find.text('aifina.auth.role_revoked'), findsOneWidget);
    expect(find.text('Код обращения · req-role-403'), findsOneWidget);
    expect(find.textContaining(_secretLeak), findsNothing);

    // 6. Pre-login 403 shows auth error with no queue.
    shellMode = '403';
    await t.pumpWidget(
      AfDualPersonaShell(key: const ValueKey('pre_403_shell'), api: api, orgId: _orgA, account: const SizedBox()),
    );
    await t.pumpAndSettle();
    expect(find.text('aifina.auth.permission_denied'), findsOneWidget);
    expect(find.text('Код обращения · req-pre-403'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_queue_panel')), findsNothing);

    // 7. Delayed orgA refresh arriving after org switch to orgB is discarded.
    queueMode = 'stale';
    final orgBPage = {
      'orgId': _orgB,
      'screen': _chiefScreen(),
      'drafts': [_act42(orgId: _orgB)],
      'queueCount': 1,
      'attentionCount': 1,
    };
    final orgAPage = {
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_upd184(orgId: _orgA)],
      'queueCount': 1,
      'attentionCount': 1,
    };
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            page: orgAPage,
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pump();
    // Switch org to orgB before orgA refresh resolves.
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            page: orgBPage,
            api: api,
            orgId: _orgB,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    staleOrgARefresh!.complete(orgAPage);
    await t.pumpAndSettle();
    expect(t.widget<Text>(find.byKey(const ValueKey('chief_detail_title'))).data, 'Акт №42');
    expect(find.byKey(const ValueKey('chief_queue_row_doc_upd_184')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('Lost POST response keeps uncertain state without duplicate write, reconciles read-only, and legacy payload works at 320px/200%', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _StubTransport(
      onLoad: (screen, term) async => switch (screen) {
        'studio.chief_workbench' => {
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': <PersonaJson>[],
        },
        'studio.journal' => {
          'journalEntryId': 'jrn_01J00000000000000000000099',
          'cmdReceiptId': 'cmd_01J00000000000000000000099',
        },
        _ => throw ArgumentError(screen),
      },
      onPost: (_) async {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:network:timeout',
          code: 'aifina.network.timeout',
          status: 504,
          title: 'Timeout',
          detail: 'Gateway timeout',
          traceId: 'req-post-504',
          retryable: true,
        );
      },
    );

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: DetailSplitDocWorkbench(
            page: {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [
                {
                  ..._upd184(),
                  'idempotencyKey': 'cmd_01J00000000000000000000099',
                },
              ],
              'queueCount': 1,
              'attentionCount': 1,
            },
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      ),
    );
    await t.pumpAndSettle();

    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();

    // POST interrupted: 1 write, uncertain card visible, empty-queue create button HIDDEN.
    expect(api.postCalls, 1);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsOneWidget);
    expect(find.textContaining('req-post-504'), findsWidgets);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // Reconcile read-only confirms journal entry with 0 extra POST calls.
    await t.tap(find.byKey(const ValueKey('chief_reconcile_btn_doc_upd_184')));
    await t.pumpAndSettle();
    expect(api.postCalls, 1);
    expect(api.journalReads, 1);
    expect(find.text('doc_upd_184 POSTED jrn_01J00000000000000000000099'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attempt_uncertain_doc_upd_184')), findsNothing);

    // Legacy response without optional attention metadata works cleanly on narrow 320x568 @ 200%.
    await t.binding.setSurfaceSize(const Size(320, 568));
    await t.pumpWidget(
      MediaQuery(
        data: const MediaQueryData(size: Size(320, 568), textScaler: TextScaler.linear(2.0)),
        child: AfAppRoot(
          home: AfPage(
            body: SingleChildScrollView(
              child: DetailSplitDocWorkbench(
                key: const ValueKey('legacy_narrow'),
                page: {
                  'orgId': _orgA,
                  'screen': _chiefScreen(),
                  'drafts': [
                    {
                      'id': 'doc_legacy_1',
                      'date': '2026-12-15',
                      'number': 'Legacy 1',
                      'resources': <String, Object?>{},
                      'ocrBoxes': <Object?>[],
                      'lines': [
                        {'id': 'line', 'amount': {'minor': '1250050', 'currency': 'RUB'}},
                      ],
                    },
                  ],
                },
                api: api,
                orgId: _orgA,
                active: true,
                bookmark: (_) {},
              ),
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('line 12\u00a0500,50 RUB'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_attention_count')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
