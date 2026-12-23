import 'dart:async';
import 'dart:io' show IOException;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../ai_chat/chat_drawer.dart';
import '../grid/grid_edit_session.dart';
import '../ui_schema/af_form_renderer.dart';
import '../routes/migration_wizard_slot.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../transport/aifina_transport.dart';
import 'owner_navigation.dart';

const _kSectionLabels = <String, String>{
  'cockpit': 'Обзор',
  'cash': 'Деньги',
  'taxes': 'Налоги',
  'pnl': 'Прибыль',
  'approvals': 'Согласования',
  'ledger': 'Учёт',
  'primary_docs': 'Документы',
  'edo': 'Электронные документы',
  'assets_stock': 'Активы и склад',
  'close': 'Закрытие месяца',
  'reports': 'Отчёты',
};

String _sectionLabel(String key) => _kSectionLabels[key] ?? key;

String? _readContextString(PersonaJson? map, List<String> keys) {
  if (map == null) return null;
  for (final k in keys) {
    final v = map[k];
    if (v is String && v.trim().isNotEmpty) return v.trim();
  }
  return null;
}

const double _kWideBreakpointPx = 1366;
final _kSafeProblemCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefTokenRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');

const List<String> _kLocalHelpLines = <String>[
  'Ввод текста: сочетания клавиш (в том числе Shift+R / «К») не срабатывают внутри полей поиска, имени и причины.',
  'Исправление записи: используйте видимую кнопку «Исправление» или Shift+R вне текстового поля.',
  'Потеря связи: локальная база доступна без сети; в сетевом режиме при наличии снимка видны его дата и ограничение.',
  'Прерванное действие: не повторяйте отправку вручную — дождитесь связи и сверьте квитанцию по ключу операции.',
  'Поддержка: сообщайте только код обращения. Не передавайте документы, текст переписки и реквизиты.',
];

String _safeCode(Object failure) {
  if (failure is ProblemDetails && _kSafeProblemCodeRe.hasMatch(failure.code)) {
    return failure.code;
  }
  return '';
}

String _safeRef(String raw) {
  final trimmed = raw.trim();
  return _kSafeRefTokenRe.hasMatch(trimmed) ? trimmed : '';
}

String _safeSupportRef(Object failure) {
  if (failure is ProblemDetails) return _safeRef(failure.traceId);
  return '';
}

bool _isAuthFailure(Object failure) {
  if (failure is! ProblemDetails) return false;
  return failure.status == 401 ||
      failure.status == 403 ||
      failure.code.startsWith('aifina.auth.') ||
      failure.code.startsWith('axioma.auth.');
}

bool _isNetworkFailure(Object failure) {
  if (failure is TimeoutException || failure is IOException) return true;
  if (failure is ProblemDetails) {
    if (_isAuthFailure(failure)) return false;
    return failure.retryable ||
        failure.status == 0 ||
        failure.status == 408 ||
        failure.status == 429 ||
        failure.status >= 500 ||
        failure.code.contains('network') ||
        failure.code.contains('timeout') ||
        failure.code.contains('unavailable');
  }
  return false;
}

bool _isTextInputFocused() {
  final ctx = FocusManager.instance.primaryFocus?.context;
  if (ctx == null) return false;
  if (ctx.widget is EditableText) return true;
  return ctx.findAncestorWidgetOfExactType<EditableText>() != null;
}

enum _ActionStatus { pending, committed, rejected, uncertain }

class _LastActionState {
  const _LastActionState({
    required this.goal,
    required this.status,
    required this.attemptKey,
    this.receiptRef = '',
    this.errorCode = '',
    this.supportRef = '',
    this.note = '',
  });

  final String goal;
  final _ActionStatus status;
  final String attemptKey;
  final String receiptRef;
  final String errorCode;
  final String supportRef;
  final String note;

  String get statusLabel => switch (status) {
    _ActionStatus.pending || _ActionStatus.uncertain => 'Проверяем результат',
    _ActionStatus.committed => 'Подтверждено',
    _ActionStatus.rejected => 'Отклонено',
  };
}

class AfDualPersonaShell extends StatefulWidget {
  const AfDualPersonaShell({
    super.key,
    required this.api,
    required this.account,
    this.orgId,
    this.initialOwnerRoute,
  });
  final String? orgId;
  final String? initialOwnerRoute;
  final PersonaTransport api;
  final Widget account;
  @override
  State<AfDualPersonaShell> createState() => _Shell();
}

class _Shell extends State<AfDualPersonaShell> {
  ChatSession? chat;
  final postTarget = FocusNode();
  final menuToggleFocus = FocusNode();
  final contentFocus = FocusNode();
  final ownerHeadingFocus = FocusNode();
  final ownerSearchController = TextEditingController();
  int _contextEpoch = 0;

  void focusTarget(String target) {
    if (target == 'doc.primary.post') {
      final control = postTarget.traversalDescendants.firstOrNull;
      if (control == null) throw StateError('Control unavailable');
      control.requestFocus();
      if (control.context case final BuildContext ctx) Scrollable.ensureVisible(ctx);
    } else if (target == chat?.screen || target == 'studio.journal') {
      setState(() {
        chat!.epoch++;
        section = '';
        account = target == 'studio.journal';
      });
    } else {
      throw StateError('Target unavailable');
    }
  }

  @override
  void dispose() {
    ++_contextEpoch;
    chat?.dispose();
    postTarget.dispose();
    menuToggleFocus.dispose();
    contentFocus.dispose();
    ownerHeadingFocus.dispose();
    ownerSearchController.dispose();
    super.dispose();
  }

  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '', errorSupportRef = '';
  String lastDraft = '', panel = '', section = '';
  String orgTitle = '', period = '', freshness = '', selectedDay = '';
  List<String> rail = [], help = [];
  List<OwnerRouteKey> ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
  OwnerRouteKey ownerActiveKey = OwnerRouteKey.cockpit;
  String ownerFilter = '', ownerSearchQuery = '', ownerNavNotice = '';
  List<OwnerNavBackEntry> ownerBackStack = <OwnerNavBackEntry>[];
  List<PersonaJson> ownerApprovals = <PersonaJson>[];
  bool busy = true, account = false, railCollapsed = false, menuOpen = false, contextMismatch = false;
  bool snapshotOffline = false;
  _LastActionState? _lastAction;

  bool get _isLocalMode => widget.api is NativePersonaTransport;

  void toggle(String value) => setState(() => panel = panel == value ? '' : value);

  void _closeMenu() {
    setState(() => menuOpen = false);
    final btn = menuToggleFocus.traversalDescendants.firstOrNull;
    btn?.requestFocus();
  }

  void _clearContext() {
    chat?.dispose();
    chat = null;
    choices = [];
    pages.clear();
    active = '';
    error = '';
    errorSupportRef = '';
    lastDraft = '';
    panel = '';
    section = '';
    orgTitle = '';
    period = '';
    freshness = '';
    selectedDay = '';
    rail = [];
    help = [];
    ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
    ownerActiveKey = OwnerRouteKey.cockpit;
    ownerFilter = '';
    ownerSearchQuery = '';
    ownerSearchController.clear();
    ownerNavNotice = '';
    ownerBackStack = <OwnerNavBackEntry>[];
    ownerApprovals = <PersonaJson>[];
    account = false;
    menuOpen = false;
    contextMismatch = false;
    snapshotOffline = false;
    _lastAction = null;
  }

  void _applyContextMeta(PersonaJson source) {
    if (_readContextString(source, const ['orgTitle', 'orgName', 'companyName']) case final String v) {
      orgTitle = v;
    }
    if (_readContextString(source, const ['period', 'periodLabel']) case final String v) {
      period = v;
    }
    if (_readContextString(source, const ['freshness', 'asOf', 'updatedAt', 'dataMode']) case final String v) {
      freshness = v;
    }
    if (_readContextString(source, const ['selectedDay', 'asOfDay']) case final String v) {
      selectedDay = v;
    }
  }

  bool _matchesExpectedOrg(PersonaJson source) {
    final expected = widget.orgId ?? '';
    if (expected.isEmpty) return true;
    final actual = source['orgId'];
    if (actual is String && actual.isNotEmpty && actual != expected) return false;
    if (source['drafts'] case final List<Object?> drafts) {
      for (final item in drafts) {
        if (item is PersonaJson) {
          final draftOrg = item['orgId'];
          if (draftOrg is String && draftOrg.isNotEmpty && draftOrg != expected) return false;
        }
      }
    }
    return true;
  }

  void _rejectOrgMismatch() {
    _clearContext();
    contextMismatch = true;
    error = 'Контекст компании не совпадает с выбранной областью';
  }

  KeyEventResult shortcuts(FocusNode _, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    final inTextInput = _isTextInputFocused();
    if (event.physicalKey == PhysicalKeyboardKey.escape) {
      if (menuOpen) {
        _closeMenu();
      } else if (panel.isNotEmpty) {
        toggle(panel);
      } else {
        return KeyEventResult.ignored;
      }
      return KeyEventResult.handled;
    }
    if (inTextInput) return KeyEventResult.ignored;
    if (keys.isShiftPressed &&
        !keys.isControlPressed &&
        !keys.isMetaPressed &&
        !keys.isAltPressed &&
        event.physicalKey == PhysicalKeyboardKey.keyR) {
      toggle('correction');
    } else if (keys.isAltPressed && !keys.isControlPressed && !keys.isMetaPressed) {
      switch (event.physicalKey) {
        case PhysicalKeyboardKey.keyP:
          final d = choices.where((d) => d['role'] != active).firstOrNull;
          if (!busy && d != null) select(d, true);
        case PhysicalKeyboardKey.keyI:
          toggle('inspector');
        case PhysicalKeyboardKey.keyA:
          toggle('assistant');
        default:
          return KeyEventResult.ignored;
      }
    } else {
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  void initState() {
    super.initState();
    open();
  }

  @override
  void didUpdateWidget(AfDualPersonaShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.api != oldWidget.api || widget.orgId != oldWidget.orgId) {
      _clearContext();
      busy = true;
      unawaited(open(notifyStart: false));
    } else if (widget.initialOwnerRoute != oldWidget.initialOwnerRoute &&
        widget.initialOwnerRoute != null &&
        active == 'owner') {
      setState(() => _applyOwnerRouteInput(widget.initialOwnerRoute!, recordBack: true));
    }
  }

  void _applyOwnerRouteInput(String rawRoute, {required bool recordBack}) {
    final parsed = parseOwnerRouteInput(rawRoute);
    if (parsed.section.isEmpty) {
      if (parsed.filter.isNotEmpty) ownerFilter = parsed.filter;
      return;
    }
    final resolved = resolveOwnerRoute(parsed.section);
    if (resolved != null && ownerAllowedKeys.contains(resolved.routeKey)) {
      _goToOwnerSection(
        resolved.routeKey,
        filter: parsed.filter.isNotEmpty ? parsed.filter : resolved.filter,
        recordBack: recordBack,
      );
      return;
    }
    final fallback = ownerAllowedKeys.contains(ownerActiveKey)
        ? ownerActiveKey
        : ownerAllowedKeys.first;
    ownerActiveKey = fallback;
    section = fallback.key;
    ownerNavNotice =
        'Раздел «${parsed.section}» недоступен для текущей роли. Показан последний разрешённый раздел.';
  }

  void _goToOwnerSection(
    OwnerRouteKey nextKey, {
    String filter = '',
    bool recordBack = true,
    bool closeMenu = false,
  }) {
    if (!ownerAllowedKeys.contains(nextKey)) {
      ownerNavNotice = 'Раздел «${_sectionLabel(nextKey.key)}» недоступен для текущей роли.';
      return;
    }
    if (panel.isNotEmpty) panel = '';
    if (recordBack && (ownerActiveKey != nextKey || ownerFilter != filter)) {
      ownerBackStack = [
        ...ownerBackStack,
        OwnerNavBackEntry(section: ownerActiveKey, filter: ownerFilter),
      ];
    }
    ownerActiveKey = nextKey;
    ownerFilter = filter;
    section = nextKey.key;
    ownerNavNotice = '';
    chat?.epoch++;
    if (closeMenu) menuOpen = false;
  }

  void _ownerGoBack() {
    if (ownerBackStack.isEmpty) return;
    final prev = ownerBackStack.last;
    setState(() {
      ownerBackStack = ownerBackStack.sublist(0, ownerBackStack.length - 1);
      if (panel.isNotEmpty) panel = '';
      ownerActiveKey = prev.section;
      ownerFilter = prev.filter;
      section = prev.section.key;
      ownerNavNotice = '';
      chat?.epoch++;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ownerHeadingFocus.requestFocus();
    });
  }

  void _submitOwnerSearch() {
    final q = ownerSearchQuery.trim();
    if (q.isEmpty) return;
    final results = searchOwnerNav(q, ownerAllowedKeys);
    if (results.isNotEmpty) {
      _selectOwnerSearch(results.first);
      return;
    }
    setState(() {
      ownerNavNotice = 'Раздел «$q» не найден или недоступен для текущей роли.';
    });
  }

  void _selectOwnerSearch(OwnerSearchEntry entry) {
    setState(() {
      ownerSearchQuery = '';
      ownerSearchController.clear();
      _goToOwnerSection(entry.routeKey, filter: entry.filter, recordBack: true);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ownerHeadingFocus.requestFocus();
    });
  }

  void _executeOwnerPrimary() {
    final item = ownerNavByKey(ownerActiveKey);
    switch (item.routeKey) {
      case OwnerRouteKey.cockpit:
        setState(() => _goToOwnerSection(OwnerRouteKey.cash, filter: 'forecast_minimum', recordBack: true));
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          ownerHeadingFocus.requestFocus();
        });
      case OwnerRouteKey.cash:
        setState(() {
          if (selectedDay.isEmpty) ownerFilter = 'due';
          panel = 'inspector';
        });
      case OwnerRouteKey.taxes:
        setState(() {
          ownerFilter = 'calendar';
          panel = 'inspector';
        });
      case OwnerRouteKey.pnl:
        setState(() => panel = 'inspector');
      case OwnerRouteKey.approvals:
        setState(() => panel = 'review');
    }
  }

  String _message(Object failure) {
    final code = _safeCode(failure);
    if (code.isNotEmpty) return code;
    if (_isNetworkFailure(failure)) {
      return _isLocalMode
          ? 'Ошибка обмена. Локальная база доступна без сети.'
          : 'Нет связи с сервером. Проверьте подключение и повторите.';
    }
    return 'Unable to open workspace';
  }

  Future<void> open({bool notifyStart = true}) async {
    final epoch = ++_contextEpoch;
    final keepHelp = panel == 'help';
    final hasSnapshot = active.isNotEmpty && pages[active] != null && !contextMismatch;
    if (notifyStart && !hasSnapshot) {
      setState(() {
        _clearContext();
        if (keepHelp) panel = 'help';
        busy = true;
      });
    } else if (notifyStart) {
      setState(() {
        error = '';
        errorSupportRef = '';
        busy = true;
      });
    }
    try {
      final nav = await widget.api.load('studio.shell');
      if (!mounted || epoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(nav)) {
        setState(_rejectOrgMismatch);
        return;
      }
      snapshotOffline = false;
      _applyContextMeta(nav);
      if (widget.api is NativePersonaTransport) {
        try {
          final profile = await widget.api.load('onboarding.profile');
          if (!mounted || epoch != _contextEpoch) return;
          help = ((profile['help'] as PersonaJson)['workspace'] as List<Object?>).cast<String>();
        } catch (_) {
          if (!mounted || epoch != _contextEpoch) return;
          help = [];
        }
      }
      choices = (nav['destinations'] as List<Object?>).cast<PersonaJson>();
      if (nav['active'] case final PersonaJson d) {
        await _selectWithEpoch(d, false, epoch, notifyStart: false);
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        if (hasSnapshot && _isNetworkFailure(e)) {
          snapshotOffline = true;
        } else {
          final wasHelp = panel == 'help';
          _clearContext();
          if (wasHelp && !_isAuthFailure(e)) panel = 'help';
        }
        error = _message(e);
        errorSupportRef = _safeSupportRef(e);
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Future<void> select(PersonaJson d, bool switchRole) async {
    if (switchRole && busy) return;
    await _selectWithEpoch(d, switchRole, switchRole ? ++_contextEpoch : _contextEpoch);
  }

  Future<void> _selectWithEpoch(PersonaJson d, bool switchRole, int epoch, {bool notifyStart = true}) async {
    final prevActive = active;
    final prevPage = prevActive.isNotEmpty ? pages[prevActive] : null;
    final hadSnapshot = switchRole && prevPage != null && !contextMismatch;
    final prevRail = List<String>.from(rail);
    final prevSection = section;
    final prevPanel = panel;
    final prevChat = chat;
    if (!hadSnapshot) {
      chat?.dispose();
      chat = null;
    }
    var activated = !switchRole;
    void resetSelection() {
      busy = true;
      active = '';
      panel = '';
      rail = [];
      section = '';
      menuOpen = false;
      contextMismatch = false;
      snapshotOffline = false;
      error = '';
      errorSupportRef = '';
    }
    if (notifyStart) {
      setState(() {
        if (hadSnapshot) {
          busy = true;
          error = '';
          errorSupportRef = '';
        } else {
          resetSelection();
        }
      });
    } else {
      resetSelection();
    }
    try {
      if (switchRole) {
        await widget.api.activate(d['role'] as String);
        if (!mounted || epoch != _contextEpoch) return;
        activated = true;
        prevChat?.dispose();
        if (hadSnapshot) resetSelection();
      }
      final page = await widget.api.load(
        d['screenKey'] as String,
        d['role'] == 'chief_accountant' && lastDraft.isNotEmpty ? '=$lastDraft' : '',
      );
      if (!mounted || epoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(page)) {
        setState(_rejectOrgMismatch);
        return;
      }
      final screen = page['screen'] as PersonaJson;
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      _applyContextMeta(page);
      _applyContextMeta(screen);
      snapshotOffline = false;
      active = d['role'] as String;
      pages[active] = page;
      chat = ChatSession(
        widget.api,
        d['screenKey'] as String,
        widget.orgId ?? '',
        () => mounted && panel == 'assistant',
        focusTarget,
      );
      final rawNavSections = d['navSections'] as List<Object?>?;
      rail = (rawNavSections ?? []).cast<String>();
      if (rail.isNotEmpty) section = rail.first;
      if (active == 'owner') {
        ownerAllowedKeys = resolveAllowedOwnerKeys(rawNavSections?.cast<String>());
        ownerActiveKey = ownerAllowedKeys.first;
        ownerFilter = '';
        ownerBackStack = <OwnerNavBackEntry>[];
        ownerNavNotice = '';
        final rawApprovals = page['approvals'];
        ownerApprovals = rawApprovals is List<Object?>
            ? rawApprovals.whereType<PersonaJson>().toList(growable: false)
            : const <PersonaJson>[];
        if (rail.isEmpty) section = ownerActiveKey.key;
        final initialRoute = widget.initialOwnerRoute ??
            _readContextString(page, const ['initialSection', 'section', 'route']);
        if (initialRoute != null && initialRoute.isNotEmpty) {
          _applyOwnerRouteInput(initialRoute, recordBack: false);
        }
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        if (hadSnapshot && !activated && _isNetworkFailure(e)) {
          active = prevActive;
          pages[prevActive] = prevPage;
          rail = prevRail;
          section = prevSection;
          panel = prevPanel;
          chat = prevChat;
          snapshotOffline = true;
        } else {
          if (hadSnapshot) {
            prevChat?.dispose();
            chat = null;
          }
          pages.clear();
          active = '';
          rail = [];
          section = '';
          panel = '';
          snapshotOffline = false;
          if (_isAuthFailure(e)) _lastAction = null;
        }
        error = _message(e);
        errorSupportRef = _safeSupportRef(e);
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  String _companyLabel() {
    if (orgTitle.isNotEmpty) return orgTitle;
    if (widget.orgId case final String id when id.isNotEmpty) return id;
    return 'не указана';
  }

  String _roleLabel() {
    for (final d in choices) {
      if (d['role'] == active && d['title'] is String && (d['title'] as String).isNotEmpty) {
        return d['title'] as String;
      }
    }
    return active.isNotEmpty ? active : 'не назначена';
  }

  Widget _contextBar() => Semantics(
    container: true,
    label: 'Контекст рабочего пространства',
    child: AfCard(
      key: const ValueKey('shell_context_bar'),
      child: SizedBox(
        width: double.infinity,
        child: Wrap(
          spacing: 12,
          runSpacing: 6,
          children: [
            Text('Компания · ${_companyLabel()}', key: const ValueKey('shell_context_company'), softWrap: true),
            Text('Роль · ${_roleLabel()}', key: const ValueKey('shell_context_role'), softWrap: true),
            Text('Период · ${period.isNotEmpty ? period : 'не указан'}', key: const ValueKey('shell_context_period'), softWrap: true),
            Text('Свежесть · ${freshness.isNotEmpty ? freshness : 'не указана'}', key: const ValueKey('shell_context_freshness'), softWrap: true),
            if (selectedDay.isNotEmpty)
              Text('День · $selectedDay', key: const ValueKey('shell_context_day'), softWrap: true),
            if (section.isNotEmpty)
              Text('Раздел · ${_sectionLabel(section)}', key: const ValueKey('shell_context_section'), softWrap: true),
          ],
        ),
      ),
    ),
  );

  Widget _actionBar(bool wide) => Wrap(
    spacing: 8,
    runSpacing: 6,
    children: [
      if (rail.isNotEmpty && !account)
        Focus(
          focusNode: menuToggleFocus,
          canRequestFocus: false,
          child: AfButton(
            key: const ValueKey('shell_menu_toggle'),
            primary: !wide && menuOpen,
            onPressed: () => setState(() {
              if (wide) {
                railCollapsed = !railCollapsed;
              } else {
                menuOpen = !menuOpen;
              }
            }),
            child: Text(wide && !railCollapsed ? 'Свернуть меню' : 'Меню'),
          ),
        ),
      AfButton(
        onPressed: () => setState(() {
          account = !account;
          chat?.epoch++;
        }),
        child: Text(account ? 'Workspace' : 'Account card'),
      ),
      if (widget.orgId case final String org)
        Builder(
          builder: (ctx) => AfButton(
            onPressed: () => Navigator.of(ctx).push(
              PageRouteBuilder<void>(
                pageBuilder: (_, _, _) => AfSelection(child: MigrationWizardSlot(api: widget.api, orgId: org)),
              ),
            ),
            child: const Text('Migration'),
          ),
        ),
      AfButton(onPressed: () => toggle('checklist'), child: const Text('Первые шаги')),
      if (active.isNotEmpty && !account)
        AfButton(
          key: const ValueKey('shell_correction_toggle'),
          onPressed: () => toggle('correction'),
          child: const Text('Исправление'),
        ),
      AfButton(key: const ValueKey('shell_help_toggle'), onPressed: () => toggle('help'), child: const Text('?')),
      if (chat != null) AfButton(onPressed: () => toggle('assistant'), child: const Text('AI Chat')),
      if (!account)
        for (final d in choices)
          AfButton(
            onPressed: busy ? null : () => select(d, true),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Text(d['title'] as String, softWrap: true),
            ),
          ),
    ],
  );

  List<Widget> _navItems({required bool closeOnSelect}) => [
    for (final name in rail)
      Semantics(
        selected: section == name,
        label: _sectionLabel(name),
        child: AfButton(
          key: ValueKey('shell_nav_$name'),
          primary: section == name,
          onPressed: () {
            setState(() {
              if (active == 'owner') {
                final resolved = resolveOwnerRoute(name);
                if (resolved != null && ownerAllowedKeys.contains(resolved.routeKey)) {
                  _goToOwnerSection(
                    resolved.routeKey,
                    filter: resolved.filter,
                    recordBack: true,
                    closeMenu: closeOnSelect,
                  );
                } else {
                  section = name;
                  chat?.epoch++;
                  if (closeOnSelect) menuOpen = false;
                  ownerNavNotice = rail.contains(name)
                      ? 'Назначение раздела «${_sectionLabel(name)}» не зарегистрировано в реестре владельца. Показан последний разрешённый раздел.'
                      : 'Раздел «$name» недоступен для текущей роли.';
                }
              } else {
                section = name;
                chat?.epoch++;
                if (closeOnSelect) menuOpen = false;
              }
            });
            if (closeOnSelect) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (!mounted) return;
                contentFocus.requestFocus();
                if (contentFocus.context case final BuildContext ctx) {
                  Scrollable.ensureVisible(ctx);
                }
              });
            }
          },
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: SizedBox(
              width: double.infinity,
              child: Text(_sectionLabel(name), softWrap: true),
            ),
          ),
        ),
      ),
  ];

  Widget _errorBanner() {
    final snapshotDate = freshness.isNotEmpty ? freshness : 'дата не указана';
    return AfCard(
      key: const ValueKey('shell_error_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(error, softWrap: true),
              if (errorSupportRef.isNotEmpty)
                Text('Код обращения · $errorSupportRef', key: const ValueKey('shell_support_ref'), softWrap: true),
              AfButton(
                key: const ValueKey('shell_retry_btn'),
                onPressed: busy ? null : open,
                child: const Text('Повторить'),
              ),
              AfButton(
                key: const ValueKey('shell_error_help_btn'),
                onPressed: () => setState(() => panel = 'help'),
                child: const Text('Локальная помощь'),
              ),
            ],
          ),
          Text(
            _isLocalMode
                ? 'Режим · Локальная база. Своя база доступна без сети.'
                : snapshotOffline
                ? 'Режим · Сеть. Показан разрешённый снимок ($snapshotDate) — данные могут быть устаревшими, перед записью дождитесь связи и сверьте квитанцию.'
                : 'Режим · Сеть. Разрешённый снимок отсутствует — повторите после восстановления связи.',
            key: const ValueKey('shell_error_mode'),
            softWrap: true,
          ),
          if (_lastAction case final _LastActionState act)
            Text(
              'Последнее действие · ${act.goal} · ${act.statusLabel} · ${act.attemptKey}'
              '${act.supportRef.isNotEmpty ? ' · Код обращения · ${act.supportRef}' : ''}',
              key: const ValueKey('shell_error_last_action'),
              softWrap: true,
            ),
          const Text(
            'Не передавайте в обращение содержимое документов, текст переписки и реквизиты.',
            softWrap: true,
          ),
        ],
      ),
    );
  }

  Widget _panelContent() => switch (panel) {
    'help' => ContextualHelpCard(
      help,
      isLocalMode: _isLocalMode,
      snapshotFreshness: snapshotOffline ? (freshness.isNotEmpty ? freshness : 'дата не указана') : '',
      supportRef: errorSupportRef,
      lastAction: _lastAction,
    ),
    'checklist' => OnboardingChecklist(active, account, lastDraft.isNotEmpty),
    'assistant' => chat == null ? const SizedBox() : ChatDrawer(chat!, active == 'chief_accountant' ? lastDraft : ''),
    'correction' => CorrectionPanel(
      widget.api,
      widget.orgId,
      lastAction: _lastAction,
      onActionChanged: (next) {
        if (!mounted) return;
        setState(() => _lastAction = next);
      },
    ),
    'review' => OwnerApprovalReviewCard(
      approvals: ownerApprovals,
      whenEmpty: ownerNavByKey(OwnerRouteKey.approvals).whenEmpty,
    ),
    _ => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(section.isEmpty ? '' : _sectionLabel(section), softWrap: true),
        if (selectedDay.isNotEmpty)
          Text('День · $selectedDay', key: const ValueKey('shell_inspector_day'), softWrap: true),
        if (active == 'owner' && ownerFilter.isNotEmpty)
          Text('Фильтр · ${ownerFilterLabel(ownerFilter)}', softWrap: true),
        for (final tab in ['Учёт', 'Связи', 'Предприятие', 'Файлы и аудит'])
          AfDisclosure(title: Text(tab), children: [Text(lastDraft.isEmpty ? 'Документ не выбран' : lastDraft)]),
      ],
    ),
  };

  Widget _contentStack({required bool wrapOwnerScroll}) => IndexedStack(
    index: account
        ? 0
        : active == 'owner'
        ? 1
        : active == 'chief_accountant'
        ? 2
        : 3,
    children: [
      if (account) widget.account else const SizedBox(),
      if (active == 'owner')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _ownerSectionView())
            : _ownerSectionView()
      else
        const SizedBox(),
      if (pages['chief_accountant'] case final PersonaJson page)
        ExcludeFocus(
          excluding: active != 'chief_accountant' || account,
          child: DetailSplitDocWorkbench(
            postTarget: postTarget,
            page: page,
            api: widget.api,
            orgId: widget.orgId,
            orgTitle: orgTitle,
            period: period,
            bookmark: (id) => lastDraft = id,
            active: active == 'chief_accountant' && !account,
          ),
        )
      else
        const SizedBox(),
      if (active.isNotEmpty && active != 'chief_accountant' && active != 'owner')
        AfFormRenderer(
          schema: UiSchemaV2.fromValidatedJson(
            ((pages[active]!['screen'] as PersonaJson)['document'] as PersonaJson)['schemaJson'] as PersonaJson,
          ),
        )
      else
        const SizedBox(),
    ],
  );

  Widget _ownerSectionView() => AfOwnerSectionView(
    screen: pages[active]!['screen'] as PersonaJson,
    approvals: ownerApprovals,
    activeKey: ownerActiveKey,
    filter: ownerFilter,
    activeDay: selectedDay,
    searchController: ownerSearchController,
    searchQuery: ownerSearchQuery,
    searchResults: searchOwnerNav(ownerSearchQuery, ownerAllowedKeys),
    navNotice: ownerNavNotice,
    canGoBack: ownerBackStack.isNotEmpty,
    headingFocus: ownerHeadingFocus,
    onSearchChanged: (v) => setState(() => ownerSearchQuery = v),
    onSearchSubmit: _submitOwnerSearch,
    onSelectSearch: _selectOwnerSearch,
    onBack: _ownerGoBack,
    onClearFilter: () => setState(() => ownerFilter = ''),
    onPrimary: _executeOwnerPrimary,
    onRecover: () => setState(() => ownerNavNotice = ''),
  );

  @override
  Widget build(BuildContext context) {
    return AfAppRoot(
      home: AfPage(
        body: SafeArea(
          child: LayoutBuilder(
            builder: (context, constraints) {
              final width = constraints.maxWidth.isFinite ? constraints.maxWidth : MediaQuery.sizeOf(context).width;
              final wide = width >= _kWideBreakpointPx;
              final panelWidth = (width * 0.34).clamp(280.0, 380.0);
              return Focus(
                autofocus: true,
                onKeyEvent: shortcuts,
                child: wide
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _contextBar(),
                          _actionBar(true),
                          if (error.isNotEmpty && !account) _errorBanner(),
                          Expanded(
                            child: Row(
                              children: [
                                if (rail.isNotEmpty && !account && !railCollapsed)
                                  SizedBox(
                                    key: const ValueKey('shell_wide_rail'),
                                    width: 200,
                                    child: ListView(children: _navItems(closeOnSelect: false)),
                                  ),
                                Expanded(
                                  child: Focus(
                                    focusNode: contentFocus,
                                    child: _contentStack(wrapOwnerScroll: true),
                                  ),
                                ),
                                if (panel.isNotEmpty)
                                  SizedBox(
                                    key: const ValueKey('shell_side_panel'),
                                    width: panelWidth,
                                    child: ListView(
                                      children: [
                                        AfButton(onPressed: () => toggle(panel), child: const Text('Закрыть')),
                                        _panelContent(),
                                      ],
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ],
                      )
                    : SingleChildScrollView(
                        key: const ValueKey('shell_narrow_scroll'),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            _contextBar(),
                            _actionBar(false),
                            if (error.isNotEmpty && !account) _errorBanner(),
                            if (menuOpen && rail.isNotEmpty && !account)
                              AfCard(
                                key: const ValueKey('shell_narrow_menu'),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: [
                                    AfButton(onPressed: _closeMenu, child: const Text('Закрыть меню')),
                                    ..._navItems(closeOnSelect: true),
                                  ],
                                ),
                              ),
                            if (panel.isNotEmpty)
                              AfCard(
                                key: const ValueKey('shell_side_panel'),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: [
                                    AfButton(onPressed: () => toggle(panel), child: const Text('Закрыть')),
                                    _panelContent(),
                                  ],
                                ),
                              ),
                            Focus(
                              focusNode: contentFocus,
                              child: _contentStack(wrapOwnerScroll: false),
                            ),
                          ],
                        ),
                      ),
              );
            },
          ),
        ),
      ),
    );
  }
}

class ContextualHelpCard extends StatelessWidget {
  const ContextualHelpCard(
    this.lines, {
    super.key,
    this.isLocalMode = false,
    this.snapshotFreshness = '',
    this.supportRef = '',
    _LastActionState? lastAction,
  }) : _lastAction = lastAction;
  final List<String> lines;
  final bool isLocalMode;
  final String snapshotFreshness;
  final String supportRef;
  final _LastActionState? _lastAction;
  @override
  Widget build(BuildContext context) {
    final items = lines.isEmpty ? _kLocalHelpLines : [...lines.take(5), ..._kLocalHelpLines];
    return AfCard(
      key: const ValueKey('shell_local_help_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Локальная помощь (работает без сети и ИИ)', softWrap: true),
          Text(
            isLocalMode
                ? 'Режим · Локальная база (своя база доступна без сети).'
                : snapshotFreshness.isNotEmpty
                ? 'Режим · Сеть. Ограничение снимка: $snapshotFreshness — без связи новые данные недоступны.'
                : 'Режим · Сеть. При обрыве сети повторите загрузку после восстановления связи.',
            softWrap: true,
          ),
          if (supportRef.isNotEmpty)
            Text('Код обращения · $supportRef', softWrap: true),
          if (_lastAction case final _LastActionState act)
            Text(
              'Последнее действие · ${act.goal} · ${act.statusLabel} · ${act.attemptKey}'
              '${act.receiptRef.isNotEmpty ? ' · Квитанция · ${act.receiptRef}' : ''}'
              '${act.supportRef.isNotEmpty ? ' · Код обращения · ${act.supportRef}' : ''}',
              softWrap: true,
            ),
          for (final s in items) Text(s, softWrap: true),
        ],
      ),
    );
  }
}

class OnboardingChecklist extends StatelessWidget{
  const OnboardingChecklist(this.role,this.account,this.reviewed,{super.key});
  final String role;
  final bool account,reviewed;
  @override Widget build(BuildContext context)=>Column(children:[
    Text('Роль · $role'),Text('${account?"✓":"○"} Открыть карточку'),Text('${reviewed?"✓":"○"} Проверить документ')]);
}

class CorrectionPanel extends StatefulWidget {
  const CorrectionPanel(
    this.api,
    this.org, {
    super.key,
    _LastActionState? lastAction,
    ValueChanged<_LastActionState?>? onActionChanged,
  }) : _lastAction = lastAction,
       _onActionChanged = onActionChanged;
  final PersonaTransport api;
  final String? org;
  final _LastActionState? _lastAction;
  final ValueChanged<_LastActionState?>? _onActionChanged;
  @override
  State<CorrectionPanel> createState() => _Correction();
}

class _Correction extends State<CorrectionPanel> {
  static const _goal = 'Исправление записи (сторно)';
  String entry = '', date = '', reason = '', result = '', key = '';
  bool busy = false;
  bool reconciling = false;
  _LastActionState? _localAction;

  _LastActionState? get _currentAction => widget._lastAction ?? _localAction;

  bool get _hasUncertainAttempt => _currentAction?.status == _ActionStatus.uncertain;

  @override
  void initState() {
    super.initState();
    final prior = widget._lastAction;
    if (prior != null && prior.status == _ActionStatus.uncertain) {
      key = prior.attemptKey;
    }
  }

  void _setAction(_LastActionState? next) {
    _localAction = next;
    widget._onActionChanged?.call(next);
  }

  Future<void> correct() async {
    if (busy || reconciling || _hasUncertainAttempt) return;
    if (widget.org == null || widget.org!.isEmpty) {
      setState(() => result = 'Компания не выбрана — исправление недоступно.');
      return;
    }
    if (key.isEmpty) key = operationId();
    final attemptKey = key;
    setState(() {
      busy = true;
      result = 'Проверяем результат · $attemptKey';
      _setAction(_LastActionState(goal: _goal, status: _ActionStatus.pending, attemptKey: attemptKey));
    });
    try {
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        {'entryId': entry, 'occurredOn': date, 'reason': reason},
        widget.org!,
        attemptKey,
      );
      final data = response['data'];
      final rawAgg = response['aggregateId'] ?? (data is PersonaJson ? data['aggregateId'] : null);
      final rawReceipt = response['cmdReceiptId'] ?? (data is PersonaJson ? data['cmdReceiptId'] : null);
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptId = rawReceipt is String ? _safeRef(rawReceipt) : '';
      if (aggId.isEmpty && receiptId.isEmpty) {
        if (!mounted) return;
        setState(() {
          result = 'Проверяем результат · $attemptKey. Неполная квитанция — повтор не выполнялся.';
          _setAction(
            _LastActionState(
              goal: _goal,
              status: _ActionStatus.uncertain,
              attemptKey: attemptKey,
              note: 'Неполная квитанция. Сверьте результат без повтора.',
            ),
          );
        });
        return;
      }
      if (!mounted) return;
      final receiptRef = receiptId.isNotEmpty ? receiptId : aggId;
      setState(() {
        key = '';
        result = aggId.isNotEmpty ? 'Сторно · $aggId' : 'Сторно · $receiptRef';
        _setAction(
          _LastActionState(
            goal: _goal,
            status: _ActionStatus.committed,
            attemptKey: attemptKey,
            receiptRef: receiptRef,
          ),
        );
      });
    } catch (e) {
      if (!mounted) return;
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      if (_isNetworkFailure(e)) {
        setState(() {
          result =
              'Проверяем результат · $attemptKey$refSuffix. '
              'Ответ оборван — повторная отправка не выполнялась.';
          _setAction(
            _LastActionState(
              goal: _goal,
              status: _ActionStatus.uncertain,
              attemptKey: attemptKey,
              errorCode: code,
              supportRef: ref,
              note: 'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.',
            ),
          );
        });
      } else {
        setState(() {
          key = '';
          result = code.isNotEmpty
              ? 'Отклонено · $code$refSuffix. Проверьте права или период.'
              : 'Проверьте период или обратитесь к главному бухгалтеру$refSuffix';
          _setAction(
            _LastActionState(
              goal: _goal,
              status: _ActionStatus.rejected,
              attemptKey: attemptKey,
              errorCode: code,
              supportRef: ref,
            ),
          );
        });
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> reconcile() async {
    final current = _currentAction;
    if (reconciling || busy || current == null || current.status != _ActionStatus.uncertain) return;
    setState(() => reconciling = true);
    try {
      final response = await widget.api.load('studio.journal', entry.isNotEmpty ? entry : current.attemptKey);
      if (!mounted) return;
      final matchedKey = response['cmdReceiptId'] == current.attemptKey ||
          response['idempotencyKey'] == current.attemptKey;
      final rawAgg = response['aggregateId'] ?? response['journalEntryId'];
      final rawReceipt = response['cmdReceiptId'];
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptRef = rawReceipt is String && _safeRef(rawReceipt).isNotEmpty
          ? _safeRef(rawReceipt)
          : aggId;
      if (matchedKey && receiptRef.isNotEmpty) {
        setState(() {
          key = '';
          result = 'Квитанция подтверждена · $receiptRef';
          _setAction(
            _LastActionState(
              goal: _goal,
              status: _ActionStatus.committed,
              attemptKey: current.attemptKey,
              receiptRef: receiptRef,
            ),
          );
        });
      } else {
        setState(() {
          result =
              'Проверяем результат · ${current.attemptKey}. '
              'Связь восстановлена, но сверка квитанции по ключу недоступна — повтор не выполнялся.';
          _setAction(
            _LastActionState(
              goal: _goal,
              status: _ActionStatus.uncertain,
              attemptKey: current.attemptKey,
              supportRef: current.supportRef,
              note: 'Связь восстановлена, автоматическая сверка квитанции недоступна; повтор не выполнялся.',
            ),
          );
        });
      }
    } catch (e) {
      if (!mounted) return;
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      setState(() {
        result = code.isNotEmpty
            ? 'Проверяем результат · ${current.attemptKey} · $code$refSuffix. Повтор не выполнялся.'
            : 'Проверяем результат · ${current.attemptKey}$refSuffix. Нет связи — повтор не выполнялся.';
        _setAction(
          _LastActionState(
            goal: _goal,
            status: _ActionStatus.uncertain,
            attemptKey: current.attemptKey,
            errorCode: code.isNotEmpty ? code : current.errorCode,
            supportRef: ref.isNotEmpty ? ref : current.supportRef,
            note: 'Сверка не завершена; повтор не выполнялся.',
          ),
        );
      });
    } finally {
      if (mounted) setState(() => reconciling = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final current = _currentAction;
    final locked = busy || reconciling || _hasUncertainAttempt;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('Исправить документ'),
        AfTextField(
          enabled: !locked,
          label: 'Было · номер записи',
          onChanged: (v) => setState(() {
            entry = v;
            if (!_hasUncertainAttempt) key = '';
          }),
        ),
        AfTextField(
          enabled: !locked,
          label: 'Дата исправления',
          onChanged: (v) => setState(() {
            date = v;
            if (!_hasUncertainAttempt) key = '';
          }),
        ),
        AfTextField(
          enabled: !locked,
          label: 'Причина',
          onChanged: (v) => setState(() {
            reason = v;
            if (!_hasUncertainAttempt) key = '';
          }),
        ),
        Text('Станет · обратная запись за $date. Исходная запись сохранится.', softWrap: true),
        AfButton(
          key: const ValueKey('correction_submit_btn'),
          onPressed: locked || entry.isEmpty || date.isEmpty || reason.isEmpty ? null : correct,
          child: const Text('Создать сторно'),
        ),
        if (current != null && current.status == _ActionStatus.uncertain)
          AfButton(
            key: const ValueKey('correction_reconcile_btn'),
            onPressed: reconciling ? null : reconcile,
            child: const Text('Сверить результат'),
          ),
        if (current != null)
          AfCard(
            key: const ValueKey('correction_last_action'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('Цель · ${current.goal}', softWrap: true),
                Text('Состояние · ${current.statusLabel}', softWrap: true),
                Text('Ключ операции · ${current.attemptKey}', softWrap: true),
                if (current.receiptRef.isNotEmpty)
                  Text('Квитанция · ${current.receiptRef}', softWrap: true),
                if (current.supportRef.isNotEmpty)
                  Text('Код обращения · ${current.supportRef}', softWrap: true),
                if (current.note.isNotEmpty) Text(current.note, softWrap: true),
              ],
            ),
          ),
        if (result.isNotEmpty) Text(result, softWrap: true),
      ],
    );
  }
}
