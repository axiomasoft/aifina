import 'dart:async';
import 'dart:io' show IOException;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../ai_chat/chat_drawer.dart';
import '../cockpit/af_owner_cockpit_view.dart';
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

class _Shell extends State<AfDualPersonaShell> with WidgetsBindingObserver {
  ChatSession? chat;
  final postTarget = FocusNode();
  final menuToggleFocus = FocusNode();
  final contentFocus = FocusNode();
  final ownerHeadingFocus = FocusNode();
  final panelScopeFocus = FocusScopeNode(debugLabel: 'shell_panel_scope');
  final menuScopeFocus = FocusScopeNode(debugLabel: 'shell_menu_scope');
  final ownerSearchController = TextEditingController();
  final Map<String, FocusNode> _signalFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _ownerRowFocusNodes = <String, FocusNode>{};
  final Map<String, String> _roleFilters = <String, String>{};
  final Map<String, String> _roleSelectedRows = <String, String>{};
  final Map<String, OwnerRouteKey> _roleSections = <String, OwnerRouteKey>{};
  final Map<String, String> _rolePeriods = <String, String>{};
  final Map<String, String> _roleSelectedDays = <String, String>{};
  final Map<String, String> _roleOriginSignals = <String, String>{};
  final Map<String, OwnerDayDrilldownTarget?> _roleDayTargets = <String, OwnerDayDrilldownTarget?>{};
  final Map<String, List<OwnerNavBackEntry>> _roleBackStacks = <String, List<OwnerNavBackEntry>>{};
  final Set<String> _chiefSentIds = <String>{};
  PersonaJson? _pendingRoleSwitch;
  FocusNode? _panelOriginFocus;
  FocusNode? _menuOriginFocus;
  int _contextEpoch = 0;
  int _dayRequestEpoch = 0;
  bool _showAllowedWorkspaces = false;
  bool _switchSaving = false;
  bool _switchReconciling = false;
  bool _appPaused = false;
  String _lastDraftOrgId = '';
  String _lastDraftRole = '';
  String _correctionAttemptKey = '';

  FocusNode _signalFocusNode(String id) =>
      _signalFocusNodes.putIfAbsent(id, () => FocusNode(debugLabel: 'owner_signal_$id'));

  FocusNode _ownerRowFocusNode(String id) =>
      _ownerRowFocusNodes.putIfAbsent(id, () => FocusNode(debugLabel: 'owner_row_$id'));

  bool get _hasUnsavedCorrectionDraft {
    final hasText =
        _correctionEntry.trim().isNotEmpty ||
        _correctionDate.trim().isNotEmpty ||
        _correctionReason.trim().isNotEmpty;
    if (!hasText) return false;
    final st = _lastAction?.status;
    return st != _ActionStatus.pending &&
        st != _ActionStatus.uncertain &&
        st != _ActionStatus.committed;
  }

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
    WidgetsBinding.instance.removeObserver(this);
    chat?.dispose();
    postTarget.dispose();
    menuToggleFocus.dispose();
    contentFocus.dispose();
    ownerHeadingFocus.dispose();
    panelScopeFocus.dispose();
    menuScopeFocus.dispose();
    ownerSearchController.dispose();
    for (final node in _signalFocusNodes.values) {
      node.dispose();
    }
    _signalFocusNodes.clear();
    for (final node in _ownerRowFocusNodes.values) {
      node.dispose();
    }
    _ownerRowFocusNodes.clear();
    super.dispose();
  }

  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '', errorSupportRef = '';
  String lastDraft = '', panel = '', _panelReturnTo = '', section = '';
  String _correctionEntry = '', _correctionDate = '', _correctionReason = '';
  String _transientNotice = '';
  String orgTitle = '', period = '', freshness = '', selectedDay = '';
  String _snapshotId = '', _asOfDay = '', _currency = '', _permissionsVersion = '';
  int _horizonDays = 30;
  String _originSignalId = '', _dayError = '', _dayErrorSupportRef = '';
  OwnerDayDrilldownTarget? _activeDayTarget;
  OwnerCashDaySnapshot? _daySnapshot;
  bool _dayLoading = false, _daySnapshotMismatch = false, _dayMissingInSnapshot = false, _dayAuthDenied = false;
  List<String> rail = [], help = [];
  List<OwnerRouteKey> ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
  OwnerRouteKey ownerActiveKey = OwnerRouteKey.cockpit;
  String ownerFilter = '', ownerSearchQuery = '', ownerNavNotice = '', _ownerSelectedRowId = '';
  List<OwnerNavBackEntry> ownerBackStack = <OwnerNavBackEntry>[];
  List<PersonaJson> ownerApprovals = <PersonaJson>[];
  bool busy = true, account = false, railCollapsed = false, menuOpen = false, contextMismatch = false;
  bool snapshotOffline = false;
  _LastActionState? _lastAction;

  bool get _isLocalMode => widget.api is NativePersonaTransport;

  bool get _isModalPanel =>
      panel == 'correction' ||
      panel == 'help' ||
      panel == 'review' ||
      panel == 'assistant' ||
      panel == 'checklist';

  void _restoreFocusNode(FocusNode? target, {FocusNode? fallback}) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (target != null &&
          target.canRequestFocus &&
          target.context != null &&
          target.context!.mounted) {
        target.requestFocus();
        Scrollable.ensureVisible(target.context!);
        return;
      }
      final fb = fallback ?? contentFocus;
      if (fb.canRequestFocus && fb.context != null && fb.context!.mounted) {
        fb.requestFocus();
      }
    });
  }

  void _setPanel(String value, {bool pushReturn = false, FocusNode? origin}) {
    final prev = panel;
    if (value == prev) return;
    if (value.isNotEmpty) {
      if (prev.isEmpty) {
        _panelOriginFocus = origin ?? FocusManager.instance.primaryFocus;
      }
      if (pushReturn && prev.isNotEmpty && prev != value) {
        _panelReturnTo = prev;
      } else if (!pushReturn) {
        _panelReturnTo = '';
      }
      menuOpen = false;
      panel = value;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || panel.isEmpty) return;
        panelScopeFocus.requestFocus();
      });
    } else {
      panel = '';
      _panelReturnTo = '';
      final restoreTarget = _panelOriginFocus;
      _panelOriginFocus = null;
      _restoreFocusNode(restoreTarget);
    }
  }

  void _closeTopPanel() {
    if (panel.isEmpty) return;
    if (_panelReturnTo.isNotEmpty) {
      final backPanel = _panelReturnTo;
      setState(() {
        _panelReturnTo = '';
        panel = backPanel;
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || panel.isEmpty) return;
        panelScopeFocus.requestFocus();
      });
      return;
    }
    setState(() => _setPanel(''));
  }

  void toggle(String value) {
    if (panel == value) {
      _closeTopPanel();
      return;
    }
    final pushReturn =
        (value == 'help' && (panel == 'inspector' || panel == 'correction' || panel == 'review')) ||
        (value == 'correction' && panel == 'inspector');
    setState(() => _setPanel(value, pushReturn: pushReturn));
  }

  void _toggleMenu(bool wide) {
    setState(() {
      if (wide) {
        railCollapsed = !railCollapsed;
      } else {
        if (!menuOpen) {
          _menuOriginFocus = FocusManager.instance.primaryFocus;
          if (panel.isNotEmpty) {
            panel = '';
            _panelReturnTo = '';
          }
          menuOpen = true;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (!mounted || !menuOpen) return;
            menuScopeFocus.requestFocus();
          });
        } else {
          menuOpen = false;
          final origin = _menuOriginFocus;
          _menuOriginFocus = null;
          _restoreFocusNode(origin, fallback: menuToggleFocus.traversalDescendants.firstOrNull);
        }
      }
    });
  }

  void _closeMenu() {
    setState(() => menuOpen = false);
    final btn = menuToggleFocus.traversalDescendants.firstOrNull;
    _restoreFocusNode(_menuOriginFocus ?? btn, fallback: btn ?? contentFocus);
    _menuOriginFocus = null;
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused || state == AppLifecycleState.hidden) {
      _appPaused = true;
      // Never retain stale cached pages while backgrounded during a role switch or load.
      if (active.isEmpty && pages.isNotEmpty) {
        pages.clear();
      }
      return;
    }
    if (state == AppLifecycleState.resumed && _appPaused) {
      _appPaused = false;
      if (active.isEmpty && pages.isNotEmpty) {
        setState(() => pages.clear());
      }
    }
  }

  String _lastDraftForRole(String role) {
    final org = widget.orgId ?? '';
    if (role == 'chief_accountant' &&
        lastDraft.isNotEmpty &&
        _lastDraftRole == 'chief_accountant' &&
        _lastDraftOrgId == org) {
      return lastDraft;
    }
    return '';
  }

  String get _activeLastDraft => _lastDraftForRole(active);

  void _saveCurrentRoleState() {
    if (active.isEmpty) return;
    if (period.isNotEmpty) _rolePeriods[active] = period;
    if (active == 'owner') {
      _roleFilters[active] = ownerFilter;
      _roleSelectedRows[active] = _ownerSelectedRowId;
      _roleSections[active] = ownerActiveKey;
      if (selectedDay.isNotEmpty) {
        _roleSelectedDays[active] = selectedDay;
      } else {
        _roleSelectedDays.remove(active);
      }
      if (_originSignalId.isNotEmpty) {
        _roleOriginSignals[active] = _originSignalId;
      } else {
        _roleOriginSignals.remove(active);
      }
      _roleDayTargets[active] = _activeDayTarget;
      _roleBackStacks[active] = List<OwnerNavBackEntry>.from(ownerBackStack);
    }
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
    _lastDraftOrgId = '';
    _lastDraftRole = '';
    panel = '';
    _panelReturnTo = '';
    _panelOriginFocus = null;
    _menuOriginFocus = null;
    _correctionEntry = '';
    _correctionDate = '';
    _correctionReason = '';
    _correctionAttemptKey = '';
    _transientNotice = '';
    section = '';
    orgTitle = '';
    period = '';
    freshness = '';
    selectedDay = '';
    _snapshotId = '';
    _asOfDay = '';
    _currency = '';
    _permissionsVersion = '';
    _horizonDays = 30;
    _clearDayDrilldown(clearOrigin: true);
    rail = [];
    help = [];
    ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
    ownerActiveKey = OwnerRouteKey.cockpit;
    ownerFilter = '';
    ownerSearchQuery = '';
    ownerSearchController.clear();
    ownerNavNotice = '';
    _ownerSelectedRowId = '';
    _roleFilters.clear();
    _roleSelectedRows.clear();
    _roleSections.clear();
    _rolePeriods.clear();
    _roleSelectedDays.clear();
    _roleOriginSignals.clear();
    _roleDayTargets.clear();
    _roleBackStacks.clear();
    _chiefSentIds.clear();
    _pendingRoleSwitch = null;
    _showAllowedWorkspaces = false;
    _switchSaving = false;
    _switchReconciling = false;
    ownerBackStack = <OwnerNavBackEntry>[];
    ownerApprovals = <PersonaJson>[];
    account = false;
    menuOpen = false;
    contextMismatch = false;
    snapshotOffline = false;
    _lastAction = null;
  }

  void _clearDayDrilldown({bool clearOrigin = false}) {
    ++_dayRequestEpoch;
    if (clearOrigin) _originSignalId = '';
    _activeDayTarget = null;
    _daySnapshot = null;
    _dayLoading = false;
    _daySnapshotMismatch = false;
    _dayMissingInSnapshot = false;
    _dayAuthDenied = false;
    _dayError = '';
    _dayErrorSupportRef = '';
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
    final opCtx = source['operationContext'] as PersonaJson?;
    final rawForecast = source['forecast'] as PersonaJson?;
    if (_readContextString(source, const ['snapshotId']) ??
        _readContextString(opCtx, const ['snapshotId']) ??
        _readContextString(rawForecast, const ['id']) case final String v) {
      _snapshotId = v;
    }
    if (_readContextString(source, const ['asOfDay']) ??
        _readContextString(opCtx, const ['asOfDay']) ??
        _readContextString(rawForecast, const ['asOfDay']) case final String v) {
      _asOfDay = v;
    }
    if (_readContextString(source, const ['currency']) ??
        _readContextString(rawForecast, const ['currency']) case final String v) {
      _currency = v;
    }
    if (_readContextString(source, const ['permissionsVersion']) ??
        _readContextString(opCtx, const ['permissionsVersion']) case final String v) {
      _permissionsVersion = v;
    }
    final rawHorizon = source['horizonDays'] ?? rawForecast?['horizonDays'];
    if (rawHorizon is int && (rawHorizon == 30 || rawHorizon == 90)) {
      _horizonDays = rawHorizon;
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
        _closeTopPanel();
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
          if (!busy && d != null) _requestRoleSwitch(d);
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
    WidgetsBinding.instance.addObserver(this);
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

  void _requestRoleSwitch(PersonaJson destination) {
    if (busy || _switchSaving || _switchReconciling) return;
    final targetRole = destination['role'] as String?;
    if (targetRole == null || targetRole == active) return;
    if (_hasUnsavedCorrectionDraft) {
      setState(() => _pendingRoleSwitch = destination);
      return;
    }
    unawaited(select(destination, true));
  }

  bool get _canSaveCorrectionBeforeSwitch =>
      !busy &&
      !_switchSaving &&
      !_switchReconciling &&
      _lastAction?.status != _ActionStatus.pending &&
      _lastAction?.status != _ActionStatus.uncertain &&
      widget.orgId != null &&
      widget.orgId!.isNotEmpty &&
      _correctionEntry.trim().isNotEmpty &&
      _correctionDate.trim().isNotEmpty &&
      _correctionReason.trim().isNotEmpty;

  bool _isJournalReceiptConfirmed(
    PersonaJson response, {
    required String attemptKey,
    String expectedAggId = '',
    String expectedReceiptId = '',
  }) {
    final respKey = response['cmdReceiptId'];
    final respIdem = response['idempotencyKey'];
    final respJournal = response['journalEntryId'];
    final respAgg = response['aggregateId'];
    final hasRef = (respJournal is String && _safeRef(respJournal).isNotEmpty) ||
        (respAgg is String && _safeRef(respAgg).isNotEmpty) ||
        (respKey is String && _safeRef(respKey).isNotEmpty);
    if (!hasRef) return false;
    if (respKey == attemptKey || respIdem == attemptKey) return true;
    if (expectedReceiptId.isNotEmpty && respKey == expectedReceiptId) return true;
    if (expectedAggId.isNotEmpty && (respJournal == expectedAggId || respAgg == expectedAggId)) {
      return true;
    }
    return false;
  }

  Future<void> _saveAndSwitchRole() async {
    final target = _pendingRoleSwitch;
    if (target == null || !_canSaveCorrectionBeforeSwitch) return;
    final epoch = _contextEpoch;
    final org = widget.orgId!;
    if (_correctionAttemptKey.isEmpty) _correctionAttemptKey = operationId();
    final attemptKey = _correctionAttemptKey;
    final entryId = _correctionEntry.trim();
    final occurredOn = _correctionDate.trim();
    final reasonText = _correctionReason.trim();
    setState(() {
      _switchSaving = true;
      _lastAction = _LastActionState(
        goal: 'Исправление записи (сторно)',
        status: _ActionStatus.pending,
        attemptKey: attemptKey,
      );
      _transientNotice = '';
    });
    try {
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        {'entryId': entryId, 'occurredOn': occurredOn, 'reason': reasonText},
        org,
        attemptKey,
      );
      if (!mounted || epoch != _contextEpoch) return;
      final data = response['data'];
      final rawAgg = response['aggregateId'] ?? (data is PersonaJson ? data['aggregateId'] : null);
      final rawReceipt = response['cmdReceiptId'] ?? (data is PersonaJson ? data['cmdReceiptId'] : null);
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptId = rawReceipt is String ? _safeRef(rawReceipt) : '';
      if (aggId.isEmpty && receiptId.isEmpty) {
        setState(() {
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            note: 'Неполная квитанция — повтор и переход не выполнялись.',
          );
          _transientNotice = 'Проверяем результат · $attemptKey. Неполная квитанция — переход удержан.';
        });
        return;
      }
      // Mandatory re-read before switching roles (L17a #2).
      final reread = await widget.api.load('studio.journal', entryId.isNotEmpty ? entryId : attemptKey);
      if (!mounted || epoch != _contextEpoch) return;
      if (!_isJournalReceiptConfirmed(
        reread,
        attemptKey: attemptKey,
        expectedAggId: aggId,
        expectedReceiptId: receiptId,
      )) {
        setState(() {
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            receiptRef: receiptId.isNotEmpty ? receiptId : aggId,
            note: 'Повторное чтение не подтвердило квитанцию — повтор и переход не выполнялись.',
          );
          _transientNotice = 'Проверяем результат · $attemptKey. Повторное чтение не подтверждено — переход удержан.';
        });
        return;
      }
      final verifiedRef = (reread['journalEntryId'] is String && _safeRef(reread['journalEntryId'] as String).isNotEmpty)
          ? _safeRef(reread['journalEntryId'] as String)
          : (receiptId.isNotEmpty ? receiptId : aggId);
      _saveCurrentRoleState();
      setState(() {
        _lastAction = _LastActionState(
          goal: 'Исправление записи (сторно)',
          status: _ActionStatus.committed,
          attemptKey: attemptKey,
          receiptRef: verifiedRef,
        );
        _correctionEntry = '';
        _correctionDate = '';
        _correctionReason = '';
        _correctionAttemptKey = '';
        _pendingRoleSwitch = null;
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
        _transientNotice = 'Исправление подтверждено и перечитано ($verifiedRef).';
      });
      await select(target, true);
    } catch (e) {
      if (!mounted || epoch != _contextEpoch) return;
      if (_isAuthFailure(e)) {
        await _handleRevocation(epoch, e);
        return;
      }
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      if (_isNetworkFailure(e)) {
        setState(() {
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            errorCode: code,
            supportRef: ref,
            note: 'Ответ оборван. Сверьте квитанцию перед переходом без повтора.',
          );
          _transientNotice = 'Проверяем результат · $attemptKey. Ответ оборван — переход удержан.';
        });
      } else {
        setState(() {
          _correctionAttemptKey = '';
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.rejected,
            attemptKey: attemptKey,
            errorCode: code,
            supportRef: ref,
          );
          _transientNotice = code.isNotEmpty
              ? 'Исправление отклонено · $code. Переход отменён.'
              : 'Исправление отклонено. Переход отменён.';
        });
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => _switchSaving = false);
    }
  }

  Future<void> _reconcilePendingSwitch() async {
    final target = _pendingRoleSwitch;
    final current = _lastAction;
    if (target == null ||
        current == null ||
        current.status != _ActionStatus.uncertain ||
        _switchReconciling ||
        _switchSaving) {
      return;
    }
    final epoch = _contextEpoch;
    setState(() => _switchReconciling = true);
    try {
      final entryId = _correctionEntry.trim();
      final response = await widget.api.load('studio.journal', entryId.isNotEmpty ? entryId : current.attemptKey);
      if (!mounted || epoch != _contextEpoch) return;
      final matchedKey = response['cmdReceiptId'] == current.attemptKey ||
          response['idempotencyKey'] == current.attemptKey;
      final rawAgg = response['aggregateId'] ?? response['journalEntryId'];
      final rawReceipt = response['cmdReceiptId'];
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptRef = rawReceipt is String && _safeRef(rawReceipt).isNotEmpty
          ? _safeRef(rawReceipt)
          : aggId;
      if (matchedKey && receiptRef.isNotEmpty) {
        _saveCurrentRoleState();
        setState(() {
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.committed,
            attemptKey: current.attemptKey,
            receiptRef: receiptRef,
          );
          _correctionEntry = '';
          _correctionDate = '';
          _correctionReason = '';
          _correctionAttemptKey = '';
          _pendingRoleSwitch = null;
          panel = '';
          _panelReturnTo = '';
          _panelOriginFocus = null;
          _transientNotice = 'Квитанция подтверждена · $receiptRef.';
        });
        await select(target, true);
      } else {
        setState(() {
          _transientNotice =
              'Проверяем результат · ${current.attemptKey}. Сверка квитанции по ключу недоступна — повтор не выполнялся.';
        });
      }
    } catch (e) {
      if (!mounted || epoch != _contextEpoch) return;
      if (_isAuthFailure(e)) {
        await _handleRevocation(epoch, e);
        return;
      }
      setState(() {
        _transientNotice =
            'Проверяем результат · ${current.attemptKey}. Нет связи — повтор не выполнялся.';
      });
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => _switchReconciling = false);
    }
  }

  void _confirmRoleSwitch({required bool discard}) {
    final target = _pendingRoleSwitch;
    if (target == null) return;
    if (!discard) {
      setState(() => _pendingRoleSwitch = null);
      return;
    }
    final hasPendingAction =
        _lastAction?.status == _ActionStatus.pending ||
        _lastAction?.status == _ActionStatus.uncertain;
    if (hasPendingAction) return;
    _saveCurrentRoleState();
    setState(() {
      _pendingRoleSwitch = null;
      _correctionEntry = '';
      _correctionDate = '';
      _correctionReason = '';
      _correctionAttemptKey = '';
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
    });
    unawaited(select(target, true));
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
    if (panel.isNotEmpty) {
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
    }
    if (recordBack && (ownerActiveKey != nextKey || ownerFilter != filter)) {
      ownerBackStack = [
        ...ownerBackStack,
        OwnerNavBackEntry(
          section: ownerActiveKey,
          filter: ownerFilter,
          originSignalId: _originSignalId,
          selectedDay: selectedDay,
          selectedRowId: _ownerSelectedRowId,
          dayTarget: _activeDayTarget,
        ),
      ];
    }
    ownerActiveKey = nextKey;
    ownerFilter = filter;
    if (active.isNotEmpty) {
      _roleFilters[active] = filter;
      _roleSections[active] = nextKey;
    }
    section = nextKey.key;
    ownerNavNotice = '';
    chat?.epoch++;
    if (closeMenu) menuOpen = false;
  }

  void _ownerGoBack() {
    if (ownerBackStack.isEmpty) return;
    final prev = ownerBackStack.last;
    final returnSignal = prev.originSignalId.isNotEmpty ? prev.originSignalId : _originSignalId;
    final returnRowId = prev.selectedRowId;
    setState(() {
      ++_dayRequestEpoch;
      ownerBackStack = ownerBackStack.sublist(0, ownerBackStack.length - 1);
      if (panel.isNotEmpty) {
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
      }
      ownerActiveKey = prev.section;
      ownerFilter = prev.filter;
      _ownerSelectedRowId = returnRowId;
      if (active.isNotEmpty) {
        _roleFilters[active] = prev.filter;
        _roleSelectedRows[active] = returnRowId;
        _roleSections[active] = prev.section;
      }
      section = prev.section.key;
      if (prev.selectedDay.isNotEmpty) selectedDay = prev.selectedDay;
      _activeDayTarget = prev.dayTarget;
      if (prev.section == OwnerRouteKey.cockpit) {
        _dayLoading = false;
        _dayError = '';
        _dayErrorSupportRef = '';
        _daySnapshotMismatch = false;
        _dayMissingInSnapshot = false;
        _dayAuthDenied = false;
        _daySnapshot = null;
      }
      ownerNavNotice = '';
      chat?.epoch++;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (returnRowId.isNotEmpty) {
        final rowNode = _ownerRowFocusNodes[returnRowId];
        if (rowNode != null && rowNode.canRequestFocus && rowNode.context != null && rowNode.context!.mounted) {
          rowNode.requestFocus();
          Scrollable.ensureVisible(rowNode.context!);
          return;
        }
      }
      if (prev.section == OwnerRouteKey.cockpit && returnSignal.isNotEmpty) {
        final node = _signalFocusNodes[returnSignal];
        if (node != null && node.context != null) {
          node.requestFocus();
          Scrollable.ensureVisible(node.context!);
          return;
        }
      }
      ownerHeadingFocus.requestFocus();
    });
  }

  Map<String, FocusNode> _currentSignalFocusNodes() {
    final screen = pages[active]?['screen'] as PersonaJson?;
    final bindings = screen?['bindings'] as PersonaJson?;
    if (bindings != null) {
      for (final entry in bindings.entries) {
        if (entry.value is PersonaJson && (entry.value as PersonaJson)['kind'] == 'AxfSignalData') {
          _signalFocusNode(entry.key);
        }
      }
    }
    return _signalFocusNodes;
  }

  OwnerDayDrilldownTarget? _defaultCockpitDayTarget() {
    final screen = pages[active]?['screen'] as PersonaJson?;
    if (screen == null) return null;
    final targets = extractOwnerDayTargets(
      screen,
      fallbackSnapshotId: _snapshotId,
      fallbackAsOfDay: _asOfDay,
      fallbackCurrency: _currency,
      fallbackHorizonDays: _horizonDays,
      fallbackPermissionsVersion: _permissionsVersion,
    )['forecast_minimum'];
    if (targets == null || targets.isEmpty) return null;
    for (final target in targets) {
      if (target.kind == 'minimum') return target;
    }
    return targets.first;
  }

  void _openOwnerDay(OwnerDayDrilldownTarget target, {bool openInspector = false}) {
    if (!ownerAllowedKeys.contains(OwnerRouteKey.cash)) {
      setState(() {
        ownerNavNotice = 'Раздел «Деньги» недоступен для текущей роли.';
      });
      return;
    }
    setState(() {
      if (ownerActiveKey != OwnerRouteKey.cash || selectedDay != target.day || _activeDayTarget?.kind != target.kind) {
        ownerBackStack = [
          ...ownerBackStack,
          OwnerNavBackEntry(
            section: ownerActiveKey,
            filter: ownerFilter,
            originSignalId: target.signalId,
            selectedDay: selectedDay,
            dayTarget: _activeDayTarget,
          ),
        ];
      }
      _originSignalId = target.signalId;
      _activeDayTarget = target;
      selectedDay = target.day;
      if (target.snapshotId.isNotEmpty) _snapshotId = target.snapshotId;
      if (target.asOfDay.isNotEmpty) _asOfDay = target.asOfDay;
      if (target.currency.isNotEmpty) _currency = target.currency;
      if (target.horizonDays == 30 || target.horizonDays == 90) _horizonDays = target.horizonDays;
      ownerActiveKey = OwnerRouteKey.cash;
      ownerFilter = target.kind == 'first_gap' ? 'first_gap' : 'forecast_minimum';
      section = OwnerRouteKey.cash.key;
      if (openInspector) _setPanel('inspector');
      ownerNavNotice = '';
      chat?.epoch++;
      _daySnapshot = null;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _dayMissingInSnapshot = false;
      _dayAuthDenied = false;
    });
    unawaited(_loadDaySnapshot(target));
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ownerHeadingFocus.requestFocus();
    });
  }

  Future<void> _loadDaySnapshot(OwnerDayDrilldownTarget target) async {
    final contextEpoch = _contextEpoch;
    final reqEpoch = ++_dayRequestEpoch;
    final api = widget.api;
    final screen = pages[active]?['screen'] as PersonaJson?;
    final embeddedForecast = screen?['forecast'] as PersonaJson?;
    final forecastApi = api is ForecastSnapshotApi ? api as ForecastSnapshotApi : null;
    if (forecastApi == null && embeddedForecast == null) {
      return;
    }
    final queryAsOf = target.asOfDay.isNotEmpty ? target.asOfDay : _asOfDay;
    final queryCurrency = target.currency.isNotEmpty ? target.currency : _currency;
    if (forecastApi != null && (queryAsOf.isEmpty || queryCurrency.isEmpty)) {
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      setState(() {
        _dayLoading = false;
        _daySnapshot = null;
        _dayError = 'Недостаточно параметров снимка (дата расчёта или валюта) для чтения платежей.';
      });
      return;
    }
    setState(() {
      _dayLoading = true;
      _daySnapshot = null;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _dayMissingInSnapshot = false;
      _dayAuthDenied = false;
    });
    try {
      final raw = forecastApi != null
          ? await forecastApi.loadForecastSnapshot(
              asOfDay: queryAsOf,
              currency: queryCurrency,
              horizonDays: target.horizonDays,
              expectedSnapshotId: target.snapshotId.isNotEmpty ? target.snapshotId : null,
            )
          : embeddedForecast!;
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      final snap = OwnerCashDaySnapshot.fromForecastJson(raw);
      final mismatch = snap.validateMatches(
        expectedOrgId: widget.orgId ?? '',
        expectedSnapshotId: target.snapshotId,
        expectedAsOfDay: queryAsOf,
        expectedCurrency: queryCurrency,
        expectedPermissionsVersion: target.permissionsVersion.isNotEmpty
            ? target.permissionsVersion
            : _permissionsVersion,
        expectedHorizonDays: target.horizonDays,
      );
      if (mismatch != null) {
        setState(() {
          _daySnapshot = null;
          _daySnapshotMismatch = true;
          _dayError = mismatch;
        });
        return;
      }
      if (snap.findDay(target.day) == null) {
        setState(() {
          _daySnapshot = null;
          _dayMissingInSnapshot = true;
          _dayError =
              'Выбранная дата ${formatDayShortRu(target.day)} (${target.day}) отсутствует в снимке ${snap.id}. '
              'Предлагается пересчёт с сохранением периода и точки возврата.';
        });
        return;
      }
      setState(() {
        _daySnapshot = snap;
        _daySnapshotMismatch = false;
        _dayMissingInSnapshot = false;
        _dayAuthDenied = false;
        _dayError = '';
        _dayErrorSupportRef = '';
      });
    } catch (e) {
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      final authDenied = _isAuthFailure(e);
      setState(() {
        _daySnapshot = null;
        _dayAuthDenied = authDenied;
        _dayError = e is FormatException ? e.message : _message(e);
        _dayErrorSupportRef = _safeSupportRef(e);
      });
    } finally {
      if (mounted && contextEpoch == _contextEpoch && reqEpoch == _dayRequestEpoch) {
        setState(() => _dayLoading = false);
      }
    }
  }

  void _backToOriginSignal() {
    if (!ownerAllowedKeys.contains(OwnerRouteKey.cockpit)) {
      _ownerGoBack();
      return;
    }
    final returnSignal = _originSignalId.isNotEmpty
        ? _originSignalId
        : ownerBackStack.lastWhere(
            (e) => e.originSignalId.isNotEmpty,
            orElse: () => const OwnerNavBackEntry(section: OwnerRouteKey.cockpit, filter: ''),
          ).originSignalId;
    final cockpitIdx = ownerBackStack.lastIndexWhere((e) => e.section == OwnerRouteKey.cockpit);
    final prevCockpit = cockpitIdx >= 0 ? ownerBackStack[cockpitIdx] : null;
    setState(() {
      ++_dayRequestEpoch;
      ownerBackStack = cockpitIdx >= 0 ? ownerBackStack.sublist(0, cockpitIdx) : <OwnerNavBackEntry>[];
      if (panel.isNotEmpty) {
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
    }
      ownerActiveKey = OwnerRouteKey.cockpit;
      ownerFilter = prevCockpit?.filter ?? '';
      section = OwnerRouteKey.cockpit.key;
      if (prevCockpit != null && prevCockpit.selectedDay.isNotEmpty) {
        selectedDay = prevCockpit.selectedDay;
      }
      _activeDayTarget = prevCockpit?.dayTarget;
      _dayLoading = false;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _dayMissingInSnapshot = false;
      _dayAuthDenied = false;
      _daySnapshot = null;
      ownerNavNotice = '';
      chat?.epoch++;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (returnSignal.isNotEmpty) {
        final node = _signalFocusNodes[returnSignal];
        if (node != null && node.context != null) {
          node.requestFocus();
          Scrollable.ensureVisible(node.context!);
          return;
        }
      }
      ownerHeadingFocus.requestFocus();
    });
  }

  void _refreshActiveDay() {
    final target = _activeDayTarget;
    if (target != null) {
      unawaited(_loadDaySnapshot(target));
      return;
    }
    if (selectedDay.isNotEmpty && _asOfDay.isNotEmpty && _currency.isNotEmpty) {
      final fallbackTarget = OwnerDayDrilldownTarget(
        signalId: _originSignalId.isNotEmpty ? _originSignalId : 'forecast_minimum',
        day: selectedDay,
        snapshotId: _snapshotId,
        asOfDay: _asOfDay,
        currency: _currency,
        horizonDays: _horizonDays,
        permissionsVersion: _permissionsVersion,
      );
      unawaited(_loadDaySnapshot(fallbackTarget));
    }
  }

  void _refreshAllOwner() {
    setState(() {
      _snapshotId = '';
      _asOfDay = '';
      _currency = '';
      _permissionsVersion = '';
      _horizonDays = 30;
      _clearDayDrilldown(clearOrigin: false);
    });
    unawaited(open(notifyStart: false));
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
        final target = _defaultCockpitDayTarget();
        if (target != null) {
          _openOwnerDay(target);
        } else {
          setState(() => _goToOwnerSection(OwnerRouteKey.cash, filter: 'forecast_minimum', recordBack: true));
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (!mounted) return;
            ownerHeadingFocus.requestFocus();
          });
        }
      case OwnerRouteKey.cash:
        setState(() {
          if (selectedDay.isEmpty) ownerFilter = 'due';
          _setPanel('inspector');
        });
        if (widget.api is ForecastSnapshotApi && selectedDay.isNotEmpty) {
          _refreshActiveDay();
        }
      case OwnerRouteKey.taxes:
        setState(() {
          ownerFilter = 'calendar';
          _setPanel('inspector');
        });
      case OwnerRouteKey.pnl:
        setState(() => _setPanel('inspector'));
      case OwnerRouteKey.approvals:
        setState(() => _setPanel('review'));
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

  Future<void> _handleRevocation(int epoch, Object failure) async {
    if (!mounted || epoch != _contextEpoch) return;
    final nextEpoch = ++_contextEpoch;
    final msg = _message(failure);
    final ref = _safeSupportRef(failure);
    setState(() {
      _clearContext();
      _showAllowedWorkspaces = true;
      error = msg;
      errorSupportRef = ref;
      busy = true;
    });
    try {
      final nav = await widget.api.load('studio.shell');
      if (!mounted || nextEpoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(nav)) {
        setState(() {
          _rejectOrgMismatch();
          _showAllowedWorkspaces = true;
        });
        return;
      }
      final rawDestinations = nav['destinations'] as List<Object?>? ?? const <Object?>[];
      setState(() {
        choices = rawDestinations.whereType<PersonaJson>().toList(growable: false);
        _showAllowedWorkspaces = true;
      });
    } catch (_) {
      if (!mounted || nextEpoch != _contextEpoch) return;
      setState(() {
        choices = [];
        _showAllowedWorkspaces = true;
      });
    } finally {
      if (mounted && nextEpoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Future<void> open({bool notifyStart = true}) async {
    final epoch = ++_contextEpoch;
    final keepHelp = panel == 'help';
    final hasSnapshot = active.isNotEmpty && pages[active] != null && !contextMismatch;
    if (notifyStart && !hasSnapshot) {
      setState(() {
        _clearContext();
        if (keepHelp) _setPanel('help');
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
      choices = (nav['destinations'] as List<Object?>? ?? const <Object?>[])
          .whereType<PersonaJson>()
          .toList(growable: false);
      if (nav['active'] case final PersonaJson d) {
        _showAllowedWorkspaces = false;
        await _selectWithEpoch(d, false, epoch, notifyStart: false);
      } else {
        _showAllowedWorkspaces = true;
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        if (_isAuthFailure(e)) {
          await _handleRevocation(epoch, e);
          return;
        }
        if (hasSnapshot && _isNetworkFailure(e)) {
          snapshotOffline = true;
        } else {
          final wasHelp = panel == 'help';
          _clearContext();
          if (wasHelp) _setPanel('help');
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
    final prevPeriod = period;
    final prevSelectedDay = selectedDay;
    final prevOriginSignal = _originSignalId;
    final prevDayTarget = _activeDayTarget;
    final prevOwnerBackStack = List<OwnerNavBackEntry>.from(ownerBackStack);
    final prevOwnerFilter = ownerFilter;
    final prevOwnerSelectedRow = _ownerSelectedRowId;
    final prevOwnerSection = ownerActiveKey;
    final targetRole = d['role'] as String;
    if (switchRole) {
      _saveCurrentRoleState();
    }
    if (!hadSnapshot) {
      chat?.dispose();
      chat = null;
    }
    var activated = !switchRole;
    void resetSelection() {
      busy = true;
      active = '';
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
      rail = [];
      section = '';
      menuOpen = false;
      contextMismatch = false;
      snapshotOffline = false;
      _showAllowedWorkspaces = false;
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
        await widget.api.activate(targetRole);
        if (!mounted || epoch != _contextEpoch) return;
        activated = true;
        prevChat?.dispose();
        if (identical(chat, prevChat)) chat = null;
        // Drop ALL cached role pages immediately once the switch is accepted so no stale
        // page from `pages` can ever appear while `load` is delayed or after app resume.
        pages.clear();
        selectedDay = '';
        _clearDayDrilldown(clearOrigin: true);
        if (hadSnapshot) {
          setState(resetSelection);
        } else {
          resetSelection();
        }
      }
      final scopedLastDraft = _lastDraftForRole(targetRole);
      final page = await widget.api.load(
        d['screenKey'] as String,
        scopedLastDraft.isNotEmpty ? '=$scopedLastDraft' : '',
      );
      if (!mounted || epoch != _contextEpoch) return;
      if (!_matchesExpectedOrg(page)) {
        setState(_rejectOrgMismatch);
        return;
      }
      final screen = page['screen'] as PersonaJson;
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      final serverPeriod = _readContextString(page, const ['period', 'periodLabel']) ??
          _readContextString(screen, const ['period', 'periodLabel']);
      _applyContextMeta(page);
      _applyContextMeta(screen);
      snapshotOffline = false;
      _showAllowedWorkspaces = false;
      active = targetRole;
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
        final savedSection = _roleSections[active];
        ownerActiveKey = savedSection != null && ownerAllowedKeys.contains(savedSection)
            ? savedSection
            : ownerAllowedKeys.first;
        ownerFilter = _roleFilters[active] ?? '';
        _ownerSelectedRowId = _roleSelectedRows[active] ?? '';
        final savedBack = _roleBackStacks[active];
        ownerBackStack = savedBack != null
            ? savedBack.where((e) => ownerAllowedKeys.contains(e.section)).toList()
            : <OwnerNavBackEntry>[];
        ownerNavNotice = '';
        final savedPeriod = _rolePeriods[active];
        if (serverPeriod == null && savedPeriod != null && savedPeriod.isNotEmpty) {
          period = savedPeriod;
        } else if (period.isNotEmpty) {
          _rolePeriods[active] = period;
        }
        if (ownerAllowedKeys.contains(OwnerRouteKey.cash)) {
          final savedDay = _roleSelectedDays[active];
          if (selectedDay.isEmpty && savedDay != null && savedDay.isNotEmpty) {
            selectedDay = savedDay;
          }
          final savedSignal = _roleOriginSignals[active];
          if (savedSignal != null && savedSignal.isNotEmpty) {
            _originSignalId = savedSignal;
          }
          final savedTarget = _roleDayTargets[active];
          if (savedTarget != null) {
            _activeDayTarget = savedTarget;
          }
        }
        final rawApprovals = page['approvals'];
        ownerApprovals = rawApprovals is List<Object?>
            ? rawApprovals.whereType<PersonaJson>().toList(growable: false)
            : const <PersonaJson>[];
        section = ownerActiveKey.key;
        final initialRoute = widget.initialOwnerRoute ??
            _readContextString(page, const ['initialSection', 'section', 'route']);
        if (initialRoute != null && initialRoute.isNotEmpty) {
          _applyOwnerRouteInput(initialRoute, recordBack: false);
        }
        if (switchRole) {
          final restoreRowId = _ownerSelectedRowId;
          final restoreSignalId = _originSignalId;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (!mounted || epoch != _contextEpoch || active != 'owner') return;
            if (restoreRowId.isNotEmpty) {
              final rowNode = _ownerRowFocusNodes[restoreRowId];
              if (rowNode != null && rowNode.canRequestFocus && rowNode.context != null && rowNode.context!.mounted) {
                rowNode.requestFocus();
                Scrollable.ensureVisible(rowNode.context!);
                return;
              }
            }
            if (restoreSignalId.isNotEmpty) {
              final sigNode = _signalFocusNodes[restoreSignalId];
              if (sigNode != null && sigNode.canRequestFocus && sigNode.context != null && sigNode.context!.mounted) {
                sigNode.requestFocus();
                Scrollable.ensureVisible(sigNode.context!);
                return;
              }
            }
            if (ownerHeadingFocus.canRequestFocus &&
                ownerHeadingFocus.context != null &&
                ownerHeadingFocus.context!.mounted) {
              ownerHeadingFocus.requestFocus();
            }
          });
        }
      } else {
        _ownerSelectedRowId = '';
        if (serverPeriod == null) {
          final savedPeriod = _rolePeriods[active];
          if (savedPeriod != null && savedPeriod.isNotEmpty) {
            period = savedPeriod;
          }
        } else if (period.isNotEmpty) {
          _rolePeriods[active] = period;
        }
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        if (_isAuthFailure(e)) {
          await _handleRevocation(epoch, e);
          return;
        }
        if (hadSnapshot && !activated && _isNetworkFailure(e)) {
          active = prevActive;
          pages[prevActive] = prevPage;
          rail = prevRail;
          section = prevSection;
          panel = prevPanel;
          chat = prevChat;
          period = prevPeriod;
          selectedDay = prevSelectedDay;
          _originSignalId = prevOriginSignal;
          _activeDayTarget = prevDayTarget;
          ownerBackStack = prevOwnerBackStack;
          ownerFilter = prevOwnerFilter;
          _ownerSelectedRowId = prevOwnerSelectedRow;
          ownerActiveKey = prevOwnerSection;
          snapshotOffline = true;
        } else {
          if (hadSnapshot) {
            prevChat?.dispose();
            if (identical(chat, prevChat)) chat = null;
            chat = null;
          }
          pages.clear();
          active = '';
          rail = [];
          section = '';
          panel = '';
          _panelReturnTo = '';
          _panelOriginFocus = null;
          selectedDay = '';
          _clearDayDrilldown(clearOrigin: true);
          snapshotOffline = false;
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
            onPressed: () => _toggleMenu(wide),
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
      if (!account && !(_showAllowedWorkspaces && active.isEmpty))
        for (final d in choices)
          AfButton(
            onPressed: busy ? null : () => _requestRoleSwitch(d),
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
                onPressed: () => setState(() => _setPanel('help', pushReturn: panel.isNotEmpty)),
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

  Widget _allowedWorkspacesCard() {
    if (!_showAllowedWorkspaces || active.isNotEmpty || busy || account) {
      return const SizedBox.shrink();
    }
    return AfCard(
      key: const ValueKey('shell_allowed_workspaces'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Доступные рабочие места', softWrap: true),
          if (choices.isEmpty)
            const Text(
              'Нет доступных рабочих мест. Обратитесь к администратору.',
              key: ValueKey('shell_allowed_workspaces_empty'),
              softWrap: true,
            )
          else
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                for (final d in choices)
                  AfButton(
                    key: ValueKey('shell_allowed_workspace_${d['role']}'),
                    onPressed: busy ? null : () => unawaited(select(d, true)),
                    child: Text((d['title'] as String?) ?? (d['role']?.toString() ?? ''), softWrap: true),
                  ),
              ],
            ),
        ],
      ),
    );
  }

  Widget _pendingRoleSwitchBar() {
    final target = _pendingRoleSwitch;
    if (target == null) return const SizedBox.shrink();
    final targetTitle = target['title'] is String ? target['title'] as String : (target['role']?.toString() ?? '');
    final isUncertain = _lastAction?.status == _ActionStatus.uncertain;
    final isPending = _lastAction?.status == _ActionStatus.pending;
    return AfCard(
      key: const ValueKey('shell_switch_role_confirm'),
      child: Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            isUncertain
                ? 'Исход сохранения проверяется (${_lastAction!.attemptKey}). Переход на роль «$targetTitle» удержан до сверки квитанции.'
                : 'Есть несохранённая правка. Сохранить, остаться или перейти на роль «$targetTitle» без сохранения?',
            softWrap: true,
          ),
          AfButton(
            key: const ValueKey('shell_switch_stay_btn'),
            onPressed: _switchSaving || _switchReconciling ? null : () => _confirmRoleSwitch(discard: false),
            child: const Text('Остаться'),
          ),
          if (isUncertain)
            AfButton(
              key: const ValueKey('shell_switch_reconcile_btn'),
              primary: true,
              onPressed: _switchReconciling ? null : () => unawaited(_reconcilePendingSwitch()),
              child: Text(_switchReconciling ? 'Сверка…' : 'Сверить результат'),
            )
          else
            AfButton(
              key: const ValueKey('shell_switch_save_and_continue_btn'),
              primary: true,
              onPressed: _canSaveCorrectionBeforeSwitch ? () => unawaited(_saveAndSwitchRole()) : null,
              child: Text(_switchSaving ? 'Сохранение…' : 'Сохранить и перейти'),
            ),
          if (!isUncertain && !isPending)
            AfButton(
              key: const ValueKey('shell_switch_discard_btn'),
              onPressed: _switchSaving ? null : () => _confirmRoleSwitch(discard: true),
              child: const Text('Перейти без сохранения'),
            ),
        ],
      ),
    );
  }

  Widget _pendingAttemptBar() {
    final act = _lastAction;
    if (act == null ||
        (act.status != _ActionStatus.pending && act.status != _ActionStatus.uncertain)) {
      return const SizedBox.shrink();
    }
    return AfCard(
      key: const ValueKey('shell_pending_attempt_bar'),
      child: Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            '[?] Незавершённая попытка (${act.statusLabel}) · ключ ${act.attemptKey} · ${act.goal}'
            '${act.supportRef.isNotEmpty ? ' · Код обращения · ${act.supportRef}' : ''}. '
            'Новая отправка заблокирована до сверки.',
            softWrap: true,
          ),
          AfButton(
            key: const ValueKey('shell_pending_reconcile_btn'),
            onPressed: () => setState(() => _setPanel('correction')),
            child: const Text('Проверить статус'),
          ),
        ],
      ),
    );
  }

  Widget _transientNoticeBar() {
    if (_transientNotice.isEmpty) return const SizedBox.shrink();
    return AfCard(
      key: const ValueKey('shell_notice_toast'),
      child: Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(_transientNotice, softWrap: true),
          AfButton(
            key: const ValueKey('shell_notice_dismiss_btn'),
            onPressed: () => setState(() => _transientNotice = ''),
            child: const Text('Скрыть уведомление'),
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
    'checklist' => OnboardingChecklist(active, account, _activeLastDraft.isNotEmpty),
    'assistant' => chat == null ? const SizedBox() : ChatDrawer(chat!, _activeLastDraft),
    'correction' => CorrectionPanel(
      widget.api,
      widget.orgId,
      lastAction: _lastAction,
      initialEntry: _correctionEntry,
      initialDate: _correctionDate,
      initialReason: _correctionReason,
      initialAttemptKey: _correctionAttemptKey,
      onAttemptKeyChanged: (nextKey) => _correctionAttemptKey = nextKey,
      onDraftChanged: (entry, date, reason) {
        _correctionEntry = entry;
        _correctionDate = date;
        _correctionReason = reason;
      },
      onCancel: _closeTopPanel,
      onActionChanged: (next) {
        if (!mounted) return;
        setState(() {
          _lastAction = next;
          if (next?.status == _ActionStatus.uncertain) {
            _correctionAttemptKey = next!.attemptKey;
            _transientNotice = 'Связь оборвана при отправке. Статус операции проверяется.';
          } else if (next?.status == _ActionStatus.committed) {
            _correctionEntry = '';
            _correctionDate = '';
            _correctionReason = '';
            _correctionAttemptKey = '';
            _transientNotice = 'Исправление подтверждено (${next!.receiptRef}).';
          } else if (next?.status == _ActionStatus.rejected) {
            _correctionAttemptKey = '';
            _transientNotice = next!.errorCode.isNotEmpty
                ? 'Исправление отклонено · ${next.errorCode}.'
                : 'Исправление отклонено.';
          }
        });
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
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('inspector_help_btn'),
              onPressed: () => setState(() => _setPanel('help', pushReturn: true)),
              child: const Text('Помощь по разделу'),
            ),
            AfButton(
              key: const ValueKey('inspector_correction_btn'),
              onPressed: () => setState(() => _setPanel('correction', pushReturn: true)),
              child: const Text('Сравнить и исправить'),
            ),
          ],
        ),
        if (active == 'owner' &&
            (_activeDayTarget != null || _dayLoading || _dayError.isNotEmpty || _daySnapshot != null))
          AfOwnerDayPaymentsView(
            keyPrefix: 'owner_inspector_day',
            selectedDay: selectedDay,
            target: _activeDayTarget,
            snapshot: _daySnapshot,
            loading: _dayLoading,
            error: _dayError,
            errorSupportRef: _dayErrorSupportRef,
            snapshotMismatch: _daySnapshotMismatch,
            dayMissing: _dayMissingInSnapshot,
            authDenied: _dayAuthDenied,
            originPeriod: period,
            onRefreshDay: _refreshActiveDay,
            onRefreshAll: _refreshAllOwner,
            onBackToSignal: ownerBackStack.isNotEmpty ? _backToOriginSignal : null,
          ),
        for (final tab in ['Учёт', 'Связи', 'Предприятие', 'Файлы и аудит'])
          AfDisclosure(title: Text(tab), children: [Text(_activeLastDraft.isEmpty ? 'Документ не выбран' : _activeLastDraft)]),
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
      if (active == 'chief_accountant' && pages['chief_accountant'] != null)
        ExcludeFocus(
          excluding: account,
          child: DetailSplitDocWorkbench(
            postTarget: postTarget,
            page: pages['chief_accountant']!,
            api: widget.api,
            orgId: widget.orgId,
            orgTitle: orgTitle,
            period: period,
            knownSentIds: _chiefSentIds,
            onSentIdAdded: (id) => _chiefSentIds.add(id),
            onSentIdRemoved: (id) => _chiefSentIds.remove(id),
            bookmark: (id) {
              if (active != 'chief_accountant' || account) return;
              if (id.isEmpty) {
                lastDraft = '';
                _lastDraftOrgId = '';
                _lastDraftRole = '';
              } else {
                lastDraft = id;
                _lastDraftOrgId = widget.orgId ?? '';
                _lastDraftRole = 'chief_accountant';
              }
            },
            active: !account,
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
    onClearFilter: () => setState(() {
      ownerFilter = '';
      if (active.isNotEmpty) _roleFilters[active] = '';
      _ownerSelectedRowId = '';
      if (active.isNotEmpty) _roleSelectedRows[active] = '';
    }),
    onPrimary: _executeOwnerPrimary,
    onRecover: () => setState(() => ownerNavNotice = ''),
    snapshotId: _snapshotId,
    asOfDay: _asOfDay,
    currency: _currency,
    horizonDays: _horizonDays,
    permissionsVersion: _permissionsVersion,
    onOpenDay: _openOwnerDay,
    selectedDayTarget: _activeDayTarget,
    daySnapshot: _daySnapshot,
    dayLoading: _dayLoading,
    dayError: _dayError,
    dayErrorSupportRef: _dayErrorSupportRef,
    daySnapshotMismatch: _daySnapshotMismatch,
    dayMissingInSnapshot: _dayMissingInSnapshot,
    dayAuthDenied: _dayAuthDenied,
    originPeriod: period,
    signalFocusNodes: _currentSignalFocusNodes(),
    highlightedSignalId: _originSignalId,
    selectedRowId: _ownerSelectedRowId,
    rowFocusNodes: {
      for (final key in const <String>['free_cash', 'tax_reserve', 'profit_mtd', 'forecast_minimum', 'overdue_receivables'])
        key: _ownerRowFocusNode(key),
      for (final item in ownerApprovals)
        if ((item['proposal'] as PersonaJson?)?['targetId'] case final String id)
          id: _ownerRowFocusNode(id),
    },
    onSelectRow: (id) => setState(() {
      _ownerSelectedRowId = id;
      if (active.isNotEmpty) _roleSelectedRows[active] = id;
    }),
    onRefreshDay: _refreshActiveDay,
    onRefreshAll: _refreshAllOwner,
    onBackToSignal: ownerBackStack.isNotEmpty ? _backToOriginSignal : null,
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
                          if (!account) _pendingRoleSwitchBar(),
                          if (!account) _pendingAttemptBar(),
                          if (!account) _transientNoticeBar(),
                          if (error.isNotEmpty && !account) _errorBanner(),
                          if (!account && busy && active.isEmpty)
                            const AfCard(
                              key: ValueKey('shell_loading_state'),
                              child: Text('Загрузка рабочего места…', softWrap: true),
                            ),
                          _allowedWorkspacesCard(),
                          Expanded(
                            child: Row(
                              children: [
                                if (rail.isNotEmpty && !account && !railCollapsed)
                                  ExcludeSemantics(
                                    excluding: _isModalPanel,
                                    child: ExcludeFocus(
                                      excluding: _isModalPanel,
                                      child: IgnorePointer(
                                        ignoring: _isModalPanel,
                                        child: SizedBox(
                                          key: const ValueKey('shell_wide_rail'),
                                          width: 200,
                                          child: ListView(children: _navItems(closeOnSelect: false)),
                                        ),
                                      ),
                                    ),
                                  ),
                                Expanded(
                                  child: ExcludeSemantics(
                                    excluding: _isModalPanel,
                                    child: ExcludeFocus(
                                      excluding: _isModalPanel,
                                      child: IgnorePointer(
                                        ignoring: _isModalPanel,
                                        child: Focus(
                                          focusNode: contentFocus,
                                          child: _contentStack(wrapOwnerScroll: true),
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                                if (panel.isNotEmpty)
                                  FocusScope(
                                    node: panelScopeFocus,
                                    autofocus: true,
                                    child: SizedBox(
                                      key: const ValueKey('shell_side_panel'),
                                      width: panelWidth,
                                      child: ListView(
                                        children: [
                                          AfButton(
                                            key: const ValueKey('shell_panel_close_btn'),
                                            onPressed: _closeTopPanel,
                                            child: Text(_panelReturnTo.isNotEmpty ? 'Назад к панели' : 'Закрыть'),
                                          ),
                                          _panelContent(),
                                        ],
                                      ),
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
                            if (!account) _pendingRoleSwitchBar(),
                            if (!account) _pendingAttemptBar(),
                            if (!account) _transientNoticeBar(),
                            if (error.isNotEmpty && !account) _errorBanner(),
                          if (!account && busy && active.isEmpty)
                            const AfCard(
                              key: ValueKey('shell_loading_state'),
                              child: Text('Загрузка рабочего места…', softWrap: true),
                            ),
                          _allowedWorkspacesCard(),
                            if (menuOpen && rail.isNotEmpty && !account)
                              FocusScope(
                                node: menuScopeFocus,
                                autofocus: true,
                                child: AfCard(
                                  key: const ValueKey('shell_narrow_menu'),
                                  child: Column(
                                    crossAxisAlignment: CrossAxisAlignment.stretch,
                                    children: [
                                      AfButton(onPressed: _closeMenu, child: const Text('Закрыть меню')),
                                      ..._navItems(closeOnSelect: true),
                                    ],
                                  ),
                                ),
                              ),
                            if (panel.isNotEmpty)
                              FocusScope(
                                node: panelScopeFocus,
                                autofocus: true,
                                child: AfCard(
                                  key: const ValueKey('shell_side_panel'),
                                  child: Column(
                                    crossAxisAlignment: CrossAxisAlignment.stretch,
                                    children: [
                                      AfButton(
                                        key: const ValueKey('shell_panel_close_btn'),
                                        onPressed: _closeTopPanel,
                                        child: Text(_panelReturnTo.isNotEmpty ? 'Назад к панели' : 'Закрыть'),
                                      ),
                                      _panelContent(),
                                    ],
                                  ),
                                ),
                              ),
                            ExcludeSemantics(
                              excluding: menuOpen || panel.isNotEmpty,
                              child: ExcludeFocus(
                                excluding: menuOpen || panel.isNotEmpty,
                                child: IgnorePointer(
                                  ignoring: menuOpen || panel.isNotEmpty,
                                  child: Focus(
                                    focusNode: contentFocus,
                                    child: _contentStack(wrapOwnerScroll: false),
                                  ),
                                ),
                              ),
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
    this.initialEntry = '',
    this.initialDate = '',
    this.initialReason = '',
    this.initialAttemptKey = '',
    this.onAttemptKeyChanged,
    this.onDraftChanged,
    this.onCancel,
    _LastActionState? lastAction,
    ValueChanged<_LastActionState?>? onActionChanged,
  }) : _lastAction = lastAction,
       _onActionChanged = onActionChanged;
  final PersonaTransport api;
  final String? org;
  final String initialEntry;
  final String initialDate;
  final String initialReason;
  final String initialAttemptKey;
  final ValueChanged<String>? onAttemptKeyChanged;
  final void Function(String entry, String date, String reason)? onDraftChanged;
  final VoidCallback? onCancel;
  final _LastActionState? _lastAction;
  final ValueChanged<_LastActionState?>? _onActionChanged;
  @override
  State<CorrectionPanel> createState() => _Correction();
}

class _Correction extends State<CorrectionPanel> {
  static const _goal = 'Исправление записи (сторно)';
  late final TextEditingController _entryCtrl;
  late final TextEditingController _dateCtrl;
  late final TextEditingController _reasonCtrl;
  String entry = '', date = '', reason = '', result = '', key = '';
  bool busy = false;
  bool reconciling = false;
  _LastActionState? _localAction;

  _LastActionState? get _currentAction => widget._lastAction ?? _localAction;

  bool get _hasUncertainAttempt => _currentAction?.status == _ActionStatus.uncertain;

  @override
  void initState() {
    super.initState();
    entry = widget.initialEntry;
    date = widget.initialDate;
    reason = widget.initialReason;
    _entryCtrl = TextEditingController(text: entry);
    _dateCtrl = TextEditingController(text: date);
    _reasonCtrl = TextEditingController(text: reason);
    final prior = widget._lastAction;
    if (prior != null && prior.status == _ActionStatus.uncertain) {
      key = prior.attemptKey;
    } else if (widget.initialAttemptKey.isNotEmpty) {
      key = widget.initialAttemptKey;
    }
  }

  @override
  void didUpdateWidget(CorrectionPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    final prior = widget._lastAction;
    if (prior != null &&
        (prior.status == _ActionStatus.pending || prior.status == _ActionStatus.uncertain)) {
      key = prior.attemptKey;
    } else if (widget.initialAttemptKey != oldWidget.initialAttemptKey) {
      key = widget.initialAttemptKey;
    }
  }

  void _setKey(String next) {
    key = next;
    widget.onAttemptKeyChanged?.call(next);
  }

  @override
  void dispose() {
    _entryCtrl.dispose();
    _dateCtrl.dispose();
    _reasonCtrl.dispose();
    super.dispose();
  }

  void _notifyDraft() => widget.onDraftChanged?.call(entry, date, reason);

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
    if (key.isEmpty) _setKey(operationId());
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
        _setKey('');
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
          _setKey('');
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
          _setKey('');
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
          controller: _entryCtrl,
          enabled: !locked,
          label: 'Было · номер записи',
          onChanged: (v) => setState(() {
            entry = v;
            if (!_hasUncertainAttempt) _setKey('');
            _notifyDraft();
          }),
        ),
        AfTextField(
          controller: _dateCtrl,
          enabled: !locked,
          label: 'Дата исправления',
          onChanged: (v) => setState(() {
            date = v;
            if (!_hasUncertainAttempt) _setKey('');
            _notifyDraft();
          }),
        ),
        AfTextField(
          controller: _reasonCtrl,
          enabled: !locked,
          label: 'Причина',
          onChanged: (v) => setState(() {
            reason = v;
            if (!_hasUncertainAttempt) _setKey('');
            _notifyDraft();
          }),
        ),
        AfCard(
          key: const ValueKey('correction_diff_preview'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('Было · ${entry.isEmpty ? 'запись не указана' : entry}', softWrap: true),
              Text('Станет · обратная запись за $date. Исходная запись сохранится.', softWrap: true),
            ],
          ),
        ),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('correction_submit_btn'),
              onPressed: locked || entry.isEmpty || date.isEmpty || reason.isEmpty ? null : correct,
              child: const Text('Создать сторно'),
            ),
            if (widget.onCancel != null)
              AfButton(
                key: const ValueKey('correction_cancel_btn'),
                onPressed: widget.onCancel,
                child: const Text('Отменить'),
              ),
          ],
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
