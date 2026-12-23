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
    expect(find.byKey(const ValueKey('chief_create_denied')), findsOneWidget);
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
}
