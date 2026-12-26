import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_client/src/workbench/queue_helpers.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _secretLeak = 'СЕКРЕТ_КЛИЕНТА_ИНН_7707083893';
const _secretJournal = 'jrn_01J00000000000000000000077';
const _sampleReceipt = 'cmd_01J00000000000000000000077';

PersonaJson _chiefScreen({bool includePostingToolbar = true}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
  if (!includePostingToolbar) {
    final doc = Map<String, Object?>.from(screen['document'] as PersonaJson);
    final schema = Map<String, Object?>.from(doc['schemaJson'] as PersonaJson);
    final root = Map<String, Object?>.from(schema['root'] as PersonaJson);
    final children = (root['children'] as List<Object?>)
        .whereType<PersonaJson>()
        .where((n) => n['id'] != 'posting_toolbar')
        .toList();
    root['children'] = children;
    schema['root'] = root;
    doc['schemaJson'] = schema;
    screen['document'] = doc;
  }
  return screen;
}

PersonaJson _ownerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

PersonaJson _upd184({String orgId = _orgA, String id = 'doc_upd_184', String number = '№184'}) => {
  'id': id,
  'orgId': orgId,
  'revision': 1,
  'docKind': 'УПД',
  'number': number,
  'date': '2026-12-20',
  'idempotencyKey': _sampleReceipt,
  'resources': <String, Object?>{},
  'ocrBoxes': [
    {'field': 'doc_number', 'label': 'OCR number'},
  ],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '100000', 'currency': 'RUB'}},
  ],
};

PersonaJson _act42({String orgId = _orgA}) => {
  'id': 'doc_act_42',
  'orgId': orgId,
  'revision': 1,
  'docKind': 'Акт',
  'number': '№42',
  'date': '2026-12-19',
  'resources': <String, Object?>{},
  'ocrBoxes': <Object?>[],
  'lines': [
    {'id': 'line_1', 'lineNo': 1, 'amount': {'minor': '50000', 'currency': 'RUB'}},
  ],
};

class _StubTransport implements PersonaTransport {
  _StubTransport({
    required this.onLoad,
    this.onActivate,
  });

  final Future<PersonaJson> Function(String screen, String term) onLoad;
  final Future<void> Function(String role)? onActivate;

  int postCalls = 0;
  int activateCalls = 0;
  int journalReads = 0;
  final List<String> loadCalls = <String>[];

  @override
  Future<PersonaJson> load(String screen, [String term = '']) {
    loadCalls.add('$screen|$term');
    if (screen == 'studio.journal') journalReads++;
    return onLoad(screen, term);
  }

  @override
  Future<void> activate(String role) async {
    activateCalls++;
    await onActivate?.call(role);
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) {
    postCalls++;
    return Future.value({
      'cmdReceiptId': _sampleReceipt,
      'aggregateId': draft['id'],
    });
  }
}

Widget _wrap(Widget child, {Size size = const Size(1366, 768), double textScale = 1.0}) =>
    MediaQuery(
      data: MediaQueryData(size: size, textScaler: TextScaler.linear(textScale)),
      child: AfAppRoot(home: AfPage(body: child)),
    );

void main() {
  test('Queue helper classifies network, delayed, server, auth errors and completeness states', () {
    expect(classifyQueueError(const SocketException('offline')), QueueErrorKind.network);
    expect(classifyQueueError(TimeoutException('slow')), QueueErrorKind.delayed);
    expect(
      classifyQueueError(
        const ProblemDetails(
          type: 'urn:aifina:problem:network:timeout',
          code: 'aifina.network.timeout',
          status: 504,
          title: 'Gateway Timeout',
          detail: 'Timeout',
          traceId: 'req-504',
          retryable: true,
        ),
      ),
      QueueErrorKind.delayed,
    );
    expect(
      classifyQueueError(
        const ProblemDetails(
          type: 'urn:aifina:problem:server:unavailable',
          code: 'aifina.server.unavailable',
          status: 503,
          title: 'Unavailable',
          detail: 'Down',
          traceId: 'req-503',
          retryable: true,
        ),
      ),
      QueueErrorKind.server,
    );
    expect(
      canCreateReceipt(pageCanCreate: false, hasPostingToolbar: true),
      isFalse,
    );
    expect(
      canCreateReceipt(pageCanCreate: null, hasPostingToolbar: false),
      isFalse,
    );
    expect(
      canCreateReceipt(pageCanCreate: null, hasPostingToolbar: true),
      isFalse,
    );
    expect(
      canCreateReceipt(pageCanCreate: true, hasPostingToolbar: false),
      isTrue,
    );
    expect(
      isQueueEmptyConfirmed(
        hasDraftsArray: true,
        queueCount: 0,
        queueEmptyConfirmedFlag: true,
        queueComplete: false,
        visibleQueueCount: 0,
        attemptsCount: 0,
        hasError: false,
        loading: false,
        hasFilter: false,
      ),
      isFalse,
    );
    expect(
      isQueueEmptyConfirmed(
        hasDraftsArray: true,
        queueCount: null,
        queueEmptyConfirmedFlag: null,
        queueComplete: null,
        visibleQueueCount: 0,
        attemptsCount: 0,
        hasError: false,
        loading: false,
        hasFilter: false,
      ),
      isFalse,
    );
    expect(
      isQueueEmptyConfirmed(
        hasDraftsArray: true,
        queueCount: 0,
        queueEmptyConfirmedFlag: true,
        queueComplete: true,
        queueNeedsRefresh: true,
        visibleQueueCount: 0,
        attemptsCount: 0,
        hasError: false,
        loading: false,
        hasFilter: false,
      ),
      isFalse,
    );
  });

  testWidgets('K1 distinguishes empty, zero-turnover, filtered-empty, incomplete, network, and delayed states with 0 writes', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var mode = 'empty';
    final api = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.palette') return {'items': <PersonaJson>[]};
        return switch (mode) {
          'network' => throw const SocketException('Network unreachable'),
          'delayed' => throw const ProblemDetails(
            type: 'urn:aifina:problem:network:timeout',
            code: 'aifina.network.timeout',
            status: 504,
            title: 'Gateway timeout',
            detail: 'Timeout',
            traceId: 'req-k1-504',
            retryable: true,
          ),
          'incomplete' => {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueComplete': false,
            'queueEmptyConfirmed': false,
            'asOf': '2026-12-24T01:00:00Z',
          },
          'zero_turnover' => {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'turnoverZero': true,
            'canCreateDraft': true,
            'asOf': '2026-12-24T01:05:00Z',
          },
          _ => {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': true,
            'asOf': '2026-12-24T01:00:00Z',
          },
        };
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': true,
            'asOf': '2026-12-24T01:00:00Z',
          },
          api: api,
          orgId: _orgA,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12',
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();

    // Confirmed empty state with completeness and timestamp.
    expect(find.text('Состояние: empty'), findsOneWidget);
    expect(find.text('Полная (документов нет)'), findsOneWidget);
    expect(find.text('Время · 2026-12-24T01:00:00Z'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);

    // Open unsaved receipt form explicitly.
    await t.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_unsaved_badge')), findsOneWidget);
    expect(find.textContaining('ООО «Альфа»'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('chief_unsaved_close_btn')));
    await t.pumpAndSettle();

    // Active filter with 0 matches -> filtered-empty, clear filter available, create hidden.
    await t.enterText(find.byKey(const ValueKey('chief_queue_filter_input')), 'нет_такого');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: filtered-empty'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_filter_empty')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    await t.tap(find.byKey(const ValueKey('chief_filter_clear_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: empty'), findsOneWidget);

    // Network disconnect -> distinct error + retry.
    mode = 'network';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: error'), findsOneWidget);
    expect(find.textContaining('Нет связи с сервером'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_retry_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // Delayed exchange (504) -> distinct delay message + support ref + retry.
    mode = 'delayed';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('Задержка обмена'), findsOneWidget);
    expect(find.textContaining('req-k1-504'), findsWidgets);

    // Incomplete slice -> unconfirmed, no create button.
    mode = 'incomplete';
    await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: unconfirmed'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_queue_unconfirmed_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // Zero turnover -> distinct zero-turnover state, creation allowed.
    mode = 'zero_turnover';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: zero-turnover'), findsOneWidget);
    expect(find.text('Полная (нулевой оборот)'), findsOneWidget);
    expect(find.text('Время · 2026-12-24T01:05:00Z'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_zero_turnover_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);

    expect(api.postCalls, 0);
    expect(api.activateCalls, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('Permission denied (canCreateDraft: false and legacy schema without posting_toolbar) hides create and never switches role', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _StubTransport(onLoad: (_, _) async => {'items': <PersonaJson>[]});

    // Explicit canCreateDraft: false.
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('deny_explicit'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(includePostingToolbar: true),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': false,
          },
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_denied')), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('chief_request_access_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_access_request_notice')), findsOneWidget);
    expect(api.activateCalls, 0);
    expect(api.postCalls, 0);

    // Legacy read-only schema without posting_toolbar and without canCreateDraft.
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('deny_legacy'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(includePostingToolbar: false),
            'drafts': <PersonaJson>[],
          },
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_queue_unconfirmed_notice')), findsOneWidget);
    expect(api.activateCalls, 0);
    expect(api.postCalls, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('K2 hides document, journal statuses, palette, and late search after 403, then opens allowed doc after separate chief login', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final lateSearch = Completer<PersonaJson>();
    var chiefAllowed = true;
    final api = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.palette') return lateSearch.future;
        if (screen == 'studio.journal') {
          return {'journalEntryId': _secretJournal, 'cmdReceiptId': _sampleReceipt};
        }
        if (screen == 'studio.chief_workbench' && term == 'refresh_403') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:denied',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Forbidden',
            detail: _secretLeak,
            traceId: 'req-k2-403',
          );
        }
        if (screen == 'studio.chief_workbench') {
          if (!chiefAllowed) {
            throw const ProblemDetails(
              type: 'urn:aifina:problem:auth:denied',
              code: 'aifina.auth.permission_denied',
              status: 403,
              title: 'Forbidden',
              detail: _secretLeak,
              traceId: 'req-k2-403',
            );
          }
          return {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_upd184()],
            'queueCount': 1,
            'queueComplete': true,
          };
        }
        throw ArgumentError(screen);
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_upd184()],
            'queueCount': 1,
            'queueComplete': true,
          },
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();

    // Post once so a journalEntryId exists in statuses.
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.textContaining(_secretJournal), findsOneWidget);

    // Start an in-flight search, then revoke access and trigger 403.
    await t.enterText(find.byKey(const ValueKey('chief_queue_filter_input')), 'секрет');
    await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
    await t.pump();
    chiefAllowed = false;
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();

    // Complete late search after 403: must NOT leak any results.
    lateSearch.complete({
      'items': [
        {'id': 'doc_secret', 'label': _secretLeak},
      ],
    });
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('req-k2-403'), findsWidgets);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.textContaining(_secretJournal), findsNothing);
    expect(find.text('Command palette'), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_request_access_btn')), findsOneWidget);

    // Separate chief sign-in via shell switches role cleanly and opens allowed document.
    var shellRole = 'owner';
    final shellApi = _StubTransport(
      onActivate: (role) async => shellRole = role,
      onLoad: (screen, term) async {
        final destinations = <PersonaJson>[
          {
            'role': 'owner',
            'screenKey': 'studio.owner_cockpit',
            'title': 'Руководитель',
            'navSections': ['cockpit', 'cash'],
          },
          {
            'role': 'chief_accountant',
            'screenKey': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
            'navSections': ['primary_docs', 'ledger'],
          },
        ];
        if (screen == 'studio.shell') {
          return {
            'orgId': _orgA,
            'orgTitle': 'ООО «Альфа»',
            'period': '2026-12',
            'active': destinations.firstWhere((d) => d['role'] == shellRole),
            'destinations': destinations,
          };
        }
        if (screen == 'studio.owner_cockpit') {
          return {'orgId': _orgA, 'screen': _ownerScreen()};
        }
        if (screen == 'studio.chief_workbench') {
          chiefAllowed = true;
          return {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_upd184()],
            'queueCount': 1,
            'queueComplete': true,
          };
        }
        throw ArgumentError(screen);
      },
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: shellApi,
        orgId: _orgA,
        account: const Text('Account'),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();
    expect(find.textContaining('№184'), findsWidgets);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('Draft survives queue growth and resize; refresh probes past page 1; empty positional reload avoids false empty; posted unlocks empty create', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var queueMode = 'empty';
    var posEmptyCalledBase = false;
    final api = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal') {
          return {'journalEntryId': _secretJournal, 'cmdReceiptId': _sampleReceipt};
        }
        if (screen == 'studio.chief_workbench') {
          if (term == '=doc_missing') {
            return {'orgId': _orgA, 'screen': _chiefScreen(), 'drafts': <PersonaJson>[]};
          }
          if (term == '=doc_page2') {
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_upd184(id: 'doc_page2', number: '№202')],
              'queueCount': 4,
            };
          }
          if (term.isEmpty && queueMode == 'with_page2') {
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_act42()],
              'queueCount': 4,
              'queueComplete': false,
            };
          }
          if (term.isEmpty && queueMode == 'new_arrived') {
            posEmptyCalledBase = true;
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_act42()],
              'queueCount': 1,
              'queueComplete': true,
              'canCreateDraft': true,
            };
          }
          return {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': true,
          };
        }
        return {'items': <PersonaJson>[]};
      },
    );

    // 1. Start unsaved draft, hide, resize to 320x568 @ 200%, and refresh with a new doc arriving.
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('draft_survival'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': true,
          },
          api: api,
          orgId: _orgA,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12',
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_create_receipt_btn')));
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_number')), 'П-101');
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_unsaved_close_btn')));
    await t.pumpAndSettle();

    queueMode = 'new_arrived';
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(posEmptyCalledBase, isTrue);
    expect(find.byKey(const ValueKey('chief_unsaved_resume_btn')), findsOneWidget);

    await t.binding.setSurfaceSize(const Size(320, 568));
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('draft_survival'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueCount': 0,
            'queueComplete': true,
            'queueEmptyConfirmed': true,
            'canCreateDraft': true,
          },
          api: api,
          orgId: _orgA,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12',
          active: true,
          bookmark: (_) {},
        ),
        size: const Size(320, 568),
        textScale: 2.0,
      ),
    );
    await t.pumpAndSettle();
    await t.ensureVisible(find.byKey(const ValueKey('chief_unsaved_resume_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_unsaved_resume_btn')));
    await t.pumpAndSettle();
    expect(find.text('П-101'), findsWidgets);
    expect(t.takeException(), isNull);

    // 2. Refresh probes doc past page 1 and keeps it open without false missing notice.
    await t.binding.setSurfaceSize(const Size(1366, 768));
    queueMode = 'with_page2';
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('page2_probe'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_upd184(id: 'doc_page2', number: '№202')],
            'queueCount': 4,
          },
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_doc_missing_notice')), findsNothing);
    expect(find.textContaining('№202'), findsWidgets);

    // 3. Posted attempt does NOT block empty-queue creation once queue is confirmed empty.
    queueMode = 'empty';
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining(_secretJournal), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('Q01: shell bookmark restore reloads base queue when positional slice is empty and keeps earlier doc without offering create', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var shellRole = 'chief_accountant';
    var updGone = false;
    final chiefTerms = <String>[];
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
    final api = _StubTransport(
      onActivate: (role) async => shellRole = role,
      onLoad: (screen, term) async {
        if (screen == 'studio.shell') {
          return {
            'orgId': _orgA,
            'orgTitle': 'ООО «Альфа»',
            'period': '2026-12',
            'active': destinations.firstWhere((d) => d['role'] == shellRole),
            'destinations': destinations,
          };
        }
        if (screen == 'studio.owner_cockpit') {
          return {'orgId': _orgA, 'screen': _ownerScreen()};
        }
        if (screen == 'studio.chief_workbench') {
          chiefTerms.add(term);
          if (!updGone) {
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_upd184()],
            };
          }
          // Server executes `d.id >= $3 LIMIT 3`: earlier doc_act_42 < doc_upd_184 is omitted.
          if (term == '=doc_upd_184') {
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': <PersonaJson>[],
              'queueEmptyConfirmed': true,
              'queueComplete': true,
              'canCreateDraft': true,
            };
          }
          return {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': [_act42()],
            'dimensions': <PersonaJson>[],
          };
        }
        throw ArgumentError(screen);
      },
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        account: const Text('Account'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('№184'), findsWidgets);

    // Leave to owner, remove bookmarked doc_upd_184, return to chief_accountant.
    await t.tap(find.text('Руководитель'));
    await t.pumpAndSettle();
    updGone = true;
    await t.tap(find.text('Главный бухгалтер'));
    await t.pumpAndSettle();

    expect(chiefTerms, containsAllInOrder(['=doc_upd_184', '']));
    expect(find.byKey(const ValueKey('chief_doc_missing_notice')), findsOneWidget);
    expect(find.textContaining('№42'), findsWidgets);
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // Direct widget mount with empty positional slice never flashes create before base reload resolves.
    final baseReload = Completer<PersonaJson>();
    final directApi = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.chief_workbench' && term.isEmpty) {
          return baseReload.future;
        }
        return {'items': <PersonaJson>[]};
      },
    );
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('q01_direct'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(),
            'drafts': <PersonaJson>[],
            'queueEmptyConfirmed': true,
            'queueComplete': true,
            'canCreateDraft': true,
          },
          preferredDocId: 'doc_upd_184',
          expectExactDocOnRestore: true,
          api: directApi,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pump();
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    baseReload.complete({
      'orgId': _orgA,
      'screen': _chiefScreen(),
      'drafts': [_act42()],
      'dimensions': <PersonaJson>[],
    });
    await t.pumpAndSettle();
    expect(find.textContaining('№42'), findsWidgets);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('Q02: concurrent refresh and search with org mismatch keep retry enabled in both completion orders', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    const orgB = 'org_01J0000000000000000000000B';
    for (final searchFinishesFirst in [true, false]) {
      final refreshC = Completer<PersonaJson>();
      final searchC = Completer<PersonaJson>();
      var round = 0;
      final api = _StubTransport(
        onLoad: (screen, term) async {
          if (screen == 'studio.palette') return searchC.future;
          if (screen == 'studio.chief_workbench') {
            round++;
            if (round == 1) return refreshC.future;
            return {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_upd184()],
            };
          }
          throw ArgumentError(screen);
        },
      );

      await t.pumpWidget(
        _wrap(
          DetailSplitDocWorkbench(
            key: ValueKey('q02_$searchFinishesFirst'),
            page: {
              'orgId': _orgA,
              'screen': _chiefScreen(),
              'drafts': [_act42()],
            },
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      );
      await t.pumpAndSettle();

      // Start parallel refresh and search.
      await t.enterText(find.byKey(const ValueKey('chief_queue_filter_input')), 'alien');
      await t.tap(find.byKey(const ValueKey('chief_filter_apply_btn')));
      await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
      await t.pump();

      if (searchFinishesFirst) {
        searchC.complete({
          'items': [
            {'id': 'doc_foreign', 'orgId': orgB, 'label': _secretLeak},
          ],
        });
        await t.pump();
        refreshC.complete({
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_upd184()],
        });
        await t.pumpAndSettle();
      } else {
        refreshC.complete({
          'orgId': _orgA,
          'screen': _chiefScreen(),
          'drafts': [_upd184()],
        });
        await t.pump();
        searchC.complete({
          'items': [
            {'id': 'doc_foreign', 'orgId': orgB, 'label': _secretLeak},
          ],
        });
        await t.pumpAndSettle();
      }

      // Foreign data hidden, BOTH retry buttons enabled (not stuck loading).
      expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
      expect(find.textContaining(_secretLeak), findsNothing);
      final retryBtn = t.widget<AfButton>(find.byKey(const ValueKey('chief_retry_btn')));
      final refreshBtn = t.widget<AfButton>(find.byKey(const ValueKey('chief_refresh_btn')));
      expect(retryBtn.onPressed, isNotNull);
      expect(refreshBtn.onPressed, isNotNull);

      // Retry by same role recovers allowed orgA data.
      await t.tap(find.byKey(const ValueKey('chief_retry_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('chief_error_banner')), findsNothing);
      expect(find.textContaining('№184'), findsWidgets);
      expect(find.textContaining(_secretLeak), findsNothing);
    }
    expect(t.takeException(), isNull);
  });

  testWidgets('Q03: live legacy response without meta is unconfirmed and fail-closed; stale timestamp clears; post invalidates emptiness', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    PersonaJson nextPage = {
      'screen': _chiefScreen(includePostingToolbar: true),
      'drafts': <PersonaJson>[],
      'dimensions': <PersonaJson>[],
    };
    final api = _StubTransport(
      onLoad: (screen, term) async {
        if (screen == 'studio.journal') {
          return {'journalEntryId': _secretJournal, 'cmdReceiptId': _sampleReceipt};
        }
        return nextPage;
      },
    );

    // 1. Exact live backend shape (`persona.rs`: screen + drafts + dimensions, no flags/asOf/canCreateDraft).
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('q03_legacy'),
          page: nextPage,
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('Состояние: unconfirmed'), findsOneWidget);
    expect(find.text('Не подтверждена (неполный срез)'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_queue_unconfirmed_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_queue_timestamp')), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);

    // 2. Confirmed empty with missing canCreateDraft stays fail-closed even when posting_toolbar exists.
    nextPage = {
      'orgId': _orgA,
      'screen': _chiefScreen(includePostingToolbar: true),
      'drafts': <PersonaJson>[],
      'queueComplete': true,
      'queueEmptyConfirmed': true,
      'asOf': '2026-12-24T01:00:00Z',
    };
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: empty'), findsOneWidget);
    expect(find.text('Время · 2026-12-24T01:00:00Z'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_create_denied')), findsOneWidget);

    // 3. Transition from fresh response (with asOf) to response without timestamp clears stale timestamp.
    nextPage = {
      'orgId': _orgA,
      'screen': _chiefScreen(includePostingToolbar: true),
      'drafts': <PersonaJson>[],
      'dimensions': <PersonaJson>[],
    };
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_queue_timestamp')), findsNothing);
    expect(find.text('Состояние: unconfirmed'), findsOneWidget);

    // 4. Posting last document invalidates emptiness confirmation until a fresh base refresh runs.
    nextPage = {
      'orgId': _orgA,
      'screen': _chiefScreen(includePostingToolbar: true),
      'drafts': <PersonaJson>[],
      'queueCount': 0,
      'queueComplete': true,
      'queueEmptyConfirmed': true,
      'canCreateDraft': true,
    };
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('q03_post_invalidates'),
          page: {
            'orgId': _orgA,
            'screen': _chiefScreen(includePostingToolbar: true),
            'drafts': [_upd184()],
            'queueCount': 1,
            'queueComplete': true,
            'canCreateDraft': true,
          },
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Post document'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.text('Состояние: unconfirmed'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('chief_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.text('Состояние: empty'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
}
