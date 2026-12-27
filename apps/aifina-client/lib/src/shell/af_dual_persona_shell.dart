import 'dart:async';
import 'dart:convert';
import 'dart:io' show File, FileSystemException, IOException;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../ai_chat/chat_drawer.dart';
import '../bank/bank_statement_import_controller.dart';
import '../bank/bank_statement_import_view.dart';
import '../cockpit/af_owner_cockpit_view.dart';
import '../extensions/af_webview_sep1865_slot.dart';
import '../grid/grid_edit_session.dart';
import '../ui_schema/af_form_renderer.dart';
import '../routes/migration_wizard_slot.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../workbench/queue_helpers.dart';
import '../transport/aifina_transport.dart';
import 'extension_command_registry.dart';
import 'external_auditor_osv_view.dart';
import 'global_palette_search.dart';
import 'instance_admin_plugins_view.dart';
import 'org_admin_plugins_view.dart';
import 'org_admin_studio_view.dart';
import 'owner_navigation.dart';
import 'warehouse_stock_view.dart';
import 'hr_pii_cards_view.dart';
import 'month_close_readiness_controller.dart';
import 'month_close_readiness_view.dart';

const _kSectionLabels = <String, String>{
  'cockpit': 'Обзор',
  'cash': 'Деньги',
  'taxes': 'Налоги',
  'pnl': 'Прибыль',
  'approvals': 'Согласования',
  'ledger': 'Учёт',
  'primary_docs': 'Документы',
  'edo': 'Электронные документы',
  'statements': 'Выписки',
  'bank_statements': 'Выписки',
  'assets_stock': 'Активы и склад',
  'close': 'Закрытие месяца',
  'reports': 'Отчёты',
  'trial_balance': 'ОСВ',
  'tax_registers': 'Налоговые регистры',
  'audit_trail': 'Журнал чтения',
  'roles': 'Назначения',
  'licensing': 'Лицензии и места',
  'plugins': 'Расширения',
  'studio': 'Разработка',
  'system': 'Состояние системы',
  'org_settings': 'Компания',
  'stock': 'Остатки',
  'movements': 'Движения',
  'stocktakes': 'Инвентаризация',
  'sellers': 'Площадки',
  'hr_orders': 'Кадровые приказы',
  'timesheets': 'Табели',
  'payroll_runs': 'Расчёт зарплаты',
  'pii_cards': 'Сотрудники',
};

String _sectionLabel(String key, {String role = ''}) {
  if (role == 'instance_admin') {
    if (key == 'plugins') return 'Пакеты установки';
    if (key == 'roles') return 'Назначения установки';
  }
  return _kSectionLabels[key] ?? key;
}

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

final class _RoleCorrectionSlot {
  const _RoleCorrectionSlot({
    this.entry = '',
    this.date = '',
    this.reason = '',
    this.attemptKey = '',
    this.draftState = const CorrectionDraftState(),
    this.dirty = false,
    this.transientNotice = '',
    this.result = '',
    this.lastAction,
    this.submitting = false,
    this.reconciling = false,
  });

  final String entry;
  final String date;
  final String reason;
  final String attemptKey;
  final CorrectionDraftState draftState;
  final bool dirty;
  final String transientNotice;
  final String result;
  final _LastActionState? lastAction;
  final bool submitting;
  final bool reconciling;

  _RoleCorrectionSlot copyWith({
    String? entry,
    String? date,
    String? reason,
    String? attemptKey,
    CorrectionDraftState? draftState,
    bool? dirty,
    String? transientNotice,
    String? result,
    _LastActionState? lastAction,
    bool clearLastAction = false,
    bool? submitting,
    bool? reconciling,
  }) => _RoleCorrectionSlot(
    entry: entry ?? this.entry,
    date: date ?? this.date,
    reason: reason ?? this.reason,
    attemptKey: attemptKey ?? this.attemptKey,
    draftState: draftState ?? this.draftState,
    dirty: dirty ?? this.dirty,
    transientNotice: transientNotice ?? this.transientNotice,
    result: result ?? this.result,
    lastAction: clearLastAction ? null : (lastAction ?? this.lastAction),
    submitting: submitting ?? this.submitting,
    reconciling: reconciling ?? this.reconciling,
  );
}

enum CorrectionReversalMode { partial, full }

enum CorrectionRestrictionKind {
  none,
  validation,
  forbidden,
  periodClosed,
  staleVersion,
  uncertain,
}

final class CorrectionSourceCheck {
  const CorrectionSourceCheck.ok({this.currentVersion})
    : status = _CorrectionCheckStatus.ok,
      periodLabel = '',
      allowedFallbackPeriod = '',
      requestId = '',
      reason = '';

  const CorrectionSourceCheck.periodClosed({
    this.periodLabel = '',
    this.allowedFallbackPeriod = '',
    this.requestId = '',
    this.reason = '',
  }) : status = _CorrectionCheckStatus.periodClosed,
       currentVersion = null;

  const CorrectionSourceCheck.forbidden({
    this.requestId = '',
    this.reason = '',
  }) : status = _CorrectionCheckStatus.forbidden,
       periodLabel = '',
       allowedFallbackPeriod = '',
       currentVersion = null;

  const CorrectionSourceCheck.staleVersion({
    this.currentVersion,
    this.requestId = '',
    this.reason = '',
  }) : status = _CorrectionCheckStatus.staleVersion,
       periodLabel = '',
       allowedFallbackPeriod = '';

  final _CorrectionCheckStatus status;
  final String? currentVersion;
  final String periodLabel;
  final String allowedFallbackPeriod;
  final String requestId;
  final String reason;
}

enum _CorrectionCheckStatus { ok, periodClosed, forbidden, staleVersion }

typedef CorrectionSourceChecker =
    Future<CorrectionSourceCheck> Function(String entryId, String? expectedVersion);

final class CorrectionSourceContext {
  const CorrectionSourceContext({
    this.entryId = '',
    this.sourceVersion,
    this.sourceCurrency = 'RUB',
    this.originalTotalMinor,
    this.originalLineMinor,
    this.proposedLineMinor,
    this.periodClosed = false,
    this.periodLabel = '',
    this.allowedFallbackPeriod = '',
    this.canReverse = true,
    this.initialMode,
    this.checkSourceState,
    this.onRefreshSource,
    this.onEscalate,
  });

  final String entryId;
  final String? sourceVersion;
  final String sourceCurrency;
  final String? originalTotalMinor;
  final String? originalLineMinor;
  final String? proposedLineMinor;
  final bool periodClosed;
  final String periodLabel;
  final String allowedFallbackPeriod;
  final bool canReverse;
  final CorrectionReversalMode? initialMode;
  final CorrectionSourceChecker? checkSourceState;
  final VoidCallback? onRefreshSource;
  final ValueChanged<String>? onEscalate;
}

final class CorrectionDraftState {
  const CorrectionDraftState({
    this.entry = '',
    this.date = '',
    this.reason = '',
    this.mode,
    this.proposedAmountText,
    this.review = false,
    this.restriction = CorrectionRestrictionKind.none,
    this.errorMessage = '',
    this.supportRef = '',
    this.fallbackPeriodHint = '',
    this.staleVersion,
  });

  final String entry;
  final String date;
  final String reason;
  final CorrectionReversalMode? mode;
  final String? proposedAmountText;
  final bool review;
  final CorrectionRestrictionKind restriction;
  final String errorMessage;
  final String supportRef;
  final String fallbackPeriodHint;
  final String? staleVersion;

  CorrectionDraftState copyWith({
    String? entry,
    String? date,
    String? reason,
    CorrectionReversalMode? mode,
    String? proposedAmountText,
    bool? review,
    CorrectionRestrictionKind? restriction,
    String? errorMessage,
    String? supportRef,
    String? fallbackPeriodHint,
    String? staleVersion,
  }) => CorrectionDraftState(
    entry: entry ?? this.entry,
    date: date ?? this.date,
    reason: reason ?? this.reason,
    mode: mode ?? this.mode,
    proposedAmountText: proposedAmountText ?? this.proposedAmountText,
    review: review ?? this.review,
    restriction: restriction ?? this.restriction,
    errorMessage: errorMessage ?? this.errorMessage,
    supportRef: supportRef ?? this.supportRef,
    fallbackPeriodHint: fallbackPeriodHint ?? this.fallbackPeriodHint,
    staleVersion: staleVersion ?? this.staleVersion,
  );
}

final _kCanonicalMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final _kEpochIntRe = RegExp(r'^(?:0|[1-9][0-9]{0,15})$');
final _kIsoCurrencyRe = RegExp(r'^[A-Z]{3}$');
final _kMinorInputRe = RegExp(r'^([0-9]+)(?:[,.]([0-9]+))?$');

int? _parseUtcMillis(Object? raw) {
  if (raw is int && raw >= 0) {
    return raw > 100000000000 ? raw : raw * 1000;
  }
  if (raw is String) {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    if (_kEpochIntRe.hasMatch(trimmed)) {
      final parsed = int.tryParse(trimmed);
      if (parsed == null) return null;
      return parsed > 100000000000 ? parsed : parsed * 1000;
    }
    final dt = DateTime.tryParse(trimmed);
    if (dt != null) return dt.toUtc().millisecondsSinceEpoch;
  }
  return null;
}

int? _readUtcMillis(PersonaJson? map, List<String> keys) {
  if (map == null) return null;
  for (final k in keys) {
    final parsed = _parseUtcMillis(map[k]);
    if (parsed != null) return parsed;
  }
  return null;
}

const List<String> _kExpiryKeys = <String>[
  'validToSecs',
  'expiresAtSecs',
  'expiresAtEpochSecs',
  'expiresAt',
  'validUntil',
  'validTo',
];

const List<String> _kServerTimeKeys = <String>[
  'serverTimeSecs',
  'serverNowSecs',
  'serverTime',
  'serverNow',
];

const Duration _kMaxExpiryTimerSpan = Duration(days: 7);

BigInt? _parseCanonicalMinor(String? raw) {
  if (raw == null || !_kCanonicalMinorRe.hasMatch(raw)) return null;
  return BigInt.tryParse(raw);
}

String _formatMinorForInput(BigInt minor, String currency) {
  final scale = iso4217MinorDigits(currency);
  final neg = minor.isNegative;
  final digits = (neg ? -minor : minor).toString();
  if (scale == 0) return neg ? '-$digits' : digits;
  final padded = digits.padLeft(scale + 1, '0');
  final split = padded.length - scale;
  final body = '${padded.substring(0, split)},${padded.substring(split)}';
  return neg ? '-$body' : body;
}

BigInt? _parseMinorUserInput(String text, String currency) {
  final trimmed = text.replaceAll(RegExp(r'\s+'), '');
  if (trimmed.isEmpty) return null;
  final scale = iso4217MinorDigits(currency);
  final match = _kMinorInputRe.firstMatch(trimmed);
  if (match == null) return null;
  final whole = match.group(1)!;
  final frac = match.group(2) ?? '';
  if (frac.length > scale) return null;
  final combined = '$whole${frac.padRight(scale, '0')}'.replaceFirst(RegExp(r'^0+(?=\d)'), '');
  if (!_kCanonicalMinorRe.hasMatch(combined)) return null;
  return BigInt.tryParse(combined);
}

class AfDualPersonaShell extends StatefulWidget {
  const AfDualPersonaShell({
    super.key,
    required this.api,
    required this.account,
    this.orgId,
    this.initialOwnerRoute,
    this.correctionSource,
    this.moduleEpoch = '',
    this.extensionCommands = const <ExtensionCommandEntry>[],
    this.extensionSlotController,
    this.orgPluginsSource,
    this.orgStudioSource,
    this.instanceId,
    this.instancePluginsSource,
    this.auditorOsvSource,
    this.warehouseStockSource,
    this.hrPiiSource,
    this.monthCloseSource,
    this.bankStatementsSource,
    this.bankFilePicker,
    this.bankAllowNewSubmission = true,
    this.initialSection,
    this.directionId = '',
    this.warehouseId = '',
    this.launchStepSource,
    this.clock,
  });
  final String? orgId;
  final String? initialOwnerRoute;
  final CorrectionSourceContext? correctionSource;
  final String moduleEpoch;
  final List<ExtensionCommandEntry> extensionCommands;
  final AfWebViewSlotController? extensionSlotController;
  final OrgAdminPluginsDataSource? orgPluginsSource;
  final OrgAdminStudioDataSource? orgStudioSource;
  final String? instanceId;
  final InstanceAdminPluginsDataSource? instancePluginsSource;
  final ExternalAuditorOsvDataSource? auditorOsvSource;
  final WarehouseStockDataSource? warehouseStockSource;
  final HrPiiCardsDataSource? hrPiiSource;
  final MonthCloseReadinessDataSource? monthCloseSource;
  final BankStatementImportDataSource? bankStatementsSource;
  final BankFilePicker? bankFilePicker;
  final bool bankAllowNewSubmission;
  final String? initialSection;
  final String directionId;
  final String warehouseId;
  final LaunchStepChecklistSource? launchStepSource;
  final PersonaTransport api;
  final Widget account;
  final DateTime Function()? clock;
  @override
  State<AfDualPersonaShell> createState() => _Shell();
}

class _Shell extends State<AfDualPersonaShell> with WidgetsBindingObserver {
  ChatSession? chat;
  final postTarget = FocusNode();
  final _shellRootFocus = FocusNode(debugLabel: 'shell_root_focus');
  final _menuToggleButtonFocus = FocusNode(debugLabel: 'shell_menu_toggle_btn');
  final menuToggleFocus = FocusNode();
  final contentFocus = FocusNode();
  final ownerHeadingFocus = FocusNode();
  final panelScopeFocus = FocusScopeNode(debugLabel: 'shell_panel_scope');
  final menuScopeFocus = FocusScopeNode(debugLabel: 'shell_menu_scope');
  final ownerSearchController = TextEditingController();
  final _paletteQueryController = TextEditingController();
  final _paletteQueryFocus = FocusNode(debugLabel: 'global_palette_query');
  final _globalSearchToggleFocus = FocusNode(debugLabel: 'global_search_toggle');
  final Map<String, FocusNode> _paletteRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _orgPluginRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _orgStudioRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _instancePluginRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _auditorOsvRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _warehouseStockRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _hrPiiRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _monthCloseRowFocusNodes = <String, FocusNode>{};
  final TextEditingController _monthCloseFilterController = TextEditingController();
  final MonthCloseReadinessController _monthCloseController =
      MonthCloseReadinessController();
  final GlobalPaletteSession _paletteSession = GlobalPaletteSession();
  final OrgAdminPluginsController _orgPluginsController = OrgAdminPluginsController();
  final OrgAdminStudioController _orgStudioController = OrgAdminStudioController();
  final InstanceAdminPluginsController _instancePluginsController =
      InstanceAdminPluginsController();
  final ExternalAuditorOsvController _auditorOsvController = ExternalAuditorOsvController();
  final WarehouseStockController _warehouseStockController = WarehouseStockController();
  final HrPiiCardsController _hrPiiController = HrPiiCardsController();
  final BankStatementImportController _bankImportController = BankStatementImportController();
  final FocusNode _bankFileBtnFocus = FocusNode(debugLabel: 'bank_import_file_btn');
  final FocusNode _bankSyncBtnFocus = FocusNode(debugLabel: 'bank_import_sync_btn');
  String _openedFromPaletteKey = '';
  String _palettePreferredDocId = '';
  ExtensionCommandRecipient? _activeExtensionRecipient;
  int _extensionInvocationEpoch = 0;
  int _launchCheckEpoch = 0;
  LaunchStepCheckStatus _launchCheckStatus = LaunchStepCheckStatus.open;
  LaunchStepVerificationRecord? _launchVerifiedRecord;
  String _launchCurrentObjectId = '';
  String _launchCurrentObjectLabel = '';
  String _launchCurrentVersion = '';
  bool _launchSourceAvailable = true;
  bool _launchCheckBusy = false;
  String _launchCheckMessage = '';
  String _launchOpenedResultRef = '';
  bool _extensionLoading = false;
  String _extensionResultText = '';
  String _extensionErrorText = '';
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
  final Map<String, _RoleCorrectionSlot> _roleCorrections = <String, _RoleCorrectionSlot>{};
  final Set<String> _chiefSentIds = <String>{};
  final ChiefWorkbenchSessionState _chiefSession = ChiefWorkbenchSessionState();
  PersonaJson? _pendingRoleSwitch;
  FocusNode? _panelOriginFocus;
  FocusNode? _menuOriginFocus;
  FocusNode? _switchConfirmOriginFocus;
  final FocusNode _ownerPrimaryFocus = FocusNode(debugLabel: 'owner_primary_action');
  final FocusScopeNode _switchConfirmScopeFocus = FocusScopeNode(debugLabel: 'switch_confirm_scope');
  final FocusNode _switchStayBtnFocus = FocusNode(debugLabel: 'switch_confirm_stay_btn');
  final GlobalKey _chiefWorkbenchKey = GlobalKey(debugLabel: 'chief_doc_workbench');
  int _contextEpoch = 0;
  int _orgContextEpoch = 0;
  int _dayRequestEpoch = 0;
  bool _showAllowedWorkspaces = false;
  bool _switchSaving = false;
  bool _switchReconciling = false;
  bool _correctionDirty = false;
  bool _correctionSubmitting = false;
  bool _correctionReconciling = false;
  String _correctionResult = '';
  bool _appPaused = false;
  bool _resumeVerificationPending = false;
  bool _protectedViewLocked = false;
  int? _assignmentExpiresAtUtcMs;
  int _serverClockOffsetMs = 0;
  Timer? _expiryTimer;
  String _suspendedPendingSwitchRole = '';
  String _suspendedPendingEntryId = '';
  String _suspendedPendingSourceRole = '';
  String _lastDraftOrgId = '';
  String _lastDraftRole = '';
  String _correctionAttemptKey = '';

  int _nowUtcMs() => (widget.clock?.call() ?? DateTime.now()).toUtc().millisecondsSinceEpoch;

  int _effectiveNowUtcMs() => _nowUtcMs() + _serverClockOffsetMs;

  bool _isAssignmentExpired([int? candidateExpiryMs]) {
    final expiry = candidateExpiryMs ?? _assignmentExpiresAtUtcMs;
    if (expiry == null) return false;
    return _effectiveNowUtcMs() >= expiry;
  }

  void _cancelExpiryTimer() {
    _expiryTimer?.cancel();
    _expiryTimer = null;
  }

  void _scheduleExpiryTimer() {
    _cancelExpiryTimer();
    final expiry = _assignmentExpiresAtUtcMs;
    if (expiry == null || _appPaused || !mounted) return;
    final remainingMs = expiry - _effectiveNowUtcMs();
    if (remainingMs <= 0) {
      _handleAssignmentExpiry();
      return;
    }
    final wait = remainingMs > _kMaxExpiryTimerSpan.inMilliseconds
        ? _kMaxExpiryTimerSpan
        : Duration(milliseconds: remainingMs);
    _expiryTimer = Timer(wait, () {
      if (!mounted) return;
      if (_isAssignmentExpired()) {
        _handleAssignmentExpiry();
      } else {
        _scheduleExpiryTimer();
      }
    });
  }

  void _applyClockAndExpiry(PersonaJson? source) {
    if (source == null) return;
    final serverMs = _readUtcMillis(source, _kServerTimeKeys);
    if (serverMs != null) {
      _serverClockOffsetMs = serverMs - _nowUtcMs();
    }
    final opCtx = source['operationContext'] as PersonaJson?;
    final expiryMs = _readUtcMillis(source, _kExpiryKeys) ?? _readUtcMillis(opCtx, _kExpiryKeys);
    if (expiryMs != null) {
      _assignmentExpiresAtUtcMs = _assignmentExpiresAtUtcMs == null
          ? expiryMs
          : (_assignmentExpiresAtUtcMs! < expiryMs ? _assignmentExpiresAtUtcMs! : expiryMs);
    }
  }

  List<PersonaJson> _filterActiveDestinations(List<Object?> rawDestinations) {
    final nowMs = _effectiveNowUtcMs();
    final filtered = <PersonaJson>[];
    for (final item in rawDestinations) {
      if (item is! PersonaJson) continue;
      final expiryMs = _readUtcMillis(item, _kExpiryKeys);
      if (expiryMs != null && nowMs >= expiryMs) continue;
      filtered.add(item);
    }
    return filtered;
  }

  void _clearSuspendedReconcile() {
    _suspendedPendingSwitchRole = '';
    _suspendedPendingEntryId = '';
    _suspendedPendingSourceRole = '';
  }

  void _captureSuspendedReconcileIfUncertain() {
    final status = _lastAction?.status;
    if ((status == _ActionStatus.pending || status == _ActionStatus.uncertain) &&
        _pendingRoleSwitch != null &&
        active.isNotEmpty) {
      final role = _pendingRoleSwitch!['role'];
      if (role is String && role.isNotEmpty) {
        _suspendedPendingSwitchRole = role;
        _suspendedPendingEntryId = _correctionEntry.trim();
        _suspendedPendingSourceRole = active;
      }
    }
  }

  void _restoreSuspendedReconcileIfEligible() {
    if (_suspendedPendingSwitchRole.isEmpty) return;
    final status = _lastAction?.status;
    if (status != _ActionStatus.pending && status != _ActionStatus.uncertain) {
      _clearSuspendedReconcile();
      return;
    }
    if (active != _suspendedPendingSourceRole) {
      _clearSuspendedReconcile();
      return;
    }
    final matchingTarget = choices
        .where((d) => d['role'] == _suspendedPendingSwitchRole)
        .firstOrNull;
    if (matchingTarget == null) {
      _clearSuspendedReconcile();
      return;
    }
    _pendingRoleSwitch = matchingTarget;
    if (_suspendedPendingEntryId.isNotEmpty) {
      _correctionEntry = _suspendedPendingEntryId;
    }
    _clearSuspendedReconcile();
  }

  void _handleAssignmentExpiry() {
    if (!mounted) return;
    ++_contextEpoch;
    _cancelExpiryTimer();
    _clearSuspendedReconcile();
    final hadReceipt = _lastAction != null;
    setState(() {
      _clearContext(preserveReceipt: hadReceipt);
      _protectedViewLocked = true;
      _resumeVerificationPending = false;
      _showAllowedWorkspaces = true;
      busy = false;
      error = 'Срок назначения истёк. Запросите допуск заново.';
      errorSupportRef = '';
    });
    _restoreFocusNode(contentFocus);
  }

  bool get _isProtectedViewClosed =>
      active.isEmpty || _protectedViewLocked || _appPaused || _isAssignmentExpired();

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
    if (st == _ActionStatus.pending || st == _ActionStatus.uncertain) return false;
    if (st == _ActionStatus.committed) return _correctionDirty;
    return true;
  }

  bool get _isSwitchConfirmActive => _pendingRoleSwitch != null;

  Widget _inertWhen(bool inert, Widget child) => inert
      ? ExcludeSemantics(
          child: ExcludeFocus(
            child: IgnorePointer(child: child),
          ),
        )
      : child;

  FocusNode _ownerInspectorOrigin() {
    if (_ownerSelectedRowId.isNotEmpty) {
      final rowNode = _ownerRowFocusNodes[_ownerSelectedRowId];
      if (rowNode != null &&
          rowNode.canRequestFocus &&
          rowNode.context != null &&
          rowNode.context!.mounted) {
        return rowNode;
      }
    }
    return _ownerPrimaryFocus;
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
    ++_launchCheckEpoch;
    _cancelExpiryTimer();
    WidgetsBinding.instance.removeObserver(this);
    HardwareKeyboard.instance.removeHandler(_handleHardwareEscape);
    chat?.dispose();
    postTarget.dispose();
    _shellRootFocus.dispose();
    _menuToggleButtonFocus.dispose();
    menuToggleFocus.dispose();
    contentFocus.dispose();
    ownerHeadingFocus.dispose();
    _ownerPrimaryFocus.dispose();
    _switchConfirmScopeFocus.dispose();
    _switchStayBtnFocus.dispose();
    panelScopeFocus.dispose();
    menuScopeFocus.dispose();
    ownerSearchController.dispose();
    _paletteQueryController.dispose();
    _paletteQueryFocus.dispose();
    for (final node in _orgPluginRowFocusNodes.values) {
      node.dispose();
    }
    _orgPluginRowFocusNodes.clear();
    for (final node in _orgStudioRowFocusNodes.values) {
      node.dispose();
    }
    _orgStudioRowFocusNodes.clear();
    for (final node in _instancePluginRowFocusNodes.values) {
      node.dispose();
    }
    _instancePluginRowFocusNodes.clear();
    for (final node in _auditorOsvRowFocusNodes.values) {
      node.dispose();
    }
    _auditorOsvRowFocusNodes.clear();
    for (final node in _warehouseStockRowFocusNodes.values) {
      node.dispose();
    }
    _warehouseStockRowFocusNodes.clear();
    for (final node in _hrPiiRowFocusNodes.values) {
      node.dispose();
    }
    _hrPiiRowFocusNodes.clear();
    for (final node in _monthCloseRowFocusNodes.values) {
      node.dispose();
    }
    _monthCloseRowFocusNodes.clear();
    _monthCloseFilterController.dispose();
    _bankFileBtnFocus.dispose();
    _bankSyncBtnFocus.dispose();
    _globalSearchToggleFocus.dispose();
    _clearPaletteRowFocusNodes();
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
  CorrectionDraftState _correctionDraftState = const CorrectionDraftState();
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
      panel == 'checklist' ||
      panel == 'palette';

  FocusNode _paletteRowFocus(String itemKey) =>
      _paletteRowFocusNodes.putIfAbsent(itemKey, () => FocusNode(debugLabel: 'palette_row_$itemKey'));

  void _clearPaletteRowFocusNodes() {
    for (final node in _paletteRowFocusNodes.values) {
      node.dispose();
    }
    _paletteRowFocusNodes.clear();
  }

  List<ExtensionCommandEntry> _activeExtensionCommands() {
    if (_isProtectedViewClosed || active.isEmpty) return const <ExtensionCommandEntry>[];
    return widget.extensionCommands
        .where((c) => c.isActiveFor(activeRole: active, allowedSections: rail))
        .toList(growable: false);
  }

  ExtensionCommandEntry? _matchingExtensionEntry(GlobalPaletteItem item) {
    if (!item.isExtensionBound) return null;
    for (final entry in _activeExtensionCommands()) {
      if (entry.matchesPaletteItem(item)) return entry;
    }
    return null;
  }

  bool _isPaletteItemAllowed(GlobalPaletteItem item) {
    if (item.isExtensionBound) return _matchingExtensionEntry(item) != null;
    return item.isAllowedFor(activeRole: active, allowedSections: rail);
  }

  void _clearExtensionState({bool bumpEpoch = true}) {
    if (bumpEpoch) _extensionInvocationEpoch++;
    _activeExtensionRecipient = null;
    _extensionLoading = false;
    _extensionResultText = '';
    _extensionErrorText = '';
  }

  void _reconcileExtensionCommands({
    required bool moduleEpochChanged,
    required bool commandsChanged,
  }) {
    if (!moduleEpochChanged && !commandsChanged) return;
    _extensionInvocationEpoch++;
    final activeEntries = _activeExtensionCommands();
    final recipient = _activeExtensionRecipient;
    final recipientStillActive = recipient != null &&
        activeEntries.any((entry) => entry.matchesRecipient(recipient));

    var revokedActiveRecipient = false;
    if (recipient != null && (moduleEpochChanged || !recipientStillActive)) {
      revokedActiveRecipient = true;
      _activeExtensionRecipient = null;
      _extensionLoading = false;
      _extensionResultText = '';
      _extensionErrorText = '';
      if (panel == 'extension') {
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
      }
      if (_panelReturnTo == 'extension') {
        _panelReturnTo = '';
      }
    }

    final palettePruned = _paletteSession.pruneStaleExtensionCommands(
      (item) => activeEntries.any((entry) => entry.matchesPaletteItem(item)),
      notice: 'Команда отключённого или обновлённого модуля снята. Доступен путь к помощи.',
    );
    if (_openedFromPaletteKey.isNotEmpty) {
      final stillValid = activeEntries.any((e) => e.identityKey == _openedFromPaletteKey) ||
          _paletteSession.items.any((i) => i.key == _openedFromPaletteKey);
      if (!stillValid && (moduleEpochChanged || palettePruned || revokedActiveRecipient)) {
        _openedFromPaletteKey = '';
      }
    }

    if (moduleEpochChanged || revokedActiveRecipient || palettePruned) {
      final slot = widget.extensionSlotController;
      if (slot != null) {
        unawaited(slot.teardownOnKillSwitch(securityRevoked: true));
      }
      _transientNotice =
          'Команда отключённого или обновлённого модуля снята. Данные модуля сохранены; доступна помощь.';
    }
  }

  Future<void> _invokeExtensionCommand(
    ExtensionCommandEntry entry, {
    FocusNode? origin,
  }) async {
    if (_isProtectedViewClosed || active.isEmpty) {
      _restoreFocusNode(contentFocus);
      return;
    }
    if (!entry.isActiveFor(activeRole: active, allowedSections: rail)) {
      setState(() {
        _transientNotice = 'Команда модуля недоступна для текущего назначения. Доступна помощь.';
      });
      _restoreFocusNode(contentFocus);
      return;
    }
    final nextEpoch = ++_extensionInvocationEpoch;
    final reqContextEpoch = _contextEpoch;
    final reqOrg = widget.orgId ?? '';
    final reqRole = active;
    final reqMod = widget.moduleEpoch;
    final recipient = ExtensionCommandRecipient.fromEntry(entry, invocationEpoch: nextEpoch);
    setState(() {
      _activeExtensionRecipient = recipient;
      _extensionLoading = entry.onInvoke != null;
      _extensionResultText = '';
      _extensionErrorText = '';
      _setPanel('extension', origin: origin);
    });
    final handler = entry.onInvoke;
    if (handler == null) return;
    try {
      final text = await handler(
        ExtensionCommandInvocation(
          moduleId: entry.moduleId,
          moduleVersion: entry.moduleVersion,
          extensionId: entry.extensionId,
          commandId: entry.commandId,
          epoch: nextEpoch,
        ),
      );
      if (!mounted ||
          nextEpoch != _extensionInvocationEpoch ||
          reqContextEpoch != _contextEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole ||
          widget.moduleEpoch != reqMod ||
          _isProtectedViewClosed ||
          !_activeExtensionCommands().any((c) => c.matchesRecipient(recipient))) {
        return;
      }
      setState(() {
        _extensionLoading = false;
        _extensionResultText = text ?? 'Готово';
      });
    } catch (e) {
      if (!mounted ||
          nextEpoch != _extensionInvocationEpoch ||
          reqContextEpoch != _contextEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole ||
          widget.moduleEpoch != reqMod ||
          _isProtectedViewClosed) {
        return;
      }
      setState(() {
        _extensionLoading = false;
        _extensionErrorText = _message(e);
      });
    }
  }

  void _syncPaletteContext() {
    final org = widget.orgId ?? '';
    final mod = widget.moduleEpoch;
    if (_paletteSession.activeOrgId != org ||
        _paletteSession.activeRole != active ||
        _paletteSession.activePermissionsVersion != _permissionsVersion ||
        _paletteSession.activeModuleEpoch != mod) {
      _paletteSession.switchContext(
        orgId: org,
        role: active,
        permissionsVersion: _permissionsVersion,
        moduleEpoch: mod,
      );
      _paletteQueryController.clear();
      _openedFromPaletteKey = '';
      _palettePreferredDocId = '';
    }
  }

  void _openGlobalPalette() {
    if (_isProtectedViewClosed || account) return;
    _syncPaletteContext();
    setState(() {
      _setPanel('palette', origin: _globalSearchToggleFocus);
    });
    _restoreFocusNode(_paletteQueryFocus);
  }

  void _returnToGlobalPalette() {
    if (_isProtectedViewClosed || account) return;
    final targetKey = _openedFromPaletteKey.isNotEmpty
        ? _openedFromPaletteKey
        : _paletteSession.selectedKey;
    setState(() {
      _setPanel('palette', origin: _globalSearchToggleFocus);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || panel != 'palette' || _isProtectedViewClosed) return;
      final rowNode = targetKey.isNotEmpty ? _paletteRowFocusNodes[targetKey] : null;
      if (rowNode != null &&
          rowNode.canRequestFocus &&
          rowNode.context != null &&
          rowNode.context!.mounted) {
        rowNode.requestFocus();
        Scrollable.ensureVisible(rowNode.context!);
        return;
      }
      if (_paletteQueryFocus.canRequestFocus &&
          _paletteQueryFocus.context != null &&
          _paletteQueryFocus.context!.mounted) {
        _paletteQueryFocus.requestFocus();
      }
    });
  }

  bool _isCursorMismatchFailure(Object failure) =>
      failure is ProblemDetails &&
      (failure.status == 409 || failure.code.contains('cursor_scope_mismatch'));

  Future<void> _runGlobalPaletteSearch(
    String rawQuery, {
    bool continuation = false,
    bool focusQueryAfter = false,
    String? keepOpenError,
  }) async {
    if (_isProtectedViewClosed || active.isEmpty) {
      setState(() {
        _paletteSession.clearOnRevocationOrPause(newPermissionsVersion: _permissionsVersion);
        _paletteQueryController.clear();
        _openedFromPaletteKey = '';
      });
      return;
    }
    _syncPaletteContext();
    final ticket = continuation
        ? _paletteSession.beginLoadMore()
        : _paletteSession.beginSearch(rawQuery);
    if (ticket == null) return;
    final reqEpoch = _contextEpoch;
    final reqOrg = widget.orgId ?? '';
    final reqRole = active;
    final reqPerm = _permissionsVersion;
    final reqMod = widget.moduleEpoch;
    setState(() {
      if (keepOpenError != null && keepOpenError.isNotEmpty) {
        _paletteSession.markOpenRejected(keepOpenError);
      }
    });
    try {
      final raw = await widget.api.searchPaletteV1(
        query: ticket.query,
        limit: kGlobalPalettePageSize,
        cursor: ticket.cursorUsed,
      );
      if (!mounted ||
          reqEpoch != _contextEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole ||
          _permissionsVersion != reqPerm ||
          widget.moduleEpoch != reqMod ||
          _isProtectedViewClosed) {
        return;
      }
      final parsedPage = GlobalPalettePage.parse(raw, activeRole: reqRole);
      final activeExt = _activeExtensionCommands();
      final filteredItems = parsedPage.items
          .where((item) => !item.isExtensionBound || activeExt.any((e) => e.matchesPaletteItem(item)))
          .toList(growable: false);
      final page = parsedPage.items.length == filteredItems.length
          ? parsedPage
          : GlobalPalettePage(
              isLegacy: parsedPage.isLegacy,
              status: filteredItems.isEmpty && parsedPage.status == 'ok' ? 'empty' : parsedPage.status,
              items: filteredItems,
              nextCursor: parsedPage.nextCursor,
              scope: parsedPage.scope,
              errorDetail: parsedPage.errorDetail,
            );
      if (!page.isLegacy && page.scope != null && page.scope!.orgId != reqOrg && reqOrg.isNotEmpty) {
        // Cross-org payload is dropped immediately without mutating state.
        return;
      }
      if (!mounted) return;
      setState(() {
        final accepted = _paletteSession.acceptResponse(
          ticket,
          page,
          expectedOrgId: reqOrg,
          expectedRole: reqRole,
          expectedPermissionsVersion: reqPerm,
        );
        if (accepted && keepOpenError != null && keepOpenError.isNotEmpty) {
          _paletteSession.markOpenRejected(keepOpenError);
        }
      });
      if (focusQueryAfter) {
        _restoreFocusNode(_paletteQueryFocus);
      }
    } catch (e) {
      if (!mounted ||
          reqEpoch != _contextEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole ||
          widget.moduleEpoch != reqMod) {
        return;
      }
      if (_isAuthFailure(e)) {
        _paletteSession.clearOnRevocationOrPause();
        _paletteQueryController.clear();
        _openedFromPaletteKey = '';
        await _handleRevocation(reqEpoch, e);
        return;
      }
      final cursorMismatch = _isCursorMismatchFailure(e);
      setState(() {
        _paletteSession.handleFailure(
          ticket,
          isAuth: false,
          isCursorMismatch: cursorMismatch,
          message: cursorMismatch
              ? 'Курсор устарел или принадлежит другой области. Начните поиск заново.'
              : _message(e),
          supportRef: _safeSupportRef(e),
        );
      });
      if (focusQueryAfter) {
        _restoreFocusNode(_paletteQueryFocus);
      }
    }
  }

  Future<void> _openGlobalPaletteItem(GlobalPaletteItem item) async {
    if (_isProtectedViewClosed || active.isEmpty) {
      _restoreFocusNode(contentFocus);
      return;
    }
    if (!_isPaletteItemAllowed(item)) {
      setState(() {
        _paletteSession.pruneStaleExtensionCommands(
          (candidate) => _isPaletteItemAllowed(candidate),
          notice: 'Команда отключённого или обновлённого модуля недоступна. Список перечитан.',
        );
        _paletteSession.markOpenRejected(
          item.isExtensionBound
              ? 'Команда модуля отключена или принадлежит другой версии. Доступна помощь.'
              : 'Действие недоступно для текущей роли или не зарегистрировано в меню.',
        );
      });
      _restoreFocusNode(_paletteQueryFocus);
      return;
    }

    if (item.kind == GlobalPaletteItemKind.command) {
      if (item.isExtensionBound) {
        final extEntry = _matchingExtensionEntry(item);
        if (extEntry == null) {
          setState(() {
            _paletteSession.markOpenRejected(
              'Команда модуля отключена или принадлежит другой версии. Доступна помощь.',
            );
          });
          _restoreFocusNode(_paletteQueryFocus);
          return;
        }
        _paletteSession.selectItem(item);
        _openedFromPaletteKey = item.key;
        await _invokeExtensionCommand(extEntry, origin: _paletteRowFocus(item.key));
        return;
      }
      _paletteSession.selectItem(item);
      _openedFromPaletteKey = item.key;
      setState(() {
        if (active == 'owner') {
          final resolved = resolveOwnerRoute(item.routeKey);
          if (resolved != null && ownerAllowedKeys.contains(resolved.routeKey)) {
            _goToOwnerSection(resolved.routeKey, filter: resolved.filter, recordBack: true);
          } else {
            _paletteSession.markOpenRejected('Раздел команды недоступен для текущей роли.');
            return;
          }
        } else {
          section = item.routeKey;
          chat?.epoch++;
        }
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
        _transientNotice = 'Открыт раздел «${_sectionLabel(item.routeKey)}» без выполнения команды.';
      });
      _restoreFocusNode(contentFocus);
      return;
    }

    // Document / legacyDraft: always open by stable key (`=<key>`), NEVER substitute `lastDraft`.
    final dest = choices.where((c) => c['role'] == active).firstOrNull;
    final screenKey = (dest?['screenKey'] as String?) ??
        (active == 'chief_accountant' ? 'studio.chief_workbench' : '');
    if (screenKey.isEmpty) {
      setState(() {
        _paletteSession.markOpenRejected('Маршрут документа недоступен для текущей роли.');
      });
      _restoreFocusNode(_paletteQueryFocus);
      return;
    }

    final reqEpoch = _contextEpoch;
    final reqOrg = widget.orgId ?? '';
    final reqRole = active;
    final reqPerm = _permissionsVersion;
    try {
      final page = await widget.api.load(screenKey, '=${item.key}');
      if (!mounted ||
          reqEpoch != _contextEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole ||
          _permissionsVersion != reqPerm ||
          _isProtectedViewClosed) {
        return;
      }
      if (!_matchesExpectedOrg(
        page,
        expectedRole: reqRole,
        expectedPermissionsVersion: reqPerm,
      )) {
        _paletteSession.clearOnRevocationOrPause();
        _paletteQueryController.clear();
        setState(_rejectOrgMismatch);
        return;
      }
      final docs = extractQueueDrafts(page);
      final found = docs.where((d) => d['id'] == item.key).firstOrNull;
      if (found == null) {
        // Target disappeared or is hidden: re-read available targets and return focus to search.
        await _runGlobalPaletteSearch(
          _paletteSession.query,
          focusQueryAfter: true,
          keepOpenError: 'Выбранный документ больше недоступен. Список перечитан.',
        );
        return;
      }
      _paletteSession.selectItem(item);
      setState(() {
        lastDraft = '';
        _lastDraftOrgId = '';
        _lastDraftRole = '';
        _palettePreferredDocId = item.key;
        _openedFromPaletteKey = item.key;
        pages[active] = page;
        section = item.routeKey.isNotEmpty && rail.contains(item.routeKey)
            ? item.routeKey
            : section;
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
      });
      _restoreFocusNode(contentFocus);
    } catch (e) {
      if (!mounted || reqEpoch != _contextEpoch || (widget.orgId ?? '') != reqOrg) return;
      if (_isAuthFailure(e)) {
        _paletteSession.clearOnRevocationOrPause();
        _paletteQueryController.clear();
        _openedFromPaletteKey = '';
        await _handleRevocation(reqEpoch, e);
        return;
      }
      // On refusal/network failure when opening a found row, re-read targets and restore focus to search.
      await _runGlobalPaletteSearch(
        _paletteSession.query,
        focusQueryAfter: true,
        keepOpenError: 'Не удалось открыть выбранный документ (${_message(e)}). Список перечитан.',
      );
    }
  }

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
    if (_isSwitchConfirmActive) return;
    if (panel == value) {
      _closeTopPanel();
      return;
    }
    final pushReturn =
        (value == 'help' && (panel == 'inspector' || panel == 'correction' || panel == 'review')) ||
        (value == 'correction' && panel == 'inspector');
    setState(() => _setPanel(value, pushReturn: pushReturn));
    if (value == 'checklist' && widget.launchStepSource != null) {
      unawaited(_refreshLaunchStepStatus());
    }
  }

  void _toggleMenu(bool wide) {
    if (_isSwitchConfirmActive) return;
    setState(() {
      if (wide) {
        railCollapsed = !railCollapsed;
      } else {
        if (!menuOpen) {
          final current = FocusManager.instance.primaryFocus;
          _menuOriginFocus = (current != null &&
                  current != _shellRootFocus &&
                  current.canRequestFocus)
              ? current
              : _menuToggleButtonFocus;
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
          _restoreFocusNode(origin, fallback: _menuToggleButtonFocus);
        }
      }
    });
  }

  void _closeMenu() {
    setState(() => menuOpen = false);
    final btn = _menuToggleButtonFocus.canRequestFocus && _menuToggleButtonFocus.context != null
        ? _menuToggleButtonFocus
        : menuToggleFocus.traversalDescendants.firstOrNull;
    _restoreFocusNode(_menuOriginFocus ?? btn, fallback: btn ?? contentFocus);
    _menuOriginFocus = null;
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached) {
      ++_contextEpoch;
      _cancelExpiryTimer();
      _appPaused = true;
      _resumeVerificationPending = true;
      _bankImportController.onAppPaused();
      _captureSuspendedReconcileIfUncertain();
      if (!mounted) {
        _clearContext(preserveReceipt: _lastAction != null);
        _protectedViewLocked = true;
        return;
      }
      setState(() {
        _clearContext(preserveReceipt: _lastAction != null);
        _protectedViewLocked = true;
        _showAllowedWorkspaces = false;
        busy = false;
        error = 'Рабочее место закрыто до повторной проверки допуска.';
        errorSupportRef = '';
      });
      return;
    }
    if (state == AppLifecycleState.resumed && (_appPaused || _resumeVerificationPending)) {
      _appPaused = false;
      if (!mounted) return;
      _restoreFocusNode(contentFocus);
      unawaited(open(notifyStart: true));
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

  _RoleCorrectionSlot _snapshotCurrentCorrection() => _RoleCorrectionSlot(
    entry: _correctionEntry,
    date: _correctionDate,
    reason: _correctionReason,
    attemptKey: _correctionAttemptKey,
    draftState: _correctionDraftState,
    dirty: _correctionDirty,
    transientNotice: _transientNotice,
    result: _correctionResult,
    lastAction: _lastAction,
    submitting: _correctionSubmitting,
    reconciling: _correctionReconciling,
  );

  void _applyCorrectionSlot(_RoleCorrectionSlot slot) {
    _correctionEntry = slot.entry;
    _correctionDate = slot.date;
    _correctionReason = slot.reason;
    _correctionAttemptKey = slot.attemptKey;
    _correctionDraftState = slot.draftState;
    _correctionDirty = slot.dirty;
    _transientNotice = slot.transientNotice;
    _correctionResult = slot.result;
    _lastAction = slot.lastAction;
    _correctionSubmitting = slot.submitting;
    _correctionReconciling = slot.reconciling;
  }

  void _resetVisibleCorrectionFields({bool preserveReceipt = false}) {
    _correctionEntry = '';
    _correctionDate = '';
    _correctionReason = '';
    _correctionDraftState = const CorrectionDraftState();
    _correctionDirty = false;
    _transientNotice = '';
    _correctionResult = '';
    _correctionSubmitting = false;
    _correctionReconciling = false;
    if (!preserveReceipt) {
      _correctionAttemptKey = '';
      _lastAction = null;
    }
  }

  void _saveCurrentRoleCorrection() {
    if (active.isEmpty) return;
    _roleCorrections[active] = _snapshotCurrentCorrection();
  }

  void _restoreRoleCorrection(String role) {
    final slot = _roleCorrections[role] ?? const _RoleCorrectionSlot();
    _applyCorrectionSlot(slot);
  }

  void _updateRoleCorrectionSlot(
    String role,
    _RoleCorrectionSlot Function(_RoleCorrectionSlot current) update,
  ) {
    if (active == role) {
      final next = update(_snapshotCurrentCorrection());
      _roleCorrections[role] = next;
      _applyCorrectionSlot(next);
    } else {
      final current = _roleCorrections[role] ?? const _RoleCorrectionSlot();
      _roleCorrections[role] = update(current);
    }
  }

  void _saveCurrentRoleState() {
    if (active.isEmpty) return;
    _saveCurrentRoleCorrection();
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

  void _clearContext({bool preserveReceipt = false}) {
    _cancelExpiryTimer();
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
    _switchConfirmOriginFocus = null;
    _resetVisibleCorrectionFields(preserveReceipt: preserveReceipt);
    _roleCorrections.clear();
    if (!preserveReceipt) {
      ++_orgContextEpoch;
    }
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
    _assignmentExpiresAtUtcMs = null;
    _serverClockOffsetMs = 0;
    _clearDayDrilldown(clearOrigin: true);
    _resetLaunchStepState();
    rail = [];
    help = [];
    ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
    ownerActiveKey = OwnerRouteKey.cockpit;
    ownerFilter = '';
    ownerSearchQuery = '';
    ownerSearchController.clear();
    _paletteSession.clearOnRevocationOrPause();
    _paletteQueryController.clear();
    _openedFromPaletteKey = '';
    _palettePreferredDocId = '';
    _clearExtensionState();
    _orgPluginsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _orgStudioController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _instancePluginsController.clearOnContextChange(
      instanceId: widget.instanceId ?? '',
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _auditorOsvController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
      expiresAtUtcMs: null,
    );
    _warehouseStockController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      directionId: widget.directionId,
      warehouseId: widget.warehouseId,
      permissionsVersion: '',
    );
    _hrPiiController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _monthCloseController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _monthCloseFilterController.clear();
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
    _chiefSession.clear();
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
    if (!preserveReceipt) {
      _lastAction = null;
      _clearSuspendedReconcile();
    }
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

  bool _matchesExpectedOrg(PersonaJson source, {String? expectedRole, String? expectedPermissionsVersion}) {
    final expected = widget.orgId ?? '';
    if (expected.isNotEmpty) {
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
    }
    if (expectedRole != null && expectedRole.isNotEmpty) {
      final actualRole = source['role'];
      if (actualRole is String && actualRole.isNotEmpty && actualRole != expectedRole) {
        return false;
      }
    }
    if (expectedPermissionsVersion != null && expectedPermissionsVersion.isNotEmpty) {
      final opCtx = source['operationContext'] as PersonaJson?;
      final actualVer = _readContextString(source, const ['permissionsVersion']) ??
          _readContextString(opCtx, const ['permissionsVersion']);
      if (actualVer != null && actualVer != expectedPermissionsVersion) {
        return false;
      }
    }
    return true;
  }

  void _rejectOrgMismatch() {
    _clearContext(preserveReceipt: false);
    _protectedViewLocked = true;
    contextMismatch = true;
    error = 'Контекст компании не совпадает с выбранной областью';
  }

  KeyEventResult shortcuts(FocusNode _, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    final inTextInput = _isTextInputFocused();
    if (event.physicalKey == PhysicalKeyboardKey.escape ||
        event.logicalKey == LogicalKeyboardKey.escape) {
      if (_isSwitchConfirmActive) {
        if (!_switchSaving && !_switchReconciling) {
          _confirmRoleSwitch(discard: false);
        }
      } else if (menuOpen) {
        _closeMenu();
      } else if (panel.isNotEmpty) {
        _closeTopPanel();
      } else if (_openedFromPaletteKey.isNotEmpty && !_isProtectedViewClosed) {
        _returnToGlobalPalette();
      } else if (active == 'chief_accountant' &&
          section == 'close' &&
          _monthCloseController.drilldownStatus != McDrilldownStatus.none) {
        _closeMonthCloseDrilldown();
      } else {
        return KeyEventResult.ignored;
      }
      return KeyEventResult.handled;
    }
    if (_isSwitchConfirmActive) return KeyEventResult.handled;
    if (inTextInput || _isProtectedViewClosed) return KeyEventResult.ignored;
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
          final extMatch = _activeExtensionCommands()
              .where((c) => c.shortcut != null && c.shortcut!.matches(event, keys))
              .firstOrNull;
          if (extMatch == null) return KeyEventResult.ignored;
          unawaited(_invokeExtensionCommand(extMatch));
          return KeyEventResult.handled;
      }
    } else {
      final extMatch = _activeExtensionCommands()
          .where((c) => c.shortcut != null && c.shortcut!.matches(event, keys))
          .firstOrNull;
      if (extMatch == null) return KeyEventResult.ignored;
      unawaited(_invokeExtensionCommand(extMatch));
      return KeyEventResult.handled;
    }
    return KeyEventResult.handled;
  }

  bool _handleHardwareEscape(KeyEvent event) {
    if (!mounted || event is! KeyDownEvent) return false;
    if (event.logicalKey != LogicalKeyboardKey.escape &&
        event.physicalKey != PhysicalKeyboardKey.escape) {
      return false;
    }
    if (_isSwitchConfirmActive) {
      if (!_switchSaving && !_switchReconciling) {
        _confirmRoleSwitch(discard: false);
      }
      return true;
    }
    if (panel.isNotEmpty && FocusManager.instance.primaryFocus?.debugLabel == 'SelectableRegion') {
      _closeTopPanel();
      return true;
    }
    return false;
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    HardwareKeyboard.instance.addHandler(_handleHardwareEscape);
    open();
  }

  @override
  void didUpdateWidget(AfDualPersonaShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.api != oldWidget.api ||
        widget.orgId != oldWidget.orgId ||
        widget.instanceId != oldWidget.instanceId) {
      _clearContext(preserveReceipt: false);
      _protectedViewLocked = true;
      _resumeVerificationPending = false;
      busy = true;
      unawaited(open(notifyStart: false));
    } else if (widget.directionId != oldWidget.directionId ||
        widget.warehouseId != oldWidget.warehouseId) {
      setState(() {
        _warehouseStockController.clearOnContextChange(
          orgId: widget.orgId ?? '',
          directionId: widget.directionId,
          warehouseId: widget.warehouseId,
          permissionsVersion: _permissionsVersion,
        );
      });
      if (active == 'warehouse_marketplace' && section == 'stock') {
        _loadWarehouseStock();
      }
    } else if (widget.moduleEpoch != oldWidget.moduleEpoch ||
        widget.extensionCommands != oldWidget.extensionCommands) {
      final moduleEpochChanged = widget.moduleEpoch != oldWidget.moduleEpoch;
      final commandsChanged = widget.extensionCommands != oldWidget.extensionCommands;
      setState(() {
        if (moduleEpochChanged) {
          _paletteSession.updateModuleEpoch(widget.moduleEpoch);
          _openedFromPaletteKey = '';
          _palettePreferredDocId = '';
        }
        _reconcileExtensionCommands(
          moduleEpochChanged: moduleEpochChanged,
          commandsChanged: commandsChanged,
        );
      });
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
    if (busy || _switchSaving || _switchReconciling || _isSwitchConfirmActive) return;
    final targetRole = destination['role'] as String?;
    if (targetRole == null || targetRole == active) return;
    if (_hasUnsavedCorrectionDraft) {
      _switchConfirmOriginFocus = FocusManager.instance.primaryFocus;
      setState(() => _pendingRoleSwitch = destination);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || !_isSwitchConfirmActive) return;
        if (_switchStayBtnFocus.canRequestFocus && _switchStayBtnFocus.context != null) {
          _switchStayBtnFocus.requestFocus();
        } else {
          _switchConfirmScopeFocus.requestFocus();
        }
      });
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
        _correctionDraftState = const CorrectionDraftState();
        _correctionDirty = false;
        _correctionResult = 'Сторно · $verifiedRef';
        _pendingRoleSwitch = null;
        _switchConfirmOriginFocus = null;
        panel = '';
        _panelReturnTo = '';
        _panelOriginFocus = null;
        _transientNotice = 'Исправление подтверждено и перечитано ($verifiedRef).';
      });
      _saveCurrentRoleState();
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
        (current.status != _ActionStatus.uncertain &&
            (current.status != _ActionStatus.pending || _correctionSubmitting)) ||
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
          _correctionDraftState = const CorrectionDraftState();
          _correctionDirty = false;
          _correctionResult = 'Квитанция подтверждена · $receiptRef';
          _pendingRoleSwitch = null;
          _switchConfirmOriginFocus = null;
          panel = '';
          _panelReturnTo = '';
          _panelOriginFocus = null;
          _transientNotice = 'Квитанция подтверждена · $receiptRef.';
        });
        _saveCurrentRoleState();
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
      final restoreTarget = _switchConfirmOriginFocus;
      _switchConfirmOriginFocus = null;
      setState(() => _pendingRoleSwitch = null);
      if (restoreTarget != null) {
        _restoreFocusNode(restoreTarget);
      }
      return;
    }
    final hasPendingAction =
        _lastAction?.status == _ActionStatus.pending ||
        _lastAction?.status == _ActionStatus.uncertain;
    if (hasPendingAction) return;
    setState(() {
      _pendingRoleSwitch = null;
      _switchConfirmOriginFocus = null;
      _correctionEntry = '';
      _correctionDate = '';
      _correctionReason = '';
      _correctionAttemptKey = '';
      _correctionDraftState = const CorrectionDraftState();
      _correctionDirty = false;
      _correctionResult = '';
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
    });
    _saveCurrentRoleState();
    unawaited(select(target, true));
  }

  Future<void> _submitCorrectionFromPanel({
    required String entryId,
    required String occurredOn,
    required String reasonText,
    required String attemptKey,
    required String goal,
    required String fallbackPeriod,
    required String periodLabel,
  }) async {
    if (_isSwitchConfirmActive ||
        _correctionSubmitting ||
        _correctionReconciling ||
        _lastAction?.status == _ActionStatus.pending ||
        _lastAction?.status == _ActionStatus.uncertain) {
      return;
    }
    final org = widget.orgId;
    if (org == null || org.isEmpty) {
      setState(() => _correctionResult = 'Компания не выбрана — исправление недоступно.');
      return;
    }
    final originRole = active;
    final orgEpoch = _orgContextEpoch;
    setState(() {
      _correctionEntry = entryId;
      _correctionDate = occurredOn;
      _correctionReason = reasonText;
      _correctionAttemptKey = attemptKey;
      _correctionDirty = false;
      _correctionSubmitting = true;
      _correctionResult = 'Проверяем результат · $attemptKey';
      _lastAction = _LastActionState(
        goal: goal,
        status: _ActionStatus.pending,
        attemptKey: attemptKey,
      );
      _roleCorrections[originRole] = _snapshotCurrentCorrection();
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || panel != 'correction') return;
      final pf = FocusManager.instance.primaryFocus;
      if (pf == null || pf == FocusManager.instance.rootScope) {
        panelScopeFocus.requestFocus();
      }
    });
    try {
      // Strictly match ReverseCommand (deny_unknown_fields on backend).
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        {'entryId': entryId, 'occurredOn': occurredOn, 'reason': reasonText},
        org,
        attemptKey,
      );
      if (!mounted || orgEpoch != _orgContextEpoch) return;
      final data = response['data'];
      final rawAgg = response['aggregateId'] ?? (data is PersonaJson ? data['aggregateId'] : null);
      final rawReceipt = response['cmdReceiptId'] ?? (data is PersonaJson ? data['cmdReceiptId'] : null);
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptId = rawReceipt is String ? _safeRef(rawReceipt) : '';
      if (aggId.isEmpty && receiptId.isEmpty) {
        setState(() {
          _updateRoleCorrectionSlot(
            originRole,
            (s) => s.copyWith(
              submitting: false,
              attemptKey: attemptKey,
              result: 'Проверяем результат · $attemptKey. Неполная квитанция — повтор не выполнялся.',
              transientNotice: 'Неполная квитанция при отправке. Статус операции проверяется.',
              draftState: s.draftState.copyWith(
                restriction: CorrectionRestrictionKind.uncertain,
                errorMessage: 'Неполная квитанция. Сверьте результат без повтора.',
              ),
              lastAction: _LastActionState(
                goal: goal,
                status: _ActionStatus.uncertain,
                attemptKey: attemptKey,
                note: 'Неполная квитанция. Сверьте результат без повтора.',
              ),
            ),
          );
        });
        return;
      }
      final receiptRef = receiptId.isNotEmpty ? receiptId : aggId;
      setState(() {
        _updateRoleCorrectionSlot(
          originRole,
          (s) => s.copyWith(
            submitting: false,
            entry: '',
            date: '',
            reason: '',
            attemptKey: '',
            dirty: false,
            draftState: const CorrectionDraftState(),
            result: aggId.isNotEmpty ? 'Сторно · $aggId' : 'Сторно · $receiptRef',
            transientNotice: 'Исправление подтверждено ($receiptRef).',
            lastAction: _LastActionState(
              goal: goal,
              status: _ActionStatus.committed,
              attemptKey: attemptKey,
              receiptRef: receiptRef,
            ),
          ),
        );
      });
    } catch (e) {
      if (!mounted || orgEpoch != _orgContextEpoch) return;
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      if (_isNetworkFailure(e)) {
        setState(() {
          _updateRoleCorrectionSlot(
            originRole,
            (s) => s.copyWith(
              submitting: false,
              attemptKey: attemptKey,
              result:
                  'Проверяем результат · $attemptKey$refSuffix. '
                  'Ответ оборван — повторная отправка не выполнялась.',
              transientNotice: 'Связь оборвана при отправке. Статус операции проверяется.',
              draftState: s.draftState.copyWith(
                restriction: CorrectionRestrictionKind.uncertain,
                errorMessage: 'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.',
                supportRef: ref,
              ),
              lastAction: _LastActionState(
                goal: goal,
                status: _ActionStatus.uncertain,
                attemptKey: attemptKey,
                errorCode: code,
                supportRef: ref,
                note: 'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.',
              ),
            ),
          );
        });
        return;
      }
      final status = e is ProblemDetails ? e.status : 0;
      final lowerCode = code.toLowerCase();
      CorrectionRestrictionKind nextKind = CorrectionRestrictionKind.validation;
      String nextMsg = '';
      String? fallback;
      if (_isAuthFailure(e)) {
        nextKind = CorrectionRestrictionKind.forbidden;
        nextMsg = 'Полномочия на исправление отозваны. Передайте решение руководителю.';
      } else if (lowerCode.contains('period')) {
        nextKind = CorrectionRestrictionKind.periodClosed;
        fallback = fallbackPeriod;
        nextMsg = periodLabel.isNotEmpty
            ? 'Период $periodLabel закрыт для исправления.'
            : 'Период закрыт для исправления.';
      } else if (status == 409 ||
          lowerCode.contains('stale') ||
          lowerCode.contains('version') ||
          lowerCode.contains('conflict')) {
        nextKind = CorrectionRestrictionKind.staleVersion;
        nextMsg = 'Обнаружена более новая версия или конкурирующее сторно. Сравните заново.';
      }
      setState(() {
        _updateRoleCorrectionSlot(
          originRole,
          (s) => s.copyWith(
            submitting: false,
            attemptKey: '',
            draftState: s.draftState.copyWith(
              review: false,
              restriction: nextMsg.isNotEmpty ? nextKind : s.draftState.restriction,
              errorMessage: nextMsg.isNotEmpty ? nextMsg : s.draftState.errorMessage,
              supportRef: ref,
              fallbackPeriodHint: fallback ?? s.draftState.fallbackPeriodHint,
            ),
            result: code.isNotEmpty
                ? 'Отклонено · $code$refSuffix. Проверьте права или период.'
                : 'Проверьте период или обратитесь к главному бухгалтеру$refSuffix',
            transientNotice: code.isNotEmpty
                ? 'Исправление отклонено · $code.'
                : 'Исправление отклонено.',
            lastAction: _LastActionState(
              goal: goal,
              status: _ActionStatus.rejected,
              attemptKey: attemptKey,
              errorCode: code,
              supportRef: ref,
            ),
          ),
        );
      });
    }
  }

  Future<void> _reconcileCorrectionFromPanel({
    required String entryId,
    required String goal,
  }) async {
    final current = _lastAction;
    if (_correctionReconciling ||
        _correctionSubmitting ||
        current == null ||
        (current.status != _ActionStatus.uncertain && current.status != _ActionStatus.pending)) {
      return;
    }
    final originRole = active;
    final orgEpoch = _orgContextEpoch;
    setState(() {
      _correctionReconciling = true;
      _roleCorrections[originRole] = _snapshotCurrentCorrection();
    });
    try {
      final response = await widget.api.load(
        'studio.journal',
        entryId.isNotEmpty ? entryId : current.attemptKey,
      );
      if (!mounted || orgEpoch != _orgContextEpoch) return;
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
          _updateRoleCorrectionSlot(
            originRole,
            (s) => s.copyWith(
              reconciling: false,
              attemptKey: '',
              dirty: false,
              draftState: const CorrectionDraftState(),
              result: 'Квитанция подтверждена · $receiptRef',
              transientNotice: 'Исправление подтверждено ($receiptRef).',
              lastAction: _LastActionState(
                goal: goal,
                status: _ActionStatus.committed,
                attemptKey: current.attemptKey,
                receiptRef: receiptRef,
              ),
            ),
          );
        });
      } else {
        setState(() {
          _updateRoleCorrectionSlot(
            originRole,
            (s) => s.copyWith(
              reconciling: false,
              result:
                  'Проверяем результат · ${current.attemptKey}. '
                  'Связь восстановлена, но сверка квитанции по ключу недоступна — повтор не выполнялся.',
              lastAction: _LastActionState(
                goal: goal,
                status: _ActionStatus.uncertain,
                attemptKey: current.attemptKey,
                supportRef: current.supportRef,
                note: 'Связь восстановлена, автоматическая сверка квитанции недоступна; повтор не выполнялся.',
              ),
            ),
          );
        });
      }
    } catch (e) {
      if (!mounted || orgEpoch != _orgContextEpoch) return;
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      setState(() {
        _updateRoleCorrectionSlot(
          originRole,
          (s) => s.copyWith(
            reconciling: false,
            result: code.isNotEmpty
                ? 'Проверяем результат · ${current.attemptKey} · $code$refSuffix. Повтор не выполнялся.'
                : 'Проверяем результат · ${current.attemptKey}$refSuffix. Нет связи — повтор не выполнялся.',
            lastAction: _LastActionState(
              goal: goal,
              status: _ActionStatus.uncertain,
              attemptKey: current.attemptKey,
              errorCode: code.isNotEmpty ? code : current.errorCode,
              supportRef: ref.isNotEmpty ? ref : current.supportRef,
              note: 'Сверка не завершена; повтор не выполнялся.',
            ),
          ),
        );
      });
    }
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
    final sectionChanged = ownerActiveKey != nextKey;
    ownerActiveKey = nextKey;
    ownerFilter = filter;
    if (sectionChanged) {
      _ownerSelectedRowId = '';
    }
    if (active.isNotEmpty) {
      _roleFilters[active] = filter;
      _roleSections[active] = nextKey;
      if (sectionChanged) {
        _roleSelectedRows[active] = '';
      }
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
      final sectionChanged = ownerActiveKey != OwnerRouteKey.cash;
      if (sectionChanged || selectedDay != target.day || _activeDayTarget?.kind != target.kind) {
        ownerBackStack = [
          ...ownerBackStack,
          OwnerNavBackEntry(
            section: ownerActiveKey,
            filter: ownerFilter,
            originSignalId: target.signalId,
            selectedDay: selectedDay,
            selectedRowId: _ownerSelectedRowId,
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
      if (sectionChanged) {
        _ownerSelectedRowId = '';
        if (active.isNotEmpty) _roleSelectedRows[active] = '';
      }
      section = OwnerRouteKey.cash.key;
      if (openInspector) _setPanel('inspector', origin: _ownerInspectorOrigin());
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
      _ownerSelectedRowId = prevCockpit?.selectedRowId ?? '';
      if (active.isNotEmpty) {
        _roleSelectedRows[active] = _ownerSelectedRowId;
      }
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
          _setPanel('inspector', origin: _ownerInspectorOrigin());
        });
        if (widget.api is ForecastSnapshotApi && selectedDay.isNotEmpty) {
          _refreshActiveDay();
        }
      case OwnerRouteKey.taxes:
        setState(() {
          ownerFilter = 'calendar';
          _setPanel('inspector', origin: _ownerInspectorOrigin());
        });
      case OwnerRouteKey.pnl:
        setState(() => _setPanel('inspector', origin: _ownerInspectorOrigin()));
      case OwnerRouteKey.approvals:
        setState(() => _setPanel('review', origin: _ownerInspectorOrigin()));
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
    ++_orgContextEpoch;
    _clearSuspendedReconcile();
    final msg = _message(failure);
    final ref = _safeSupportRef(failure);
    setState(() {
      _clearContext(preserveReceipt: _lastAction != null);
      _protectedViewLocked = true;
      _resumeVerificationPending = false;
      _showAllowedWorkspaces = true;
      error = msg;
      errorSupportRef = ref;
      busy = true;
    });
    _restoreFocusNode(contentFocus);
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
      _applyClockAndExpiry(nav);
      final rawDestinations = nav['destinations'] as List<Object?>? ?? const <Object?>[];
      setState(() {
        choices = _filterActiveDestinations(rawDestinations);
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
    final mustReverify = _resumeVerificationPending || _protectedViewLocked || _isAssignmentExpired();
    final hasSnapshot =
        !mustReverify && active.isNotEmpty && pages[active] != null && !contextMismatch;
    if (notifyStart && !hasSnapshot) {
      setState(() {
        _clearContext(preserveReceipt: _lastAction != null);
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
      _assignmentExpiresAtUtcMs = null;
      _serverClockOffsetMs = 0;
      _applyClockAndExpiry(nav);
      final activeDest = nav['active'] is PersonaJson ? nav['active'] as PersonaJson : null;
      _applyClockAndExpiry(activeDest);
      if (_isAssignmentExpired()) {
        _handleAssignmentExpiry();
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
      choices = _filterActiveDestinations(
        nav['destinations'] as List<Object?>? ?? const <Object?>[],
      );
      if (activeDest != null) {
        final activeExpiry = _readUtcMillis(activeDest, _kExpiryKeys);
        if (activeExpiry != null && _isAssignmentExpired(activeExpiry)) {
          _handleAssignmentExpiry();
          return;
        }
        _showAllowedWorkspaces = false;
        _resumeVerificationPending = false;
        _protectedViewLocked = false;
        await _selectWithEpoch(activeDest, false, epoch, notifyStart: false);
      } else {
        _clearContext(preserveReceipt: _lastAction != null);
        _resumeVerificationPending = false;
        _protectedViewLocked = true;
        _showAllowedWorkspaces = true;
        choices = _filterActiveDestinations(
          nav['destinations'] as List<Object?>? ?? const <Object?>[],
        );
      }
    } catch (e) {
      if (mounted && epoch == _contextEpoch) {
        if (_isAuthFailure(e)) {
          await _handleRevocation(epoch, e);
          return;
        }
        if (hasSnapshot && !_resumeVerificationPending && !_isAssignmentExpired() && _isNetworkFailure(e)) {
          snapshotOffline = true;
        } else {
          final wasHelp = panel == 'help';
          _clearSuspendedReconcile();
          _clearContext(preserveReceipt: _lastAction != null);
          _protectedViewLocked = true;
          _showAllowedWorkspaces = true;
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
    _resetLaunchStepState();
        _resetVisibleCorrectionFields(preserveReceipt: false);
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
      if (!_matchesExpectedOrg(
        page,
        expectedRole: targetRole,
        expectedPermissionsVersion: switchRole ? null : _permissionsVersion,
      )) {
        setState(_rejectOrgMismatch);
        return;
      }
      final screen = page['screen'] as PersonaJson;
      _applyClockAndExpiry(page);
      _applyClockAndExpiry(screen);
      if (_isAssignmentExpired()) {
        _handleAssignmentExpiry();
        return;
      }
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      final serverPeriod = _readContextString(page, const ['period', 'periodLabel']) ??
          _readContextString(screen, const ['period', 'periodLabel']);
      _applyContextMeta(page);
      _applyContextMeta(screen);
      snapshotOffline = false;
      _protectedViewLocked = false;
      _resumeVerificationPending = false;
      _showAllowedWorkspaces = false;
      active = targetRole;
      pages[active] = page;
      if (switchRole) {
        _restoreRoleCorrection(active);
      }
      _syncPaletteContext();
      _restoreSuspendedReconcileIfEligible();
      _scheduleExpiryTimer();
      _resetLaunchStepState();
      if (widget.launchStepSource != null && panel == 'checklist') {
        unawaited(_refreshLaunchStepStatus());
      }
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
        if (active == 'instance_admin') {
          final initSec = _readContextString(page, const ['initialSection', 'section', 'route']);
          if (initSec != null && rail.contains(initSec)) {
            section = initSec;
          }
        } else if (widget.initialSection != null && rail.contains(widget.initialSection)) {
          section = widget.initialSection!;
        }
        if (_isBankStatementsSection(section) && widget.bankStatementsSource != null) {
          _bindAndLoadBankStatements();
        } else if (active == 'chief_accountant' &&
            section == 'close' &&
            widget.monthCloseSource != null) {
          _loadMonthCloseReadiness();
        }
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
        if (hadSnapshot && !activated && !_resumeVerificationPending && !_isAssignmentExpired() && _isNetworkFailure(e)) {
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
          _restoreRoleCorrection(prevActive);
          snapshotOffline = true;
        } else {
          if (hadSnapshot && !activated) {
            prevChat?.dispose();
            if (identical(chat, prevChat)) chat = null;
          }
          _clearContext(preserveReceipt: _lastAction != null);
          _protectedViewLocked = true;
          _showAllowedWorkspaces = true;
        }
        error = _message(e);
        errorSupportRef = _safeSupportRef(e);
      }
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  String _companyLabel() {
    if (_isProtectedViewClosed && active.isEmpty) return 'не указана';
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
            focusNode: _menuToggleButtonFocus,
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
      if (active.isNotEmpty && !account && !_isProtectedViewClosed)
        AfButton(
          key: const ValueKey('shell_global_search_toggle'),
          focusNode: _globalSearchToggleFocus,
          onPressed: _openGlobalPalette,
          child: const Text('Найти раздел, документ или команду', softWrap: true),
        ),
      if (_openedFromPaletteKey.isNotEmpty &&
          panel.isEmpty &&
          !account &&
          !_isProtectedViewClosed)
        AfButton(
          key: const ValueKey('shell_back_to_search_btn'),
          onPressed: _returnToGlobalPalette,
          child: const Text('Назад к поиску', softWrap: true),
        ),
      if (active.isNotEmpty && !account && !_isProtectedViewClosed)
        AfButton(
          key: const ValueKey('shell_correction_toggle'),
          onPressed: () => toggle('correction'),
          child: const Text('Исправление'),
        ),
      AfButton(key: const ValueKey('shell_help_toggle'), onPressed: () => toggle('help'), child: const Text('?')),
      if (chat != null && !_isProtectedViewClosed) AfButton(onPressed: () => toggle('assistant'), child: const Text('AI Chat')),
      if (!account && !(_showAllowedWorkspaces && active.isEmpty) && !_isProtectedViewClosed)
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
        label: _sectionLabel(name, role: active),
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
                      ? 'Назначение раздела «${_sectionLabel(name, role: active)}» не зарегистрировано в реестре владельца. Показан последний разрешённый раздел.'
                      : 'Раздел «$name» недоступен для текущей роли.';
                }
              } else {
                section = name;
                chat?.epoch++;
                if (closeOnSelect) menuOpen = false;
              }
            });
            if (active == 'org_admin' && name == 'plugins') {
              _loadOrgPlugins();
            } else if (active == 'org_admin' && name == 'studio') {
              _loadOrgStudio();
            } else if (active == 'instance_admin' && name == 'plugins') {
              _loadInstancePlugins();
            } else if (active == 'external_auditor' && name == 'trial_balance') {
              _loadAuditorOsv();
            } else if (active == 'warehouse_marketplace' && name == 'stock') {
              _loadWarehouseStock();
            } else if (active == 'hr_payroll' && name == 'pii_cards') {
              _loadHrEmployees();
            } else if (_isBankStatementsSection(name)) {
              _bindAndLoadBankStatements();
            } else if (active == 'chief_accountant' && name == 'close') {
              if (_monthCloseController.status == McReadinessStatus.idle) {
                _loadMonthCloseReadiness();
              }
            }
            if (closeOnSelect) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (!mounted) return;
                if (active == 'owner' &&
                    ownerHeadingFocus.canRequestFocus &&
                    ownerHeadingFocus.context != null &&
                    ownerHeadingFocus.context!.mounted) {
                  ownerHeadingFocus.requestFocus();
                  Scrollable.ensureVisible(ownerHeadingFocus.context!, alignment: 0.0);
                  return;
                }
                contentFocus.requestFocus();
                if (contentFocus.context case final BuildContext ctx) {
                  Scrollable.ensureVisible(ctx, alignment: 0.0);
                }
              });
            }
          },
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: SizedBox(
              width: double.infinity,
              child: Text(_sectionLabel(name, role: active), softWrap: true),
            ),
          ),
        ),
      ),
    for (final cmd in _activeExtensionCommands())
      Semantics(
        label: '${cmd.label} (v${cmd.moduleVersion})',
        child: AfButton(
          key: ValueKey('shell_ext_menu_${cmd.moduleId}_v${cmd.moduleVersion}_${cmd.commandId}'),
          onPressed: () {
            if (closeOnSelect) setState(() => menuOpen = false);
            unawaited(_invokeExtensionCommand(cmd));
          },
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: SizedBox(
              width: double.infinity,
              child: Text('${cmd.label} (v${cmd.moduleVersion})', softWrap: true),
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
    final holdSwitch = isUncertain || isPending;
    return FocusScope(
      node: _switchConfirmScopeFocus,
      autofocus: true,
      child: CallbackShortcuts(
        bindings: <ShortcutActivator, VoidCallback>{
          const SingleActivator(LogicalKeyboardKey.escape): () {
            if (!_switchSaving && !_switchReconciling) {
              _confirmRoleSwitch(discard: false);
            }
          },
        },
        child: AfCard(
          key: const ValueKey('shell_switch_role_confirm'),
          child: Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                holdSwitch
                    ? 'Исход сохранения проверяется (${_lastAction!.attemptKey}). Переход на роль «$targetTitle» удержан до сверки квитанции.'
                    : 'Есть несохранённая правка. Сохранить, остаться или перейти на роль «$targetTitle» без сохранения?',
                softWrap: true,
              ),
              AfButton(
                key: const ValueKey('shell_switch_stay_btn'),
                autofocus: true,
                focusNode: _switchStayBtnFocus,
                onPressed: _switchSaving || _switchReconciling ? null : () => _confirmRoleSwitch(discard: false),
                child: const Text('Остаться'),
              ),
              if (isUncertain || (isPending && !_correctionSubmitting))
                AfButton(
                  key: const ValueKey('shell_switch_reconcile_btn'),
                  primary: true,
                  onPressed: _switchReconciling ? null : () => unawaited(_reconcilePendingSwitch()),
                  child: Text(_switchReconciling ? 'Сверка…' : 'Сверить результат'),
                )
              else if (!isPending)
                AfButton(
                  key: const ValueKey('shell_switch_save_and_continue_btn'),
                  primary: true,
                  onPressed: _canSaveCorrectionBeforeSwitch ? () => unawaited(_saveAndSwitchRole()) : null,
                  child: Text(_switchSaving ? 'Сохранение…' : 'Сохранить и перейти'),
                ),
              if (!holdSwitch)
                AfButton(
                  key: const ValueKey('shell_switch_discard_btn'),
                  onPressed: _switchSaving ? null : () => _confirmRoleSwitch(discard: true),
                  child: const Text('Перейти без сохранения'),
                ),
            ],
          ),
        ),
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

  void _resetLaunchStepState() {
    ++_launchCheckEpoch;
    _launchCheckStatus = LaunchStepCheckStatus.open;
    _launchVerifiedRecord = null;
    _launchCurrentObjectId = '';
    _launchCurrentObjectLabel = '';
    _launchCurrentVersion = '';
    _launchSourceAvailable = true;
    _launchCheckBusy = false;
    _launchCheckMessage = '';
    _launchOpenedResultRef = '';
  }

  LaunchStepCheckStatus _evaluateLaunchStepStatus({
    required LaunchStepVerificationRecord? saved,
    required String objectId,
    required String version,
    required bool sourceAvailable,
  }) {
    if (!sourceAvailable || objectId.isEmpty || version.isEmpty) {
      return LaunchStepCheckStatus.sourceMissing;
    }
    if (saved == null || saved.resultRef.isEmpty || saved.verifiedVersion.isEmpty) {
      return LaunchStepCheckStatus.open;
    }
    if (saved.objectId == objectId && saved.verifiedVersion == version) {
      return LaunchStepCheckStatus.verified;
    }
    return LaunchStepCheckStatus.staleVersion;
  }

  Future<void> _refreshLaunchStepStatus() async {
    final source = widget.launchStepSource;
    final orgId = widget.orgId ?? '';
    final role = active;
    if (source == null || role.isEmpty) return;
    final epoch = ++_launchCheckEpoch;
    setState(() {
      _launchCheckBusy = true;
      _launchCheckMessage = '';
    });
    try {
      final saved = await source.loadSaved(orgId: orgId, role: role);
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      final current = await source.readCurrentObject(orgId: orgId, role: role);
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      final validSaved = (saved != null &&
              saved.orgId == orgId &&
              saved.role == role &&
              saved.objectId.isNotEmpty &&
              saved.verifiedVersion.isNotEmpty &&
              saved.resultRef.isNotEmpty)
          ? saved
          : null;
      if (current == null || !current.sourceAvailable || current.objectId.isEmpty || current.version.isEmpty) {
        setState(() {
          _launchVerifiedRecord = null;
          _launchCurrentObjectId = current?.objectId ?? '';
          _launchCurrentObjectLabel = current?.label ?? '';
          _launchCurrentVersion = current?.version ?? '';
          _launchSourceAvailable = false;
          _launchCheckStatus = LaunchStepCheckStatus.sourceMissing;
          _launchCheckMessage = 'Источник проверки недоступен — отметка успеха снята.';
        });
        return;
      }
      final nextStatus = _evaluateLaunchStepStatus(
        saved: validSaved,
        objectId: current.objectId,
        version: current.version,
        sourceAvailable: true,
      );
      setState(() {
        _launchVerifiedRecord = validSaved;
        _launchCurrentObjectId = current.objectId;
        _launchCurrentObjectLabel = current.label;
        _launchCurrentVersion = current.version;
        _launchSourceAvailable = true;
        _launchCheckStatus = nextStatus;
        _launchCheckMessage = switch (nextStatus) {
          LaunchStepCheckStatus.verified =>
            'Проверена актуальная версия ${current.version} (${validSaved!.resultRef}).',
          LaunchStepCheckStatus.staleVersion =>
            'Версия изменилась: проверена версия ${validSaved!.verifiedVersion}, текущая версия ${current.version}. Требуется повторная проверка.',
          _ => '',
        };
      });
    } catch (e) {
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      final code = _safeCode(e);
      setState(() {
        _launchSourceAvailable = false;
        _launchVerifiedRecord = null;
        _launchCheckStatus = LaunchStepCheckStatus.sourceMissing;
        _launchCheckMessage = code.isNotEmpty
            ? 'Источник проверки недоступен ($code) — отметка успеха снята.'
            : 'Источник проверки недоступен — отметка успеха снята.';
      });
    } finally {
      if (mounted && epoch == _launchCheckEpoch) {
        setState(() => _launchCheckBusy = false);
      }
    }
  }

  Future<void> _verifyCurrentLaunchStepObject() async {
    final source = widget.launchStepSource;
    final orgId = widget.orgId ?? '';
    final role = active;
    final objectId = _launchCurrentObjectId;
    final version = _launchCurrentVersion;
    if (source == null || _launchCheckBusy || role.isEmpty) return;
    if (!_launchSourceAvailable || objectId.isEmpty || version.isEmpty) {
      await _refreshLaunchStepStatus();
      return;
    }
    final epoch = ++_launchCheckEpoch;
    setState(() {
      _launchCheckBusy = true;
      _launchCheckStatus = LaunchStepCheckStatus.checking;
      _launchCheckMessage = 'Проверяем версию $version…';
    });
    try {
      final result = await source.verifyObjectVersion(
        orgId: orgId,
        role: role,
        objectId: objectId,
        version: version,
      );
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      if (!result.sourceAvailable) {
        setState(() {
          _launchSourceAvailable = false;
          _launchVerifiedRecord = null;
          _launchCheckStatus = LaunchStepCheckStatus.sourceMissing;
          _launchCheckMessage = result.message.isNotEmpty
              ? '${result.message} Отметка успеха снята.'
              : 'Источник проверки отсутствует — отметка успеха снята.';
        });
        return;
      }
      if (!result.passed) {
        setState(() {
          _launchCheckStatus = LaunchStepCheckStatus.failed;
          _launchCheckMessage = result.message.isNotEmpty
              ? result.message
              : 'Проверка версии $version не пройдена. Шаг остаётся открытым.';
        });
        return;
      }
      final safeResultRef = _safeRef(result.resultRef);
      if (result.objectId != objectId || result.version != version || safeResultRef.isEmpty) {
        setState(() {
          _launchCheckStatus = LaunchStepCheckStatus.failed;
          _launchCheckMessage =
              'Ответ проверки относится к другой версии (${result.version.isNotEmpty ? result.version : "не указана"}), ожидалась версия $version. Повторите проверку.';
        });
        return;
      }
      final record = LaunchStepVerificationRecord(
        orgId: orgId,
        role: role,
        objectId: objectId,
        verifiedVersion: version,
        resultRef: safeResultRef,
        checkedAtUtcMs: result.checkedAtUtcMs ?? (widget.clock?.call() ?? DateTime.now()).millisecondsSinceEpoch,
      );
      await source.saveVerified(record);
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      setState(() {
        _launchVerifiedRecord = record;
        _launchCheckStatus = LaunchStepCheckStatus.verified;
        _launchCheckMessage = 'Версия $version успешно проверена.';
      });
    } catch (e) {
      if (!mounted || epoch != _launchCheckEpoch || role != active || orgId != (widget.orgId ?? '')) {
        return;
      }
      final isMissing = e is ProblemDetails && (e.status == 404 || e.status == 410 || e.status == 403 || e.status == 503);
      final code = _safeCode(e);
      setState(() {
        if (isMissing) {
          _launchSourceAvailable = false;
          _launchVerifiedRecord = null;
          _launchCheckStatus = LaunchStepCheckStatus.sourceMissing;
          _launchCheckMessage = code.isNotEmpty
              ? 'Источник проверки недоступен ($code) — отметка успеха снята.'
              : 'Источник проверки недоступен — отметка успеха снята.';
        } else {
          _launchCheckStatus = LaunchStepCheckStatus.failed;
          _launchCheckMessage = code.isNotEmpty
              ? 'Ошибка проверки ($code). Шаг остаётся открытым.'
              : 'Ошибка проверки версии $version. Шаг остаётся открытым.';
        }
      });
    } finally {
      if (mounted && epoch == _launchCheckEpoch) {
        setState(() => _launchCheckBusy = false);
      }
    }
  }

  Widget _panelContent() => switch (panel) {
    'help' => ContextualHelpCard(
      help,
      isLocalMode: _isLocalMode,
      snapshotFreshness: snapshotOffline ? (freshness.isNotEmpty ? freshness : 'дата не указана') : '',
      supportRef: errorSupportRef,
      lastAction: _lastAction,
    ),
    'checklist' => OnboardingChecklist(
      active,
      account || _activeLastDraft.isNotEmpty,
      _launchCheckStatus == LaunchStepCheckStatus.verified &&
          _launchSourceAvailable &&
          _launchVerifiedRecord != null &&
          _launchVerifiedRecord!.objectId == _launchCurrentObjectId &&
          _launchVerifiedRecord!.verifiedVersion == _launchCurrentVersion &&
          _launchVerifiedRecord!.resultRef.isNotEmpty,
      hasSource: widget.launchStepSource != null,
      status: _launchCheckStatus,
      objectId: _launchCurrentObjectId,
      objectLabel: _launchCurrentObjectLabel,
      currentVersion: _launchCurrentVersion,
      savedRecord: _launchVerifiedRecord,
      message: _launchCheckMessage,
      busy: _launchCheckBusy,
      openedResultRef: _launchOpenedResultRef,
      onVerify: widget.launchStepSource == null ? null : () => unawaited(_verifyCurrentLaunchStepObject()),
      onRefresh: widget.launchStepSource == null ? null : () => unawaited(_refreshLaunchStepStatus()),
      onOpenResultRef: (ref) => setState(() => _launchOpenedResultRef = ref),
    ),
    'palette' => GlobalPalettePanel(
      session: _paletteSession,
      queryController: _paletteQueryController,
      queryFocus: _paletteQueryFocus,
      rowFocusFor: _paletteRowFocus,
      allowedSections: rail,
      isItemAllowed: _isPaletteItemAllowed,
      extraSection: AllFunctionsDirectoryCard(
        commands: _activeExtensionCommands(),
        onInvoke: (cmd) => unawaited(_invokeExtensionCommand(cmd)),
      ),
      onQueryChanged: (v) {
        setState(() => _paletteSession.setQueryDraft(v));
      },
      onSubmit: () => unawaited(_runGlobalPaletteSearch(_paletteQueryController.text)),
      onLoadMore: () => unawaited(_runGlobalPaletteSearch(_paletteSession.query, continuation: true)),
      onRestart: () => unawaited(_runGlobalPaletteSearch(_paletteQueryController.text)),
      onOpenItem: (item) => unawaited(_openGlobalPaletteItem(item)),
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    ),
    'extension' => _activeExtensionRecipient == null
        ? const SizedBox.shrink()
        : ExtensionCommandPanel(
            recipient: _activeExtensionRecipient!,
            loading: _extensionLoading,
            resultText: _extensionResultText,
            errorText: _extensionErrorText,
            onClose: () {
              setState(() {
                _clearExtensionState();
                _setPanel('');
              });
            },
            onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
          ),
    'assistant' => chat == null ? const SizedBox() : ChatDrawer(chat!, _activeLastDraft),
    'correction' => CorrectionPanel(
      widget.api,
      widget.orgId,
      lastAction: _lastAction,
      initialEntry: _correctionEntry.isNotEmpty
          ? _correctionEntry
          : (widget.correctionSource?.entryId ?? ''),
      initialDate: _correctionDate,
      initialReason: _correctionReason,
      initialAttemptKey: _correctionAttemptKey,
      sourceVersion: widget.correctionSource?.sourceVersion,
      sourceCurrency: widget.correctionSource?.sourceCurrency ?? 'RUB',
      originalTotalMinor: widget.correctionSource?.originalTotalMinor,
      originalLineMinor: widget.correctionSource?.originalLineMinor,
      proposedLineMinor: widget.correctionSource?.proposedLineMinor,
      periodClosed: widget.correctionSource?.periodClosed ?? false,
      periodLabel: widget.correctionSource?.periodLabel ?? '',
      allowedFallbackPeriod: widget.correctionSource?.allowedFallbackPeriod ?? '',
      canReverse: widget.correctionSource?.canReverse ?? true,
      initialMode: _correctionDraftState.mode ?? widget.correctionSource?.initialMode,
      initialProposedAmountText: _correctionDraftState.proposedAmountText,
      initialReview: _correctionDraftState.review,
      initialRestriction: _correctionDraftState.restriction,
      initialErrorMessage: _correctionDraftState.errorMessage,
      initialSupportRef: _correctionDraftState.supportRef,
      initialFallbackPeriodHint: _correctionDraftState.fallbackPeriodHint,
      initialStaleVersion: _correctionDraftState.staleVersion,
      checkSourceState: widget.correctionSource?.checkSourceState,
      onRefreshSource: widget.correctionSource?.onRefreshSource,
      onEscalate: widget.correctionSource?.onEscalate,
      onStateChanged: (nextState) {
        _correctionDraftState = nextState;
        _correctionEntry = nextState.entry;
        _correctionDate = nextState.date;
        _correctionReason = nextState.reason;
        _correctionDirty = nextState.entry.trim().isNotEmpty ||
            nextState.date.trim().isNotEmpty ||
            nextState.reason.trim().isNotEmpty;
      },
      onAttemptKeyChanged: (nextKey) => _correctionAttemptKey = nextKey,
      onDraftChanged: (entry, date, reason) {
        _correctionEntry = entry;
        _correctionDate = date;
        _correctionReason = reason;
        _correctionDirty =
            entry.trim().isNotEmpty || date.trim().isNotEmpty || reason.trim().isNotEmpty;
      },
      externalSubmitting: _correctionSubmitting,
      externalReconciling: _correctionReconciling,
      externalResult: _correctionResult,
      onSubmitCorrection: _submitCorrectionFromPanel,
      onReconcileCorrection: _reconcileCorrectionFromPanel,
      onCancel: _closeTopPanel,
      onActionChanged: (next) {
        if (!mounted) return;
        setState(() {
          _lastAction = next;
          if (next?.status == _ActionStatus.uncertain) {
            _correctionAttemptKey = next!.attemptKey;
            _correctionDirty = false;
            _transientNotice = 'Связь оборвана при отправке. Статус операции проверяется.';
          } else if (next?.status == _ActionStatus.committed) {
            _correctionEntry = '';
            _correctionDate = '';
            _correctionReason = '';
            _correctionAttemptKey = '';
            _correctionDirty = false;
            _correctionDraftState = const CorrectionDraftState();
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

  FocusNode _orgPluginRowFocus(String key) =>
      _orgPluginRowFocusNodes.putIfAbsent(key, () => FocusNode(debugLabel: 'org_plugin_$key'));

  void _loadOrgPlugins({bool loadMore = false}) {
    if (active != 'org_admin' || _isProtectedViewClosed) return;
    unawaited(
      _orgPluginsController.load(
        widget.orgPluginsSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  FocusNode _orgStudioRowFocus(String key) =>
      _orgStudioRowFocusNodes.putIfAbsent(key, () => FocusNode(debugLabel: 'org_studio_$key'));

  void _loadOrgStudio({bool loadMore = false}) {
    if (active != 'org_admin' || _isProtectedViewClosed) return;
    unawaited(
      _orgStudioController.load(
        widget.orgStudioSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _orgAdminStudioView() => OrgAdminStudioView(
    controller: _orgStudioController,
    workingOrgId: widget.orgId ?? '',
    rowFocusFor: _orgStudioRowFocus,
    onReload: () => _loadOrgStudio(),
    onLoadMore: () => _loadOrgStudio(loadMore: true),
    onChooseSample: () => _loadOrgStudio(),
    onOpenSandbox: (item) {
      final rowNode = _orgStudioRowFocusNodes[item.identityKey];
      unawaited(
        _orgStudioController
            .openSandbox(
              widget.orgStudioSource,
              orgId: widget.orgId ?? '',
              permissionsVersion: _permissionsVersion,
              item: item,
              onChanged: () {
                if (mounted) setState(() {});
              },
            )
            .then((_) {
              if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
            }),
      );
    },
    onCloseSandbox: () {
      setState(() => _orgStudioController.closeOpenedSandbox());
      _restoreFocusNode(contentFocus);
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  FocusNode _instancePluginRowFocus(String key) =>
      _instancePluginRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'instance_plugin_$key'),
      );

  void _loadInstancePlugins({bool loadMore = false}) {
    if (active != 'instance_admin' || _isProtectedViewClosed) return;
    unawaited(
      _instancePluginsController.load(
        widget.instancePluginsSource,
        instanceId: widget.instanceId ?? '',
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  FocusNode _auditorOsvRowFocus(String key) =>
      _auditorOsvRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'auditor_osv_$key'),
      );

  int _serverNowUtcMs() => _effectiveNowUtcMs();

  void _loadAuditorOsv({String? targetPeriod, bool loadMore = false}) {
    if (active != 'external_auditor' || _isProtectedViewClosed) return;
    final p = targetPeriod ?? (period.isNotEmpty ? period : '2026-12');
    unawaited(
      _auditorOsvController.load(
        widget.auditorOsvSource,
        orgId: widget.orgId ?? '',
        period: p,
        permissionsVersion: _permissionsVersion,
        nowUtcMs: _serverNowUtcMs(),
        clockNowUtcMs: _serverNowUtcMs,
        expiresAtUtcMs: _assignmentExpiresAtUtcMs,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  FocusNode _hrPiiRowFocus(String employeeId) =>
      _hrPiiRowFocusNodes.putIfAbsent(
        employeeId,
        () => FocusNode(debugLabel: 'hr_pii_$employeeId'),
      );

  void _loadHrEmployees({bool loadMore = false, String filter = ''}) {
    if (active != 'hr_payroll' || _isProtectedViewClosed) return;
    unawaited(
      _hrPiiController.loadEmployees(
        widget.hrPiiSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        filter: filter,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeHrCard() {
    final empId = _hrPiiController.selectedEmployeeId;
    final rowNode = empId.isNotEmpty ? _hrPiiRowFocusNodes[empId] : null;
    setState(() => _hrPiiController.closeCard());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
    });
  }

  Widget _hrPiiView() => HrPiiCardsView(
    controller: _hrPiiController,
    section: section.isEmpty ? 'payroll_runs' : section,
    rowFocusFor: _hrPiiRowFocus,
    onReload: () => _loadHrEmployees(filter: _hrPiiController.activeFilter),
    onLoadMore: () => _loadHrEmployees(loadMore: true, filter: _hrPiiController.activeFilter),
    onChangeFilter: () => _loadHrEmployees(filter: ''),
    onOpenEmployee: (emp) {
      unawaited(
        _hrPiiController.openEmployee(
          widget.hrPiiSource,
          orgId: widget.orgId ?? '',
          employeeId: emp.employeeId,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onRevealField: () {
      final empId = _hrPiiController.selectedEmployeeId;
      if (empId.isEmpty) return;
      unawaited(
        _hrPiiController.openEmployee(
          widget.hrPiiSource,
          orgId: widget.orgId ?? '',
          employeeId: empId,
          permissionsVersion: _permissionsVersion,
          revealPurpose: 'payroll_verification',
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onCloseCard: _closeHrCard,
    onOpenPiiSection: () {
      setState(() {
        section = 'pii_cards';
        chat?.epoch++;
      });
      _loadHrEmployees();
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  FocusNode _warehouseStockRowFocus(String lotId) =>
      _warehouseStockRowFocusNodes.putIfAbsent(
        lotId,
        () => FocusNode(debugLabel: 'warehouse_stock_$lotId'),
      );

  void _loadWarehouseStock({bool loadMore = false, String? warehouseId}) {
    if (active != 'warehouse_marketplace' || _isProtectedViewClosed) return;
    final targetWarehouse = warehouseId ?? widget.warehouseId;
    unawaited(
      _warehouseStockController.loadBalances(
        widget.warehouseStockSource,
        orgId: widget.orgId ?? '',
        directionId: widget.directionId,
        warehouseId: targetWarehouse,
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeWarehouseMoves() {
    final lotId = _warehouseStockController.selectedLotId;
    final rowNode = lotId.isNotEmpty ? _warehouseStockRowFocusNodes[lotId] : null;
    setState(() => _warehouseStockController.closeMoves());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
    });
  }

  bool _isBankStatementsSection(String name) =>
      name == 'statements' || name == 'bank_statements';

  void _bindAndLoadBankStatements() {
    _bankImportController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      allowNewSubmission: widget.bankAllowNewSubmission,
    );
    if (_bankImportController.accounts.isEmpty &&
        !_bankImportController.hasPendingOutcome &&
        widget.bankStatementsSource != null) {
      unawaited(
        _bankImportController.loadAccounts(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    }
  }

  Widget _bankStatementsView() {
    _bankImportController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      allowNewSubmission: widget.bankAllowNewSubmission,
    );
    return BankStatementImportView(
      controller: _bankImportController,
      fileButtonFocus: _bankFileBtnFocus,
      syncButtonFocus: _bankSyncBtnFocus,
      onReloadAccounts: () => unawaited(
        _bankImportController.loadAccounts(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onSelectAccount: (acc) => _bankImportController.selectAccount(
        acc,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onUploadFile: () => unawaited(
        _bankImportController
            .pickAndStageFile(
              widget.bankStatementsSource,
              widget.bankFilePicker,
              onChanged: () {
                if (mounted) setState(() {});
              },
            )
            .then((staged) {
              if (!staged && mounted) _restoreFocusNode(_bankFileBtnFocus);
            }),
      ),
      onRequestSync: () => unawaited(
        _bankImportController.requestBankSync(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onToggleLine: (idx) => _bankImportController.toggleLine(
        idx,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onCancelPreview: () {
        _bankImportController.cancelPreview(
          onChanged: () {
            if (mounted) setState(() {});
          },
        );
        final target = _bankImportController.lastTrigger == 'sync'
            ? _bankSyncBtnFocus
            : _bankFileBtnFocus;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _restoreFocusNode(target);
        });
      },
      onAcceptSelected: () => unawaited(
        _bankImportController.acceptSelected(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onRecoverByIntent: () => unawaited(
        _bankImportController.recoverByIntent(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onOpenUnprocessed: () => unawaited(
        _bankImportController.openUnprocessed(
          widget.bankStatementsSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onBackToAccounts: () => _bankImportController.backToAccounts(
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _warehouseStockView() => WarehouseStockView(
    controller: _warehouseStockController,
    section: section.isEmpty ? 'stock' : section,
    rowFocusFor: _warehouseStockRowFocus,
    onReload: () => _loadWarehouseStock(),
    onLoadMoreBalances: () => _loadWarehouseStock(loadMore: true),
    onCheckWarehouse: () => _loadWarehouseStock(),
    onShowMoves: (item) {
      unawaited(
        _warehouseStockController.loadLotMoves(
          widget.warehouseStockSource,
          orgId: widget.orgId ?? '',
          directionId: widget.directionId,
          warehouseId: item.warehouseId,
          lotId: item.lotId,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onLoadMoreMoves: () {
      final lotId = _warehouseStockController.selectedLotId;
      if (lotId.isEmpty) return;
      unawaited(
        _warehouseStockController.loadLotMoves(
          widget.warehouseStockSource,
          orgId: widget.orgId ?? '',
          directionId: widget.directionId,
          warehouseId: _warehouseStockController.activeWarehouseId,
          lotId: lotId,
          permissionsVersion: _permissionsVersion,
          loadMore: true,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onCloseMoves: _closeWarehouseMoves,
    onOpenStockSection: () {
      setState(() {
        section = 'stock';
        chat?.epoch++;
      });
      _loadWarehouseStock();
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  Widget _auditorView() {
    final nowMs = _serverNowUtcMs();
    _auditorOsvController.enforceExpiry(nowMs);
    return ExternalAuditorOsvView(
      controller: _auditorOsvController,
      nowUtcMs: nowMs,
      section: section.isEmpty ? 'trial_balance' : section,
      rowFocusFor: _auditorOsvRowFocus,
      onGenerate: (p) => _loadAuditorOsv(targetPeriod: p),
      onLoadMore: () => _loadAuditorOsv(loadMore: true),
      onSelectPeriod: () => _loadAuditorOsv(targetPeriod: '2026-12'),
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
      onOpenOsvSection: () {
        setState(() {
          section = 'trial_balance';
          chat?.epoch++;
        });
        _loadAuditorOsv();
      },
    );
  }

  Widget _instanceAdminView() => InstanceAdminPluginsView(
    controller: _instancePluginsController,
    instanceId: widget.instanceId ?? '',
    section: section.isEmpty ? 'system' : section,
    rowFocusFor: _instancePluginRowFocus,
    onReload: () => _loadInstancePlugins(),
    onLoadMore: () => _loadInstancePlugins(loadMore: true),
    onSelectPackage: () => _loadInstancePlugins(),
    onShowCompatibility: (item) {
      final rowNode = _instancePluginRowFocusNodes[item.identityKey];
      unawaited(
        _instancePluginsController
            .showCompatibility(
              widget.instancePluginsSource,
              instanceId: widget.instanceId ?? '',
              orgId: widget.orgId ?? '',
              permissionsVersion: _permissionsVersion,
              item: item,
              onChanged: () {
                if (mounted) setState(() {});
              },
            )
            .then((_) {
              if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
            }),
      );
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    onOpenPluginsSection: () {
      setState(() {
        section = 'plugins';
        chat?.epoch++;
      });
      _loadInstancePlugins();
    },
  );

  Widget _orgAdminView() => OrgAdminPluginsView(
    controller: _orgPluginsController,
    section: section.isEmpty ? 'roles' : section,
    studioView: _orgAdminStudioView(),
    rowFocusFor: _orgPluginRowFocus,
    onReload: () => _loadOrgPlugins(),
    onLoadMore: () => _loadOrgPlugins(loadMore: true),
    onOpenCatalog: () => _loadOrgPlugins(),
    onReviewModule: (item) {
      final rowNode = _orgPluginRowFocusNodes[item.identityKey];
      unawaited(
        _orgPluginsController
            .reviewModule(
              widget.orgPluginsSource,
              orgId: widget.orgId ?? '',
              permissionsVersion: _permissionsVersion,
              item: item,
              onChanged: () {
                if (mounted) setState(() {});
              },
            )
            .then((_) {
              if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
            }),
      );
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    onOpenPluginsSection: () {
      setState(() {
        section = 'plugins';
        chat?.epoch++;
      });
      _loadOrgPlugins();
    },
  );

  FocusNode _monthCloseRowFocus(String key) =>
      _monthCloseRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'mc_row_$key'),
      );

  void _loadMonthCloseReadiness() {
    if (active != 'chief_accountant' || _isProtectedViewClosed) return;
    final p = period.isNotEmpty ? period : '2026-12';
    unawaited(
      _monthCloseController.loadReadiness(
        widget.monthCloseSource,
        orgId: widget.orgId ?? '',
        period: p,
        permissionsVersion: _permissionsVersion,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeMonthCloseDrilldown() {
    final key = _monthCloseController.selectedFindingKey;
    final rowNode = key.isNotEmpty ? _monthCloseRowFocusNodes[key] : null;
    setState(() => _monthCloseController.closeDrilldown());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _restoreFocusNode(rowNode, fallback: contentFocus);
    });
  }

  Widget _monthCloseView({required bool isWide}) => MonthCloseReadinessView(
    isWideOverride: isWide,
    controller: _monthCloseController,
    filterController: _monthCloseFilterController,
    rowFocusFor: _monthCloseRowFocus,
    onCheckReadiness: _loadMonthCloseReadiness,
    onSelectBook: (code, title) {
      setState(() => _monthCloseController.selectBook(code: code, title: title));
      if (_monthCloseController.snapshot != null) {
        _loadMonthCloseReadiness();
      }
    },
    onFilterChanged: (value) => setState(() => _monthCloseController.setFilter(value)),
    onSourceFilterChanged: (value) =>
        setState(() => _monthCloseController.setSourceFilter(value)),
    onOpenFinding: (finding) {
      unawaited(
        _monthCloseController.openDrilldown(
          widget.monthCloseSource,
          orgId: widget.orgId ?? '',
          finding: finding,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onSelectCandidate: (finding, candidateId) {
      unawaited(
        _monthCloseController.openDrilldown(
          widget.monthCloseSource,
          orgId: widget.orgId ?? '',
          finding: finding,
          candidateId: candidateId,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onBackFromDrilldown: _closeMonthCloseDrilldown,
    onExport: (format) {
      unawaited(
        _monthCloseController.exportReport(
          widget.monthCloseSource,
          orgId: widget.orgId ?? '',
          format: format,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onReconcilePending: () {
      unawaited(
        _monthCloseController.reconcilePending(
          widget.monthCloseSource,
          orgId: widget.orgId ?? '',
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  Widget _contentStack({required bool wrapOwnerScroll}) {
    if (!account && _isProtectedViewClosed) {
      return const SizedBox.shrink();
    }
    return IndexedStack(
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
          child: IndexedStack(
            index: section == 'close' ? 1 : 0,
            children: [
              DetailSplitDocWorkbench(
                key: _chiefWorkbenchKey,
                postTarget: postTarget,
                page: pages['chief_accountant']!,
                api: widget.api,
                orgId: widget.orgId,
                orgTitle: orgTitle,
                period: period,
                preferredDocId:
                    _palettePreferredDocId.isNotEmpty ? _palettePreferredDocId : null,
                knownSentIds: _chiefSentIds,
                sessionState: _chiefSession,
                onSentIdAdded: (id) => _chiefSentIds.add(id),
                onSentIdRemoved: (id) => _chiefSentIds.remove(id),
                bookmark: (id) {
                  if (active != 'chief_accountant' || account || _isProtectedViewClosed) return;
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
                active: !account && section != 'close',
              ),
              if (section == 'close')
                SingleChildScrollView(child: _monthCloseView(isWide: wrapOwnerScroll))
              else
                const SizedBox.shrink(),
            ],
          ),
        )
      else
        const SizedBox(),
      if (active == 'org_admin')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _orgAdminView())
            : _orgAdminView()
      else if (active == 'instance_admin')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _instanceAdminView())
            : _instanceAdminView()
      else if (active == 'external_auditor')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _auditorView())
            : _auditorView()
      else if (active == 'warehouse_marketplace')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _warehouseStockView())
            : _warehouseStockView()
      else if (active == 'hr_payroll')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _hrPiiView())
            : _hrPiiView()
      else if (_isBankStatementsSection(section) &&
          (active == 'bank_treasury_operator' || active == 'primary_accountant'))
        wrapOwnerScroll
            ? SingleChildScrollView(child: _bankStatementsView())
            : _bankStatementsView()
      else if (active.isNotEmpty && active != 'chief_accountant' && active != 'owner')
        AfFormRenderer(
          schema: UiSchemaV2.fromValidatedJson(
            ((pages[active]!['screen'] as PersonaJson)['document'] as PersonaJson)['schemaJson'] as PersonaJson,
          ),
        )
      else
        const SizedBox(),
    ],
  );
  }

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
    primaryButtonFocus: _ownerPrimaryFocus,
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

  Widget _contentFocusArea({required bool wrapOwnerScroll}) => ListenableBuilder(
    listenable: contentFocus,
    builder: (context, child) => AfFocusRing(
      key: const ValueKey('shell_content_focus_ring'),
      focused: contentFocus.hasPrimaryFocus,
      child: child!,
    ),
    child: Focus(
      focusNode: contentFocus,
      child: _contentStack(wrapOwnerScroll: wrapOwnerScroll),
    ),
  );

  @override
  Widget build(BuildContext context) {
    if (active.isNotEmpty && _isAssignmentExpired()) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _isAssignmentExpired()) _handleAssignmentExpiry();
      });
    }
    final canHandleBack = _isSwitchConfirmActive ||
        menuOpen ||
        panel.isNotEmpty ||
        (active == 'warehouse_marketplace' &&
            _warehouseStockController.hasMovesOpen &&
            !_isProtectedViewClosed) ||
        (active == 'hr_payroll' &&
            _hrPiiController.hasCardOpen &&
            !_isProtectedViewClosed) ||
        (active == 'chief_accountant' &&
            section == 'close' &&
            _monthCloseController.drilldownStatus != McDrilldownStatus.none &&
            !_isProtectedViewClosed) ||
        (_openedFromPaletteKey.isNotEmpty && !_isProtectedViewClosed);
    return AfAppRoot(
      home: AfPage(
        body: PopScope(
          canPop: !canHandleBack,
          onPopInvokedWithResult: (didPop, _) {
            if (didPop) return;
            if (_isSwitchConfirmActive) {
              if (!_switchSaving && !_switchReconciling) {
                _confirmRoleSwitch(discard: false);
              }
            } else if (menuOpen) {
              _closeMenu();
            } else if (panel.isNotEmpty) {
              _closeTopPanel();
            } else if (active == 'warehouse_marketplace' &&
                _warehouseStockController.hasMovesOpen &&
                !_isProtectedViewClosed) {
              _closeWarehouseMoves();
            } else if (active == 'hr_payroll' &&
                _hrPiiController.hasCardOpen &&
                !_isProtectedViewClosed) {
              _closeHrCard();
            } else if (active == 'chief_accountant' &&
                section == 'close' &&
                _monthCloseController.drilldownStatus != McDrilldownStatus.none &&
                !_isProtectedViewClosed) {
              _closeMonthCloseDrilldown();
            } else if (_openedFromPaletteKey.isNotEmpty && !_isProtectedViewClosed) {
              _returnToGlobalPalette();
            }
          },
          child: SafeArea(
          child: LayoutBuilder(
            builder: (context, constraints) {
              final width = constraints.maxWidth.isFinite ? constraints.maxWidth : MediaQuery.sizeOf(context).width;
              final wide = width >= _kWideBreakpointPx;
              final panelWidth = (width * 0.34).clamp(280.0, 380.0);
              return Focus(
                focusNode: _shellRootFocus,
                autofocus: true,
                onKeyEvent: shortcuts,
                child: wide
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _inertWhen(_isSwitchConfirmActive, _contextBar()),
                          _inertWhen(_isSwitchConfirmActive, _actionBar(true)),
                          if (!account) _pendingRoleSwitchBar(),
                          if (!account) _inertWhen(_isSwitchConfirmActive, _pendingAttemptBar()),
                          if (!account) _inertWhen(_isSwitchConfirmActive, _transientNoticeBar()),
                          if (error.isNotEmpty && !account) _inertWhen(_isSwitchConfirmActive, _errorBanner()),
                          if (!account && busy && active.isEmpty)
                            const AfCard(
                              key: ValueKey('shell_loading_state'),
                              child: Text('Загрузка рабочего места…', softWrap: true),
                            ),
                          _inertWhen(_isSwitchConfirmActive, _allowedWorkspacesCard()),
                          Expanded(
                            child: Row(
                              children: [
                                if (rail.isNotEmpty && !account && !railCollapsed)
                                  _inertWhen(
                                    _isSwitchConfirmActive || _isModalPanel,
                                    SizedBox(
                                      key: const ValueKey('shell_wide_rail'),
                                      width: 200,
                                      child: ListView(children: _navItems(closeOnSelect: false)),
                                    ),
                                  ),
                                Expanded(
                                  child: _inertWhen(
                                    _isSwitchConfirmActive || _isModalPanel,
                                    _contentFocusArea(wrapOwnerScroll: true),
                                  ),
                                ),
                                if (panel.isNotEmpty)
                                  _inertWhen(
                                    _isSwitchConfirmActive,
                                    FocusScope(
                                      node: panelScopeFocus,
                                      autofocus: !_isSwitchConfirmActive,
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
                            _inertWhen(_isSwitchConfirmActive, _contextBar()),
                            _inertWhen(_isSwitchConfirmActive, _actionBar(false)),
                            if (!account) _pendingRoleSwitchBar(),
                            if (!account) _inertWhen(_isSwitchConfirmActive, _pendingAttemptBar()),
                            if (!account) _inertWhen(_isSwitchConfirmActive, _transientNoticeBar()),
                            if (error.isNotEmpty && !account) _inertWhen(_isSwitchConfirmActive, _errorBanner()),
                          if (!account && busy && active.isEmpty)
                            const AfCard(
                              key: ValueKey('shell_loading_state'),
                              child: Text('Загрузка рабочего места…', softWrap: true),
                            ),
                          _inertWhen(_isSwitchConfirmActive, _allowedWorkspacesCard()),
                            if (menuOpen && rail.isNotEmpty && !account)
                              _inertWhen(
                                _isSwitchConfirmActive,
                                FocusScope(
                                  node: menuScopeFocus,
                                  autofocus: !_isSwitchConfirmActive,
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
                              ),
                            if (panel.isNotEmpty)
                              _inertWhen(
                                _isSwitchConfirmActive,
                                FocusScope(
                                  node: panelScopeFocus,
                                  autofocus: !_isSwitchConfirmActive,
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
                              ),
                            _inertWhen(
                              _isSwitchConfirmActive || menuOpen || panel.isNotEmpty,
                              _contentFocusArea(wrapOwnerScroll: false),
                            ),
                          ],
                        ),
                      ),
              );
            },
          ),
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

/// Lifecycle status of the version-bound launch verification step (A14/F15).
enum LaunchStepCheckStatus {
  open,
  checking,
  failed,
  verified,
  staleVersion,
  sourceMissing,
}

/// Non-secret org/role-scoped record proving a specific object version passed verification.
final class LaunchStepVerificationRecord {
  const LaunchStepVerificationRecord({
    required this.orgId,
    required this.role,
    required this.objectId,
    required this.verifiedVersion,
    required this.resultRef,
    this.checkedAtUtcMs,
  });

  static const int currentSchemaVersion = 1;
  static const Set<String> _forbiddenKeys = <String>{
    'token',
    'bearer',
    'bearertoken',
    'accesstoken',
    'refreshtoken',
    'password',
    'secret',
    'authorization',
    'sessionid',
    'cookie',
  };

  final String orgId;
  final String role;
  final String objectId;
  final String verifiedVersion;
  final String resultRef;
  final int? checkedAtUtcMs;

  Map<String, Object?> toJson() => <String, Object?>{
    'schemaVersion': currentSchemaVersion,
    'orgId': orgId.trim(),
    'role': role.trim(),
    'objectId': objectId.trim(),
    'verifiedVersion': verifiedVersion.trim(),
    'resultRef': resultRef.trim(),
    if (checkedAtUtcMs != null) 'checkedAtUtcMs': checkedAtUtcMs,
  };

  static LaunchStepVerificationRecord? tryParse(
    String raw, {
    required String expectedOrgId,
    required String expectedRole,
  }) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<Object?, Object?>) return null;
    for (final key in decoded.keys) {
      if (key is String && _forbiddenKeys.contains(key.toLowerCase())) return null;
    }
    final schemaVersion = decoded['schemaVersion'];
    if (schemaVersion != null && schemaVersion != currentSchemaVersion) return null;
    final rawOrg = decoded['orgId'];
    final rawRole = decoded['role'];
    final rawObj = decoded['objectId'];
    final rawVer = decoded['verifiedVersion'];
    final rawRef = decoded['resultRef'];
    final orgId = rawOrg is String ? rawOrg.trim() : '';
    final role = rawRole is String ? rawRole.trim() : '';
    final objectId = rawObj is String ? rawObj.trim() : '';
    final verifiedVersion = rawVer is String
        ? rawVer.trim()
        : rawVer is int
            ? rawVer.toString()
            : '';
    final resultRef = rawRef is String ? _safeRef(rawRef) : '';
    if (objectId.isEmpty || verifiedVersion.isEmpty || resultRef.isEmpty) return null;
    if (expectedOrgId.trim().isNotEmpty && orgId != expectedOrgId.trim()) return null;
    if (expectedRole.trim().isNotEmpty && role != expectedRole.trim()) return null;
    final rawCheckedAt = decoded['checkedAtUtcMs'];
    final checkedAt = rawCheckedAt is int
        ? rawCheckedAt
        : rawCheckedAt is num
            ? rawCheckedAt.toInt()
            : null;
    return LaunchStepVerificationRecord(
      orgId: orgId,
      role: role,
      objectId: objectId,
      verifiedVersion: verifiedVersion,
      resultRef: resultRef,
      checkedAtUtcMs: checkedAt,
    );
  }
}

/// Result returned by verifying a specific object version.
final class LaunchStepVerificationResult {
  const LaunchStepVerificationResult({
    required this.passed,
    required this.objectId,
    required this.version,
    this.resultRef = '',
    this.message = '',
    this.sourceAvailable = true,
    this.checkedAtUtcMs,
  });

  final bool passed;
  final String objectId;
  final String version;
  final String resultRef;
  final String message;
  final bool sourceAvailable;
  final int? checkedAtUtcMs;
}

/// Provider boundary for reading the current object version, verifying it, and persisting the outcome.
abstract interface class LaunchStepChecklistSource {
  Future<LaunchStepVerificationRecord?> loadSaved({required String orgId, required String role});
  Future<void> saveVerified(LaunchStepVerificationRecord record);
  Future<void> clearSaved({required String orgId, required String role});
  Future<({String objectId, String version, bool sourceAvailable, String label})?> readCurrentObject({
    required String orgId,
    required String role,
  });
  Future<LaunchStepVerificationResult> verifyObjectVersion({
    required String orgId,
    required String role,
    required String objectId,
    required String version,
  });
}

/// Non-secret atomic file store for version-bound launch step verification records.
final class FileLaunchStepChecklistStore {
  const FileLaunchStepChecklistStore(this.directoryPath);

  final String directoryPath;

  String _filePath(String orgId, String role) {
    final orgHex = base64Url.encode(utf8.encode(orgId.trim())).replaceAll('=', '');
    final roleHex = base64Url.encode(utf8.encode(role.trim())).replaceAll('=', '');
    return '$directoryPath/launch-step-$orgHex-$roleHex.json';
  }

  LaunchStepVerificationRecord? load({required String orgId, required String role}) {
    final file = File(_filePath(orgId, role));
    if (!file.existsSync()) return null;
    try {
      return LaunchStepVerificationRecord.tryParse(
        file.readAsStringSync(),
        expectedOrgId: orgId,
        expectedRole: role,
      );
    } on FileSystemException {
      return null;
    }
  }

  void save(LaunchStepVerificationRecord record) {
    final file = File(_filePath(record.orgId, record.role));
    if (!file.parent.existsSync()) file.parent.createSync(recursive: true);
    final tmp = File('${file.path}.tmp');
    tmp.writeAsStringSync(jsonEncode(record.toJson()), flush: true);
    tmp.renameSync(file.path);
  }

  void clear({required String orgId, required String role}) {
    final file = File(_filePath(orgId, role));
    if (file.existsSync()) file.deleteSync();
  }
}

class OnboardingChecklist extends StatelessWidget {
  const OnboardingChecklist(
    this.role,
    this.account,
    this.reviewed, {
    super.key,
    this.hasSource = false,
    this.status = LaunchStepCheckStatus.open,
    this.objectId = '',
    this.objectLabel = '',
    this.currentVersion = '',
    this.savedRecord,
    this.message = '',
    this.busy = false,
    this.openedResultRef = '',
    this.onVerify,
    this.onRefresh,
    this.onOpenResultRef,
  });

  final String role;
  final bool account;
  final bool reviewed;
  final bool hasSource;
  final LaunchStepCheckStatus status;
  final String objectId;
  final String objectLabel;
  final String currentVersion;
  final LaunchStepVerificationRecord? savedRecord;
  final String message;
  final bool busy;
  final String openedResultRef;
  final VoidCallback? onVerify;
  final VoidCallback? onRefresh;
  final ValueChanged<String>? onOpenResultRef;

  @override
  Widget build(BuildContext context) {
    final isVerified = reviewed && status == LaunchStepCheckStatus.verified;
    final needsRecheck =
        status == LaunchStepCheckStatus.failed || status == LaunchStepCheckStatus.staleVersion;
    final displayObject = objectLabel.isNotEmpty ? objectLabel : objectId;
    return AfCard(
      key: const ValueKey('onboarding_checklist_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('Роль · $role'),
          Text('${account ? "✓" : "○"} Открыть карточку'),
          Text(
            '${isVerified ? "✓" : "○"} Проверить документ'
            '${currentVersion.isNotEmpty ? " · версия $currentVersion" : ""}',
            key: const ValueKey('checklist_verify_status'),
          ),
          if (displayObject.isNotEmpty)
            Text('Объект: $displayObject', key: const ValueKey('checklist_object_label')),
          if (!isVerified && !hasSource)
            const Text(
              'Открытие карточки не подтверждает проверку. Источник проверки не подключён.',
              key: ValueKey('checklist_no_source_notice'),
              softWrap: true,
            ),
          if (status == LaunchStepCheckStatus.sourceMissing)
            const Text(
              'Источник отсутствует — отметка успеха снята.',
              key: ValueKey('checklist_source_missing_notice'),
              softWrap: true,
            ),
          if (status == LaunchStepCheckStatus.staleVersion && savedRecord != null)
            Text(
              'Текущая версия $currentVersion не подтверждена проверкой версии ${savedRecord!.verifiedVersion}.',
              key: const ValueKey('checklist_stale_version_notice'),
              softWrap: true,
            ),
          if (savedRecord != null && status != LaunchStepCheckStatus.sourceMissing)
            AfButton(
              key: const ValueKey('checklist_saved_result_link'),
              onPressed: onOpenResultRef == null ? null : () => onOpenResultRef!(savedRecord!.resultRef),
              child: Text(
                status == LaunchStepCheckStatus.verified
                    ? 'Итог проверки версии ${savedRecord!.verifiedVersion}: ${savedRecord!.resultRef}'
                    : 'Предыдущий итог версии ${savedRecord!.verifiedVersion}: ${savedRecord!.resultRef}',
              ),
            ),
          if (openedResultRef.isNotEmpty)
            Text(
              'Открыт сохранённый итог: $openedResultRef',
              key: const ValueKey('checklist_opened_result_ref'),
            ),
          if (message.isNotEmpty)
            Text(message, key: const ValueKey('checklist_message'), softWrap: true),
          if (hasSource) ...[
            Wrap(
              spacing: 8,
              runSpacing: 4,
              children: [
                if (status != LaunchStepCheckStatus.sourceMissing && !isVerified)
                  AfButton(
                    key: const ValueKey('checklist_verify_btn'),
                    onPressed: busy ? null : onVerify,
                    child: Text(needsRecheck ? 'Проверить ещё раз' : 'Проверить версию'),
                  ),
                AfButton(
                  key: const ValueKey('checklist_refresh_btn'),
                  onPressed: busy ? null : onRefresh,
                  child: const Text('Обновить статус'),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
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
    this.sourceVersion,
    this.sourceCurrency = 'RUB',
    this.originalTotalMinor,
    this.originalLineMinor,
    this.proposedLineMinor,
    this.periodClosed = false,
    this.periodLabel = '',
    this.allowedFallbackPeriod = '',
    this.canReverse = true,
    this.initialMode,
    this.initialProposedAmountText,
    this.initialReview = false,
    this.initialRestriction = CorrectionRestrictionKind.none,
    this.initialErrorMessage = '',
    this.initialSupportRef = '',
    this.initialFallbackPeriodHint = '',
    this.initialStaleVersion,
    this.checkSourceState,
    this.onStateChanged,
    this.onRefreshSource,
    this.onEscalate,
    this.onAttemptKeyChanged,
    this.onDraftChanged,
    this.onCancel,
    this.externalSubmitting = false,
    this.externalReconciling = false,
    this.externalResult = '',
    this.onSubmitCorrection,
    this.onReconcileCorrection,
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
  final String? sourceVersion;
  final String sourceCurrency;
  final String? originalTotalMinor;
  final String? originalLineMinor;
  final String? proposedLineMinor;
  final bool periodClosed;
  final String periodLabel;
  final String allowedFallbackPeriod;
  final bool canReverse;
  final CorrectionReversalMode? initialMode;
  final String? initialProposedAmountText;
  final bool initialReview;
  final CorrectionRestrictionKind initialRestriction;
  final String initialErrorMessage;
  final String initialSupportRef;
  final String initialFallbackPeriodHint;
  final String? initialStaleVersion;
  final CorrectionSourceChecker? checkSourceState;
  final ValueChanged<CorrectionDraftState>? onStateChanged;
  final VoidCallback? onRefreshSource;
  final ValueChanged<String>? onEscalate;
  final ValueChanged<String>? onAttemptKeyChanged;
  final void Function(String entry, String date, String reason)? onDraftChanged;
  final VoidCallback? onCancel;
  final bool externalSubmitting;
  final bool externalReconciling;
  final String externalResult;
  final Future<void> Function({
    required String entryId,
    required String occurredOn,
    required String reasonText,
    required String attemptKey,
    required String goal,
    required String fallbackPeriod,
    required String periodLabel,
  })? onSubmitCorrection;
  final Future<void> Function({
    required String entryId,
    required String goal,
  })? onReconcileCorrection;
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
  late final TextEditingController _amountCtrl;
  String entry = '', date = '', reason = '', result = '', key = '';
  String _proposedAmountText = '';
  String _errorMessage = '';
  String _supportRef = '';
  String _fallbackPeriodHint = '';
  String? _staleVersion;
  CorrectionReversalMode _mode = CorrectionReversalMode.full;
  CorrectionRestrictionKind _restriction = CorrectionRestrictionKind.none;
  bool _review = false;
  bool busy = false;
  bool reconciling = false;
  _LastActionState? _localAction;

  _LastActionState? get _currentAction => widget._lastAction ?? _localAction;

  bool get _hasUncertainAttempt =>
      _currentAction?.status == _ActionStatus.uncertain ||
      _currentAction?.status == _ActionStatus.pending;

  bool get _effectiveBusy => busy || widget.externalSubmitting;
  bool get _effectiveReconciling => reconciling || widget.externalReconciling;

  String get _currency =>
      _kIsoCurrencyRe.hasMatch(widget.sourceCurrency) ? widget.sourceCurrency : 'RUB';

  BigInt? get _totalBefore => _parseCanonicalMinor(widget.originalTotalMinor);
  BigInt? get _lineBefore => _parseCanonicalMinor(widget.originalLineMinor);
  bool get _hasComparison => _totalBefore != null || _lineBefore != null;
  bool get _usesTwoStep =>
      _hasComparison ||
      widget.checkSourceState != null ||
      !widget.canReverse ||
      widget.periodClosed;

  BigInt? get _parsedLineAfter {
    if (_mode == CorrectionReversalMode.full) return BigInt.zero;
    final before = _lineBefore;
    if (before == null) return null;
    if (_proposedAmountText.trim().isEmpty) {
      return _parseCanonicalMinor(widget.proposedLineMinor);
    }
    return _parseMinorUserInput(_proposedAmountText, _currency);
  }

  BigInt? get _deltaMinor {
    if (_mode == CorrectionReversalMode.full) {
      return _totalBefore != null
          ? -_totalBefore!
          : (_lineBefore != null ? -_lineBefore! : null);
    }
    final before = _lineBefore;
    final after = _parsedLineAfter;
    if (before == null || after == null) return null;
    return after - before;
  }

  BigInt? get _totalAfter {
    final total = _totalBefore;
    if (total == null) return null;
    if (_mode == CorrectionReversalMode.full) return BigInt.zero;
    final delta = _deltaMinor;
    if (delta == null) return null;
    return total + delta;
  }

  String get _amountError {
    if (_mode != CorrectionReversalMode.partial || _lineBefore == null) return '';
    final after = _parsedLineAfter;
    if (after == null) return 'Укажите корректную сумму исправления.';
    if (after.isNegative) return 'Сумма не может быть отрицательной.';
    return '';
  }

  bool get _effectiveForbidden =>
      !widget.canReverse || _restriction == CorrectionRestrictionKind.forbidden;

  bool get _effectivePeriodClosed =>
      widget.periodClosed || _restriction == CorrectionRestrictionKind.periodClosed;

  bool get _effectiveStale => _restriction == CorrectionRestrictionKind.staleVersion;

  @override
  void initState() {
    super.initState();
    entry = widget.initialEntry;
    date = widget.initialDate;
    reason = widget.initialReason;
    _mode = widget.initialMode ??
        ((widget.originalLineMinor != null || widget.proposedLineMinor != null)
            ? CorrectionReversalMode.partial
            : CorrectionReversalMode.full);
    final seedMinor =
        _parseCanonicalMinor(widget.proposedLineMinor) ?? _parseCanonicalMinor(widget.originalLineMinor);
    _proposedAmountText = widget.initialProposedAmountText ??
        (seedMinor != null ? _formatMinorForInput(seedMinor, _currency) : '');
    _review = widget.initialReview;
    _restriction = widget.initialRestriction;
    _errorMessage = widget.initialErrorMessage;
    _supportRef = widget.initialSupportRef;
    _fallbackPeriodHint = widget.initialFallbackPeriodHint.isNotEmpty
        ? widget.initialFallbackPeriodHint
        : widget.allowedFallbackPeriod;
    _staleVersion = widget.initialStaleVersion;
    _entryCtrl = TextEditingController(text: entry);
    _dateCtrl = TextEditingController(text: date);
    _reasonCtrl = TextEditingController(text: reason);
    _amountCtrl = TextEditingController(text: _proposedAmountText);
    final prior = widget._lastAction;
    if (prior != null &&
        (prior.status == _ActionStatus.pending || prior.status == _ActionStatus.uncertain)) {
      key = prior.attemptKey;
    } else if (widget.initialAttemptKey.isNotEmpty) {
      key = widget.initialAttemptKey;
    }
    if (widget.externalResult.isNotEmpty) {
      result = widget.externalResult;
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
    if (widget.externalResult != oldWidget.externalResult && widget.externalResult.isNotEmpty) {
      result = widget.externalResult;
    }
    if (widget.initialRestriction != oldWidget.initialRestriction) {
      _restriction = widget.initialRestriction;
    }
    if (widget.initialErrorMessage != oldWidget.initialErrorMessage) {
      _errorMessage = widget.initialErrorMessage;
    }
    if (widget.initialSupportRef != oldWidget.initialSupportRef) {
      _supportRef = widget.initialSupportRef;
    }
    if (widget.initialEntry != oldWidget.initialEntry && widget.initialEntry.isEmpty && prior?.status == _ActionStatus.committed) {
      entry = '';
      date = '';
      reason = '';
      _entryCtrl.text = '';
      _dateCtrl.text = '';
      _reasonCtrl.text = '';
      _review = false;
    }
    if ((widget.proposedLineMinor != oldWidget.proposedLineMinor ||
            widget.originalLineMinor != oldWidget.originalLineMinor ||
            widget.sourceCurrency != oldWidget.sourceCurrency) &&
        !_review &&
        !_hasUncertainAttempt) {
      final seedMinor = _parseCanonicalMinor(widget.proposedLineMinor) ??
          _parseCanonicalMinor(widget.originalLineMinor);
      if (seedMinor != null) {
        final formatted = _formatMinorForInput(seedMinor, _currency);
        _proposedAmountText = formatted;
        _amountCtrl.text = formatted;
      }
    }
    if (widget.allowedFallbackPeriod != oldWidget.allowedFallbackPeriod &&
        _fallbackPeriodHint.isEmpty) {
      _fallbackPeriodHint = widget.allowedFallbackPeriod;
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
    _amountCtrl.dispose();
    super.dispose();
  }

  void _emitState() {
    widget.onStateChanged?.call(
      CorrectionDraftState(
        entry: entry,
        date: date,
        reason: reason,
        mode: _mode,
        proposedAmountText: _proposedAmountText,
        review: _review,
        restriction: _restriction,
        errorMessage: _errorMessage,
        supportRef: _supportRef,
        fallbackPeriodHint: _fallbackPeriodHint,
        staleVersion: _staleVersion,
      ),
    );
  }

  void _notifyDraft() {
    widget.onDraftChanged?.call(entry, date, reason);
    _emitState();
  }

  void _setAction(_LastActionState? next) {
    _localAction = next;
    widget._onActionChanged?.call(next);
  }

  void _setRestriction(
    CorrectionRestrictionKind kind,
    String message, {
    String supportRef = '',
    String? fallbackPeriod,
    String? staleVersion,
  }) {
    _restriction = kind;
    _errorMessage = message;
    _supportRef = _safeRef(supportRef);
    if (fallbackPeriod != null) _fallbackPeriodHint = fallbackPeriod;
    _staleVersion = staleVersion;
    _emitState();
  }

  void _clearRestriction({bool allowFromHardProp = false}) {
    if (_hasUncertainAttempt) return;
    if (!allowFromHardProp &&
        (_restriction == CorrectionRestrictionKind.staleVersion ||
            (_restriction == CorrectionRestrictionKind.forbidden && !widget.canReverse) ||
            (_restriction == CorrectionRestrictionKind.periodClosed && widget.periodClosed))) {
      return;
    }
    _restriction = CorrectionRestrictionKind.none;
    _errorMessage = '';
    _supportRef = '';
    _staleVersion = null;
    _emitState();
  }

  void _selectMode(CorrectionReversalMode next) {
    if (_review || busy || reconciling || _hasUncertainAttempt) return;
    setState(() {
      _mode = next;
      _clearRestriction();
    });
  }

  void _resetForRecompare() {
    setState(() {
      _review = false;
      _setKey('');
      _restriction = CorrectionRestrictionKind.none;
      _errorMessage = '';
      _supportRef = '';
      _staleVersion = null;
      _emitState();
    });
    widget.onRefreshSource?.call();
  }

  Future<bool> _runPreCheck() async {
    if (!widget.canReverse) {
      setState(() {
        _review = false;
        _setKey('');
        _setRestriction(
          CorrectionRestrictionKind.forbidden,
          'Полномочия на исправление отозваны. Передайте решение руководителю.',
        );
      });
      return false;
    }
    if (widget.periodClosed) {
      setState(() {
        _review = false;
        _setKey('');
        _setRestriction(
          CorrectionRestrictionKind.periodClosed,
          widget.periodLabel.isNotEmpty
              ? 'Период ${widget.periodLabel} закрыт для исправления.'
              : 'Период закрыт для исправления.',
          fallbackPeriod: widget.allowedFallbackPeriod,
        );
      });
      return false;
    }
    final checker = widget.checkSourceState;
    if (checker != null) {
      final check = await checker(entry.trim(), widget.sourceVersion);
      if (!mounted) return false;
      switch (check.status) {
        case _CorrectionCheckStatus.ok:
          return true;
        case _CorrectionCheckStatus.forbidden:
          setState(() {
            _review = false;
            _setKey('');
            _setRestriction(
              CorrectionRestrictionKind.forbidden,
              check.reason.isNotEmpty
                  ? check.reason
                  : 'Полномочия на исправление отозваны.',
              supportRef: check.requestId,
            );
          });
          return false;
        case _CorrectionCheckStatus.periodClosed:
          setState(() {
            _review = false;
            _setKey('');
            _setRestriction(
              CorrectionRestrictionKind.periodClosed,
              check.periodLabel.isNotEmpty
                  ? 'Период ${check.periodLabel} закрыт для исправления.'
                  : 'Период закрыт для исправления.',
              supportRef: check.requestId,
              fallbackPeriod: check.allowedFallbackPeriod.isNotEmpty
                  ? check.allowedFallbackPeriod
                  : widget.allowedFallbackPeriod,
            );
          });
          return false;
        case _CorrectionCheckStatus.staleVersion:
          setState(() {
            _review = false;
            _setKey('');
            _setRestriction(
              CorrectionRestrictionKind.staleVersion,
              check.currentVersion != null
                  ? 'Версия исходной группы изменилась (актуальная: ${check.currentVersion}). Сравните данные заново.'
                  : 'Версия исходной группы изменилась. Сравните актуальные данные заново.',
              supportRef: check.requestId,
              staleVersion: check.currentVersion,
            );
          });
          return false;
      }
    }
    return true;
  }

  Future<void> correct() async {
    if (busy ||
        reconciling ||
        _hasUncertainAttempt ||
        _effectiveForbidden ||
        _effectivePeriodClosed ||
        _effectiveStale) {
      return;
    }
    if (widget.org == null || widget.org!.isEmpty) {
      setState(() => result = 'Компания не выбрана — исправление недоступно.');
      return;
    }
    if (_usesTwoStep) {
      if (reason.trim().isEmpty) {
        setState(() {
          _setRestriction(CorrectionRestrictionKind.validation, 'Укажите причину исправления.');
        });
        return;
      }
      if (_amountError.isNotEmpty) {
        setState(() {
          _setRestriction(CorrectionRestrictionKind.validation, _amountError);
        });
        return;
      }
      if (!_review) {
        setState(() {
          busy = true;
          _clearRestriction();
        });
        try {
          final ok = await _runPreCheck();
          if (!mounted || !ok) return;
          setState(() {
            if (key.isEmpty) _setKey(operationId());
            _review = true;
            _emitState();
          });
        } catch (e) {
          if (!mounted) return;
          _handleSubmitError(e, isPreCheck: true);
        } finally {
          if (mounted) setState(() => busy = false);
        }
        return;
      }
      setState(() {
        busy = true;
        _clearRestriction();
      });
      try {
        final ok = await _runPreCheck();
        if (!mounted) return;
        if (!ok) {
          setState(() => busy = false);
          return;
        }
      } catch (e) {
        if (!mounted) return;
        _handleSubmitError(e, isPreCheck: true);
        setState(() => busy = false);
        return;
      }
    }
    if (key.isEmpty) _setKey(operationId());
    final attemptKey = key;
    if (widget.onSubmitCorrection != null) {
      await widget.onSubmitCorrection!(
        entryId: entry,
        occurredOn: date,
        reasonText: reason,
        attemptKey: attemptKey,
        goal: _goal,
        fallbackPeriod: widget.allowedFallbackPeriod,
        periodLabel: widget.periodLabel,
      );
      return;
    }
    setState(() {
      busy = true;
      result = 'Проверяем результат · $attemptKey';
      _setAction(_LastActionState(goal: _goal, status: _ActionStatus.pending, attemptKey: attemptKey));
    });
    try {
      // Strictly match ReverseCommand (deny_unknown_fields on backend).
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
          _setRestriction(
            CorrectionRestrictionKind.uncertain,
            'Неполная квитанция. Сверьте результат без повтора.',
          );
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
        _review = false;
        _restriction = CorrectionRestrictionKind.none;
        _errorMessage = '';
        _supportRef = '';
        _staleVersion = null;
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
      _handleSubmitError(e, attemptKey: attemptKey);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void _handleSubmitError(Object e, {String attemptKey = '', bool isPreCheck = false}) {
    final code = _safeCode(e);
    final ref = _safeSupportRef(e);
    final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
    if (!isPreCheck && _isNetworkFailure(e)) {
      setState(() {
        result =
            'Проверяем результат · $attemptKey$refSuffix. '
            'Ответ оборван — повторная отправка не выполнялась.';
        _setRestriction(
          CorrectionRestrictionKind.uncertain,
          'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.',
          supportRef: ref,
        );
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
      return;
    }
    final status = e is ProblemDetails ? e.status : 0;
    final lowerCode = code.toLowerCase();
    CorrectionRestrictionKind nextKind = CorrectionRestrictionKind.validation;
    String nextMsg = '';
    String? fallback;
    if (_isAuthFailure(e)) {
      nextKind = CorrectionRestrictionKind.forbidden;
      nextMsg = 'Полномочия на исправление отозваны. Передайте решение руководителю.';
    } else if (lowerCode.contains('period')) {
      nextKind = CorrectionRestrictionKind.periodClosed;
      fallback = widget.allowedFallbackPeriod;
      nextMsg = widget.periodLabel.isNotEmpty
          ? 'Период ${widget.periodLabel} закрыт для исправления.'
          : 'Период закрыт для исправления.';
    } else if (status == 409 ||
        lowerCode.contains('stale') ||
        lowerCode.contains('version') ||
        lowerCode.contains('conflict')) {
      nextKind = CorrectionRestrictionKind.staleVersion;
      nextMsg = 'Обнаружена более новая версия или конкурирующее сторно. Сравните заново.';
    } else if (isPreCheck) {
      nextKind = CorrectionRestrictionKind.validation;
      nextMsg = 'Не удалось проверить состояние записи. Повторите проверку.';
    }
    setState(() {
      _review = false;
      _setKey('');
      result = code.isNotEmpty
          ? 'Отклонено · $code$refSuffix. Проверьте права или период.'
          : 'Проверьте период или обратитесь к главному бухгалтеру$refSuffix';
      if (nextMsg.isNotEmpty) {
        _setRestriction(nextKind, nextMsg, supportRef: ref, fallbackPeriod: fallback);
      } else {
        _emitState();
      }
      if (!isPreCheck) {
        _setAction(
          _LastActionState(
            goal: _goal,
            status: _ActionStatus.rejected,
            attemptKey: attemptKey,
            errorCode: code,
            supportRef: ref,
          ),
        );
      }
    });
  }

  Future<void> reconcile() async {
    final current = _currentAction;
    if (_effectiveReconciling ||
        _effectiveBusy ||
        current == null ||
        (current.status != _ActionStatus.uncertain && current.status != _ActionStatus.pending)) {
      return;
    }
    if (widget.onReconcileCorrection != null) {
      await widget.onReconcileCorrection!(entryId: entry, goal: _goal);
      return;
    }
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
          _review = false;
          _restriction = CorrectionRestrictionKind.none;
          _errorMessage = '';
          _supportRef = '';
          _staleVersion = null;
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
    final locked = _effectiveBusy || _effectiveReconciling || _hasUncertainAttempt;
    final fieldsLocked = locked || _review;
    final lineBefore = _lineBefore;
    final lineAfter = _parsedLineAfter;
    final totalBefore = _totalBefore;
    final totalAfter = _totalAfter;
    final delta = _deltaMinor;
    final canPressSubmit =
        !locked &&
        !_effectiveForbidden &&
        !_effectivePeriodClosed &&
        !_effectiveStale &&
        entry.isNotEmpty &&
        date.isNotEmpty &&
        reason.isNotEmpty &&
        (!_usesTwoStep || _amountError.isEmpty);
    final submitLabel = _usesTwoStep
        ? (_review ? 'Подтвердить сторно' : 'Проверить')
        : 'Создать сторно';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('Исправить документ'),
        if (_hasComparison)
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('correction_mode_partial'),
                primary: _mode == CorrectionReversalMode.partial,
                onPressed: fieldsLocked ? null : () => _selectMode(CorrectionReversalMode.partial),
                child: const Text('Частичное исправление'),
              ),
              AfButton(
                key: const ValueKey('correction_mode_full'),
                primary: _mode == CorrectionReversalMode.full,
                onPressed: fieldsLocked ? null : () => _selectMode(CorrectionReversalMode.full),
                child: const Text('Полное сторно'),
              ),
            ],
          ),
        AfTextField(
          controller: _entryCtrl,
          enabled: !fieldsLocked,
          label: 'Было · номер записи',
          onChanged: (v) => setState(() {
            entry = v;
            if (!_hasUncertainAttempt) _setKey('');
            _notifyDraft();
          }),
        ),
        AfTextField(
          controller: _dateCtrl,
          enabled: !fieldsLocked,
          label: 'Дата исправления',
          onChanged: (v) => setState(() {
            date = v;
            if (!_hasUncertainAttempt) _setKey('');
            if (_restriction == CorrectionRestrictionKind.periodClosed && !widget.periodClosed) {
              _clearRestriction(allowFromHardProp: true);
            }
            _notifyDraft();
          }),
        ),
        AfTextField(
          controller: _reasonCtrl,
          enabled: !fieldsLocked,
          label: 'Причина',
          onChanged: (v) => setState(() {
            reason = v;
            if (!_hasUncertainAttempt) _setKey('');
            if (_restriction == CorrectionRestrictionKind.validation) {
              _clearRestriction(allowFromHardProp: true);
            }
            _notifyDraft();
          }),
        ),
        if (_hasComparison && _mode == CorrectionReversalMode.partial && lineBefore != null)
          AfTextField(
            key: const ValueKey('correction_amount_field'),
            controller: _amountCtrl,
            enabled: !fieldsLocked,
            label: 'Новая сумма позиции ($_currency)',
            onChanged: (v) => setState(() {
              _proposedAmountText = v;
              if (!_hasUncertainAttempt) _setKey('');
              if (_restriction == CorrectionRestrictionKind.validation) {
                _clearRestriction(allowFromHardProp: true);
              }
              _emitState();
            }),
          ),
        AfCard(
          key: const ValueKey('correction_diff_preview'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                'Было · ${entry.isEmpty ? 'запись не указана' : entry}'
                '${widget.sourceVersion != null ? ' · версия ${widget.sourceVersion}' : ''}',
                softWrap: true,
              ),
              if (_hasComparison &&
                  _mode == CorrectionReversalMode.partial &&
                  lineBefore != null &&
                  lineAfter != null)
                Text(
                  'Позиция: ${formatMoneyMinor(lineBefore.toString(), _currency)} → '
                  '${formatMoneyMinor(lineAfter.toString(), _currency)}',
                  key: const ValueKey('correction_line_diff'),
                  softWrap: true,
                ),
              if (_hasComparison && totalBefore != null && totalAfter != null)
                Text(
                  'Итого: ${formatMoneyMinor(totalBefore.toString(), _currency)} → '
                  '${formatMoneyMinor(totalAfter.toString(), _currency)}',
                  key: const ValueKey('correction_total_diff'),
                  softWrap: true,
                ),
              if (_hasComparison && delta != null)
                Text(
                  _mode == CorrectionReversalMode.full
                      ? 'Объём полного сторно: '
                          '${formatMoneyMinor((totalBefore ?? lineBefore ?? BigInt.zero).toString(), _currency)} '
                          '(${formatMoneyMinor(delta.toString(), _currency)})'
                      : 'Разница: ${formatMoneyMinor(delta.toString(), _currency)}',
                  key: const ValueKey('correction_delta_preview'),
                  softWrap: true,
                ),
              Text('Станет · обратная запись за $date. Исходная запись сохранится.', softWrap: true),
            ],
          ),
        ),
        if (_errorMessage.isNotEmpty && _restriction != CorrectionRestrictionKind.uncertain)
          Semantics(
            liveRegion: true,
            child: AfCard(
              key: const ValueKey('correction_restriction_alert'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    '$_errorMessage${_supportRef.isNotEmpty ? ' · Код обращения · $_supportRef' : ''}',
                    softWrap: true,
                  ),
                  if (_effectivePeriodClosed && _fallbackPeriodHint.isNotEmpty)
                    Text(
                      'Разрешённый открытый период: $_fallbackPeriodHint',
                      key: const ValueKey('correction_fallback_period'),
                      softWrap: true,
                    ),
                ],
              ),
            ),
          ),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            if (!_effectiveForbidden && !_effectivePeriodClosed && !_effectiveStale)
              AfButton(
                key: const ValueKey('correction_submit_btn'),
                onPressed: canPressSubmit ? correct : null,
                child: Text(submitLabel),
              ),
            if (_effectiveStale)
              AfButton(
                key: const ValueKey('correction_recompare_btn'),
                onPressed: locked ? null : _resetForRecompare,
                child: const Text('Сравнить заново'),
              ),
            if (_effectiveForbidden)
              AfButton(
                key: const ValueKey('correction_escalate_btn'),
                onPressed: () => widget.onEscalate?.call('authority_revoked'),
                child: const Text('Передать решение'),
              ),
            if (_effectivePeriodClosed)
              AfButton(
                key: const ValueKey('correction_escalate_period_btn'),
                onPressed: () => widget.onEscalate?.call('period_closed'),
                child: const Text('Передать решение по периоду'),
              ),
            if (widget.onCancel != null)
              AfButton(
                key: const ValueKey('correction_cancel_btn'),
                onPressed: widget.onCancel,
                child: const Text('Отменить'),
              ),
          ],
        ),
        if (current != null &&
            (current.status == _ActionStatus.uncertain ||
                (current.status == _ActionStatus.pending && !_effectiveBusy)))
          AfButton(
            key: const ValueKey('correction_reconcile_btn'),
            onPressed: _effectiveReconciling ? null : reconcile,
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
