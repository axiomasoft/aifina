import 'dart:async';
import 'dart:io';

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import '../grid/grid_edit_session.dart';
import 'catalog.dart';

String _id(String prefix) => prefix + operationId().substring(3);

class _Thread {
  final surfaceId = _id('thr');
  final messages = <AiChatEvent>[];
  String state = 'open', input = '';
  String? run;
  HttpClient? help;
}

enum ProposalState { active, stale, revoked, rejected, committed }

final class _ProposalStatus {
  const _ProposalStatus(this.state, {this.reason = '', this.currentRevision});
  final ProposalState state;
  final String reason;
  final int? currentRevision;
}

class ChatSession extends ChangeNotifier {
  ChatSession(this.api, this.screen, this.org, this.foreground, this.focus);
  final PersonaTransport api;
  final String screen;
  String org;
  final bool Function() foreground;
  final void Function(String) focus;
  final registry = UiDirectiveRegistry();
  final _threads = [_Thread()];
  final Map<AiChatEvent, _ProposalStatus> _proposalStates = <AiChatEvent, _ProposalStatus>{};
  int _index = 0, epoch = 0;
  int? _persona;
  bool assistantDisabled = false;
  String assistantDisabledReason = '';
  _Thread get _current => _threads[_index];

  ProposalState proposalStateOf(AiChatEvent card) =>
      _proposalStates[card]?.state ?? ProposalState.active;

  String proposalReasonOf(AiChatEvent card) => _proposalStates[card]?.reason ?? '';

  void disableAssistant([String reason = 'Помощник отключён. Задача доступна вручную из меню.']) {
    assistantDisabled = true;
    assistantDisabledReason = reason;
    for (final t in _threads) {
      if (t.state != 'committing') _cancel(t);
    }
    notifyListeners();
  }

  void openMenuFallback() {
    focus(screen);
  }

  void rejectProposal(AiChatEvent card) {
    if (proposalStateOf(card) != ProposalState.active) return;
    _proposalStates[card] = const _ProposalStatus(
      ProposalState.rejected,
      reason: 'Предложение отклонено. Изменения не внесены.',
    );
    _current.messages.add(const AiChatEvent('done', 'Предложение отклонено. Изменения не внесены.'));
    notifyListeners();
  }

  void _select(int index) {
    if (index == _threads.length) _threads.add(_Thread());
    _index = index;
    notifyListeners();
  }

  void stop() {
    _cancel(_current);
    notifyListeners();
  }

  void _cancel(_Thread t) {
    final id = t.run;
    t.run = null;
    if (t.help != null) {
      t.help!.close(force: true);
      t.help = null;
    } else if (id != null) {
      unawaited(api.cancelRun(id).catchError((Object error) => debugPrint('Cancellation unavailable')));
    }
  }

  @override
  void dispose() {
    for (final t in _threads) {
      if (t.state != 'committing') {
        _cancel(t);
      } else {
        t.run = null;
      }
      t.state = 'sealed_persona_switch';
      t.messages.clear();
      t.input = '';
    }
    _proposalStates.clear();
    super.dispose();
  }

  Future<void> _run(
    String label,
    Future<void> Function(_Thread, String, int) work, {
    void Function(Object error)? onError,
  }) async {
    final t = _current;
    if (assistantDisabled || t.run != null || t.state != 'open' || !foreground()) return;
    if (label.isNotEmpty) t.messages.add(AiChatEvent('user', label));
    final id = _id('tcl');
    t.run = id;
    notifyListeners();
    try {
      await work(t, id, epoch);
    } catch (error) {
      if (t.run == id) {
        if (onError != null) {
          onError(error);
        } else if (error is ProblemDetails && error.status == 503) {
          disableAssistant('Помощник недоступен (503). Выполните задачу вручную из меню.');
        } else {
          t.messages.add(
            AiChatEvent(
              'error',
              error is ProblemDetails && error.status == 403
                  ? 'Действие запрещено · ${error.code}'
                  : 'Запрос не выполнен. Проверьте данные.',
            ),
          );
        }
      }
    } finally {
      if (t.run == id) {
        t.run = null;
        t.state = 'open';
        notifyListeners();
      }
    }
  }

  bool _visible(_Thread t, int before) =>
      t == _current && foreground() && epoch == before && WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;

  void _validateCorrelation(PersonaJson meta, _Thread t, String id) {
    if ((meta.containsKey('catalog') && meta['catalog'] != catalog) ||
        (meta.containsKey('surfaceId') && meta['surfaceId'] != t.surfaceId) ||
        (meta.containsKey('functionCallId') && meta['functionCallId'] != id)) {
      throw const FormatException('correlation');
    }
  }

  void _validateDirective(PersonaJson d, String name, int before) {
    final scope = text(d['expectedOrgId']);
    if (!RegExp(r'^org_[0-7][0-9A-HJKMNP-TV-Z]{25}$').hasMatch(scope) ||
        (org.isNotEmpty && scope != org) ||
        d['expectedPersonaEpoch'] is! int ||
        (_persona != null && _persona != d['expectedPersonaEpoch'])) {
      throw const FormatException('rejected_persona_mismatch');
    }
    if (d['kind'] != name ||
        d['version'] != '1' ||
        d['applyIfBackground'] != false ||
        d['expectedScreenEpoch'] != before) {
      throw const FormatException('directive');
    }
    org = scope;
    _persona = d['expectedPersonaEpoch'] as int;
  }

  Future<void> _checkSourceRevision(AiChatEvent card) async {
    final draft = card.draft;
    if (draft == null || proposalStateOf(card) != ProposalState.active) return;
    final docId = text(draft['docId']);
    final expectedRev = draft['draftRevision'];
    if (expectedRev is! int) {
      _proposalStates[card] = const _ProposalStatus(
        ProposalState.revoked,
        reason: 'В предложении отсутствует редакция источника (draftRevision). Подтверждение снято.',
      );
      notifyListeners();
      return;
    }
    final expectedTotal = draft['total'] as PersonaJson?;
    await _run(
      '',
      (t, id, before) async {
        final result = await api.chatRpc(id, 'tools/call', {
          'name': 'ui__render_inline_table',
          '_meta': {'catalog': catalog, 'surfaceId': t.surfaceId, 'functionCallId': id},
          'arguments': callAgentFunction('ui.render_inline_table', docId, before),
        });
        if (t.run != id || epoch != before) return;
        final meta = result['_meta'];
        if (meta is! PersonaJson) throw const FormatException('directive');
        _validateCorrelation(meta, t, id);
        final d = meta['uiDirective'];
        if (d is! PersonaJson) throw const FormatException('directive');
        _validateDirective(d, 'ui.render_inline_table', before);
        final payload = d['payload'];
        if (payload is! PersonaJson) throw const FormatException('directive');
        if (payload['docId'] != docId) throw const FormatException('document');
        final liveRev = payload['draftRevision'];
        if (liveRev is! int) throw const FormatException('missing_revision');
        final liveStatus = payload['status'];
        final liveTotal = payload['total'];
        if (liveTotal != null && liveTotal is! PersonaJson) {
          throw const FormatException('directive');
        }
        final totalChanged = expectedTotal != null &&
            (liveTotal is! PersonaJson ||
                liveTotal['minor'] != expectedTotal['minor'] ||
                liveTotal['currency'] != expectedTotal['currency']);
        if (liveRev != expectedRev) {
          _proposalStates[card] = _ProposalStatus(
            ProposalState.stale,
            currentRevision: liveRev,
            reason:
                'Редакция источника устарела: было rev $expectedRev, стало rev $liveRev. Подтверждение снято.',
          );
          return;
        }
        if (liveStatus != 'DRAFT' || totalChanged) {
          _proposalStates[card] = _ProposalStatus(
            ProposalState.stale,
            currentRevision: liveRev,
            reason: 'Содержимое или статус источника изменились. Подтверждение снято.',
          );
          return;
        }
        _proposalStates[card] = _ProposalStatus(
          ProposalState.active,
          currentRevision: liveRev,
          reason: 'Редакция источника актуальна (rev $expectedRev).',
        );
      },
      onError: (error) {
        if (error is ProblemDetails && error.status == 503) {
          disableAssistant('Помощник недоступен (503). Выполните задачу вручную из меню.');
        } else if (error is ProblemDetails && error.status == 403) {
          _proposalStates[card] = const _ProposalStatus(
            ProposalState.revoked,
            reason: 'Доступ отозван. Действие убрано, задача доступна вручную из меню.',
          );
        } else if (error is ProblemDetails && error.status == 409) {
          _proposalStates[card] = const _ProposalStatus(
            ProposalState.stale,
            reason: 'Редакция источника устарела (409). Откройте текущую редакцию.',
          );
        } else if (error is FormatException) {
          final reason = switch (error.message) {
            'rejected_persona_mismatch' =>
              'Несовпадение организации или персоны в ответе проверки. Подтверждение снято.',
            'correlation' =>
              'Несовпадение корреляции ответа проверки. Подтверждение снято.',
            'document' =>
              'Несовпадение документа в ответе проверки. Подтверждение снято.',
            'missing_revision' =>
              'В ответе проверки отсутствует редакция источника (draftRevision). Подтверждение снято.',
            _ => 'Ответ проверки не прошёл валидацию. Подтверждение снято.',
          };
          _proposalStates[card] = _ProposalStatus(ProposalState.revoked, reason: reason);
        } else {
          _proposalStates[card] = const _ProposalStatus(
            ProposalState.active,
            reason: 'Не удалось проверить редакцию источника. Повторите попытку.',
          );
        }
      },
    );
  }

  Future<void> _tool(String name, String target, String label) => _run(label, (t, id, before) async {
    final result = await api.chatRpc(id, 'tools/call', {
      'name': name.replaceAll('.', '__'),
      '_meta': {'catalog': catalog, 'surfaceId': t.surfaceId, 'functionCallId': id},
      'arguments': callAgentFunction(name, target, before),
    });
    if (t.run != id) return;
    final meta = result['_meta'] as PersonaJson;
    _validateCorrelation(meta, t, id);
    AiChatEvent decode(PersonaJson data) =>
        AiChatEvent.decode({'catalog': catalog, 'surfaceId': t.surfaceId, 'functionCallId': id, ...data}, t.surfaceId, id);
    if (name == 'doc.propose_commit') {
      final card = decode({...meta['hitl'] as PersonaJson, 'kind': 'hitl_card'});
      if (card.draft?['docId'] != target) throw const FormatException('draft');
      t.messages.add(card);
    } else {
      final d = meta['uiDirective'] as PersonaJson;
      final payload = d['payload'] as PersonaJson;
      _validateDirective(d, name, before);
      if (name == 'ui.render_inline_table') {
        if (target.startsWith('doc_') && payload['docId'] != target) throw const FormatException('document');
        t.messages.add(decode({'kind': 'ui_directive', 'component': 'inline_table', 'payload': payload}));
      } else {
        checkEdge('ui_directive', 'action');
        if (payload['target'] != target) throw const FormatException('target');
        if (!_visible(t, before)) {
          t.messages.add(const AiChatEvent('stale_pending', 'Экран изменился. Повторите переход.'));
          return;
        }
        await registry.deliver({'kind': 'focus', 'id': _id('uid'), 'target': target}, focus, api.chatAck);
      }
    }
    if (t.run != id) return;
    for (final event in (meta['events'] as List<Object?>? ?? []).cast<PersonaJson>()) {
      if (!const ['text_delta', 'tool_status', 'usage_update', 'error', 'done', 'elicitation_card'].contains(event['kind'])) {
        throw const FormatException('event');
      }
      t.messages.add(AiChatEvent.decode(event, t.surfaceId, id));
    }
  });

  Future<void> _help() => _run('Справка по учёту', (t, id, before) async {
    final client = HttpClient();
    t.help = client;
    try {
      final answer = await api.cloudHelp(client).timeout(const Duration(seconds: 30));
      if (t.run == id) t.messages.add(AiChatEvent('help', answer));
    } finally {
      client.close(force: true);
      if (t.help == client) t.help = null;
    }
  });

  Future<void> _approve(AiChatEvent card, String proof) => _run(
    '',
    (t, id, before) async {
      if (t.messages.last != card ||
          proof.isEmpty ||
          !_visible(t, before) ||
          proposalStateOf(card) != ProposalState.active) {
        return;
      }
      final issued = await api.chatRpc(id, 'app/approve', {'draft': card.draft}, proof: proof);
      if (t.run != id || !_visible(t, before)) return;
      final token = text((issued['_meta'] as PersonaJson)['approval_token']);
      t.state = 'committing';
      notifyListeners();
      final committed = await api.chatRpc(_id('tcl'), 'tools/call', {
        'name': 'app__commit_approved',
        'arguments': {'draft': card.draft, 'approval_token': token},
      });
      if (t.run != id) return;
      final receipt = text((committed['structuredContent'] as PersonaJson)['receiptId']);
      _proposalStates[card] = _ProposalStatus(
        ProposalState.committed,
        reason: 'Проведено · $receipt',
      );
      t.messages.add(AiChatEvent('done', 'Проведено · $receipt'));
    },
    onError: (error) {
      if (error is ProblemDetails && error.status == 409) {
        _proposalStates[card] = const _ProposalStatus(
          ProposalState.stale,
          reason:
              'Редакция источника устарела (409). Подтверждение снято — откройте текущую редакцию.',
        );
      } else if (error is ProblemDetails && error.status == 403) {
        _proposalStates[card] = const _ProposalStatus(
          ProposalState.revoked,
          reason:
              'Предложение устарело или доступ отозван (403). Откройте текущую редакцию или выполните задачу из меню.',
        );
      } else if (error is ProblemDetails && error.status == 503) {
        disableAssistant('Помощник недоступен (503). Выполните задачу вручную из меню.');
      } else {
        _current.messages.add(
          const AiChatEvent('error', 'Запрос не выполнен. Проверьте данные.'),
        );
      }
    },
  );
}

class ChatDrawer extends StatelessWidget {
  const ChatDrawer(this.chat, this.draftId, {super.key});
  final ChatSession chat;
  final String draftId;
  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: chat,
    builder: (context, _) {
      final t = chat._current;
      final busy = t.run != null;
      Widget button(String label, VoidCallback action) => AfButton(onPressed: busy ? null : action, child: Text(label));
      void table(String id) => chat._tool('ui.render_inline_table', id, 'Сумма документа');
      if (chat.assistantDisabled) {
        return Column(
          key: ValueKey('assistant_disabled_${t.surfaceId}'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            const Text('Помощник · Alt+A'),
            AfCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    chat.assistantDisabledReason.isNotEmpty
                        ? chat.assistantDisabledReason
                        : 'Помощник отключён. Задача доступна вручную из меню.',
                  ),
                  AfButton(
                    primary: true,
                    onPressed: chat.openMenuFallback,
                    child: const Text('Открыть раздел вручную'),
                  ),
                ],
              ),
            ),
          ],
        );
      }
      return Column(
        key: ValueKey(t.surfaceId),
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('Помощник · Alt+A'),
          Wrap(
            children: [
              for (var i = 0; i < chat._threads.length; i++)
                AfFilterChip(label: Text('Чат ${i + 1}'), selected: chat._index == i, onSelected: (_) => chat._select(i)),
              AfButton(onPressed: () => chat._select(chat._threads.length), child: const Text('+ Новый чат')),
            ],
          ),
          if (t.messages.isEmpty)
            const Text('Найдите черновик по номеру или откройте справку. Справка получает только название темы.'),
          for (final m in t.messages)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: AfCard(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (m.rows case final List<ChatRow> rows) ...[
                      if (rows.isEmpty)
                        const Text('Черновиков нет')
                      else
                        Table(
                          children: [
                            for (final row in rows)
                              TableRow(
                                children: [
                                  button(row.label, () => table(row.id)),
                                  Text(row.value, textAlign: TextAlign.end),
                                ],
                              ),
                          ],
                        ),
                      if (rows.isNotEmpty)
                        Wrap(
                          children: [
                            for (final row in rows) ...[
                              button(
                                'Открыть источник',
                                () => chat._tool('ui.render_inline_table', row.id, 'Открыть источник'),
                              ),
                              button(
                                'Предложить правку',
                                () => chat._tool('doc.propose_commit', row.id, 'Предложить правку'),
                              ),
                            ],
                          ],
                        ),
                    ],
                    if (m.message.isNotEmpty) Text(m.message),
                    if (m.draft case final PersonaJson cardDraft) ...[
                      Text('Редакция источника: rev ${cardDraft['draftRevision']}'),
                      if (chat.proposalStateOf(m) == ProposalState.active && m == t.messages.last) ...[
                        if (chat.proposalReasonOf(m).isNotEmpty) Text(chat.proposalReasonOf(m)),
                        _Proof(card: m, chat: chat, busy: busy, key: ObjectKey(m)),
                      ] else if (chat.proposalStateOf(m) != ProposalState.active) ...[
                        Text(chat.proposalReasonOf(m)),
                        if (chat.proposalStateOf(m) == ProposalState.stale ||
                            chat.proposalStateOf(m) == ProposalState.revoked)
                          Wrap(
                            children: [
                              if (cardDraft['docId'] case final String docId)
                                button(
                                  'Открыть текущую редакцию',
                                  () => chat._tool('doc.propose_commit', docId, 'Открыть текущую редакцию'),
                                ),
                              AfButton(
                                onPressed: chat.openMenuFallback,
                                child: const Text('Перейти к разделу'),
                              ),
                            ],
                          ),
                      ],
                    ],
                    if (m.kind == 'help' || m.kind == 'stale_pending')
                      button('Перейти к разделу', () => chat._tool('ui.navigate', chat.screen, 'Перейти к разделу')),
                    if (m.rows != null)
                      button('Открыть отчёт', () => chat._tool('ui.open_report', 'studio.journal', 'Открыть отчёт')),
                  ],
                ),
              ),
            ),
          if (t.state == 'committing')
            const Text('Ожидаем квитанцию…')
          else if (busy)
            AfButton(onPressed: chat.stop, child: const Text('Отменить запрос'))
          else ...[
            Wrap(
              children: [
                button('Справка', chat._help),
                if (draftId.isNotEmpty) ...[
                  button('Сумма документа', () => table(draftId)),
                  button(
                    'Показать кнопку',
                    () => chat._tool('ui.highlight_control', 'doc.primary.post', 'Где провести вручную?'),
                  ),
                  button('Проверить документ', () => chat._tool('doc.propose_commit', draftId, 'Проверить документ')),
                ],
              ],
            ),
            AfTextField(label: 'Номер документа', initialValue: t.input, onChanged: (v) => t.input = v),
            button('Найти', () {
              final query = t.input.trim();
              t.input = '';
              chat._tool('ui.render_inline_table', query, query.isEmpty ? 'Черновики' : query);
            }),
          ],
        ],
      );
    },
  );
}

class _Proof extends StatefulWidget {
  const _Proof({super.key, required this.card, required this.chat, required this.busy});
  final AiChatEvent card;
  final ChatSession chat;
  final bool busy;
  @override
  State<_Proof> createState() => _ProofState();
}

class _ProofState extends State<_Proof> {
  final proof = TextEditingController();
  @override
  void dispose() {
    proof.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      const Text('Предложение изменения отделено от действия. Платёж в банк не отправляется.'),
      Text(widget.card.challenge!),
      AfTextField(label: 'HumanActorProof', obscureText: true, controller: proof, enabled: !widget.busy),
      Wrap(
        children: [
          AfButton(
            onPressed: widget.busy ? null : () => widget.chat._checkSourceRevision(widget.card),
            child: const Text('Проверить редакцию'),
          ),
          AfButton(
            primary: true,
            onPressed: widget.busy
                ? null
                : () {
                    final factor = proof.text;
                    proof.clear();
                    if (factor.isNotEmpty) widget.chat._approve(widget.card, factor);
                  },
            child: const Text('Подтвердить проведение'),
          ),
          AfButton(
            onPressed: widget.busy
                ? null
                : () {
                    proof.clear();
                    widget.chat.rejectProposal(widget.card);
                  },
            child: const Text('Отклонить предложение'),
          ),
        ],
      ),
    ],
  );
}
