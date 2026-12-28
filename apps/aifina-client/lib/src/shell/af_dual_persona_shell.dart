import 'dart:async';
import 'dart:convert';
import 'dart:io' show File, FileSystemException, IOException;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:ulid/ulid.dart';

import '../ai_chat/chat_drawer.dart';
import '../bank/bank_draft_action_controller.dart';
import '../bank/bank_draft_action_view.dart';
import '../bank/bank_history_controller.dart';
import '../bank/bank_history_http_source.dart';
import '../bank/bank_history_view.dart';
import '../bank/bank_settlement_controller.dart';
import '../bank/bank_payment_requests_view.dart';
import '../bank/bank_settlement_view.dart';
import '../bank/bank_statement_import_controller.dart';
import '../bank/bank_statement_import_view.dart';
import '../bank/batch_posting_controller.dart';
import '../bank/batch_posting_view.dart';
import '../bank/budget_plan_fact_controller.dart';
import '../bank/budget_plan_fact_http_source.dart';
import '../bank/budget_plan_fact_view.dart';
import '../bank/bulk_decision_controller.dart';
import '../bank/bulk_decision_view.dart';
import '../bank/payment_order_handoff_controller.dart';
import '../bank/payment_order_handoff_view.dart';
import '../bank/treasury_calendar_day_view.dart';
import '../docs/af_ocr_match_panel.dart';
import '../docs/edo_history_controller.dart';
import '../docs/edo_history_http_source.dart';
import '../docs/edo_history_view.dart';
import '../docs/ocr_review_controller.dart';
import '../docs/ocr_review_sources.dart';
import '../docs/ukep_signing_controller.dart';
import '../docs/ukep_signing_http_source.dart';
import '../docs/ukep_signing_view.dart';
import '../holding/holding_consolidation_controller.dart';
import '../holding/holding_consolidation_models.dart';
import '../holding/holding_consolidation_sources.dart';
import '../holding/holding_consolidation_view.dart';
import '../analytics/af_logistics_variance_panel.dart';
import '../cockpit/af_calendar_deferral_panel.dart';
import '../cockpit/af_owner_cockpit_view.dart';
import '../cockpit/af_tax_deadline_panel.dart';
import '../cockpit/calendar_deferral_controller.dart';
import '../ledger/af_journal_entry_chain_view.dart';
import '../extensions/af_webview_sep1865_slot.dart';
import '../webview/af_webview_slot.dart';
import '../grid/grid_edit_session.dart';
import '../treasury/af_payment_approval_panel.dart';
import '../treasury/live_payment_approval_transport.dart';
import '../treasury/payment_approval_controller.dart';
import '../ui_schema/af_form_renderer.dart';
import '../routes/migration_wizard_slot.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../workbench/queue_helpers.dart';
import '../transport/aifina_transport.dart';
import 'extension_command_registry.dart';
import 'external_auditor_docs_view.dart';
import 'external_auditor_history_view.dart';
import 'external_auditor_osv_view.dart';
import 'external_auditor_registers_view.dart';
import 'global_palette_search.dart';
import 'instance_admin_licensing_view.dart';
import 'instance_admin_plugins_view.dart';
import 'instance_admin_roles_view.dart';
import 'instance_admin_system_view.dart';
import 'org_admin_plugins_view.dart';
import 'org_admin_roles_view.dart';
import 'org_admin_settings_view.dart';
import 'org_admin_studio_view.dart';
import 'org_archive_controller.dart';
import 'org_archive_http_source.dart';
import 'org_archive_view.dart';
import 'partner_handover_controller.dart';
import 'partner_handover_http_source.dart';
import 'partner_handover_view.dart';
import 'owner_navigation.dart';
import 'assets_stock_explain_view.dart';
import 'role_views_http_sources.dart';
import 'warehouse_sellers_view.dart';
import 'warehouse_stock_view.dart';
import 'warehouse_stocktake_view.dart';
import 'hr_orders_view.dart';
import 'hr_timesheets_controller.dart';
import 'hr_timesheets_view.dart';
import 'hr_payroll_runs_controller.dart';
import 'hr_payroll_runs_view.dart';
import 'hr_pii_cards_view.dart';
import 'cfo_mgmt_pnl_controller.dart';
import 'cfo_mgmt_pnl_view.dart';
import 'cfo_what_if_controller.dart';
import 'cfo_what_if_view.dart';
import 'primary_recon_view.dart';
import 'month_close_consent_controller.dart';
import 'month_close_consent_view.dart';
import 'month_close_decision_controller.dart';
import 'month_close_decision_view.dart';
import 'month_close_readiness_controller.dart';
import 'month_close_readiness_view.dart';
import 'primary_parties_view.dart';
import 'rule_update_impact_controller.dart';
import 'rule_update_impact_http_source.dart';
import 'rule_update_impact_view.dart';
import 'tax_return_export_controller.dart';
import 'tax_return_export_http_source.dart';
import 'tax_return_export_view.dart';
import 'tax_return_filing_controller.dart';
import 'tax_return_filing_http_source.dart';
import 'tax_return_filing_models.dart';
import 'tax_return_filing_view.dart';
import 'tax_return_submit_controller.dart';
import 'tax_return_submit_view.dart';
import 'tax_return_receipts_controller.dart';
import 'tax_return_receipts_http_source.dart';
import 'tax_return_receipts_view.dart';
import 'offline_help_catalog.dart';
import 'saved_target_resolver.dart';
import 'support_code_recovery_view.dart';
import 'finbridge_reconciliation_controller.dart';
import 'finbridge_reconciliation_view.dart';

const _kSectionLabels = <String, String>{
  'cockpit': 'Обзор',
  'cash': 'Деньги',
  'taxes': 'Налоги',
  'pnl': 'Прибыль',
  'approvals': 'Согласования',
  'ledger': 'Учёт',
  'primary_docs': 'Документы',
  'parties': 'Контрагенты',
  'ocr_review': 'Распознавание и совпадение',
  'edo': 'Электронные документы',
  'statements': 'Выписки',
  'bank_statements': 'Выписки',
  'treasury': 'Казначейство',
  'payment_drafts': 'Передача поручений',
  'requests': 'Заявки на платёж',
  'calendar': 'Календарь',
  'bdds': 'БДДС',
  'consolidation': 'Группа компаний',
  'assets_stock': 'Активы и склад',
  'close': 'Закрытие месяца',
  'exchange': 'Обмен',
  'finbridge_recon': 'Сверка с Billium',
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
  'hr_orders': 'Кадровые документы',
  'timesheets': 'Табели',
  'payroll_runs': 'Расчёт зарплаты',
  'pii_cards': 'Сотрудники',
};

String _sectionLabel(String key, {String role = ''}) {
  if (role == 'org_admin' && key == 'roles') return 'Сотрудники и доступ';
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

/// Public sanitized problem code helper reused by pre-menu launch views.
String safeProblemCode(Object failure) => _safeCode(failure);

/// Public sanitized support reference (`traceId`) helper reused by pre-menu launch views.
String safeSupportRef(Object failure) => _safeSupportRef(failure);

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

/// Treats network drops, timeouts, and malformed 2xx/0/408/429/5xx write responses
/// (such as HTTP 200 invalid JSON) as unknown outcomes that must keep the attempt key.
bool _isUnknownOutcomeFailure(Object failure) {
  if (_isNetworkFailure(failure)) return true;
  if (failure is FormatException) return true;
  if (failure is ProblemDetails &&
      !_isAuthFailure(failure) &&
      failure.code == 'aifina.client.invalid_response') {
    return (failure.status >= 200 && failure.status < 300) ||
        failure.status == 0 ||
        failure.status == 408 ||
        failure.status == 429 ||
        failure.status >= 500;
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
    this.partialEmissions,
    this.buildPartialPayload,
    this.checkSourceState,
    this.onRefreshSource,
    this.onRefreshSourceAsync,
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
  final List<PersonaJson>? partialEmissions;
  final List<PersonaJson>? Function(String deltaMinor, String currency)? buildPartialPayload;
  final CorrectionSourceChecker? checkSourceState;
  final VoidCallback? onRefreshSource;
  final Future<bool> Function()? onRefreshSourceAsync;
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
    this.linuxBwrapSandboxAvailable = false,
    this.orgPluginsSource,
    this.orgRolesSource,
    this.orgStudioSource,
    this.orgSettingsSource,
    this.orgArchiveSource,
    this.orgArchiveTaskStore,
    this.orgArchiveServiceTerminated = false,
    this.orgArchiveSupportChannel = '',
    this.partnerHandoverSource,
    this.partnerHandoverAttemptStore,
    this.partnerHandoverSupportChannel = '',
    this.instanceId,
    this.instancePluginsSource,
    this.instanceRolesSource,
    this.instanceLicensingSource,
    this.instanceSystemSource,
    this.auditorOsvSource,
    this.auditorDocsSource,
    this.auditorRegistersSource,
    this.auditorHistorySource,
    this.warehouseStockSource,
    this.warehouseSellersSource,
    this.warehouseStocktakeSource,
    this.warehouseCanRecordStocktake,
    this.warehouseCanApproveStocktake,
    this.assetsStockSource,
    this.hrOrdersSource,
    this.hrTimesheetsSource,
    this.hrPayrollRunsSource,
    this.hrPiiSource,
    this.cfoMgmtPnlSource,
    this.cfoWhatIfSource,
    this.primaryReconSource,
    this.monthCloseSource,
    this.monthCloseConsentSource,
    this.monthCloseDecisionSource,
    this.monthCloseClientVersion = kMcClientVersion,
    this.monthCloseActorId = '',
    this.allowMonthCloseWrite = true,
    this.monthCloseCanAckOverride,
    this.monthCloseCanRunOverride,
    this.taxReturnExportSource,
    this.taxArchiveDocumentId,
    this.taxReturnFilingSource,
    this.taxReturnSigner,
    this.taxReturnSubmitSource,
    this.taxReturnReceiptsSource,
    this.taxReturnHumanProofProvider,
    this.taxReturnClientVersion = '1.0',
    this.taxReturnActorKind = 'human',
    this.taxReturnIsAssistant = false,
    this.ruleUpdateImpactSource,
    this.ruleUpdatePackCode = '',
    this.ruleUpdatePreviewFilters,
    this.ruleUpdateSignedBundle,
    this.finBridgeSource,
    this.bankStatementsSource,
    this.bankFilePicker,
    this.onBankRequestAccess,
    this.bankAllowNewSubmission = true,
    this.ownerShowBreakdown = true,
    this.onOwnerOpenBasis,
    this.onOwnerRequestAccess,
    this.bankHistorySource,
    this.bankHistorySnapshotStore,
    this.bankAllowHistoryEditing = true,
    this.bankShowHistoryInitially = false,
    this.bulkDecisionSource,
    this.bankBulkDecisionSnapshotStore,
    this.bankBulkDecisionCanDecide,
    this.bankBulkDecisionCanQueue,
    this.bankShowProposalsInitially = false,
    this.batchPostingSource,
    this.bankBatchPostingCanPost,
    this.bankBatchPostingEnabled = true,
    this.bankClientVersion = '1.0',
    this.bankShowPostingInitially = false,
    this.onOpenPostingGroup,
    this.onOpenMoneyMovements,
    this.bankDraftSource,
    this.bankAllowDraftCreation = true,
    this.bankCanCreateDraft = true,
    this.onOpenDraftDocument,
    this.bankSettlementSource,
    this.bankAllowSettlementMatching = true,
    this.bankCanSettleDebit = true,
    this.onOpenTreasuryCalendar,
    this.paymentOrderHandoffSource,
    this.allowDraftHandoff = true,
    this.isAssistantActor = false,
    this.onPaymentReconcilePoll,
    this.budgetPlanFactSource,
    this.holdingConsolidationSource,
    this.holdingClientVersion = '1.0',
    this.holdingAllowedDirections = const <String>[],
    this.holdingCanRead = true,
    this.allowBudgetPublish = true,
    this.budgetClientVersion = '1.0',
    this.allowedBudgetPeriods = const <String>[],
    this.canPublishBudget = true,
    this.ukepSigningSource,
    this.ukepDevice,
    this.allowUkepSigning = true,
    this.ukepClientVersion = '1.0',
    this.canSignUkep = true,
    this.edoHistorySource,
    this.allowEdoSend = true,
    this.edoClientVersion = '1.0',
    this.ocrReviewSource,
    this.allowOcrUpload = true,
    this.onPickOcrUpload,
    this.calendarDeferralTransport,
    this.allowDeferralRequest = true,
    this.canActAsTreasurer = false,
    this.reconciliationBasis,
    this.onOpenBasis,
    this.paymentApprovalSource,
    this.paymentApprovalAllowConfirm = true,
    this.initialSection,
    this.directionId = '',
    this.warehouseId = '',
    this.launchStepSource,
    this.clock,
    this.savedTargetResolver,
    this.savedTargetActorId = '',
    this.activeSavedTargetRef,
    this.savedTargetDeepLink,
    this.attemptOutcomePort,
    this.supportActorId = '',
    this.supportClientVersion = '2.0.0',
    this.onBackToSignIn,
    this.ownerStatementEmpty = false,
    this.taxDeadlineSource,
    this.logisticsVarianceSource,
    this.journalEntryDocId,
  });
  final String? orgId;
  final String? initialOwnerRoute;
  final CorrectionSourceContext? correctionSource;
  final String moduleEpoch;
  final List<ExtensionCommandEntry> extensionCommands;
  final AfWebViewSlotController? extensionSlotController;
  final bool linuxBwrapSandboxAvailable;
  final OrgAdminPluginsDataSource? orgPluginsSource;
  final OrgAdminRolesDataSource? orgRolesSource;
  final OrgAdminStudioDataSource? orgStudioSource;
  final OrgAdminSettingsDataSource? orgSettingsSource;
  final OrgArchiveDataSource? orgArchiveSource;
  final OrgArchiveTaskStore? orgArchiveTaskStore;
  final bool orgArchiveServiceTerminated;
  final String orgArchiveSupportChannel;
  final PartnerHandoverDataSource? partnerHandoverSource;
  final PartnerHandoverAttemptStore? partnerHandoverAttemptStore;
  final String partnerHandoverSupportChannel;
  final String? instanceId;
  final InstanceAdminPluginsDataSource? instancePluginsSource;
  final InstanceAdminRolesDataSource? instanceRolesSource;
  final InstanceAdminLicensingDataSource? instanceLicensingSource;
  final InstanceAdminSystemDataSource? instanceSystemSource;
  final ExternalAuditorOsvDataSource? auditorOsvSource;
  final ExternalAuditorDocsDataSource? auditorDocsSource;
  final ExternalAuditorRegistersDataSource? auditorRegistersSource;
  final ExternalAuditorHistoryDataSource? auditorHistorySource;
  final WarehouseStockDataSource? warehouseStockSource;
  final WarehouseSellersDataSource? warehouseSellersSource;
  final WarehouseStocktakeDataSource? warehouseStocktakeSource;
  final bool? warehouseCanRecordStocktake;
  final bool? warehouseCanApproveStocktake;
  final AssetsStockExplainDataSource? assetsStockSource;
  final HrOrdersDataSource? hrOrdersSource;
  final HrTimesheetsDataSource? hrTimesheetsSource;
  final HrPayrollRunsDataSource? hrPayrollRunsSource;
  final HrPiiCardsDataSource? hrPiiSource;
  final CfoMgmtPnlDataSource? cfoMgmtPnlSource;
  final CfoWhatIfDataSource? cfoWhatIfSource;
  final PrimaryReconDataSource? primaryReconSource;
  final MonthCloseReadinessDataSource? monthCloseSource;
  final MonthCloseConsentDataSource? monthCloseConsentSource;
  final MonthCloseDecisionDataSource? monthCloseDecisionSource;
  final String monthCloseClientVersion;
  final String monthCloseActorId;
  final bool allowMonthCloseWrite;
  final bool? monthCloseCanAckOverride;
  final bool? monthCloseCanRunOverride;
  final TaxReturnExportDataSource? taxReturnExportSource;
  final String? taxArchiveDocumentId;
  final TaxReturnFilingDataSource? taxReturnFilingSource;
  final TaxReturnSignerPort? taxReturnSigner;
  final TaxReturnSubmitDataSource? taxReturnSubmitSource;
  final TaxReturnReceiptsDataSource? taxReturnReceiptsSource;
  final String Function()? taxReturnHumanProofProvider;
  final String taxReturnClientVersion;
  final String taxReturnActorKind;
  final bool taxReturnIsAssistant;
  final RuleUpdateImpactDataSource? ruleUpdateImpactSource;
  final String ruleUpdatePackCode;
  final PersonaJson? ruleUpdatePreviewFilters;
  final PersonaJson? ruleUpdateSignedBundle;
  final FinBridgeReconciliationDataSource? finBridgeSource;
  final BankStatementImportDataSource? bankStatementsSource;
  final BankFilePicker? bankFilePicker;
  final VoidCallback? onBankRequestAccess;
  final bool bankAllowNewSubmission;
  final bool ownerShowBreakdown;
  final ValueChanged<OwnerDayFlowLine>? onOwnerOpenBasis;
  final VoidCallback? onOwnerRequestAccess;
  final BankHistoryDataSource? bankHistorySource;
  final PrimaryDocHandoffStore? bankHistorySnapshotStore;
  final bool bankAllowHistoryEditing;
  final bool bankShowHistoryInitially;
  final BulkDecisionDataSource? bulkDecisionSource;
  final PrimaryDocHandoffStore? bankBulkDecisionSnapshotStore;
  final bool? bankBulkDecisionCanDecide;
  final bool? bankBulkDecisionCanQueue;
  final bool bankShowProposalsInitially;
  final BatchPostingDataSource? batchPostingSource;
  final bool? bankBatchPostingCanPost;
  final bool bankBatchPostingEnabled;
  final String bankClientVersion;
  final bool bankShowPostingInitially;
  final ValueChanged<String>? onOpenPostingGroup;
  final VoidCallback? onOpenMoneyMovements;
  final BankDraftActionDataSource? bankDraftSource;
  final bool bankAllowDraftCreation;
  final bool bankCanCreateDraft;
  final ValueChanged<BankDraftLink>? onOpenDraftDocument;
  final BankSettlementDataSource? bankSettlementSource;
  final bool bankAllowSettlementMatching;
  final bool bankCanSettleDebit;
  final ValueChanged<BankPaymentRequestSummary>? onOpenTreasuryCalendar;
  final PaymentOrderHandoffDataSource? paymentOrderHandoffSource;
  final bool allowDraftHandoff;
  final bool isAssistantActor;
  final PersonaJson Function(PaymentOrderDetail detail, String attemptKey)? onPaymentReconcilePoll;
  final BudgetPlanFactDataSource? budgetPlanFactSource;
  final HoldingConsolidationDataSource? holdingConsolidationSource;
  final String holdingClientVersion;
  final List<String> holdingAllowedDirections;
  final bool holdingCanRead;
  final bool allowBudgetPublish;
  final String budgetClientVersion;
  final List<String> allowedBudgetPeriods;
  final bool canPublishBudget;
  final UkepSigningDataSource? ukepSigningSource;
  final UkepDevicePort? ukepDevice;
  final bool allowUkepSigning;
  final String ukepClientVersion;
  final bool canSignUkep;
  final EdoHistoryDataSource? edoHistorySource;
  final bool allowEdoSend;
  final String edoClientVersion;
  final OcrReviewDataSource? ocrReviewSource;
  final bool allowOcrUpload;
  final Future<OcrUploadPick?> Function()? onPickOcrUpload;
  final CalendarDeferralTransport? calendarDeferralTransport;
  final bool allowDeferralRequest;
  final bool canActAsTreasurer;
  final OwnerBankReconciliationBasis? reconciliationBasis;
  final ValueChanged<OwnerDayFlowLine>? onOpenBasis;
  final PaymentApprovalTransport? paymentApprovalSource;
  final bool paymentApprovalAllowConfirm;
  final String? initialSection;
  final String directionId;
  final String warehouseId;
  final LaunchStepChecklistSource? launchStepSource;
  final PersonaTransport api;
  final Widget account;
  final DateTime Function()? clock;
  final SavedTargetResolver? savedTargetResolver;
  final String savedTargetActorId;
  final SavedTargetRef? activeSavedTargetRef;
  final SavedTargetRef? savedTargetDeepLink;
  final AttemptOutcomeLookupPort? attemptOutcomePort;
  final String supportActorId;
  final String supportClientVersion;
  final VoidCallback? onBackToSignIn;
  final bool ownerStatementEmpty;
  final TaxDeadlineDataSource? taxDeadlineSource;
  final HttpLogisticsVarianceDataSource? logisticsVarianceSource;
  final String? journalEntryDocId;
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
  final Map<String, FocusNode> _orgRoleRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _orgStudioRowFocusNodes = <String, FocusNode>{};
  final FocusNode _orgSettingsActionFocus = FocusNode(debugLabel: 'org_settings_action');
  final FocusNode _orgSettingsLoadMoreFocus = FocusNode(debugLabel: 'org_settings_load_more');
  final Map<String, FocusNode> _instancePluginRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _instanceRoleRowFocusNodes = <String, FocusNode>{};
  final FocusNode _instanceLicensingActionFocus = FocusNode(debugLabel: 'instance_licensing_action');
  final FocusNode _instanceSystemActionFocus = FocusNode(debugLabel: 'instance_system_action');
  final Map<String, FocusNode> _auditorOsvRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _auditorDocRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _auditorRegRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _auditorHistRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _warehouseStockRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _warehouseSellerRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _warehouseStocktakeRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _hrOrderRowFocusNodes = <String, FocusNode>{};
  final FocusNode _hrNewOrderFocus = FocusNode(debugLabel: 'hr_new_order');
  final TextEditingController _hrOrderDateController = TextEditingController();
  final TextEditingController _hrOrderDurationController =
      TextEditingController(text: '1000');
  final Map<String, FocusNode> _hrTimesheetRowFocusNodes = <String, FocusNode>{};
  final FocusNode _hrCheckTimeFocus = FocusNode(debugLabel: 'hr_check_time');
  final TextEditingController _hrTimesheetPeriodController = TextEditingController();
  final Map<String, FocusNode> _hrPayrollRowFocusNodes = <String, FocusNode>{};
  final FocusNode _hrPreviewPayrollFocus = FocusNode(debugLabel: 'hr_preview_payroll');
  final TextEditingController _hrPayrollPeriodController = TextEditingController();
  final Map<String, FocusNode> _hrPiiRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _cfoPnlRowFocusNodes = <String, FocusNode>{};
  final TextEditingController _cfoPnlPeriodController = TextEditingController();
  final FocusNode _cfoMakeScenarioFocus = FocusNode(debugLabel: 'cfo_make_scenario');
  final TextEditingController _cfoWhatIfDeltaController = TextEditingController(text: '2000000');
  final TextEditingController _primaryReconPeriodController = TextEditingController();
  final TextEditingController _primaryReconCounterpartyController = TextEditingController();
  final Map<String, FocusNode> _monthCloseRowFocusNodes = <String, FocusNode>{};
  final TextEditingController _monthCloseFilterController = TextEditingController();
  final TextEditingController _monthCloseAckReasonController = TextEditingController();
  final TextEditingController _monthCloseDecisionReasonController = TextEditingController();
  final FocusNode _monthCloseConsentTabFocus = FocusNode(debugLabel: 'mc_consent_tab');
  final FocusNode _monthCloseDecisionTabFocus = FocusNode(debugLabel: 'mc_decision_tab');
  final MonthCloseReadinessController _monthCloseController =
      MonthCloseReadinessController();
  final MonthCloseConsentController _monthCloseConsentController =
      MonthCloseConsentController();
  final MonthCloseDecisionController _monthCloseDecisionController =
      MonthCloseDecisionController();
  final TaxReturnExportController _taxReturnExportController =
      TaxReturnExportController();
  final TaxReturnFilingController _taxReturnFilingController =
      TaxReturnFilingController();
  final TaxReturnSubmitController _taxReturnSubmitController =
      TaxReturnSubmitController();
  final TaxReturnReceiptsController _taxReturnReceiptsController =
      TaxReturnReceiptsController();
  final TextEditingController _taxReturnReceiptsQueryController =
      TextEditingController();
  TaxReturnReceiptsDataSource? _derivedTaxReturnReceiptsSource;
  PersonaTransport? _derivedTaxReturnReceiptsApi;
  final TextEditingController _taxReturnAuthorityController =
      TextEditingController();
  TaxReturnFilingDataSource? _derivedTaxReturnFilingSource;
  PersonaTransport? _derivedTaxReturnFilingApi;
  final RuleUpdateImpactController _ruleUpdateController =
      RuleUpdateImpactController();
  RuleUpdateImpactDataSource? _derivedRuleUpdateSource;
  PersonaTransport? _derivedRuleUpdateApi;
  bool _ruleUpdatesOpen = false;
  int _ruleUpdateSeq = 0;
  FocusNode? _ruleUpdateOriginFocus;
  final PrimaryPartiesController _partiesController =
      PrimaryPartiesController();
  final TextEditingController _bankRequestArticleController = TextEditingController();
  final TextEditingController _bankRequestAmountController = TextEditingController();
  final Map<String, FocusNode> _bankRequestRowFocusNodes = <String, FocusNode>{};
  bool _bankRequestDraftOpen = false;
  final TextEditingController _partiesNameController = TextEditingController();
  final TextEditingController _partiesFingerprintController = TextEditingController();
  final FocusNode _partiesNewPartyFocus = FocusNode(debugLabel: 'parties_new_party');
  final TextEditingController _taxReturnFilterController = TextEditingController();
  final Map<String, FocusNode> _taxReturnRowFocusNodes = <String, FocusNode>{};
  TaxReturnExportDataSource? _derivedTaxReturnExportSource;
  PersonaTransport? _derivedTaxReturnExportApi;
  int _taxReturnExportSeq = 0;
  McSectionTab _monthCloseTab = McSectionTab.readiness;
  String _monthCloseDecisionReturnFindingKey = '';
  int _monthCloseIntentSeq = 0;
  int _monthCloseD1Seq = 0;
  int _monthClosePostSeq = 0;
  final Map<String, FocusNode> _finBridgeRowFocusNodes = <String, FocusNode>{};
  final TextEditingController _fbStreamController = TextEditingController(text: 'billium-default');
  final TextEditingController _fbCursorController = TextEditingController();
  final TextEditingController _fbSearchController = TextEditingController();
  final TextEditingController _fbAssigneeController = TextEditingController();
  final TextEditingController _fbNoteController = TextEditingController();
  final FinBridgeReconciliationController _finBridgeController =
      FinBridgeReconciliationController();
  final GlobalPaletteSession _paletteSession = GlobalPaletteSession();
  final SavedTargetController _savedTargetController = SavedTargetController();
  final FocusNode _savedTargetsToggleFocus = FocusNode(debugLabel: 'saved_targets_toggle');
  final SupportCodeRecoveryController _supportCodeController = SupportCodeRecoveryController();
  final FocusNode _supportCodeToggleFocus = FocusNode(debugLabel: 'support_code_toggle');
  OfflineHelpCatalog _helpCatalog = OfflineHelpCatalog.builtIn;
  String _helpStateOverride = '';
  String _helpFieldOverride = '';
  bool _helpConfirmedFailure = false;
  String _helpTargetLineId = '';
  int _helpTargetLineNo = 0;
  final OrgAdminPluginsController _orgPluginsController = OrgAdminPluginsController();
  final OrgAdminRolesController _orgRolesController = OrgAdminRolesController();
  final OrgAdminStudioController _orgStudioController = OrgAdminStudioController();
  final OrgAdminSettingsController _orgSettingsController = OrgAdminSettingsController();
  late final OrgArchiveController _orgArchiveController =
      OrgArchiveController(taskStore: widget.orgArchiveTaskStore);
  OrgArchiveDataSource? _derivedOrgArchiveSource;
  PersonaTransport? _derivedOrgArchiveApi;
  bool _orgArchiveMenuExpanded = false;
  final FocusNode _orgArchiveMenuTriggerFocus = FocusNode(debugLabel: 'org_archive_menu_trigger');
  final FocusNode _orgArchiveReverifyFocus = FocusNode(debugLabel: 'org_archive_reverify');
  late final PartnerHandoverController _partnerHandoverController =
      PartnerHandoverController(attemptStore: widget.partnerHandoverAttemptStore);
  PartnerHandoverDataSource? _derivedPartnerHandoverSource;
  PersonaTransport? _derivedPartnerHandoverApi;
  final FocusNode _partnerHandoverRefreshFocus = FocusNode(debugLabel: 'partner_handover_refresh');
  final InstanceAdminPluginsController _instancePluginsController =
      InstanceAdminPluginsController();
  final InstanceAdminRolesController _instanceRolesController = InstanceAdminRolesController();
  final InstanceAdminLicensingController _instanceLicensingController =
      InstanceAdminLicensingController();
  final InstanceAdminSystemController _instanceSystemController =
      InstanceAdminSystemController();
  final ExternalAuditorOsvController _auditorOsvController = ExternalAuditorOsvController();
  final ExternalAuditorDocsController _auditorDocsController = ExternalAuditorDocsController();
  final ExternalAuditorRegistersController _auditorRegistersController =
      ExternalAuditorRegistersController();
  final ExternalAuditorHistoryController _auditorHistoryController =
      ExternalAuditorHistoryController();
  final WarehouseStockController _warehouseStockController = WarehouseStockController();
  final WarehouseSellersController _warehouseSellersController = WarehouseSellersController();
  final WarehouseStocktakeController _warehouseStocktakeController = WarehouseStocktakeController();
  bool _lastStocktakeCanGoBack = false;

  void _onStocktakeChanged() {
    final canBack =
        _warehouseStocktakeController.hasDetailOpen || _warehouseStocktakeController.historyOpen;
    if (canBack != _lastStocktakeCanGoBack && mounted) {
      _lastStocktakeCanGoBack = canBack;
      setState(() {});
    }
  }
  final AssetsStockExplainController _assetsStockController = AssetsStockExplainController();
  final HrOrdersController _hrOrdersController = HrOrdersController();
  final HrTimesheetsController _hrTimesheetsController = HrTimesheetsController();
  final HrPayrollRunsController _hrPayrollRunsController = HrPayrollRunsController();
  final HrPiiCardsController _hrPiiController = HrPiiCardsController();
  final CfoMgmtPnlController _cfoMgmtPnlController = CfoMgmtPnlController();
  final CfoWhatIfController _cfoWhatIfController = CfoWhatIfController();
  final PrimaryReconController _primaryReconController = PrimaryReconController();
  final BankStatementImportController _bankImportController = BankStatementImportController();
  final BankHistoryController _bankHistoryController = BankHistoryController();
  final BankDraftActionController _bankDraftController = BankDraftActionController();
  final BankSettlementController _bankSettlementController = BankSettlementController();
  final BulkDecisionController _bulkDecisionController = BulkDecisionController();
  final BatchPostingController _batchPostingController = BatchPostingController();
  late final PaymentApprovalController _paymentApprovalController =
      PaymentApprovalController(clock: widget.clock);
  String? _paymentApprovalAutoLoadKey;
  final TextEditingController _bankAttemptSearchController = TextEditingController();
  final TextEditingController _bankArticleCodeController = TextEditingController();
  final TextEditingController _bankArticleLabelController = TextEditingController();
  final TextEditingController _bankArticleReasonController = TextEditingController();
  final TextEditingController _bankDisputeTargetTxController = TextEditingController();
  final TextEditingController _bankDisputeEvidenceController = TextEditingController();
  final TextEditingController _bulkCriterionController =
      TextEditingController(text: 'Однозначная статья');
  final TextEditingController _bulkAcceptIntentController = TextEditingController();
  final TextEditingController _bulkQueueIntentController = TextEditingController();
  final TextEditingController _batchPostingIntentController = TextEditingController();
  final TextEditingController _batchPostingQueueIntentController = TextEditingController();
  final Map<String, FocusNode> _bankHistoryRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _bulkRowFocusNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _batchRowFocusNodes = <String, FocusNode>{};
  bool _showBankHistory = false;
  bool _showBankProposals = false;
  bool _showBankPosting = false;
  bool _bankHistoryInitialized = false;
  bool _bulkProposalsInitialized = false;
  bool _batchPostingInitialized = false;
  BankHistoryDataSource? _derivedBankHistorySource;
  BankDraftActionDataSource? _derivedBankDraftSource;
  BankSettlementDataSource? _derivedBankSettlementSource;
  BulkDecisionDataSource? _derivedBulkDecisionSource;
  BatchPostingDataSource? _derivedBatchPostingSource;
  PersonaTransport? _derivedBankHistoryApi;

  void _ensureDerivedBankHistorySources() {
    final api = widget.api;
    if (api is BankStatementsV2Api && !identical(_derivedBankHistoryApi, api)) {
      _derivedBankHistoryApi = api;
      final v2 = api as BankStatementsV2Api;
      _derivedBankHistorySource = HttpBankHistoryDataSource.fromPersonaTransport(v2);
      _derivedBankDraftSource = HttpBankDraftActionDataSource.fromPersonaTransport(v2);
      _derivedBankSettlementSource = HttpBankSettlementDataSource.fromPersonaTransport(v2);
      _derivedBulkDecisionSource = HttpBulkDecisionDataSource.fromPersonaTransport(
        v2,
        clientVersionProvider: () => widget.bankClientVersion,
      );
      _derivedBatchPostingSource = HttpBatchPostingDataSource.fromPersonaTransport(
        v2,
        clientVersionProvider: () => widget.bankClientVersion,
      );
    }
  }

  BatchPostingDataSource? get _effectiveBatchPostingSource {
    if (widget.batchPostingSource != null) return widget.batchPostingSource;
    _ensureDerivedBankHistorySources();
    return _derivedBatchPostingSource;
  }

  FocusNode _batchRowFocus(String txId) => _batchRowFocusNodes.putIfAbsent(
        txId,
        () => FocusNode(debugLabel: 'batch_posting_row_$txId'),
      );

  BulkDecisionDataSource? get _effectiveBulkDecisionSource {
    if (widget.bulkDecisionSource != null) return widget.bulkDecisionSource;
    _ensureDerivedBankHistorySources();
    return _derivedBulkDecisionSource;
  }

  FocusNode _bulkRowFocus(String txId) => _bulkRowFocusNodes.putIfAbsent(
        txId,
        () => FocusNode(debugLabel: 'bulk_decision_row_$txId'),
      );

  BankHistoryDataSource? get _effectiveBankHistorySource {
    if (widget.bankHistorySource != null) return widget.bankHistorySource;
    _ensureDerivedBankHistorySources();
    return _derivedBankHistorySource;
  }

  BankDraftActionDataSource? get _effectiveBankDraftSource {
    if (widget.bankDraftSource != null) return widget.bankDraftSource;
    _ensureDerivedBankHistorySources();
    return _derivedBankDraftSource;
  }

  BankSettlementDataSource? get _effectiveBankSettlementSource {
    if (widget.bankSettlementSource != null) return widget.bankSettlementSource;
    _ensureDerivedBankHistorySources();
    return _derivedBankSettlementSource;
  }

  FocusNode _bankHistoryRowFocus(String txId) => _bankHistoryRowFocusNodes.putIfAbsent(
        txId,
        () => FocusNode(debugLabel: 'bank_history_row_$txId'),
      );
  BankStatementImportDataSource? _derivedBankSource;
  PersonaTransport? _derivedBankApi;

  BankStatementImportDataSource? get _effectiveBankStatementsSource {
    if (widget.bankStatementsSource != null) return widget.bankStatementsSource;
    final api = widget.api;
    if (api is BankStatementsV2Api) {
      if (!identical(_derivedBankApi, api)) {
        _derivedBankApi = api;
        _derivedBankSource = HttpBankStatementImportDataSource.fromPersonaTransport(
          api as BankStatementsV2Api,
        );
      }
      return _derivedBankSource;
    }
    return null;
  }
  final FocusNode _bankFileBtnFocus = FocusNode(debugLabel: 'bank_import_file_btn');
  final FocusNode _bankSyncBtnFocus = FocusNode(debugLabel: 'bank_import_sync_btn');
  final PaymentOrderHandoffController _paymentHandoffController =
      PaymentOrderHandoffController();
  final TextEditingController _paymentProofController = TextEditingController();
  final Map<String, FocusNode> _paymentHandoffRowFocusNodes = <String, FocusNode>{};
  PaymentOrderHandoffDataSource? _derivedPaymentHandoffSource;
  PersonaTransport? _derivedPaymentHandoffApi;

  PaymentOrderHandoffDataSource? get _effectivePaymentHandoffSource {
    if (widget.paymentOrderHandoffSource != null) return widget.paymentOrderHandoffSource;
    final api = widget.api;
    if (api is BankPaymentOrderHandoffApi) {
      if (!identical(_derivedPaymentHandoffApi, api)) {
        _derivedPaymentHandoffApi = api;
        _derivedPaymentHandoffSource = HttpPaymentOrderHandoffDataSource(
          api as BankPaymentOrderHandoffApi,
        );
      }
      return _derivedPaymentHandoffSource;
    }
    return null;
  }

  FocusNode _paymentRowFocus(String orderId) => _paymentHandoffRowFocusNodes.putIfAbsent(
    orderId,
    () => FocusNode(debugLabel: 'payment_handoff_row_$orderId'),
  );
  late final BudgetPlanFactController _budgetPlanFactController =
      BudgetPlanFactController(clock: widget.clock);
  BudgetPlanFactDataSource? _derivedBudgetPlanFactSource;
  PersonaTransport? _derivedBudgetPlanFactApi;

  BudgetPlanFactDataSource? get _effectiveBudgetPlanFactSource {
    if (widget.budgetPlanFactSource != null) return widget.budgetPlanFactSource;
    final api = widget.api;
    if (api is BudgetPlanFactApi) {
      if (!identical(_derivedBudgetPlanFactApi, api)) {
        _derivedBudgetPlanFactApi = api;
        _derivedBudgetPlanFactSource = HttpBudgetPlanFactDataSource(
          api as BudgetPlanFactApi,
          clientVersionProvider: () => widget.budgetClientVersion,
        );
      }
      return _derivedBudgetPlanFactSource;
    }
    return null;
  }
  late final HoldingConsolidationController _holdingConsolidationController =
      HoldingConsolidationController(clock: widget.clock);
  final Map<String, FocusNode> _holdingRowFocusNodes = <String, FocusNode>{};
  HoldingConsolidationDataSource? _derivedHoldingSource;
  PersonaTransport? _derivedHoldingApi;

  HoldingConsolidationDataSource? get _effectiveHoldingSource {
    if (widget.holdingConsolidationSource != null) {
      return widget.holdingConsolidationSource;
    }
    final api = widget.api;
    if (api is HoldingConsolidatedApi) {
      if (!identical(_derivedHoldingApi, api)) {
        _derivedHoldingApi = api;
        _derivedHoldingSource = HttpHoldingConsolidationDataSource(
          api as HoldingConsolidatedApi,
        );
      }
      return _derivedHoldingSource;
    }
    if (api is NativePersonaTransport) {
      if (!identical(_derivedHoldingApi, api)) {
        _derivedHoldingApi = api;
        _derivedHoldingSource = NativeHoldingConsolidationDataSource.fromNativeTransport(api);
      }
      return _derivedHoldingSource;
    }
    return null;
  }

  FocusNode _holdingRowFocus(String lineId) => _holdingRowFocusNodes.putIfAbsent(
    lineId,
    () => FocusNode(debugLabel: 'holding_row_$lineId'),
  );
  late final CalendarDeferralController _deferralController = CalendarDeferralController(
    orgId: widget.orgId ?? '',
    role: active,
    allowNewRequest: widget.allowDeferralRequest,
  );
  final Map<String, FocusNode> _deferralRowFocusNodes = <String, FocusNode>{};
  CalendarDeferralTransport? _derivedDeferralTransport;
  PersonaTransport? _derivedDeferralApi;

  CalendarDeferralTransport? get _effectiveDeferralTransport {
    if (widget.calendarDeferralTransport != null) {
      return widget.calendarDeferralTransport;
    }
    final api = widget.api;
    if (api is CalendarDeferralApi) {
      if (!identical(_derivedDeferralApi, api)) {
        _derivedDeferralApi = api;
        _derivedDeferralTransport = HttpCalendarDeferralTransport(
          api as CalendarDeferralApi,
        );
      }
      return _derivedDeferralTransport;
    }
    return null;
  }

  FocusNode _deferralRowFocus(String obligationId) => _deferralRowFocusNodes.putIfAbsent(
    obligationId,
    () => FocusNode(debugLabel: 'deferral_row_$obligationId'),
  );
  final TextEditingController _budgetPeriodController = TextEditingController();
  final TextEditingController _budgetPlanMinorController = TextEditingController();
  final TextEditingController _budgetBasisController = TextEditingController();
  final TextEditingController _budgetExecutionMinorController = TextEditingController();
  final Map<String, FocusNode> _budgetRowFocusNodes = <String, FocusNode>{};

  FocusNode _budgetRowFocus(String key) => _budgetRowFocusNodes.putIfAbsent(
    key,
    () => FocusNode(debugLabel: 'budget_row_$key'),
  );
  late final UkepSigningController _ukepSigningController =
      UkepSigningController(clock: widget.clock);
  UkepSigningDataSource? _derivedUkepSigningSource;
  PersonaTransport? _derivedUkepSigningApi;
  String _edoSubsection = 'sign';
  final Map<String, FocusNode> _ukepRowFocusNodes = <String, FocusNode>{};

  UkepSigningDataSource? get _effectiveUkepSigningSource {
    if (widget.ukepSigningSource != null) return widget.ukepSigningSource;
    final api = widget.api;
    if (api is UkepSigningApi) {
      if (!identical(_derivedUkepSigningApi, api)) {
        _derivedUkepSigningApi = api;
        _derivedUkepSigningSource = HttpUkepSigningDataSource(
          api as UkepSigningApi,
          clientVersionProvider: () => widget.ukepClientVersion,
        );
      }
      return _derivedUkepSigningSource;
    }
    return null;
  }

  FocusNode _ukepRowFocus(String key) => _ukepRowFocusNodes.putIfAbsent(
    key,
    () => FocusNode(debugLabel: 'ukep_row_$key'),
  );
  late final EdoHistoryController _edoHistoryController =
      EdoHistoryController(clock: widget.clock);
  EdoHistoryDataSource? _derivedEdoHistorySource;
  PersonaTransport? _derivedEdoHistoryApi;
  late final TextEditingController _edoReplyReasonController =
      TextEditingController();
  int _edoReplySeq = 0;
  final Map<String, FocusNode> _edoRowFocusNodes = <String, FocusNode>{};

  EdoHistoryDataSource? get _effectiveEdoHistorySource {
    if (widget.edoHistorySource != null) return widget.edoHistorySource;
    final api = widget.api;
    if (api is EdoHistoryApi) {
      if (!identical(_derivedEdoHistoryApi, api)) {
        _derivedEdoHistoryApi = api;
        _derivedEdoHistorySource = HttpEdoHistoryDataSource(
          api as EdoHistoryApi,
          clientVersionProvider: () => widget.edoClientVersion,
          clock: widget.clock,
        );
      }
      return _derivedEdoHistorySource;
    }
    return null;
  }

  FocusNode _edoRowFocus(String key) => _edoRowFocusNodes.putIfAbsent(
    key,
    () => FocusNode(debugLabel: 'edo_row_$key'),
  );

  bool _isEdoHistorySection(String name) =>
      name == 'edo_history' ||
      name == 'edo_match' ||
      (name == 'edo' &&
          _effectiveEdoHistorySource != null &&
          (active == 'primary_accountant' || _effectiveUkepSigningSource == null));

  bool _hasEdoSectionContent(String name) =>
      (_isEdoHistorySection(name) && _effectiveEdoHistorySource != null) ||
      (name == 'edo' &&
          (_effectiveUkepSigningSource != null || _effectiveEdoHistorySource != null));

  late final OcrReviewController _ocrReviewController =
      OcrReviewController(allowUpload: widget.allowOcrUpload);
  OcrReviewDataSource? _derivedOcrSource;
  PersonaTransport? _derivedOcrApi;
  int _ocrAttemptSeq = 0;
  OcrUploadPick? _lastOcrUploadPick;

  OcrReviewDataSource? get _effectiveOcrSource {
    if (widget.ocrReviewSource != null) return widget.ocrReviewSource;
    final api = widget.api;
    if (api is NativePersonaTransport) {
      if (!identical(_derivedOcrApi, api)) {
        _derivedOcrApi = api;
        _derivedOcrSource = FrbOcrReviewDataSource.fromNativeTransport(
          api,
          permissionsVersion: _permissionsVersion.isNotEmpty ? _permissionsVersion : 'p7',
        );
      }
      return _derivedOcrSource;
    }
    return null;
  }

  bool _isOcrReviewSection(String name) =>
      name == 'ocr_review' ||
      (name == 'primary_docs' &&
          active != 'chief_accountant' &&
          active != 'external_auditor' &&
          active != 'owner' &&
          _effectiveOcrSource != null);
  String _openedFromPaletteKey = '';
  String _palettePreferredDocId = '';
  String _restoreExpectedDocId = '';
  bool _restoreBaseAlreadyReloaded = false;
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
  final Map<String, String> _rolePermissionsVersions = <String, String>{};
  final Map<String, List<OwnerNavBackEntry>> _roleBackStacks = <String, List<OwnerNavBackEntry>>{};
  final Map<String, _RoleCorrectionSlot> _roleCorrections = <String, _RoleCorrectionSlot>{};
  final Set<String> _chiefSentIds = <String>{};
  final ChiefWorkbenchSessionState _chiefSession = ChiefWorkbenchSessionState();
  final ValueNotifier<bool> _chiefCanGoBack = ValueNotifier<bool>(false);
  final Set<String> _primaryDocsSentIds = <String>{};
  final ChiefWorkbenchSessionState _primaryDocsSession = ChiefWorkbenchSessionState();
  final ValueNotifier<bool> _primaryDocsCanGoBack = ValueNotifier<bool>(false);
  final GlobalKey _primaryDocsWorkbenchKey = GlobalKey(debugLabel: 'primary_docs_workbench');
  String _primaryLastDraft = '';
  String _primaryLastDraftOrgId = '';
  PersonaJson? _pendingRoleSwitch;
  FocusNode? _panelOriginFocus;
  FocusNode? _menuOriginFocus;
  FocusNode? _switchConfirmOriginFocus;
  final FocusNode _ownerPrimaryFocus = FocusNode(debugLabel: 'owner_primary_action');
  final FocusScopeNode _switchConfirmScopeFocus = FocusScopeNode(debugLabel: 'switch_confirm_scope');
  final FocusNode _switchStayBtnFocus = FocusNode(debugLabel: 'switch_confirm_stay_btn');
  final GlobalKey _chiefWorkbenchKey = GlobalKey(debugLabel: 'chief_doc_workbench');
  int _contextEpoch = 0;
  int _dayRequestEpoch = 0;
  bool _showAllowedWorkspaces = false;
  bool _switchSaving = false;
  bool _switchReconciling = false;
  bool _correctionDirty = false;
  bool _correctionSubmitting = false;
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
  String _correctionRole = '';
  String _correctionAcceptedReceiptId = '';
  String _correctionAcceptedAggId = '';
  String _correctionAttemptKey = '';
  String _correctionResult = '';
  bool _correctionBusy = false;
  bool _correctionReconciling = false;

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
      _savedTargetController.clearOnRevocation();
      _supportCodeController.clearOnCollapseOrRevocation();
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

  void _clearHelpContextOverride() {
    _helpStateOverride = '';
    _helpFieldOverride = '';
    _helpConfirmedFailure = false;
    _helpTargetLineId = '';
    _helpTargetLineNo = 0;
  }

  SavedTargetScope _currentSavedTargetScope() => SavedTargetScope(
    actorId: widget.savedTargetActorId,
    orgId: widget.orgId ?? '',
    role: active,
    permissionsVersion: _permissionsVersion,
  );

  SavedTargetRef? _activePinRef() {
    if (widget.activeSavedTargetRef != null) return widget.activeSavedTargetRef;
    final draftId = _activeLastDraft;
    if (draftId.isNotEmpty) {
      return SavedTargetRef(
        targetId: draftId,
        routeKey: 'primary_docs',
        scope: _currentSavedTargetScope(),
      );
    }
    return null;
  }

  OfflineHelpEntry _resolveCurrentHelpEntry() {
    if (_helpStateOverride.isNotEmpty) {
      return _helpCatalog.resolve(
        role: active.isEmpty ? '*' : active,
        state: _helpStateOverride,
        field: _helpFieldOverride.isEmpty ? null : _helpFieldOverride,
        confirmedFailure: _helpConfirmedFailure,
      );
    }
    if (_isProtectedViewClosed || (error.isNotEmpty && active.isEmpty)) {
      return _helpCatalog.resolve(role: '*', state: 'pre_menu');
    }
    if (_hasBlockingPendingAction) {
      return _helpCatalog.resolve(role: active.isEmpty ? '*' : active, state: 'unknown_outcome');
    }
    if (active == 'owner' &&
        (widget.ownerStatementEmpty ||
            (ownerActiveKey == OwnerRouteKey.cash && _daySnapshot == null && !_dayLoading))) {
      return _helpCatalog.resolve(role: 'owner', state: 'empty');
    }
    if (active == 'chief_accountant' &&
        _isBankStatementsSection(section) &&
        _bankImportController.accounts.isEmpty) {
      return _helpCatalog.resolve(role: 'chief_accountant', state: 'empty');
    }
    if (active == 'chief_accountant' && section != 'close' && section != 'assets_stock') {
      return _helpCatalog.resolve(role: 'chief_accountant', state: 'ready');
    }
    return _helpCatalog.fallback;
  }

  void _openLineWarehouseHelp(String lineId, int lineNo, String message) {
    setState(() {
      _helpStateOverride = 'field_error';
      _helpFieldOverride = lineNo == 2 ? 'lines[1].warehouseId' : 'lines[${lineNo - 1}].warehouseId';
      _helpConfirmedFailure = true;
      _helpTargetLineId = lineId;
      _helpTargetLineNo = lineNo;
      _setPanel('help', pushReturn: panel.isNotEmpty);
    });
  }

  void _executeHelpCommand(OfflineHelpCommand command) {
    switch (command.actionId) {
      case 'field.focus':
        final lid = _helpTargetLineId;
        final lno = _helpTargetLineNo;
        _closeTopPanel();
        if (lid.isNotEmpty && lno > 0) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (!mounted) return;
            if (active == 'primary_accountant') {
              _primaryDocsSession.focusLine?.call(lid, lno);
            } else {
              _chiefSession.focusLine?.call(lid, lno);
            }
          });
        }
      case 'view.refresh':
        _closeTopPanel();
        unawaited(open(notifyStart: true));
      case 'correction.preview':
        setState(() {
          _clearHelpContextOverride();
          _openedCorrectionFromInspector = false;
          _setPanel('correction', pushReturn: true);
        });
    }
  }

  void _openSupportCodePanel({
    String? code,
    String? phase,
    String? errorClass,
    FocusNode? origin,
  }) {
    final resolvedCode = code ??
        (_lastAction?.supportRef.isNotEmpty == true
            ? _lastAction!.supportRef
            : (errorSupportRef.isNotEmpty ? errorSupportRef : 'unavailable'));
    final resolvedPhase = phase ??
        (active.isEmpty ? 'pre_menu' : (_lastAction != null ? 'post_document' : 'workspace'));
    final resolvedClass = errorClass ??
        (_hasBlockingPendingAction
            ? 'unknown_outcome'
            : (error.isNotEmpty ? 'problem_details' : 'user_request'));
    setState(() {
      _supportCodeController.bindContext(
        orgId: widget.orgId ?? '',
        actorId: widget.supportActorId,
      );
      _supportCodeController.prepareReport(
        code: resolvedCode,
        phase: resolvedPhase,
        version: widget.supportClientVersion,
        errorClass: resolvedClass,
      );
      _setPanel('support_code', pushReturn: panel.isNotEmpty, origin: origin);
    });
  }

  bool get _isProtectedViewClosed =>
      active.isEmpty || _protectedViewLocked || _appPaused || _isAssignmentExpired();

  FocusNode _signalFocusNode(String id) =>
      _signalFocusNodes.putIfAbsent(id, () => FocusNode(debugLabel: 'owner_signal_$id'));

  FocusNode _ownerRowFocusNode(String id) =>
      _ownerRowFocusNodes.putIfAbsent(id, () => FocusNode(debugLabel: 'owner_row_$id'));

  bool get _hasBlockingPendingAction =>
      _lastAction?.status == _ActionStatus.pending ||
      _lastAction?.status == _ActionStatus.uncertain;

  bool get _hasUnsavedWorkbenchDraft =>
      (active == 'chief_accountant' && _chiefSession.hasUnsavedDraft) ||
      (active == 'primary_accountant' && _primaryDocsSession.hasUnsavedDraft);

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

  bool _isDayCompatibleWithPeriod(String day, String activePeriod) {
    final d = day.trim();
    final p = activePeriod.trim();
    if (d.isEmpty || p.isEmpty) return true;
    if (RegExp(r'^\d{4}-\d{2}$').hasMatch(p)) {
      return d.startsWith('$p-');
    }
    return true;
  }

  bool _isDayTargetCompatible(OwnerDayDrilldownTarget target) {
    if (!_isDayCompatibleWithPeriod(target.day, period)) return false;
    if (_snapshotId.isNotEmpty &&
        target.snapshotId.isNotEmpty &&
        target.snapshotId != _snapshotId) {
      return false;
    }
    if (_currency.isNotEmpty &&
        target.currency.isNotEmpty &&
        target.currency != _currency) {
      return false;
    }
    if (_permissionsVersion.isNotEmpty &&
        target.permissionsVersion.isNotEmpty &&
        target.permissionsVersion != _permissionsVersion) {
      return false;
    }
    return true;
  }

  OwnerNavBackEntry _sanitizeBackEntry(OwnerNavBackEntry entry) {
    final dayOk = _isDayCompatibleWithPeriod(entry.selectedDay, period);
    final target = entry.dayTarget;
    final targetOk = target == null || _isDayTargetCompatible(target);
    if (dayOk && targetOk) return entry;
    return OwnerNavBackEntry(
      section: entry.section,
      filter: entry.filter,
      originSignalId: targetOk ? entry.originSignalId : '',
      selectedDay: dayOk ? entry.selectedDay : '',
      selectedRowId: entry.selectedRowId,
      dayTarget: targetOk ? target : null,
    );
  }

  void focusTarget(String target) {
    if (target == 'doc.primary.post') {
      final control = postTarget.traversalDescendants.firstOrNull;
      if (control == null) throw StateError('Control unavailable');
      control.requestFocus();
      if (control.context case final BuildContext ctx) Scrollable.ensureVisible(ctx);
    } else if (target == chat?.screen || target == 'studio.journal') {
      setState(() {
        chat?.epoch++;
        section = '';
        account = target == 'studio.journal';
        if (target == 'studio.journal') {
          _journalChainState = const JournalChainState(kind: JournalChainKind.loading);
          _setPanel('inspector', pushReturn: false);
        }
      });
      if (target == 'studio.journal') {
        unawaited(_loadJournalChain(_contextEpoch, _resolvedJournalDocId()));
      }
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
    _chiefCanGoBack.dispose();
    _primaryDocsCanGoBack.dispose();
    for (final node in _orgPluginRowFocusNodes.values) {
      node.dispose();
    }
    _orgPluginRowFocusNodes.clear();
    for (final node in _orgRoleRowFocusNodes.values) {
      node.dispose();
    }
    _orgRoleRowFocusNodes.clear();
    for (final node in _orgStudioRowFocusNodes.values) {
      node.dispose();
    }
    _orgStudioRowFocusNodes.clear();
    _orgSettingsActionFocus.dispose();
    _orgSettingsLoadMoreFocus.dispose();
    _orgSettingsController.dispose();
    _ruleUpdateController.dispose();
    _taxReturnFilingController.dispose();
    _taxReturnSubmitController.dispose();
    _taxReturnReceiptsController.dispose();
    _taxReturnReceiptsQueryController.dispose();
    _taxReturnAuthorityController.dispose();
    _bankRequestArticleController.dispose();
    _bankRequestAmountController.dispose();
    for (final node in _bankRequestRowFocusNodes.values) {
      node.dispose();
    }
    _bankRequestRowFocusNodes.clear();
    _orgArchiveMenuTriggerFocus.dispose();
    _orgArchiveReverifyFocus.dispose();
    _orgArchiveController.dispose();
    _partnerHandoverRefreshFocus.dispose();
    for (final node in _instancePluginRowFocusNodes.values) {
      node.dispose();
    }
    _instancePluginRowFocusNodes.clear();
    for (final node in _instanceRoleRowFocusNodes.values) {
      node.dispose();
    }
    _instanceRoleRowFocusNodes.clear();
    _instanceLicensingActionFocus.dispose();
    _instanceSystemActionFocus.dispose();
    for (final node in _auditorOsvRowFocusNodes.values) {
      node.dispose();
    }
    _auditorOsvRowFocusNodes.clear();
    for (final node in _auditorDocRowFocusNodes.values) {
      node.dispose();
    }
    _auditorDocRowFocusNodes.clear();
    for (final node in _auditorRegRowFocusNodes.values) {
      node.dispose();
    }
    _auditorRegRowFocusNodes.clear();
    for (final node in _auditorHistRowFocusNodes.values) {
      node.dispose();
    }
    _auditorHistRowFocusNodes.clear();
    for (final node in _warehouseStockRowFocusNodes.values) {
      node.dispose();
    }
    _warehouseStockRowFocusNodes.clear();
    for (final node in _warehouseSellerRowFocusNodes.values) {
      node.dispose();
    }
    _warehouseSellerRowFocusNodes.clear();
    for (final node in _warehouseStocktakeRowFocusNodes.values) {
      node.dispose();
    }
    _warehouseStocktakeRowFocusNodes.clear();
    _warehouseStocktakeController.removeListener(_onStocktakeChanged);
    _warehouseSellersController.dispose();
    _warehouseStocktakeController.dispose();
    for (final node in _hrOrderRowFocusNodes.values) {
      node.dispose();
    }
    _hrOrderRowFocusNodes.clear();
    _hrNewOrderFocus.dispose();
    _hrOrderDateController.dispose();
    _hrOrderDurationController.dispose();
    for (final node in _hrTimesheetRowFocusNodes.values) {
      node.dispose();
    }
    _hrTimesheetRowFocusNodes.clear();
    _hrCheckTimeFocus.dispose();
    _hrTimesheetPeriodController.dispose();
    for (final node in _hrPayrollRowFocusNodes.values) {
      node.dispose();
    }
    _hrPayrollRowFocusNodes.clear();
    _hrPreviewPayrollFocus.dispose();
    _hrPayrollPeriodController.dispose();
    for (final node in _cfoPnlRowFocusNodes.values) {
      node.dispose();
    }
    _cfoPnlRowFocusNodes.clear();
    _cfoPnlPeriodController.dispose();
    _cfoMakeScenarioFocus.dispose();
    _cfoWhatIfDeltaController.dispose();
    _primaryReconPeriodController.dispose();
    _primaryReconCounterpartyController.dispose();
    for (final node in _hrPiiRowFocusNodes.values) {
      node.dispose();
    }
    _hrPiiRowFocusNodes.clear();
    for (final node in _monthCloseRowFocusNodes.values) {
      node.dispose();
    }
    _monthCloseRowFocusNodes.clear();
    _monthCloseFilterController.dispose();
    _partiesNameController.dispose();
    _partiesFingerprintController.dispose();
    _partiesNewPartyFocus.dispose();
    _monthCloseAckReasonController.dispose();
    _monthCloseDecisionReasonController.dispose();
    _monthCloseConsentTabFocus.dispose();
    _monthCloseDecisionTabFocus.dispose();
    _monthCloseConsentController.dispose();
    _monthCloseDecisionController.dispose();
    _taxReturnFilterController.dispose();
    for (final node in _taxReturnRowFocusNodes.values) {
      node.dispose();
    }
    _taxReturnRowFocusNodes.clear();
    for (final node in _finBridgeRowFocusNodes.values) {
      node.dispose();
    }
    _finBridgeRowFocusNodes.clear();
    _fbStreamController.dispose();
    _fbCursorController.dispose();
    _fbSearchController.dispose();
    _fbAssigneeController.dispose();
    _fbNoteController.dispose();
    _finBridgeController.dispose();
    _bankFileBtnFocus.dispose();
    _bankSyncBtnFocus.dispose();
    _bankAttemptSearchController.dispose();
    _bankArticleCodeController.dispose();
    _bankArticleLabelController.dispose();
    _bankArticleReasonController.dispose();
    _bankDisputeTargetTxController.dispose();
    _bankDisputeEvidenceController.dispose();
    _bulkCriterionController.dispose();
    _bulkAcceptIntentController.dispose();
    _bulkQueueIntentController.dispose();
    _batchPostingIntentController.dispose();
    _batchPostingQueueIntentController.dispose();
    for (final node in _bankHistoryRowFocusNodes.values) {
      node.dispose();
    }
    _bankHistoryRowFocusNodes.clear();
    for (final node in _bulkRowFocusNodes.values) {
      node.dispose();
    }
    _bulkRowFocusNodes.clear();
    for (final node in _batchRowFocusNodes.values) {
      node.dispose();
    }
    _batchRowFocusNodes.clear();
    _paymentProofController.dispose();
    for (final node in _paymentHandoffRowFocusNodes.values) {
      node.dispose();
    }
    _paymentHandoffRowFocusNodes.clear();
    _budgetPlanFactController.dispose();
    _holdingConsolidationController.dispose();
    for (final node in _holdingRowFocusNodes.values) {
      node.dispose();
    }
    _holdingRowFocusNodes.clear();
    _deferralController.dispose();
    for (final node in _deferralRowFocusNodes.values) {
      node.dispose();
    }
    _deferralRowFocusNodes.clear();
    _budgetPeriodController.dispose();
    _budgetPlanMinorController.dispose();
    _budgetBasisController.dispose();
    _budgetExecutionMinorController.dispose();
    for (final node in _budgetRowFocusNodes.values) {
      node.dispose();
    }
    _budgetRowFocusNodes.clear();
    _ukepSigningController.dispose();
    for (final node in _ukepRowFocusNodes.values) {
      node.dispose();
    }
    _ukepRowFocusNodes.clear();
    _edoHistoryController.dispose();
    _edoReplyReasonController.dispose();
    for (final node in _edoRowFocusNodes.values) {
      node.dispose();
    }
    _edoRowFocusNodes.clear();
    _ocrReviewController.dispose();
    _globalSearchToggleFocus.dispose();
    _savedTargetsToggleFocus.dispose();
    _supportCodeToggleFocus.dispose();
    _clearPaletteRowFocusNodes();
    for (final node in _signalFocusNodes.values) {
      node.dispose();
    }
    _signalFocusNodes.clear();
    for (final node in _ownerRowFocusNodes.values) {
      node.dispose();
    }
    _ownerRowFocusNodes.clear();
    _paymentApprovalController.dispose();
    super.dispose();
  }

  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '', errorSupportRef = '';
  String lastDraft = '', panel = '', _panelReturnTo = '', section = '';
  String _correctionEntry = '', _correctionDate = '', _correctionReason = '';
  bool _openedCorrectionFromInspector = false;
  CorrectionDraftState _correctionDraftState = const CorrectionDraftState();
  String _transientNotice = '';
  String orgTitle = '', period = '', freshness = '', selectedDay = '';
  String _snapshotId = '', _asOfDay = '', _currency = '', _permissionsVersion = '';
  Set<String> _effectiveAbilities = <String>{};
  int _horizonDays = 30;
  String _originSignalId = '', _dayError = '', _dayErrorSupportRef = '';
  OwnerDayDrilldownTarget? _activeDayTarget;
  OwnerCashDaySnapshot? _daySnapshot;
  OwnerBankReconciliationBasis? _dayReconciliationBasis;
  String _dayLastConfirmedVersion = '';
  bool _dayLoading = false,
      _daySnapshotMismatch = false,
      _daySnapshotMissing = false,
      _dayMissingInSnapshot = false,
      _dayIncomplete = false,
      _dayAuthDenied = false;
  String? _treasuryCalendarAutoLoadKey;
  List<String> rail = [], help = [];
  List<OwnerRouteKey> ownerAllowedKeys = const <OwnerRouteKey>[OwnerRouteKey.cockpit];
  OwnerRouteKey ownerActiveKey = OwnerRouteKey.cockpit;
  String ownerFilter = '', ownerSearchQuery = '', ownerNavNotice = '', _ownerSelectedRowId = '';
  String _pendingRefusedOwnerRoute = '';
  String _ownerActionUnavailableLabel = '', _ownerActionUnavailableReason = '';
  String _ownerInspectorMode = '';
  TaxDeadlinePanelState _taxDeadlineState = const TaxDeadlinePanelState(
    kind: TaxDeadlinePanelKind.idle,
  );
  LogisticsPanelState _logisticsState = const LogisticsPanelState(
    kind: LogisticsPanelKind.idle,
  );
  JournalChainState _journalChainState = const JournalChainState(
    kind: JournalChainKind.idle,
  );
  OwnerApprovalsSourceState _ownerApprovalsState = OwnerApprovalsSourceState.unknown;
  String _ownerApprovalsError = '', _ownerApprovalsSupportRef = '';
  int _ownerApprovalsRequestEpoch = 0;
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
        _restoreExpectedDocId = '';
        _restoreBaseAlreadyReloaded = false;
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
      _openedCorrectionFromInspector = false;
      _ownerActionUnavailableLabel = '';
      _ownerActionUnavailableReason = '';
      _ownerInspectorMode = '';
      final restoreTarget = _panelOriginFocus;
      _panelOriginFocus = null;
      _restoreFocusNode(restoreTarget);
    }
  }

  void _closeTopPanel() {
    if (panel.isEmpty) return;
    final closingExtension = panel == 'extension';
    if (_panelReturnTo.isNotEmpty) {
      final backPanel = _panelReturnTo;
      setState(() {
        if (closingExtension) _clearExtensionState();
        _panelReturnTo = '';
        panel = backPanel;
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || panel.isEmpty) return;
        panelScopeFocus.requestFocus();
      });
      return;
    }
    setState(() {
      if (closingExtension) _clearExtensionState();
      _setPanel('');
    });
  }

  void toggle(String value) {
    if (_isSwitchConfirmActive && !(value == 'correction' && _hasBlockingPendingAction)) {
      return;
    }
    if (panel == value) {
      _closeTopPanel();
      return;
    }
    if (value == 'help') {
      _clearHelpContextOverride();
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
    if (role == 'primary_accountant' &&
        _primaryLastDraft.isNotEmpty &&
        _primaryLastDraftOrgId == org) {
      return _primaryLastDraft;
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

  void _saveCurrentRoleState() {
    if (active.isEmpty) return;
    _saveCurrentRoleCorrection();
    if (period.isNotEmpty) _rolePeriods[active] = period;
    if (active == 'owner' && ownerAllowedKeys.isNotEmpty) {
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
      if (_permissionsVersion.isNotEmpty) {
        _rolePermissionsVersions[active] = _permissionsVersion;
      } else {
        _rolePermissionsVersions.remove(active);
      }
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
    _primaryLastDraft = '';
    _primaryLastDraftOrgId = '';
    _restoreExpectedDocId = '';
    _restoreBaseAlreadyReloaded = false;
    panel = '';
    _panelReturnTo = '';
    _panelOriginFocus = null;
    _menuOriginFocus = null;
    _switchConfirmOriginFocus = null;
    _correctionEntry = '';
    _correctionDate = '';
    _correctionReason = '';
    _correctionRole = '';
    _openedCorrectionFromInspector = false;
    if (!preserveReceipt) {
      _correctionAttemptKey = '';
      _correctionAcceptedReceiptId = '';
      _correctionAcceptedAggId = '';
      _correctionResult = '';
    }
    _correctionBusy = false;
    _correctionReconciling = false;
    _correctionDraftState = const CorrectionDraftState();
    _transientNotice = '';
    section = '';
    orgTitle = '';
    period = '';
    freshness = '';
    selectedDay = '';
    _snapshotId = '';
    _dayLastConfirmedVersion = '';
    _asOfDay = '';
    _currency = '';
    _permissionsVersion = '';
    _effectiveAbilities = <String>{};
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
    _savedTargetController.clearOnLogoutOrColdStart();
    _supportCodeController.clearOnCollapseOrRevocation();
    _clearHelpContextOverride();
    _openedFromPaletteKey = '';
    _palettePreferredDocId = '';
    _clearExtensionState();
    _orgPluginsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _orgRolesController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _orgStudioController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _orgSettingsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _orgArchiveMenuExpanded = false;
    _orgArchiveController.clearOnRevocationOrPause();
    _partnerHandoverController.clearOnRevocationOrPause();
    _instancePluginsController.clearOnContextChange(
      instanceId: widget.instanceId ?? '',
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _instanceRolesController.clearOnContextChange(
      instanceId: widget.instanceId ?? '',
      permissionsVersion: '',
    );
    _instanceLicensingController.clearOnContextChange(
      instanceId: widget.instanceId ?? '',
      permissionsVersion: '',
    );
    _instanceSystemController.clearOnContextChange(
      instanceId: widget.instanceId ?? '',
      permissionsVersion: '',
    );
    _auditorOsvController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
      expiresAtUtcMs: null,
    );
    _auditorDocsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
      expiresAtUtcMs: null,
    );
    _auditorRegistersController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
      expiresAtUtcMs: null,
    );
    _auditorHistoryController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
      expiresAtUtcMs: null,
    );
    _paymentApprovalAutoLoadKey = null;
    _paymentApprovalController.clearOnRevocation(preserveAttemptKey: preserveReceipt);
    _warehouseStockController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      directionId: widget.directionId,
      warehouseId: widget.warehouseId,
      permissionsVersion: '',
    );
    _warehouseSellersController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _warehouseStocktakeController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _assetsStockController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      directionId: widget.directionId,
      warehouseId: widget.warehouseId,
      permissionsVersion: '',
    );
    _hrOrdersController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _hrOrderDateController.clear();
    _hrOrderDurationController.text = '1000';
    _hrTimesheetsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _hrTimesheetPeriodController.clear();
    _hrPayrollRunsController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _hrPayrollPeriodController.clear();
    _cfoMgmtPnlController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _cfoPnlPeriodController.clear();
    _cfoWhatIfController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _cfoWhatIfDeltaController.text = '2000000';
    _primaryReconController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _primaryReconPeriodController.clear();
    _primaryReconCounterpartyController.clear();
    _hrPiiController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _monthCloseController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _partiesController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
      nameController: _partiesNameController,
      fingerprintController: _partiesFingerprintController,
    );
    _monthCloseConsentController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _monthCloseDecisionController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      period: '',
      permissionsVersion: '',
    );
    _monthCloseTab = McSectionTab.readiness;
    _monthCloseDecisionReturnFindingKey = '';
    _monthCloseAckReasonController.clear();
    _monthCloseDecisionReasonController.clear();
    _monthCloseFilterController.clear();
    _clearTaxReturnAttempts();
    _taxReturnExportController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      roleId: '',
      permissionsVersion: '',
    );
    _taxReturnFilterController.clear();
    _taxReturnFilingController.bindContext(
      orgId: widget.orgId ?? '',
      roleId: '',
      permissionsVersion: '',
      actorKind: widget.taxReturnActorKind,
      isAssistant: widget.taxReturnIsAssistant,
      clientVersion: widget.taxReturnClientVersion,
    );
    _taxReturnSubmitController.bindContext(
      orgId: widget.orgId ?? '',
      roleId: '',
      permissionsVersion: '',
      actorKind: widget.taxReturnActorKind,
      isAssistant: widget.taxReturnIsAssistant,
      clientVersion: widget.taxReturnClientVersion,
    );
    _taxReturnReceiptsController.bindContext(
      orgId: widget.orgId ?? '',
      roleId: '',
      permissionsVersion: '',
      clientVersion: widget.taxReturnClientVersion,
    );
    _taxReturnAuthorityController.clear();
    _clearRuleUpdateAttempts();
    _ruleUpdatesOpen = false;
    _ruleUpdateOriginFocus = null;
    _ruleUpdateController.setScope(
      orgId: widget.orgId ?? '',
      role: '',
      canManageRegcontent: false,
    );
    _ruleUpdateController.clearOnRevocation();
    _bankRequestDraftOpen = false;
    _bankRequestArticleController.clear();
    _bankRequestAmountController.clear();
    _holdingConsolidationController.clearOnRevocation();
    _ocrReviewController.resetForScope(
      orgId: widget.orgId ?? '',
      role: '',
      permissionsVersion: '',
    );
    _lastOcrUploadPick = null;
    _deferralController.syncScope(
      nextOrgId: widget.orgId ?? '',
      nextRole: '',
      nextPermissionsVersion: '',
    );
    _finBridgeController.clearOnContextChange(
      orgId: widget.orgId ?? '',
      permissionsVersion: '',
    );
    _fbCursorController.clear();
    _fbSearchController.clear();
    _fbAssigneeController.clear();
    _fbNoteController.clear();
    ownerNavNotice = '';
    _pendingRefusedOwnerRoute = '';
    _ownerActionUnavailableLabel = '';
    _ownerActionUnavailableReason = '';
    _ownerInspectorMode = '';
    _taxDeadlineState = const TaxDeadlinePanelState(kind: TaxDeadlinePanelKind.idle);
    _logisticsState = const LogisticsPanelState(kind: LogisticsPanelKind.idle);
    _journalChainState = const JournalChainState(kind: JournalChainKind.idle);
    _ownerApprovalsState = OwnerApprovalsSourceState.unknown;
    _ownerApprovalsError = '';
    _ownerApprovalsSupportRef = '';
    ++_ownerApprovalsRequestEpoch;
    _ownerSelectedRowId = '';
    _roleFilters.clear();
    _roleSelectedRows.clear();
    _roleSections.clear();
    _rolePeriods.clear();
    _roleSelectedDays.clear();
    _roleOriginSignals.clear();
    _roleDayTargets.clear();
    _rolePermissionsVersions.clear();
    _roleBackStacks.clear();
    _chiefSentIds.clear();
    _chiefSession.clear();
    _primaryDocsSentIds.clear();
    _primaryDocsSession.clear();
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
    _dayReconciliationBasis = null;
    _dayLoading = false;
    _daySnapshotMismatch = false;
    _daySnapshotMissing = false;
    _dayMissingInSnapshot = false;
    _dayIncomplete = false;
    _dayAuthDenied = false;
    _treasuryCalendarAutoLoadKey = null;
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
    final rawAbilities = source['abilities'] ??
        source['effectiveAbilities'] ??
        source['abilityKeys'] ??
        opCtx?['abilities'] ??
        opCtx?['effectiveAbilities'] ??
        opCtx?['abilityKeys'];
    if (rawAbilities is List<Object?>) {
      _effectiveAbilities = rawAbilities
          .map((e) => e?.toString().trim() ?? '')
          .where((e) => e.isNotEmpty)
          .toSet();
    }
    final rawHorizon = source['horizonDays'] ?? rawForecast?['horizonDays'];
    if (rawHorizon is int && (rawHorizon == 30 || rawHorizon == 90)) {
      _horizonDays = rawHorizon;
    }
    _orgArchiveController.syncContext(
      orgId: widget.orgId ?? '',
      role: active,
      permissionsVersion: _permissionsVersion,
    );
    _partnerHandoverController.syncContext(
      orgId: widget.orgId ?? '',
      role: active,
      permissionsVersion: _permissionsVersion,
    );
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
    _bankImportController.clearOnRevocation();
    _edoHistoryController.clearOnRevocation();
    _clearTaxReturnAttempts();
    _taxReturnExportController.clearOnRevocation();
    _taxReturnFilingController.clearOnRevocation();
    _taxReturnSubmitController.clearOnRevocation(keepPendingKeyForSuccessor: false);
    _taxReturnReceiptsController.clearOnRevocation();
    _clearRuleUpdateAttempts();
    _ruleUpdatesOpen = false;
    _ruleUpdateController.clearOnRevocation(
      message: 'Контекст компании не совпадает с выбранной областью',
    );
    _orgArchiveMenuExpanded = false;
    _orgArchiveController.clearOnRevocationOrPause();
    _partnerHandoverController.clearOnRevocationOrPause();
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
      } else if ((active == 'chief_accountant' || active == 'cfo') &&
          section == 'close' &&
          _monthCloseTab != McSectionTab.readiness) {
        _returnFromMonthCloseConsent();
      } else if ((active == 'chief_accountant' || active == 'cfo') &&
          section == 'close' &&
          _monthCloseController.drilldownStatus != McDrilldownStatus.none) {
        _closeMonthCloseDrilldown();
      } else if (_ruleUpdatesOpen && !_isProtectedViewClosed) {
        final isWide =
            (MediaQuery.maybeSizeOf(context)?.width ?? _kWideBreakpointPx) >= _kWideBreakpointPx;
        if (!isWide && _ruleUpdateController.showJournal) {
          _ruleUpdateController.closeJournalView();
        } else {
          _closeRuleUpdates();
        }
      } else if (_isTaxReturnVisibleSection &&
          _taxReturnExportController.detailPanel != TaxReturnDetailPanel.none) {
        _backFromTaxReturnDetail();
      } else if (active == 'chief_accountant' &&
          section == 'finbridge_recon' &&
          _finBridgeController.hasOpenFact) {
        _closeFinBridgeFact();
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
    if (!menuOpen && panel.isEmpty && _ruleUpdatesOpen && !_isProtectedViewClosed) {
      final isWide =
          (MediaQuery.maybeSizeOf(context)?.width ?? _kWideBreakpointPx) >= _kWideBreakpointPx;
      if (!isWide && _ruleUpdateController.showJournal) {
        _ruleUpdateController.closeJournalView();
      } else {
        _closeRuleUpdates();
      }
      return true;
    }
    return false;
  }

  @override
  void initState() {
    super.initState();
    _warehouseStocktakeController.addListener(_onStocktakeChanged);
    _chiefSession.onBackAvailabilityChanged = (value) {
      if (mounted && _chiefCanGoBack.value != value) {
        _chiefCanGoBack.value = value;
      }
    };
    _primaryDocsSession.onBackAvailabilityChanged = (value) {
      if (mounted && _primaryDocsCanGoBack.value != value) {
        _primaryDocsCanGoBack.value = value;
      }
    };
    WidgetsBinding.instance.addObserver(this);
    HardwareKeyboard.instance.addHandler(_handleHardwareEscape);
    _bankHistoryController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      allowHistoryEditing: widget.bankAllowHistoryEditing,
    );
    _bankHistoryController.attachSnapshotStore(widget.bankHistorySnapshotStore);
    _syncBulkDecisionContext();
    _bulkDecisionController.attachSnapshotStore(widget.bankBulkDecisionSnapshotStore);
    if (_bankHistoryController.attemptKeySearch.isNotEmpty) {
      _bankAttemptSearchController.text = _bankHistoryController.attemptKeySearch;
    }
    open();
  }

  @override
  void didUpdateWidget(AfDualPersonaShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.allowDeferralRequest != oldWidget.allowDeferralRequest) {
      _deferralController.setAllowNewRequest(widget.allowDeferralRequest);
    }
    if (widget.holdingCanRead != oldWidget.holdingCanRead ||
        !_sameHoldingDirections(
          widget.holdingAllowedDirections,
          oldWidget.holdingAllowedDirections,
        ) ||
        widget.holdingClientVersion != oldWidget.holdingClientVersion) {
      _syncHoldingContext(notify: false);
    }
    if (widget.bankHistorySnapshotStore != oldWidget.bankHistorySnapshotStore) {
      _bankHistoryController.attachSnapshotStore(widget.bankHistorySnapshotStore);
    }
    if (widget.orgArchiveTaskStore != oldWidget.orgArchiveTaskStore) {
      _orgArchiveController.attachTaskStore(widget.orgArchiveTaskStore);
    }
    if (widget.partnerHandoverAttemptStore != oldWidget.partnerHandoverAttemptStore) {
      _partnerHandoverController.attachAttemptStore(widget.partnerHandoverAttemptStore);
    }
    if (widget.bankBulkDecisionSnapshotStore != oldWidget.bankBulkDecisionSnapshotStore) {
      _bulkDecisionController.attachSnapshotStore(widget.bankBulkDecisionSnapshotStore);
    }
    if (widget.bankBulkDecisionCanDecide != oldWidget.bankBulkDecisionCanDecide ||
        widget.bankBulkDecisionCanQueue != oldWidget.bankBulkDecisionCanQueue ||
        widget.bankClientVersion != oldWidget.bankClientVersion) {
      _syncBulkDecisionContext();
    }
    if (widget.bankBatchPostingCanPost != oldWidget.bankBatchPostingCanPost ||
        widget.bankBatchPostingEnabled != oldWidget.bankBatchPostingEnabled ||
        widget.bankClientVersion != oldWidget.bankClientVersion) {
      _syncBatchPostingContext();
    }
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
        _warehouseSellersController.clearOnContextChange(
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
        );
        _warehouseStocktakeController.clearOnContextChange(
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
        );
        _assetsStockController.clearOnContextChange(
          orgId: widget.orgId ?? '',
          directionId: widget.directionId,
          warehouseId: widget.warehouseId,
          permissionsVersion: _permissionsVersion,
        );
      });
      if (active == 'warehouse_marketplace' && section == 'stock') {
        _loadWarehouseStock();
      } else if (active == 'warehouse_marketplace' && section == 'sellers') {
        _loadWarehouseSellers();
      } else if (active == 'warehouse_marketplace' && section == 'stocktakes') {
        _loadWarehouseStocktakes();
      } else if (active == 'chief_accountant' && section == 'assets_stock') {
        _loadAssetsStock();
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
    if (ownerAllowedKeys.isEmpty) {
      section = '';
      _pendingRefusedOwnerRoute = rawRoute;
      ownerNavNotice =
          'Раздел «${parsed.section}» недоступен: для текущей роли нет разрешённых разделов.';
      return;
    }
    final resolved = resolveOwnerRoute(parsed.section);
    if (resolved != null && ownerAllowedKeys.contains(resolved.routeKey)) {
      _pendingRefusedOwnerRoute = '';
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
    _pendingRefusedOwnerRoute = rawRoute;
    ownerNavNotice =
        'Раздел «${parsed.section}» недоступен для текущей роли. Показан последний разрешённый раздел.';
  }

  void _retryRefusedOwnerRoute() {
    final pending = _pendingRefusedOwnerRoute;
    if (pending.isEmpty) return;
    unawaited(_reloadShellAndRetryRoute(pending));
  }

  Future<void> _reloadShellAndRetryRoute(String routeToRetry) async {
    final hadRoute = routeToRetry;
    final prevAllowed = ownerAllowedKeys.isNotEmpty;
    final prevSection = ownerActiveKey;
    final prevFilter = ownerFilter;
    final prevSignal = _originSignalId;
    final prevDay = selectedDay;
    final prevRow = _ownerSelectedRowId;
    final prevTarget = _activeDayTarget;
    final prevBack = List<OwnerNavBackEntry>.from(ownerBackStack);
    await open(notifyStart: false);
    if (!mounted || active != 'owner') return;
    setState(() {
      if (prevAllowed && ownerAllowedKeys.contains(prevSection)) {
        final alreadyOnTarget = ownerActiveKey != prevSection || ownerFilter != prevFilter;
        if (alreadyOnTarget &&
            (prevBack.isEmpty || prevBack.last.section != prevSection || prevBack.last.filter != prevFilter)) {
          ownerBackStack = [
            ...prevBack,
            OwnerNavBackEntry(
              section: prevSection,
              filter: prevFilter,
              originSignalId: prevSignal,
              selectedDay: prevDay,
              selectedRowId: prevRow,
              dayTarget: prevTarget,
            ),
          ];
        }
      }
      _applyOwnerRouteInput(hadRoute, recordBack: true);
    });
    if (ownerNavNotice.isEmpty) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || active != 'owner' || ownerAllowedKeys.isEmpty) return;
        ownerHeadingFocus.requestFocus();
      });
    }
  }

  Future<void> _loadOwnerApprovals(int contextEpoch) async {
    final api = widget.api;
    final approvalsApi = api is OwnerApprovalsApi ? api as OwnerApprovalsApi : null;
    if (approvalsApi == null) {
      if (!mounted || contextEpoch != _contextEpoch || active != 'owner') return;
      setState(() {
        ownerApprovals = const <PersonaJson>[];
        _ownerApprovalsState = OwnerApprovalsSourceState.unavailable;
        _ownerApprovalsError = '';
        _ownerApprovalsSupportRef = '';
      });
      return;
    }
    final reqEpoch = ++_ownerApprovalsRequestEpoch;
    final reqOrg = widget.orgId ?? '';
    setState(() {
      _ownerApprovalsState = OwnerApprovalsSourceState.unknown;
      _ownerApprovalsError = '';
      _ownerApprovalsSupportRef = '';
    });
    try {
      final raw = await approvalsApi.loadApprovals();
      if (!mounted ||
          contextEpoch != _contextEpoch ||
          reqEpoch != _ownerApprovalsRequestEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != 'owner') {
        return;
      }
      final list = extractApprovalsPayload(raw);
      if (list == null) {
        setState(() {
          ownerApprovals = const <PersonaJson>[];
          _ownerApprovalsState = OwnerApprovalsSourceState.unavailable;
          _ownerApprovalsError = 'aifina.client.invalid_response';
          _ownerApprovalsSupportRef = '';
        });
        return;
      }
      setState(() {
        ownerApprovals = list;
        _ownerApprovalsState = OwnerApprovalsSourceState.available;
        _ownerApprovalsError = '';
        _ownerApprovalsSupportRef = '';
      });
    } catch (e) {
      if (!mounted ||
          contextEpoch != _contextEpoch ||
          reqEpoch != _ownerApprovalsRequestEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != 'owner') {
        return;
      }
      final authDenied = _isAuthFailure(e);
      setState(() {
        ownerApprovals = const <PersonaJson>[];
        _ownerApprovalsState = authDenied
            ? OwnerApprovalsSourceState.denied
            : OwnerApprovalsSourceState.unavailable;
        _ownerApprovalsError = _message(e);
        _ownerApprovalsSupportRef = _safeSupportRef(e);
      });
    }
  }

  void _requestRoleSwitch(PersonaJson destination) {
    if (busy || _switchSaving || _switchReconciling || _isSwitchConfirmActive) return;
    final targetRole = destination['role'] as String?;
    if (targetRole == null || targetRole == active) return;
    if (_hasBlockingPendingAction ||
        _hasUnsavedCorrectionDraft ||
        _hasUnsavedWorkbenchDraft) {
      _savedTargetController.requestLeave(hasDirtyInput: true, userConfirmed: false);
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
      !_hasBlockingPendingAction &&
      widget.orgId != null &&
      widget.orgId!.isNotEmpty &&
      _correctionEntry.trim().isNotEmpty &&
      _correctionDate.trim().isNotEmpty &&
      _correctionReason.trim().isNotEmpty;

  Future<PersonaJson> _readReconciliationResult({
    required String attemptKey,
    required String entryId,
  }) async {
    final api = widget.api;
    if (api is ActionResultApi) {
      return (api as ActionResultApi).readActionResult(
        attemptKey,
        commandKey: 'ledger.red_storno',
      );
    }
    return api.load('studio.journal', entryId.isNotEmpty ? entryId : attemptKey);
  }

  ({_ActionStatus status, String receiptRef, String note}) _evaluateReconciliation(
    PersonaJson response, {
    required String attemptKey,
    String expectedAggId = '',
    String expectedReceiptId = '',
  }) {
    if (response['envelopeKind'] == 'action_result') {
      final respOrg = response['orgId'];
      final respRole = response['role'];
      final respKey = response['attemptKey'];
      final orgOk = widget.orgId == null ||
          widget.orgId!.isEmpty ||
          respOrg == null ||
          respOrg == widget.orgId;
      final roleOk = active.isEmpty || respRole == null || respRole == active;
      final keyOk = respKey == attemptKey;
      if (!orgOk || !roleOk || !keyOk) {
        return (
          status: _ActionStatus.uncertain,
          receiptRef: expectedReceiptId.isNotEmpty ? expectedReceiptId : expectedAggId,
          note: 'Ответ сверки не соответствует текущей компании, роли или ключу — повтор не выполнялся.',
        );
      }
      final result = response['result'];
      final effects = response['effects'];
      final rawReceipt = response['receiptId'];
      final safeReceipt = rawReceipt is String ? _safeRef(rawReceipt) : '';
      final rawObj = response['objectId'];
      final safeObj = rawObj is String ? _safeRef(rawObj) : '';
      if (result == 'accepted' && effects == 1 && safeReceipt.isNotEmpty) {
        return (
          status: _ActionStatus.committed,
          receiptRef: safeReceipt,
          note: safeObj.isNotEmpty ? 'Объект · $safeObj' : '',
        );
      }
      if (result == 'rejected_no_effect' && effects == 0) {
        return (
          status: _ActionStatus.rejected,
          receiptRef: '',
          note: 'Операция отклонена без предметного эффекта.',
        );
      }
      return (
        status: _ActionStatus.uncertain,
        receiptRef: expectedReceiptId.isNotEmpty ? expectedReceiptId : expectedAggId,
        note: 'Исход операции не подтверждён (result=${result ?? 'unknown'}, effects=${effects ?? 'unknown'}) — повтор не выполнялся.',
      );
    }
    final respKey = response['cmdReceiptId'];
    final respIdem = response['idempotencyKey'];
    final respJournal = response['journalEntryId'];
    final respAgg = response['aggregateId'];
    final safeJournal = respJournal is String ? _safeRef(respJournal) : '';
    final safeAgg = respAgg is String ? _safeRef(respAgg) : '';
    final safeKey = respKey is String ? _safeRef(respKey) : '';
    final hasRef = safeJournal.isNotEmpty || safeAgg.isNotEmpty || safeKey.isNotEmpty;
    final matched = hasRef &&
        (respKey == attemptKey ||
            respIdem == attemptKey ||
            (expectedReceiptId.isNotEmpty && respKey == expectedReceiptId) ||
            (expectedAggId.isNotEmpty &&
                (respJournal == expectedAggId || respAgg == expectedAggId)));
    if (matched) {
      return (
        status: _ActionStatus.committed,
        receiptRef: safeJournal.isNotEmpty
            ? safeJournal
            : (safeKey.isNotEmpty ? safeKey : safeAgg),
        note: '',
      );
    }
    return (
      status: _ActionStatus.uncertain,
      receiptRef: expectedReceiptId.isNotEmpty ? expectedReceiptId : expectedAggId,
      note: 'Сверка квитанции по ключу недоступна (studio.journal возвращает только journalEntryId); повтор не выполнялся.',
    );
  }

  void _clearCorrectionDraftFields() {
    _correctionEntry = '';
    _correctionDate = '';
    _correctionReason = '';
    _correctionRole = '';
    _openedCorrectionFromInspector = false;
    _correctionAttemptKey = '';
    _correctionAcceptedReceiptId = '';
    _correctionAcceptedAggId = '';
    _correctionResult = '';
    _correctionDraftState = const CorrectionDraftState();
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
    _correctionRole = active;
    setState(() {
      _switchSaving = true;
      _lastAction = _LastActionState(
        goal: 'Исправление записи (сторно)',
        status: _ActionStatus.pending,
        attemptKey: attemptKey,
      );
      _transientNotice = '';
    });
    String aggId = '';
    String receiptId = '';
    try {
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        {'entryId': entryId, 'occurredOn': occurredOn, 'reason': reasonText},
        org,
        attemptKey,
      );
      if (!mounted || epoch != _contextEpoch) return;
      final data = response['data'];
      final rawAgg = response['aggregateId'] ??
          (data is PersonaJson ? (data['aggregateId'] ?? data['stornoEntryId'] ?? data['entryId']) : null);
      final meta = response['meta'];
      final rawReceipt = response['cmdReceiptId'] ??
          (meta is PersonaJson ? meta['cmdReceiptId'] : null) ??
          (data is PersonaJson ? data['cmdReceiptId'] : null);
      aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      receiptId = rawReceipt is String ? _safeRef(rawReceipt) : '';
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
      _correctionAcceptedReceiptId = receiptId;
      _correctionAcceptedAggId = aggId;
    } catch (e) {
      if (!mounted || epoch != _contextEpoch) return;
      if (_isAuthFailure(e)) {
        await _handleRevocation(epoch, e);
        return;
      }
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      if (_isUnknownOutcomeFailure(e)) {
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
          _correctionAcceptedReceiptId = '';
          _correctionAcceptedAggId = '';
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
      if (mounted && epoch == _contextEpoch) setState(() => _switchSaving = false);
      return;
    }

    // Write is ALREADY ACCEPTED — re-read errors MUST NEVER downgrade to rejected
    // or clear `_correctionAttemptKey` (L17A-02).
    final fallbackReceiptRef = receiptId.isNotEmpty ? receiptId : aggId;
    try {
      final reread = await _readReconciliationResult(
        attemptKey: attemptKey,
        entryId: entryId,
      );
      if (!mounted || epoch != _contextEpoch) return;
      final verdict = _evaluateReconciliation(
        reread,
        attemptKey: attemptKey,
        expectedAggId: aggId,
        expectedReceiptId: receiptId,
      );
      if (verdict.status != _ActionStatus.committed) {
        setState(() {
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            receiptRef: fallbackReceiptRef,
            note: verdict.note.isNotEmpty
                ? verdict.note
                : 'Повторное чтение не подтвердило квитанцию — повтор и переход не выполнялись.',
          );
          _transientNotice = 'Проверяем результат · $attemptKey. Команда принята, повторное чтение не подтверждено — переход удержан.';
        });
        return;
      }
      final verifiedRef = verdict.receiptRef.isNotEmpty ? verdict.receiptRef : fallbackReceiptRef;
      _saveCurrentRoleState();
      setState(() {
        _switchSaving = false;
        _lastAction = _LastActionState(
          goal: 'Исправление записи (сторно)',
          status: _ActionStatus.committed,
          attemptKey: attemptKey,
          receiptRef: verifiedRef,
        );
        _clearCorrectionDraftFields();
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
        setState(() {
          _switchSaving = false;
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            receiptRef: fallbackReceiptRef,
            errorCode: _safeCode(e),
            supportRef: _safeSupportRef(e),
            note: 'Команда принята, но повторное чтение отклонено по правам. Повтор не выполнялся.',
          );
        });
        await _handleRevocation(epoch, e);
        return;
      }
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      setState(() {
        _lastAction = _LastActionState(
          goal: 'Исправление записи (сторно)',
          status: _ActionStatus.uncertain,
          attemptKey: attemptKey,
          receiptRef: fallbackReceiptRef,
          errorCode: code,
          supportRef: ref,
          note: 'Команда принята ($fallbackReceiptRef), но повторное чтение не удалось. Ключ сохранён — повтор отправки заблокирован.',
        );
        _transientNotice = 'Проверяем результат · $attemptKey. Команда принята, но чтение не удалось — повтор не выполнялся.';
      });
    } finally {
      if (mounted && epoch == _contextEpoch && _switchSaving) {
        setState(() => _switchSaving = false);
      }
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
      final response = await _readReconciliationResult(
        attemptKey: current.attemptKey,
        entryId: entryId,
      );
      if (!mounted || epoch != _contextEpoch) return;
      final verdict = _evaluateReconciliation(
        response,
        attemptKey: current.attemptKey,
        expectedAggId: _correctionAcceptedAggId,
        expectedReceiptId: _correctionAcceptedReceiptId.isNotEmpty
            ? _correctionAcceptedReceiptId
            : current.receiptRef,
      );
      if (verdict.status == _ActionStatus.committed) {
        _saveCurrentRoleState();
        final receiptRef = verdict.receiptRef.isNotEmpty ? verdict.receiptRef : current.receiptRef;
        setState(() {
          _switchReconciling = false;
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.committed,
            attemptKey: current.attemptKey,
            receiptRef: receiptRef,
          );
          _clearCorrectionDraftFields();
          _pendingRoleSwitch = null;
          _switchConfirmOriginFocus = null;
          panel = '';
          _panelReturnTo = '';
          _panelOriginFocus = null;
          _transientNotice = 'Квитанция подтверждена · $receiptRef.';
        });
        _saveCurrentRoleState();
        await select(target, true);
      } else if (verdict.status == _ActionStatus.rejected) {
        setState(() {
          _correctionAttemptKey = '';
          _correctionAcceptedReceiptId = '';
          _correctionAcceptedAggId = '';
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.rejected,
            attemptKey: current.attemptKey,
            note: verdict.note,
          );
          _transientNotice = verdict.note.isNotEmpty
              ? verdict.note
              : 'Операция отклонена без эффекта.';
        });
      } else {
        setState(() {
          _transientNotice =
              'Проверяем результат · ${current.attemptKey}. ${verdict.note}';
        });
      }
    } catch (e) {
      if (!mounted || epoch != _contextEpoch) return;
      if (_isAuthFailure(e)) {
        setState(() => _switchReconciling = false);
        await _handleRevocation(epoch, e);
        return;
      }
      final incompatible = e is ProblemDetails && e.status == 422;
      final notFound = e is ProblemDetails && e.status == 404;
      setState(() {
        _transientNotice = incompatible
            ? 'Проверяем результат · ${current.attemptKey}. Контракт чтения studio.journal требует DocumentId и не поддерживает сверку по ключу команды — повтор не выполнялся.'
            : notFound
            ? 'Проверяем результат · ${current.attemptKey}. Запись о попытке не найдена — повтор не выполнялся.'
            : 'Проверяем результат · ${current.attemptKey}. Нет связи — повтор не выполнялся.';
      });
    } finally {
      if (mounted && epoch == _contextEpoch && _switchReconciling) {
        setState(() => _switchReconciling = false);
      }
    }
  }

  /// Live read-only pre-check against `studio.shell` for inspector-opened corrections.
  Future<CorrectionSourceCheck> _defaultCheckCorrectionSourceState(
    String entryId,
    String? expectedVersion,
  ) async {
    if (contextMismatch || _isProtectedViewClosed || active.isEmpty) {
      return const CorrectionSourceCheck.forbidden(
        reason: 'Контекст компании или полномочия не подтверждены.',
      );
    }
    if (snapshotOffline) {
      return const CorrectionSourceCheck.staleVersion(
        reason: 'Нет актуального снимка — повторите проверку после восстановления связи.',
      );
    }
    final expectedOrg = widget.orgId ?? '';
    if (expectedOrg.isEmpty) {
      return const CorrectionSourceCheck.forbidden(
        reason: 'Компания не выбрана — исправление недоступно.',
      );
    }
    final epoch = _contextEpoch;
    try {
      final resp = await widget.api.load('studio.shell');
      if (!mounted || epoch != _contextEpoch) {
        return const CorrectionSourceCheck.staleVersion(
          reason: 'Контекст изменился во время проверки. Сравните заново.',
        );
      }
      final respOrg = resp['orgId'];
      if (respOrg is String && respOrg.isNotEmpty && respOrg != expectedOrg) {
        setState(() => contextMismatch = true);
        return const CorrectionSourceCheck.forbidden(
          reason: 'Организация ответа не совпадает с выбранной компанией.',
        );
      }
      final nextFreshness = resp['freshness'] is String ? (resp['freshness'] as String) : '';
      if (expectedVersion != null &&
          expectedVersion.isNotEmpty &&
          nextFreshness.isNotEmpty &&
          nextFreshness != expectedVersion) {
        return CorrectionSourceCheck.staleVersion(currentVersion: nextFreshness);
      }
      final nextPeriod = resp['period'] is String ? (resp['period'] as String) : '';
      if (period.isNotEmpty && nextPeriod.isNotEmpty && nextPeriod != period) {
        return CorrectionSourceCheck.periodClosed(
          periodLabel: period,
          allowedFallbackPeriod: nextPeriod,
        );
      }
      return CorrectionSourceCheck.ok(
        currentVersion: nextFreshness.isNotEmpty ? nextFreshness : expectedVersion,
      );
    } catch (e) {
      if (_isAuthFailure(e)) {
        return CorrectionSourceCheck.forbidden(
          requestId: _safeSupportRef(e),
          reason: 'Полномочия на исправление отозваны.',
        );
      }
      final code = _safeCode(e).toLowerCase();
      if (code.contains('period')) {
        return CorrectionSourceCheck.periodClosed(
          periodLabel: period,
          allowedFallbackPeriod: widget.correctionSource?.allowedFallbackPeriod ?? '',
          requestId: _safeSupportRef(e),
        );
      }
      if (e is ProblemDetails && (e.status == 409 || code.contains('stale') || code.contains('version'))) {
        return CorrectionSourceCheck.staleVersion(
          requestId: _safeSupportRef(e),
          reason: 'Версия исходной группы изменилась. Сравните заново.',
        );
      }
      rethrow;
    }
  }

  /// Fail-closed async source reload invoked by "Сравнить заново".
  Future<bool> _refreshCorrectionSourceAsync() async {
    final expectedOrg = widget.orgId ?? '';
    if (expectedOrg.isEmpty || _isProtectedViewClosed) return false;
    final epoch = _contextEpoch;
    try {
      final resp = await widget.api.load('studio.shell');
      if (!mounted || epoch != _contextEpoch || (widget.orgId ?? '') != expectedOrg) {
        return false;
      }
      final respOrg = resp['orgId'];
      if (respOrg is String && respOrg.isNotEmpty && respOrg != expectedOrg) {
        setState(() => contextMismatch = true);
        return false;
      }
      final nextFreshness = resp['freshness'] is String ? (resp['freshness'] as String) : '';
      final nextPeriod = resp['period'] is String ? (resp['period'] as String) : '';
      setState(() {
        if (nextFreshness.isNotEmpty) freshness = nextFreshness;
        if (nextPeriod.isNotEmpty) period = nextPeriod;
        snapshotOffline = false;
      });
      return true;
    } catch (_) {
      return false;
    }
  }

  void _handleCorrectionEscalate(String reason) {
    final label = switch (reason) {
      'authority_revoked' => 'Передано решение: отзыв полномочий',
      'period_closed' => 'Передано решение: закрытый период',
      'version_conflict' => 'Передано решение: конфликт версий',
      _ => 'Передано решение по исправлению',
    };
    setState(() {
      _lastAction = _LastActionState(
        goal: 'Эскалация исправления',
        status: _ActionStatus.rejected,
        attemptKey: _correctionEntry.isNotEmpty ? _correctionEntry : 'correction',
        note: label,
      );
      _transientNotice = label;
    });
    _closeTopPanel();
  }

  /// Shell-owned submission of `ledger.red_storno` so unmounting `CorrectionPanel`
  /// while a write is in flight never drops the response or permits a duplicate POST.
  Future<void> _submitCorrectionFromPanel({
    required String entry,
    required String date,
    required String reason,
    required String attemptKey,
    CorrectionReversalMode? mode,
    List<PersonaJson>? partial,
  }) async {
    final activeStatus = _lastAction?.status;
    if (_correctionBusy ||
        _correctionReconciling ||
        activeStatus == _ActionStatus.pending ||
        activeStatus == _ActionStatus.uncertain) {
      return;
    }
    if (mode == CorrectionReversalMode.partial && (partial == null || partial.isEmpty)) {
      setState(() {
        _correctionEntry = entry;
        _correctionDate = date;
        _correctionReason = reason;
        _correctionRole = active;
        _correctionDraftState = CorrectionDraftState(
          entry: entry,
          date: date,
          reason: reason,
          mode: mode,
          proposedAmountText: _correctionDraftState.proposedAmountText,
          review: false,
          restriction: CorrectionRestrictionKind.validation,
          errorMessage:
              'Для частичного исправления требуется подготовленный состав строк (partial[]). '
              'Отправка полного сторно заблокирована — передайте расчёт или выберите «Полное сторно».',
          fallbackPeriodHint: _correctionDraftState.fallbackPeriodHint,
        );
      });
      return;
    }
    final org = widget.orgId;
    if (org == null || org.isEmpty) {
      setState(() => _correctionResult = 'Компания не выбрана — исправление недоступно.');
      return;
    }
    final epoch = _contextEpoch;
    final reqRole = active;
    final reqOrg = org;
    _correctionEntry = entry;
    _correctionDate = date;
    _correctionReason = reason;
    _correctionRole = reqRole;
    _correctionAttemptKey = attemptKey;
    setState(() {
      _correctionBusy = true;
      _correctionResult = 'Проверяем результат · $attemptKey';
      _correctionDraftState = CorrectionDraftState(
        entry: entry,
        date: date,
        reason: reason,
        mode: mode ?? _correctionDraftState.mode,
        proposedAmountText: _correctionDraftState.proposedAmountText,
        review: _correctionDraftState.review,
        restriction: CorrectionRestrictionKind.none,
        errorMessage: '',
        supportRef: '',
        fallbackPeriodHint: _correctionDraftState.fallbackPeriodHint,
        staleVersion: null,
      );
      _lastAction = _LastActionState(
        goal: 'Исправление записи (сторно)',
        status: _ActionStatus.pending,
        attemptKey: attemptKey,
      );
    });
    try {
      // Strictly match ReverseCommand (deny_unknown_fields on backend).
      final PersonaJson payload = <String, Object?>{
        'entryId': entry,
        'occurredOn': date,
        'reason': reason,
        if (mode == CorrectionReversalMode.partial && partial != null && partial.isNotEmpty)
          ...<String, Object?>{
            'mode': 'red_negative',
            'partial': partial,
          },
      };
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        payload,
        org,
        attemptKey,
      );
      if (!mounted || epoch != _contextEpoch || active != reqRole || (widget.orgId ?? '') != reqOrg) {
        return;
      }
      final data = response['data'];
      final rawAgg = response['aggregateId'] ??
          (data is PersonaJson ? (data['aggregateId'] ?? data['stornoEntryId'] ?? data['entryId']) : null);
      final meta = response['meta'];
      final rawReceipt = response['cmdReceiptId'] ??
          (meta is PersonaJson ? meta['cmdReceiptId'] : null) ??
          (data is PersonaJson ? data['cmdReceiptId'] : null);
      final aggId = rawAgg is String ? _safeRef(rawAgg) : '';
      final receiptId = rawReceipt is String ? _safeRef(rawReceipt) : '';
      if (aggId.isEmpty && receiptId.isEmpty) {
        setState(() {
          _correctionAttemptKey = attemptKey;
          _correctionResult = 'Проверяем результат · $attemptKey. Неполная квитанция — повтор не выполнялся.';
          _correctionDraftState = CorrectionDraftState(
            entry: _correctionEntry,
            date: _correctionDate,
            reason: _correctionReason,
            mode: _correctionDraftState.mode,
            proposedAmountText: _correctionDraftState.proposedAmountText,
            review: _correctionDraftState.review,
            restriction: CorrectionRestrictionKind.uncertain,
            errorMessage: 'Неполная квитанция. Сверьте результат без повтора.',
            fallbackPeriodHint: _correctionDraftState.fallbackPeriodHint,
          );
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            note: 'Неполная квитанция. Сверьте результат без повтора.',
          );
          _transientNotice = 'Связь оборвана при отправке. Статус операции проверяется.';
        });
        return;
      }
      final receiptRef = receiptId.isNotEmpty ? receiptId : aggId;
      setState(() {
        _correctionEntry = '';
        _correctionDate = '';
        _correctionReason = '';
        _correctionAttemptKey = '';
        _correctionDraftState = const CorrectionDraftState();
        _correctionResult = aggId.isNotEmpty ? 'Сторно · $aggId' : 'Сторно · $receiptRef';
        _lastAction = _LastActionState(
          goal: 'Исправление записи (сторно)',
          status: _ActionStatus.committed,
          attemptKey: attemptKey,
          receiptRef: receiptRef,
        );
        _transientNotice = 'Исправление подтверждено ($receiptRef).';
      });
    } catch (e) {
      if (!mounted || epoch != _contextEpoch || active != reqRole || (widget.orgId ?? '') != reqOrg) {
        return;
      }
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      if (_isUnknownOutcomeFailure(e)) {
        final malformed = e is FormatException || (e is ProblemDetails && e.code == 'aifina.client.invalid_response');
        final note = malformed
            ? 'Ответ повреждён — операция могла сохраниться. Сверьте квитанцию без повтора.'
            : 'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.';
        setState(() {
          _correctionAttemptKey = attemptKey;
          _correctionResult =
              'Проверяем результат · $attemptKey${code.isNotEmpty ? ' · $code' : ''}$refSuffix. '
              'Повторная отправка не выполнялась.';
          _correctionDraftState = CorrectionDraftState(
            entry: _correctionEntry,
            date: _correctionDate,
            reason: _correctionReason,
            mode: _correctionDraftState.mode,
            proposedAmountText: _correctionDraftState.proposedAmountText,
            review: _correctionDraftState.review,
            restriction: CorrectionRestrictionKind.uncertain,
            errorMessage: note,
            supportRef: ref,
            fallbackPeriodHint: _correctionDraftState.fallbackPeriodHint,
          );
          _lastAction = _LastActionState(
            goal: 'Исправление записи (сторно)',
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            errorCode: code,
            supportRef: ref,
            note: note,
          );
          _transientNotice = malformed
              ? 'Повреждённый ответ сервера. Статус операции проверяется.'
              : 'Связь оборвана при отправке. Статус операции проверяется.';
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
        fallback = widget.correctionSource?.allowedFallbackPeriod ?? '';
        final label = widget.correctionSource?.periodLabel ?? '';
        nextMsg = label.isNotEmpty
            ? 'Период $label закрыт для исправления.'
            : 'Период закрыт для исправления.';
      } else if (status == 409 ||
          lowerCode.contains('stale') ||
          lowerCode.contains('version') ||
          lowerCode.contains('conflict')) {
        nextKind = CorrectionRestrictionKind.staleVersion;
        nextMsg = 'Обнаружена более новая версия или конкурирующее сторно. Сравните заново.';
      }
      setState(() {
        _correctionAttemptKey = '';
        _correctionResult = code.isNotEmpty
            ? 'Отклонено · $code$refSuffix. Проверьте права или период.'
            : 'Проверьте период или обратитесь к главному бухгалтеру$refSuffix';
        _correctionDraftState = CorrectionDraftState(
          entry: _correctionEntry,
          date: _correctionDate,
          reason: _correctionReason,
          mode: _correctionDraftState.mode,
          proposedAmountText: _correctionDraftState.proposedAmountText,
          review: false,
          restriction: nextKind,
          errorMessage: nextMsg,
          supportRef: ref,
          fallbackPeriodHint: fallback ?? _correctionDraftState.fallbackPeriodHint,
        );
        _lastAction = _LastActionState(
          goal: 'Исправление записи (сторно)',
          status: _ActionStatus.rejected,
          attemptKey: attemptKey,
          errorCode: code,
          supportRef: ref,
        );
        _transientNotice = code.isNotEmpty
            ? 'Исправление отклонено · $code.'
            : 'Исправление отклонено.';
      });
    } finally {
      if (mounted && epoch == _contextEpoch) {
        setState(() => _correctionBusy = false);
      }
    }
  }

  /// Shell-owned read-only reconciliation for an uncertain `ledger.red_storno` attempt.
  Future<void> _reconcileCorrectionFromPanel() async {
    final current = _lastAction;
    if (_correctionReconciling ||
        _correctionBusy ||
        current == null ||
        current.status != _ActionStatus.uncertain) {
      return;
    }
    final epoch = _contextEpoch;
    final reqRole = active;
    final reqOrg = widget.orgId ?? '';
    final lookupTerm = _correctionEntry.trim().isNotEmpty ? _correctionEntry.trim() : current.attemptKey;
    setState(() => _correctionReconciling = true);
    try {
      final response = await _readReconciliationResult(
        attemptKey: current.attemptKey,
        entryId: lookupTerm,
      );
      if (!mounted || epoch != _contextEpoch || active != reqRole || (widget.orgId ?? '') != reqOrg) {
        return;
      }
      final verdict = _evaluateReconciliation(
        response,
        attemptKey: current.attemptKey,
        expectedAggId: _correctionAcceptedAggId,
        expectedReceiptId: _correctionAcceptedReceiptId.isNotEmpty
            ? _correctionAcceptedReceiptId
            : current.receiptRef,
      );
      if (verdict.status == _ActionStatus.committed) {
        final receiptRef = verdict.receiptRef.isNotEmpty ? verdict.receiptRef : current.receiptRef;
        setState(() {
          _clearCorrectionDraftFields();
          _correctionResult = 'Квитанция подтверждена · $receiptRef';
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.committed,
            attemptKey: current.attemptKey,
            receiptRef: receiptRef,
          );
          _transientNotice = 'Исправление подтверждено ($receiptRef).';
        });
      } else if (verdict.status == _ActionStatus.rejected) {
        setState(() {
          _correctionAttemptKey = '';
          _correctionAcceptedReceiptId = '';
          _correctionAcceptedAggId = '';
          _correctionResult = verdict.note;
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.rejected,
            attemptKey: current.attemptKey,
            note: verdict.note,
          );
          _transientNotice = verdict.note;
        });
      } else {
        setState(() {
          _correctionResult =
              'Проверяем результат · ${current.attemptKey}. ${verdict.note}';
          _lastAction = _LastActionState(
            goal: current.goal,
            status: _ActionStatus.uncertain,
            attemptKey: current.attemptKey,
            receiptRef: verdict.receiptRef,
            errorCode: current.errorCode,
            supportRef: current.supportRef,
            note: verdict.note,
          );
        });
      }
    } catch (e) {
      if (!mounted || epoch != _contextEpoch || active != reqRole || (widget.orgId ?? '') != reqOrg) {
        return;
      }
      final code = _safeCode(e);
      final ref = _safeSupportRef(e);
      final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
      final incompatible = e is ProblemDetails && e.status == 422;
      setState(() {
        _correctionResult = incompatible
            ? 'Проверяем результат · ${current.attemptKey}${code.isNotEmpty ? ' · $code' : ''}$refSuffix. '
                'Контракт чтения studio.journal требует DocumentId и не поддерживает сверку по ключу команды — повтор не выполнялся.'
            : code.isNotEmpty
            ? 'Проверяем результат · ${current.attemptKey} · $code$refSuffix. Повтор не выполнялся.'
            : 'Проверяем результат · ${current.attemptKey}$refSuffix. Нет связи — повтор не выполнялся.';
        _lastAction = _LastActionState(
          goal: current.goal,
          status: _ActionStatus.uncertain,
          attemptKey: current.attemptKey,
          errorCode: code.isNotEmpty ? code : current.errorCode,
          supportRef: ref.isNotEmpty ? ref : current.supportRef,
          note: incompatible
              ? 'Контракт чтения studio.journal не поддерживает сверку по ключу команды (ожидается API квитанций поставщика); повтор не выполнялся.'
              : 'Сверка не завершена; повтор не выполнялся.',
        );
      });
    } finally {
      if (mounted && epoch == _contextEpoch) {
        setState(() => _correctionReconciling = false);
      }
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
    if (_hasBlockingPendingAction) return;
    _saveCurrentRoleState();
    setState(() {
      _pendingRoleSwitch = null;
      _switchConfirmOriginFocus = null;
      _clearCorrectionDraftFields();
      if (_hasUnsavedWorkbenchDraft) {
        if (active == 'primary_accountant') {
          _primaryDocsSession.clearUnsavedDraft();
        } else {
          _chiefSession.clearUnsavedDraft();
        }
      }
      panel = '';
      _panelReturnTo = '';
      _panelOriginFocus = null;
    });
    _saveCurrentRoleState();
    unawaited(select(target, true));
  }


  void _goToOwnerSection(
    OwnerRouteKey nextKey, {
    String filter = '',
    bool recordBack = true,
    bool closeMenu = false,
  }) {
    if (ownerAllowedKeys.isEmpty || !ownerAllowedKeys.contains(nextKey)) {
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
    _pendingRefusedOwnerRoute = '';
    chat?.epoch++;
    if (closeMenu) menuOpen = false;
    if (nextKey == OwnerRouteKey.taxes &&
        _taxReturnExportController.status == TaxReturnViewStatus.idle &&
        _effectiveTaxReturnExportSource != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted &&
            active == 'owner' &&
            ownerActiveKey == OwnerRouteKey.taxes &&
            !_isProtectedViewClosed) {
          _loadTaxReturnSnapshots();
        }
      });
    }
  }

  void _ownerGoBack() {
    if (ownerBackStack.isEmpty) return;
    final prev = ownerBackStack.last;
    final returnSignal = prev.originSignalId.isNotEmpty ? prev.originSignalId : _originSignalId;
    final returnRowId = prev.selectedRowId;
    OwnerDayDrilldownTarget? targetToReload;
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
      _dayLoading = false;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _daySnapshotMissing = false;
      _dayMissingInSnapshot = false;
      _dayAuthDenied = false;
      _daySnapshot = null;
      _dayReconciliationBasis = null;
      if (prev.section == OwnerRouteKey.cash && ownerAllowedKeys.contains(OwnerRouteKey.cash)) {
        final restored = prev.dayTarget;
        if (restored != null && _isDayTargetCompatible(restored)) {
          _activeDayTarget = restored;
          targetToReload = restored;
        } else {
          _activeDayTarget = null;
        }
      } else {
        _activeDayTarget = prev.dayTarget;
      }
      ownerNavNotice = '';
      chat?.epoch++;
    });
    if (targetToReload != null) {
      unawaited(_loadDaySnapshot(targetToReload!));
    }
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
      if (target.kind == 'first_gap') return target;
    }
    for (final target in targets) {
      if (target.kind == 'minimum') return target;
    }
    return targets.first;
  }

  void _openOwnerDay(OwnerDayDrilldownTarget target, {bool openInspector = false}) {
    if (!ownerAllowedKeys.contains(OwnerRouteKey.cash)) {
      setState(() {
        _clearDayDrilldown(clearOrigin: true);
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
      _dayReconciliationBasis = null;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _daySnapshotMissing = false;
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
    if (target.snapshotId.isEmpty) {
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      setState(() {
        _dayLoading = false;
        _daySnapshot = null;
        _dayReconciliationBasis = null;
        _daySnapshotMismatch = true;
        _daySnapshotMissing = false;
        _dayMissingInSnapshot = false;
        _dayAuthDenied = false;
        _dayError = 'Отсутствует проверяемая версия снимка. Раскрытие остановлено до полного обновления.';
        _dayErrorSupportRef = '';
      });
      return;
    }
    final queryAsOf = target.asOfDay.isNotEmpty ? target.asOfDay : _asOfDay;
    final queryCurrency = target.currency.isNotEmpty ? target.currency : _currency;
    if (forecastApi != null && (queryAsOf.isEmpty || queryCurrency.isEmpty)) {
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      setState(() {
        _dayLoading = false;
        _daySnapshot = null;
        _dayReconciliationBasis = null;
        _daySnapshotMismatch = false;
        _daySnapshotMissing = false;
        _dayMissingInSnapshot = false;
        _dayAuthDenied = false;
        _dayError = 'Недостаточно параметров снимка (дата расчёта или валюта) для чтения платежей.';
      });
      return;
    }
    setState(() {
      _dayLoading = true;
      _daySnapshot = null;
      _dayReconciliationBasis = null;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _daySnapshotMissing = false;
      _dayMissingInSnapshot = false;
      _dayAuthDenied = false;
    });
    try {
      final raw = forecastApi != null
          ? await forecastApi.loadForecastSnapshot(
              asOfDay: queryAsOf,
              currency: queryCurrency,
              horizonDays: target.horizonDays,
              expectedSnapshotId: target.snapshotId,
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
          _dayReconciliationBasis = null;
          _daySnapshotMismatch = true;
          _daySnapshotMissing = false;
          _dayError = mismatch;
        });
        return;
      }
      final basis = OwnerBankReconciliationBasis.fromForecastJson(
        raw,
        expectedCurrency: snap.currency,
        expectedSnapshotId: snap.id,
      );
      if (snap.findDay(target.day) == null) {
        setState(() {
          _daySnapshot = null;
          _dayReconciliationBasis = null;
          _daySnapshotMissing = false;
          _dayMissingInSnapshot = true;
          _dayError =
              'Выбранная дата ${formatDayShortRu(target.day)} (${target.day}) отсутствует в снимке ${snap.id}. '
              'Предлагается пересчёт с сохранением периода и точки возврата.';
        });
        return;
      }
      setState(() {
        _daySnapshot = snap;
        _dayReconciliationBasis = basis;
        _dayLastConfirmedVersion = snap.id;
        _daySnapshotMismatch = false;
        _daySnapshotMissing = false;
        _dayMissingInSnapshot = false;
        _dayAuthDenied = false;
        _dayError = '';
        _dayErrorSupportRef = '';
      });
    } catch (e) {
      if (!mounted || contextEpoch != _contextEpoch || reqEpoch != _dayRequestEpoch) return;
      final authDenied = _isAuthFailure(e);
      final snapshotMissing = !authDenied &&
          e is ProblemDetails &&
          (e.status == 404 || e.code == 'aifina.treasury.forecast_missing');
      final basisMismatch = !authDenied &&
          !snapshotMissing &&
          e is FormatException &&
          e.message.startsWith('aifina.treasury.reconciliation_snapshot_mismatch');
      setState(() {
        _daySnapshot = null;
        _dayReconciliationBasis = null;
        _dayAuthDenied = authDenied;
        _daySnapshotMissing = snapshotMissing;
        _daySnapshotMismatch = basisMismatch;
        _dayMissingInSnapshot = false;
        _dayError = snapshotMissing
            ? 'Снимок ${target.snapshotId} недоступен (${_message(e)}). '
                'Раскрытие остановлено до полного обновления.'
            : (basisMismatch
                ? 'Несогласованная версия сверки банка (${e.message}). Раскрытие остановлено до полного обновления.'
                : (e is FormatException ? e.message : _message(e)));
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
      _daySnapshotMissing = false;
      _dayMissingInSnapshot = false;
      _dayIncomplete = false;
      _dayAuthDenied = false;
      _daySnapshot = null;
      _dayReconciliationBasis = null;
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
    if (selectedDay.isNotEmpty &&
        _snapshotId.isNotEmpty &&
        _asOfDay.isNotEmpty &&
        _currency.isNotEmpty) {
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
    final preserveSection = _isTreasuryCalendarSection(section) ? section : null;
    setState(() {
      _snapshotId = '';
      _asOfDay = '';
      _currency = '';
      _permissionsVersion = '';
    _effectiveAbilities = <String>{};
      _horizonDays = 30;
      if (active.isNotEmpty) {
        _roleSelectedDays.remove(active);
        _roleOriginSignals.remove(active);
        _roleDayTargets.remove(active);
        _rolePermissionsVersions.remove(active);
      }
      _clearDayDrilldown(clearOrigin: false);
    });
    unawaited(open(notifyStart: false, preferredSection: preserveSection));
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
      _pendingRefusedOwnerRoute = q;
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
    if (ownerAllowedKeys.isEmpty) return;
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
        final screen = pages[active]?['screen'] as PersonaJson?;
        final hasForecastRecipient =
            widget.api is ForecastSnapshotApi || screen?['forecast'] is PersonaJson;
        final hasDay = selectedDay.isNotEmpty;
        setState(() {
          if (hasForecastRecipient && hasDay) {
            _ownerActionUnavailableLabel = '';
            _ownerActionUnavailableReason = '';
          } else {
            _ownerActionUnavailableLabel = ownerPrimaryLabel(item, selectedDay);
            _ownerActionUnavailableReason = !hasDay
                ? 'Дата платежей не выбрана в текущем снимке. Выберите дату в прогнозе или вернитесь к разделу «Деньги».'
                : 'Получатель списка платежей на дату не подключён в текущем профиле. Показаны только данные снимка.';
          }
          _setPanel('inspector', origin: _ownerInspectorOrigin());
        });
        if (hasForecastRecipient && hasDay) {
          _refreshActiveDay();
        }
      case OwnerRouteKey.taxes:
        setState(() {
          _ownerActionUnavailableLabel = '';
          _ownerActionUnavailableReason = '';
          _ownerInspectorMode = 'tax_deadline';
          _taxDeadlineState = const TaxDeadlinePanelState(
            kind: TaxDeadlinePanelKind.loading,
          );
          _setPanel('inspector', origin: _ownerInspectorOrigin());
        });
        unawaited(_loadTaxDeadline(_contextEpoch));
      case OwnerRouteKey.pnl:
        setState(() {
          _ownerActionUnavailableLabel = '';
          _ownerActionUnavailableReason = '';
          _ownerInspectorMode = 'logistics_variance';
          _logisticsState = const LogisticsPanelState(
            kind: LogisticsPanelKind.loading,
          );
          _setPanel('inspector', origin: _ownerInspectorOrigin());
        });
        unawaited(_loadLogisticsVariance(_contextEpoch));
      case OwnerRouteKey.approvals:
        setState(() {
          _ownerActionUnavailableLabel = '';
          _ownerActionUnavailableReason = '';
          _setPanel('review', origin: _ownerInspectorOrigin());
        });
    }
  }

  String _resolvedJournalDocId() {
    final explicit = widget.journalEntryDocId?.trim() ?? '';
    if (explicit.isNotEmpty) return explicit;
    if (_activeLastDraft.trim().isNotEmpty) return _activeLastDraft.trim();
    return '';
  }

  bool _isDeniedFailure(Object failure) {
    final code = _safeCode(failure).toLowerCase();
    return code.contains('permission_denied') ||
        code.contains('access_denied') ||
        code.contains('forbidden') ||
        code.contains('unauthenticated') ||
        code.contains('org_mismatch') ||
        (failure is ProblemDetails && (failure.status == 401 || failure.status == 403));
  }

  Future<void> _loadTaxDeadline(int epoch) async {
    final orgId = (pages[active]?['orgId'] as String?) ?? widget.orgId ?? '';
    final source = widget.taxDeadlineSource ??
        (widget.api is HttpPersonaTransport
            ? HttpTaxDeadlineDataSource(widget.api as HttpPersonaTransport)
            : null);
    if (source == null) {
      final screen = pages[active]?['screen'] as PersonaJson?;
      final bindings = screen?['bindings'] as PersonaJson?;
      final legacy = bindings?['tax_reserve'];
      if (!mounted || epoch != _contextEpoch) return;
      if (legacy is PersonaJson && legacy['value'] is PersonaJson) {
        final deadline = TaxDeadlineObligation.fromLegacyBinding(
          legacy,
          orgId: orgId,
          permissionsVersion: _permissionsVersion,
        );
        setState(() {
          _taxDeadlineState = TaxDeadlinePanelState(
            kind: TaxDeadlinePanelKind.ready,
            deadline: deadline,
            coverage: evaluateTaxCoverage(deadline),
            fromLegacyFallback: true,
          );
        });
      } else {
        setState(() {
          _taxDeadlineState = const TaxDeadlinePanelState(
            kind: TaxDeadlinePanelKind.empty,
          );
        });
      }
      return;
    }
    try {
      final deadline = await source.loadNearestDeadline(
        orgId: orgId,
        permissionsVersion: _permissionsVersion,
      );
      if (!mounted || epoch != _contextEpoch) return;
      if (deadline == null) {
        setState(() {
          _taxDeadlineState = const TaxDeadlinePanelState(
            kind: TaxDeadlinePanelKind.empty,
          );
        });
        return;
      }
      if (deadline.orgId != null && deadline.orgId!.isNotEmpty && orgId.isNotEmpty && deadline.orgId != orgId) {
        setState(() {
          _taxDeadlineState = const TaxDeadlinePanelState(
            kind: TaxDeadlinePanelKind.denied,
            message: 'Организация ответа не совпадает с активной компанией.',
          );
        });
        return;
      }
      setState(() {
        _taxDeadlineState = TaxDeadlinePanelState(
          kind: TaxDeadlinePanelKind.ready,
          deadline: deadline,
          coverage: evaluateTaxCoverage(deadline),
        );
      });
    } catch (failure) {
      if (!mounted || epoch != _contextEpoch) return;
      final denied = _isDeniedFailure(failure);
      setState(() {
        _taxDeadlineState = TaxDeadlinePanelState(
          kind: denied ? TaxDeadlinePanelKind.denied : TaxDeadlinePanelKind.error,
          message: _message(failure),
          supportRef: _safeSupportRef(failure),
        );
      });
    }
  }

  Future<void> _loadLogisticsVariance(int epoch) async {
    final orgId = (pages[active]?['orgId'] as String?) ?? widget.orgId ?? '';
    final source = widget.logisticsVarianceSource ??
        (widget.api is HttpPersonaTransport
            ? HttpLogisticsVarianceDataSource(widget.api as HttpPersonaTransport)
            : null);
    if (source == null) {
      if (!mounted || epoch != _contextEpoch) return;
      setState(() {
        _logisticsState = const LogisticsPanelState(
          kind: LogisticsPanelKind.empty,
          message: 'Источник детализации прибыли не подключён в текущем профиле.',
        );
      });
      return;
    }
    try {
      final baseEnd = _asOfDay.isNotEmpty ? _asOfDay : '2026-12-20';
      final currency = _currency.isNotEmpty ? _currency : 'RUB';
      final comp = await source.evaluatePeriods(
        id: 'owner-pnl-variance',
        orgId: orgId,
        basisRef: 'ledger.pnl.logistics',
        currency: currency,
        baseStart: '2026-12-07',
        baseEnd: '2026-12-13',
        currentStart: '2026-12-14',
        currentEnd: baseEnd,
      );
      if (!mounted || epoch != _contextEpoch) return;
      if (comp.reasonCode == 'org_mismatch') {
        setState(() {
          _logisticsState = LogisticsPanelState(
            kind: LogisticsPanelKind.denied,
            message: comp.message,
          );
        });
        return;
      }
      if (comp.reasonCode == 'empty_period') {
        setState(() {
          _logisticsState = const LogisticsPanelState(
            kind: LogisticsPanelKind.empty,
          );
        });
        return;
      }
      setState(() {
        _logisticsState = LogisticsPanelState(
          kind: LogisticsPanelKind.ready,
          comparison: comp,
        );
      });
    } catch (failure) {
      if (!mounted || epoch != _contextEpoch) return;
      final denied = _isDeniedFailure(failure);
      setState(() {
        _logisticsState = LogisticsPanelState(
          kind: denied ? LogisticsPanelKind.denied : LogisticsPanelKind.error,
          message: _message(failure),
          supportRef: _safeSupportRef(failure),
        );
      });
    }
  }

  Future<void> _loadJournalChain(int epoch, String docId) async {
    if (docId.trim().isEmpty) {
      if (!mounted || epoch != _contextEpoch) return;
      setState(() {
        _journalChainState = const JournalChainState(kind: JournalChainKind.empty);
      });
      return;
    }
    final orgId = (pages[active]?['orgId'] as String?) ?? widget.orgId ?? '';
    try {
      final raw = await widget.api.load('studio.journal', docId);
      if (!mounted || epoch != _contextEpoch) return;
      final snap = JournalChainSnapshot.fromStudioJournal(
        raw,
        expectedOrgId: orgId,
      );
      if (snap.entries.isEmpty) {
        setState(() {
          _journalChainState = const JournalChainState(kind: JournalChainKind.empty);
        });
        return;
      }
      setState(() {
        _journalChainState = JournalChainState(
          kind: JournalChainKind.ready,
          snapshot: snap,
        );
      });
    } catch (failure) {
      if (!mounted || epoch != _contextEpoch) return;
      final denied = _isDeniedFailure(failure);
      setState(() {
        _journalChainState = JournalChainState(
          kind: denied ? JournalChainKind.denied : JournalChainKind.error,
          message: _message(failure),
          supportRef: _safeSupportRef(failure),
        );
      });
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
    _clearSuspendedReconcile();
    final msg = _message(failure);
    final ref = _safeSupportRef(failure);
    setState(() {
      _bankImportController.clearOnRevocation();
      _edoHistoryController.clearOnRevocation();
      _clearTaxReturnAttempts();
      _taxReturnExportController.clearOnRevocation(
        code: msg.isNotEmpty ? msg : 'aifina.authz.access_denied',
        supportRef: ref,
      );
      _taxReturnFilingController.clearOnRevocation(
        code: msg.isNotEmpty ? msg : 'aifina.authz.access_denied',
        supportRef: ref,
      );
      _taxReturnSubmitController.clearOnRevocation(
        code: msg.isNotEmpty ? msg : 'aifina.authz.access_denied',
        supportRef: ref,
        keepPendingKeyForSuccessor: true,
      );
      _taxReturnReceiptsController.clearOnRevocation(
        code: msg.isNotEmpty ? msg : 'aifina.authz.access_denied',
        supportRef: ref,
      );
      _clearRuleUpdateAttempts();
      _ruleUpdatesOpen = false;
      _ruleUpdateController.clearOnRevocation(
        code: msg.isNotEmpty ? msg : 'aifina.authz.access_denied',
        message: msg,
      );
      _orgArchiveMenuExpanded = false;
      _orgArchiveController.clearOnRevocationOrPause();
      _partnerHandoverController.clearOnRevocationOrPause();
      _savedTargetController.clearOnRevocation();
      _supportCodeController.clearOnCollapseOrRevocation();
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

  Future<void> open({bool notifyStart = true, String? preferredSection}) async {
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
          final rawHelp = profile['help'];
          final parsedCatalog = OfflineHelpCatalog.tryFromJson(rawHelp);
          if (parsedCatalog != null) {
            _helpCatalog = parsedCatalog;
            help = parsedCatalog.workspaceLines;
          } else if (rawHelp is PersonaJson && rawHelp['workspace'] is List<Object?>) {
            help = (rawHelp['workspace'] as List<Object?>).cast<String>();
          }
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
        await _selectWithEpoch(
          activeDest,
          false,
          epoch,
          notifyStart: false,
          preferredSection: preferredSection,
        );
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
    if (switchRole && active.isNotEmpty && _hasBlockingPendingAction) {
      setState(() => _pendingRoleSwitch = d);
      return;
    }
    await _selectWithEpoch(d, switchRole, switchRole ? ++_contextEpoch : _contextEpoch);
  }

  Future<void> _selectWithEpoch(
    PersonaJson d,
    bool switchRole,
    int epoch, {
    bool notifyStart = true,
    String? preferredSection,
  }) async {
    final prevActive = active;
    final prevPage = prevActive.isNotEmpty ? pages[prevActive] : null;
    final hadSnapshot = switchRole && prevPage != null && !contextMismatch;
    final prevRail = List<String>.from(rail);
    final prevSection = section;
    final prevPanel = panel;
    ChatSession? prevChat = chat;
    final prevPeriod = period;
    final prevPermissionsVersion = _permissionsVersion;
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
      final toDispose = chat;
      chat = null;
      prevChat = null;
      toDispose?.dispose();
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
        final toDispose = prevChat;
        prevChat = null;
        if (identical(chat, toDispose)) chat = null;
        toDispose?.dispose();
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
      var page = await widget.api.load(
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
      var reloadedBaseAfterMissing = false;
      if (targetRole == 'chief_accountant' &&
          scopedLastDraft.isNotEmpty &&
          extractQueueDrafts(page).isEmpty) {
        final basePage = await widget.api.load(d['screenKey'] as String, '');
        if (!mounted || epoch != _contextEpoch) return;
        if (!_matchesExpectedOrg(
          basePage,
          expectedRole: targetRole,
          expectedPermissionsVersion: switchRole ? null : _permissionsVersion,
        )) {
          setState(_rejectOrgMismatch);
          return;
        }
        final baseDrafts = extractQueueDrafts(basePage);
        final remaining = baseDrafts
            .where((item) => item['id'] != scopedLastDraft)
            .toList(growable: false);
        page = <String, Object?>{
          ...basePage,
          'drafts': remaining,
          if (remaining.isEmpty && baseDrafts.isNotEmpty) ...{
            'queueEmptyConfirmed': false,
            'queueComplete': false,
          },
        };
        reloadedBaseAfterMissing = true;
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
      _syncRuleUpdateScope();
      _deferralController.syncScope(
        nextOrgId: widget.orgId ?? '',
        nextRole: active,
        nextPermissionsVersion: _permissionsVersion,
      );
      if (active == 'chief_accountant' && scopedLastDraft.isNotEmpty) {
        _restoreExpectedDocId = scopedLastDraft;
        _restoreBaseAlreadyReloaded = reloadedBaseAfterMissing;
        final restoredPresent = extractQueueDrafts(page)
            .any((item) => item['id'] == scopedLastDraft);
        if (!restoredPresent) {
          lastDraft = '';
          _lastDraftOrgId = '';
          _lastDraftRole = '';
        }
      } else if (active == 'chief_accountant') {
        _restoreExpectedDocId = '';
        _restoreBaseAlreadyReloaded = false;
      }
      pages[active] = page;
      if (switchRole) {
        _restoreRoleCorrection(active);
      }
      _syncPaletteContext();
      _savedTargetController.syncScope(_currentSavedTargetScope());
      _supportCodeController.bindContext(
        orgId: widget.orgId ?? '',
        actorId: widget.supportActorId,
      );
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
      final pageNavSections = page['navSections'] as List<Object?>?;
      final rawNavSections = pageNavSections ?? (d['navSections'] as List<Object?>?);
      rail = (rawNavSections ?? []).cast<String>();
      if (rail.isNotEmpty) section = rail.first;
      if (active == 'owner') {
        ownerAllowedKeys = resolveAllowedOwnerKeys(rawNavSections?.cast<String>());
        _ownerActionUnavailableLabel = '';
        _ownerActionUnavailableReason = '';
        _pendingRefusedOwnerRoute = '';
        if (ownerAllowedKeys.isEmpty) {
          ownerFilter = '';
          _ownerSelectedRowId = '';
          ownerBackStack = <OwnerNavBackEntry>[];
          ownerApprovals = const <PersonaJson>[];
          _ownerApprovalsState = OwnerApprovalsSourceState.unavailable;
          _ownerApprovalsError = '';
          _ownerApprovalsSupportRef = '';
          selectedDay = '';
          _clearDayDrilldown(clearOrigin: true);
          section = '';
          final initialRoute = widget.initialOwnerRoute ??
              _readContextString(page, const ['initialSection', 'section', 'route']);
          if (initialRoute != null && initialRoute.isNotEmpty) {
            _applyOwnerRouteInput(initialRoute, recordBack: false);
          } else {
            ownerNavNotice =
                'Для текущей роли нет разрешённых разделов руководителя (deny_unresolved). Обратитесь к администратору или повторите вход.';
          }
        } else {
          final savedSection = _roleSections[active];
          ownerActiveKey = savedSection != null && ownerAllowedKeys.contains(savedSection)
              ? savedSection
              : ownerAllowedKeys.first;
          ownerFilter = _roleFilters[active] ?? '';
          _ownerSelectedRowId = _roleSelectedRows[active] ?? '';
          final savedBack = _roleBackStacks[active];
          final savedPeriod = _rolePeriods[active];
          final savedPermVersion = _rolePermissionsVersions[active];
          final periodChanged = serverPeriod != null &&
              savedPeriod != null &&
              savedPeriod.isNotEmpty &&
              serverPeriod != savedPeriod;
          final permChanged = (savedPermVersion != null &&
                  savedPermVersion.isNotEmpty &&
                  _permissionsVersion.isNotEmpty &&
                  savedPermVersion != _permissionsVersion) ||
              (!switchRole &&
                  prevPermissionsVersion.isNotEmpty &&
                  _permissionsVersion.isNotEmpty &&
                  prevPermissionsVersion != _permissionsVersion);
          if (serverPeriod == null && savedPeriod != null && savedPeriod.isNotEmpty) {
            period = savedPeriod;
          } else if (period.isNotEmpty) {
            _rolePeriods[active] = period;
          }
          if (_permissionsVersion.isNotEmpty) {
            _rolePermissionsVersions[active] = _permissionsVersion;
          }
          if (periodChanged || permChanged) {
            _roleSelectedDays.remove(active);
            _roleOriginSignals.remove(active);
            _roleDayTargets.remove(active);
            if (permChanged) {
              _clearDayDrilldown(clearOrigin: true);
            }
          }
          ownerBackStack = savedBack != null
              ? savedBack
                  .where((e) => ownerAllowedKeys.contains(e.section) && !(permChanged && e.section == OwnerRouteKey.cash))
                  .map(_sanitizeBackEntry)
                  .toList()
              : <OwnerNavBackEntry>[];
          ownerNavNotice = '';
          if (ownerAllowedKeys.contains(OwnerRouteKey.cash)) {
            if (!_isDayCompatibleWithPeriod(selectedDay, period)) {
              selectedDay = '';
              _clearDayDrilldown(clearOrigin: true);
            } else if (!switchRole && _activeDayTarget != null && !_isDayTargetCompatible(_activeDayTarget!)) {
              _clearDayDrilldown(clearOrigin: true);
            }
            if (!periodChanged && !permChanged) {
              final savedDay = _roleSelectedDays[active];
              if (selectedDay.isEmpty &&
                  savedDay != null &&
                  savedDay.isNotEmpty &&
                  _isDayCompatibleWithPeriod(savedDay, period)) {
                selectedDay = savedDay;
              }
              final savedTarget = _roleDayTargets[active];
              if (savedTarget != null && _isDayTargetCompatible(savedTarget)) {
                _activeDayTarget = savedTarget;
                final savedSignal = _roleOriginSignals[active];
                if (savedSignal != null && savedSignal.isNotEmpty) {
                  _originSignalId = savedSignal;
                }
              } else if (savedTarget != null) {
                _roleDayTargets.remove(active);
                _roleOriginSignals.remove(active);
              } else {
                final savedSignal = _roleOriginSignals[active];
                if (savedSignal != null && savedSignal.isNotEmpty && selectedDay.isNotEmpty) {
                  _originSignalId = savedSignal;
                }
              }
            }
          } else {
            selectedDay = '';
            _clearDayDrilldown(clearOrigin: true);
            _roleSelectedDays.remove(active);
            _roleOriginSignals.remove(active);
            _roleDayTargets.remove(active);
            _rolePermissionsVersions.remove(active);
          }
          final embeddedApprovals = extractApprovalsPayload(page);
          if (embeddedApprovals != null) {
            ownerApprovals = embeddedApprovals;
            _ownerApprovalsState = OwnerApprovalsSourceState.available;
            _ownerApprovalsError = '';
            _ownerApprovalsSupportRef = '';
          } else if (widget.api is OwnerApprovalsApi) {
            ownerApprovals = const <PersonaJson>[];
            _ownerApprovalsState = OwnerApprovalsSourceState.unknown;
            _ownerApprovalsError = '';
            _ownerApprovalsSupportRef = '';
            unawaited(_loadOwnerApprovals(epoch));
          } else {
            ownerApprovals = const <PersonaJson>[];
            _ownerApprovalsState = OwnerApprovalsSourceState.unavailable;
            _ownerApprovalsError = '';
            _ownerApprovalsSupportRef = '';
          }
          section = ownerActiveKey.key;
          final initialRoute = widget.initialOwnerRoute ??
              _readContextString(page, const ['initialSection', 'section', 'route']);
          if (initialRoute != null && initialRoute.isNotEmpty) {
            _applyOwnerRouteInput(initialRoute, recordBack: false);
          }
        }
        if (switchRole && ownerAllowedKeys.isNotEmpty) {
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
          } else if (rail.contains('system')) {
            section = 'system';
          }
          if (section == 'system' && widget.instanceSystemSource != null) {
            _loadInstanceSystem();
          }
        } else if (preferredSection != null && rail.contains(preferredSection)) {
          section = preferredSection;
        } else if (widget.initialSection != null && rail.contains(widget.initialSection)) {
          section = widget.initialSection!;
        }
        if (_isBankStatementsSection(section) &&
            (_effectiveBankStatementsSource != null || _effectiveBankHistorySource != null)) {
          _bindAndLoadBankStatements();
        } else if (_isPaymentHandoffSection(section) && _effectivePaymentHandoffSource != null) {
          _bindAndLoadPaymentHandoff();
        } else if (section == 'bdds' && active == 'cfo' && _effectiveBudgetPlanFactSource != null) {
          _bindAndLoadBudgetPlanFact();
        } else if (section == 'consolidation' && _effectiveHoldingSource != null) {
          _syncHoldingContext();
        } else if (_isEdoHistorySection(section) && _effectiveEdoHistorySource != null) {
          _bindAndLoadEdoHistory();
        } else if (_isOcrReviewSection(section) && _effectiveOcrSource != null) {
          _syncOcrReviewContext();
        } else if (section == 'edo' &&
            active != 'primary_accountant' &&
            _effectiveUkepSigningSource != null) {
          if (_edoSubsection == 'history' && _effectiveEdoHistorySource != null) {
            _bindAndLoadEdoHistory();
          } else {
            _bindAndLoadUkepSigning();
          }
        } else if (active == 'org_admin') {
          if (section == 'roles' || (section.isEmpty && rail.contains('roles'))) {
            _loadOrgRoles();
          }
        } else if (active == 'hr_payroll') {
          if (!rail.contains('hr_orders')) {
            if (section == 'hr_orders') section = '';
            _hrOrdersController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'hr_orders') {
            _loadHrOrders();
          }
          if (!rail.contains('timesheets')) {
            if (section == 'timesheets') section = '';
            _hrTimesheetsController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'timesheets') {
            _loadHrTimesheets();
          }
          if (!rail.contains('payroll_runs')) {
            if (section == 'payroll_runs') section = '';
            _hrPayrollRunsController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'payroll_runs') {
            _loadHrPayrollRuns();
          }
        } else if ((active == 'chief_accountant' || active == 'cfo') &&
            section == 'close') {
          _syncMonthCloseConsentContext();
          if (widget.monthCloseSource != null) {
            _loadMonthCloseReadiness();
          }
        } else if (_isTaxReturnSection(section) &&
            _effectiveTaxReturnExportSource != null) {
          _loadTaxReturnSnapshots();
        }
        // Check route-level revocations regardless of the normalized current section
        // (rail.first may shadow the revoked route inside the if/else chain above).
        if (active == 'warehouse_marketplace') {
          if (!rail.contains('sellers')) {
            if (section == 'sellers') section = '';
            _warehouseSellersController.clearOnRevocation();
          } else if (section == 'sellers') {
            _loadWarehouseSellers();
          }
          if (!rail.contains('stocktakes')) {
            if (section == 'stocktakes') section = '';
            _warehouseStocktakeController.clearOnRevocation();
          } else if (section == 'stocktakes') {
            _loadWarehouseStocktakes();
          }
        }
        if (active == 'cfo') {
          if (!rail.contains('mgmt_pnl')) {
            if (section == 'mgmt_pnl') section = '';
            _cfoMgmtPnlController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'mgmt_pnl') {
            _loadCfoMgmtPnl();
          }
          if (!rail.contains('what_if')) {
            if (section == 'what_if') section = '';
            _cfoWhatIfController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'what_if') {
            _loadCfoWhatIf();
          }
        }
        if (active == 'primary_accountant') {
          if (!rail.contains('primary_docs')) {
            if (section == 'primary_docs') section = '';
            _primaryDocsSentIds.clear();
            _primaryDocsSession.clear();
            _primaryLastDraft = '';
            _primaryLastDraftOrgId = '';
          }
          if (!rail.contains('recon')) {
            if (section == 'recon') section = '';
            _primaryReconController.clearOnRevocation(code: 'aifina.auth.permission_denied');
          } else if (section == 'recon') {
            _loadPrimaryRecon();
          }
        } else if (active == 'chief_accountant' &&
            section == 'close' &&
            widget.monthCloseSource != null) {
          _loadMonthCloseReadiness();
        } else if (active == 'chief_accountant' &&
            section == 'finbridge_recon') {
          _loadFinBridgeReconciliation();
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
            final toDispose = prevChat;
            prevChat = null;
            if (identical(chat, toDispose)) chat = null;
            toDispose?.dispose();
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
            if (active.isNotEmpty && !account && !_isProtectedViewClosed)
              Semantics(
                label: 'Сохранённые цели',
                child: AfButton(
                  key: const ValueKey('shell_saved_targets_toggle'),
                  focusNode: _savedTargetsToggleFocus,
                  onPressed: () {
                    if (panel == 'saved_targets') {
                      _closeTopPanel();
                    } else {
                      setState(() => _setPanel('saved_targets', origin: _savedTargetsToggleFocus));
                    }
                  },
                  child: const Text('Сохранённые', softWrap: true),
                ),
              ),
            if (active.isNotEmpty && !account && !_isProtectedViewClosed)
              Semantics(
                container: true,
                label: 'Данные организации',
                child: Wrap(
                  spacing: 6,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    AfButton(
                      key: const ValueKey('shell_org_data_menu_btn'),
                      focusNode: _orgArchiveMenuTriggerFocus,
                      primary:
                          _orgArchiveMenuExpanded ||
                          panel == 'org_archive' ||
                          panel == 'partner_handover',
                      onPressed: () => setState(() {
                        _orgArchiveMenuExpanded = !_orgArchiveMenuExpanded;
                      }),
                      child: const Text('Данные организации', softWrap: true),
                    ),
                    if (_orgArchiveMenuExpanded) ...[
                      AfButton(
                        key: const ValueKey('shell_org_archive_open_btn'),
                        onPressed: _openOrgArchivePanel,
                        child: const Text('Получить архив', softWrap: true),
                      ),
                      AfButton(
                        key: const ValueKey('shell_partner_handover_open_btn'),
                        onPressed: _openPartnerHandoverPanel,
                        child: const Text('Обслуживающая фирма', softWrap: true),
                      ),
                    ],
                  ],
                ),
              ),
          ],
        ),
      ),
    ),
  );

  Widget _actionBar(bool wide) {
    final inertAll = _isSwitchConfirmActive;
    final allowInspectCorrection = _isSwitchConfirmActive && _hasBlockingPendingAction;
    return Wrap(
    spacing: 8,
    runSpacing: 6,
    children: [
      if (rail.isNotEmpty && !account)
        _inertWhen(
          inertAll,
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
        ),
      _inertWhen(
        inertAll,
        AfButton(
          onPressed: () => setState(() {
            account = !account;
            chat?.epoch++;
          }),
          child: Text(account ? 'Workspace' : 'Account card'),
        ),
      ),
      if (widget.orgId case final String org)
        _inertWhen(
          inertAll,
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
        ),
      _inertWhen(inertAll, AfButton(onPressed: () => toggle('checklist'), child: const Text('Первые шаги'))),
      if (active.isNotEmpty && !account && !_isProtectedViewClosed)
        _inertWhen(
          inertAll,
          AfButton(
            key: const ValueKey('shell_global_search_toggle'),
            focusNode: _globalSearchToggleFocus,
            onPressed: _openGlobalPalette,
            child: const Text('Найти раздел, документ или команду', softWrap: true),
          ),
        ),
      if (_openedFromPaletteKey.isNotEmpty &&
          panel.isEmpty &&
          !account &&
          !_isProtectedViewClosed)
        _inertWhen(
          inertAll,
          AfButton(
            key: const ValueKey('shell_back_to_search_btn'),
            onPressed: _returnToGlobalPalette,
            child: const Text('Назад к поиску', softWrap: true),
          ),
        ),
      if (active.isNotEmpty && !account && !_isProtectedViewClosed && _canSeeRuleUpdatesAction)
        _inertWhen(
          inertAll,
          AfButton(
            key: const ValueKey('shell_rule_updates_toggle'),
            primary: _ruleUpdatesOpen,
            onPressed: _toggleRuleUpdates,
            child: const Text('Обновления правил → Влияние', softWrap: true),
          ),
        ),
      if (active.isNotEmpty && !account && !_isProtectedViewClosed)
        _inertWhen(
          inertAll && !allowInspectCorrection,
          AfButton(
            key: const ValueKey('shell_correction_toggle'),
            onPressed: () {
              if (panel != 'correction') _openedCorrectionFromInspector = false;
              toggle('correction');
            },
            child: const Text('Исправление'),
          ),
        ),
      _inertWhen(inertAll, AfButton(key: const ValueKey('shell_help_toggle'), onPressed: () => toggle('help'), child: const Text('?'))),
      if (chat != null && !_isProtectedViewClosed)
        _inertWhen(inertAll, AfButton(onPressed: () => toggle('assistant'), child: const Text('AI Chat'))),
      if (!account && !(_showAllowedWorkspaces && active.isEmpty) && !_isProtectedViewClosed)
        for (final d in choices)
          _inertWhen(
            inertAll,
            AfButton(
              onPressed: busy ? null : () => _requestRoleSwitch(d),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 4),
                child: Text(d['title'] as String, softWrap: true),
              ),
            ),
          ),
    ],
  );
  }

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
                  if (ownerAllowedKeys.isNotEmpty) {
                    final fallback = ownerAllowedKeys.contains(ownerActiveKey)
                        ? ownerActiveKey
                        : ownerAllowedKeys.first;
                    ownerActiveKey = fallback;
                    section = fallback.key;
                  } else {
                    section = '';
                  }
                  _pendingRefusedOwnerRoute = name;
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
            } else if (active == 'org_admin' && name == 'roles') {
              _loadOrgRoles();
            } else if (active == 'org_admin' && name == 'studio') {
              _loadOrgStudio();
            } else if (active == 'org_admin' && name == 'org_settings') {
              _loadOrgSettings();
            } else if (active == 'instance_admin' && name == 'plugins') {
              _loadInstancePlugins();
            } else if (active == 'instance_admin' && name == 'roles') {
              _loadInstanceRoles();
            } else if (active == 'instance_admin' && name == 'licensing') {
              _loadInstanceLicensing();
            } else if (active == 'instance_admin' && name == 'system') {
              _loadInstanceSystem();
            } else if (active == 'external_auditor' && name == 'trial_balance') {
              _loadAuditorOsv();
            } else if (active == 'external_auditor' && name == 'primary_docs') {
              _loadAuditorDocs();
            } else if (active == 'external_auditor' && name == 'tax_registers') {
              _loadAuditorRegisters();
            } else if (active == 'external_auditor' && name == 'audit_trail') {
              _loadAuditorHistory();
            } else if (active == 'warehouse_marketplace' && name == 'stock') {
              _loadWarehouseStock();
            } else if (active == 'warehouse_marketplace' && name == 'sellers') {
              _loadWarehouseSellers();
            } else if (active == 'warehouse_marketplace' && name == 'stocktakes') {
              _loadWarehouseStocktakes();
            } else if (active == 'chief_accountant' && name == 'assets_stock') {
              _loadAssetsStock();
            } else if (active == 'hr_payroll' && name == 'hr_orders' && rail.contains('hr_orders')) {
              _loadHrOrders();
            } else if (active == 'hr_payroll' && name == 'timesheets' && rail.contains('timesheets')) {
              _loadHrTimesheets();
            } else if (active == 'hr_payroll' && name == 'payroll_runs' && rail.contains('payroll_runs')) {
              _loadHrPayrollRuns();
            } else if (active == 'hr_payroll' && name == 'pii_cards') {
              _loadHrEmployees();
            } else if (_isBankStatementsSection(name)) {
              _bindAndLoadBankStatements();
            } else if (_isPaymentHandoffSection(name)) {
              _bindAndLoadPaymentHandoff();
            } else if (active == 'cfo' && name == 'bdds' && _effectiveBudgetPlanFactSource != null) {
              _bindAndLoadBudgetPlanFact();
            } else if (active == 'cfo' && name == 'mgmt_pnl' && rail.contains('mgmt_pnl')) {
              _loadCfoMgmtPnl();
            } else if (active == 'cfo' && name == 'what_if' && rail.contains('what_if')) {
              _loadCfoWhatIf();
            } else if (active == 'primary_accountant' && name == 'recon' && rail.contains('recon')) {
              _loadPrimaryRecon();
            } else if (name == 'consolidation' && _effectiveHoldingSource != null) {
              _syncHoldingContext();
            } else if (_isEdoHistorySection(name) && _effectiveEdoHistorySource != null) {
              _bindAndLoadEdoHistory();
            } else if (_isOcrReviewSection(name) && _effectiveOcrSource != null) {
              _syncOcrReviewContext();
            } else if (name == 'edo' &&
                active != 'primary_accountant' &&
                _effectiveUkepSigningSource != null) {
              if (_edoSubsection == 'history' && _effectiveEdoHistorySource != null) {
                _bindAndLoadEdoHistory();
              } else {
                _bindAndLoadUkepSigning();
              }
            } else if ((active == 'chief_accountant' || active == 'cfo') && name == 'close') {
              _syncMonthCloseConsentContext();
              if (_monthCloseController.status == McReadinessStatus.idle &&
                  widget.monthCloseSource != null) {
                _loadMonthCloseReadiness();
              }
            } else if (_isTaxReturnSection(name) &&
                _effectiveTaxReturnExportSource != null) {
              _loadTaxReturnSnapshots();
            } else if (active == 'chief_accountant' && name == 'finbridge_recon') {
              if (_finBridgeController.status == FbLoadStatus.idle) {
                _loadFinBridgeReconciliation();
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
                onPressed: () => setState(() {
                  _clearHelpContextOverride();
                  _setPanel('help', pushReturn: panel.isNotEmpty);
                }),
                child: const Text('Локальная помощь'),
              ),
              AfButton(
                key: const ValueKey('shell_error_support_code_btn'),
                onPressed: () => _openSupportCodePanel(),
                child: const Text('Код обращения'),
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
    final isCorrectionDraft = _hasUnsavedCorrectionDraft;
    final isWorkbenchDraft = !isUncertain && !isPending && !isCorrectionDraft && _hasUnsavedWorkbenchDraft;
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
                isUncertain || isPending
                    ? 'Исход сохранения проверяется (${_lastAction!.attemptKey}). Переход на роль «$targetTitle» удержан до сверки квитанции.'
                    : isWorkbenchDraft
                    ? 'Есть несохранённый черновик поступления. Переход на роль «$targetTitle» закроет форму. Остаться или перейти без сохранения?'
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
              if (isUncertain)
                AfButton(
                  key: const ValueKey('shell_switch_reconcile_btn'),
                  primary: true,
                  onPressed: _switchReconciling ? null : () => unawaited(_reconcilePendingSwitch()),
                  child: Text(_switchReconciling ? 'Сверка…' : 'Сверить результат'),
                )
              else if (isCorrectionDraft && !isPending)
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
          AfButton(
            key: const ValueKey('shell_pending_support_code_btn'),
            onPressed: () => _openSupportCodePanel(
              code: act.supportRef.isNotEmpty ? act.supportRef : 'unavailable',
              phase: 'post_document',
              errorClass: 'unknown_outcome',
            ),
            child: const Text('Код обращения'),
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
    'help' => () {
      final entry = _resolveCurrentHelpEntry();
      return ContextualHelpCard(
        help,
        isLocalMode: _isLocalMode,
        snapshotFreshness: snapshotOffline ? (freshness.isNotEmpty ? freshness : 'дата не указана') : '',
        supportRef: errorSupportRef,
        lastAction: _lastAction,
        entry: entry,
        contactText: _helpCatalog.contactFor(entry),
        onCommandAction: entry.command != null ? () => _executeHelpCommand(entry.command!) : null,
        onOpenSupportCode: () => _openSupportCodePanel(origin: _panelOriginFocus),
      );
    }(),
    'org_archive' => OrgArchiveView(
      controller: _orgArchiveController,
      hasSource: _effectiveOrgArchiveSource != null,
      isLocalMode: _isLocalMode,
      nowUtcSecs: _orgArchiveNowUtcSecs,
      assignmentValidToSecs: _assignmentValidToSecs,
      serviceTerminated: widget.orgArchiveServiceTerminated,
      supportChannel: widget.orgArchiveSupportChannel,
      reverifyFocusNode: _orgArchiveReverifyFocus,
      onRequestArchive: () {
        _syncOrgArchiveContext();
        unawaited(
          _orgArchiveController.requestExport(
            _effectiveOrgArchiveSource,
            onChanged: _onOrgArchiveChanged,
          ),
        );
      },
      onReverify: () {
        _syncOrgArchiveContext();
        unawaited(
          _orgArchiveController.reverifyStatus(
            _effectiveOrgArchiveSource,
            onChanged: _onOrgArchiveChanged,
          ),
        );
      },
      onDownloadPart: (idx) {
        _syncOrgArchiveContext();
        unawaited(
          _orgArchiveController.downloadPart(
            _effectiveOrgArchiveSource,
            partIndex: idx,
            nowUtcSecs: _orgArchiveNowUtcSecs,
            assignmentValidToSecs: _assignmentValidToSecs,
            onChanged: _onOrgArchiveChanged,
          ),
        );
      },
      onCloseExport: () {
        _syncOrgArchiveContext();
        unawaited(
          _orgArchiveController.closeExport(
            _effectiveOrgArchiveSource,
            onChanged: _onOrgArchiveChanged,
          ),
        );
      },
      onLoadHistory: () {
        _syncOrgArchiveContext();
        unawaited(
          _orgArchiveController.loadHistory(
            _effectiveOrgArchiveSource,
            onChanged: _onOrgArchiveChanged,
          ),
        );
      },
      onCollapse: _closeTopPanel,
      onOpenOsvReport: _openOsvReportFromArchive,
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
      onDraftChanged: () {
        _orgArchiveController.persistPointer();
        setState(() {});
      },
    ),
    'partner_handover' => PartnerHandoverView(
      controller: _partnerHandoverController,
      hasSource: _effectivePartnerHandoverSource != null,
      isLocalMode: _isLocalMode,
      supportChannel: widget.partnerHandoverSupportChannel,
      refreshFocusNode: _partnerHandoverRefreshFocus,
      onRefresh: () {
        _syncPartnerHandoverContext();
        unawaited(
          _partnerHandoverController.fetchStatus(
            _effectivePartnerHandoverSource,
            onChanged: _onPartnerHandoverChanged,
          ),
        );
      },
      onToggleConfirm: (value) {
        setState(() => _partnerHandoverController.setOwnerConfirmed(value));
      },
      onSubmit: () {
        _syncPartnerHandoverContext();
        unawaited(
          _partnerHandoverController.submitHandover(
            _effectivePartnerHandoverSource,
            fallbackSupportChannel: widget.partnerHandoverSupportChannel,
            onChanged: _onPartnerHandoverChanged,
          ),
        );
      },
      onCollapse: _closeTopPanel,
      onOpenArchive: _openOrgArchivePanel,
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    ),
    'saved_targets' => SavedTargetPanelView(
      controller: _savedTargetController,
      canPinCurrent: _activePinRef() != null,
      onPinCurrent: () {
        final ref = _activePinRef();
        if (ref == null) return;
        setState(() => _savedTargetController.pinFavorite(ref));
      },
      onOpenDeepLink: widget.savedTargetDeepLink != null ||
              _savedTargetController.currentFavorites.isNotEmpty
          ? () {
              final ref = widget.savedTargetDeepLink ?? _savedTargetController.currentFavorites.first;
              unawaited(
                _savedTargetController.openDeepLink(
                  widget.savedTargetResolver,
                  ref,
                  onChanged: () {
                    if (mounted) setState(() {});
                  },
                ),
              );
            }
          : null,
      onCancelLeave: () => setState(() => _savedTargetController.requestLeave(hasDirtyInput: false, userConfirmed: true)),
      onConfirmLeave: () => setState(() => _savedTargetController.requestLeave(hasDirtyInput: false, userConfirmed: true)),
      onOpenFavorite: (ref) => unawaited(
        _savedTargetController.openFavorite(
          widget.savedTargetResolver,
          ref,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onRemoveFavorite: (id) => setState(() => _savedTargetController.removeFavorite(id)),
      onOpenRecent: (ref) => unawaited(
        _savedTargetController.openRecent(
          widget.savedTargetResolver,
          ref,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    ),
    'support_code' => SupportCodeRecoveryView(
      controller: _supportCodeController,
      onCopyCode: () => unawaited(
        _supportCodeController.copyPreview().then((_) {
          if (mounted) setState(() {});
        }),
      ),
      onCheckOutcome: () => unawaited(
        _supportCodeController.checkOutcome(
          widget.attemptOutcomePort,
          orgId: widget.orgId ?? '',
          actorId: widget.supportActorId,
          attemptKey: _lastAction?.attemptKey.isNotEmpty == true
              ? _lastAction!.attemptKey
              : _correctionAttemptKey,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onBackToSignIn: widget.onBackToSignIn ?? () => unawaited(open(notifyStart: true)),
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
            slotWidget: AfWebViewBridgeValidator.canMountSlot(
              isThirdPartyMarketplace: false,
              linuxBwrapSandboxAvailable: widget.linuxBwrapSandboxAvailable,
            )
                ? AfWebViewSlot(
                    key: ValueKey('extension_webview_slot_${_activeExtensionRecipient!.identityKey}'),
                    extension: _activeExtensionRecipient!.extensionId,
                    resource:
                        'aifina-ext://${_activeExtensionRecipient!.extensionId}/${_activeExtensionRecipient!.commandId}',
                    height: 240,
                  )
                : const AfCard(
                    key: ValueKey('extension_slot_sandbox_unavailable'),
                    child: Text(
                      'Изолированный слот расширения недоступен без подтверждённой песочницы платформы.',
                      softWrap: true,
                    ),
                  ),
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
      lastAction: (_correctionRole.isEmpty || _correctionRole == active) ? _lastAction : null,
      externalBusy: _correctionBusy,
      externalReconciling: _correctionReconciling,
      externalResult: (_correctionRole.isEmpty || _correctionRole == active) ? _correctionResult : '',
      onSubmitCorrection: _submitCorrectionFromPanel,
      onReconcileCorrection: _reconcileCorrectionFromPanel,
      initialEntry: (_correctionRole.isEmpty || _correctionRole == active)
          ? (_correctionEntry.isNotEmpty
              ? _correctionEntry
              : (widget.correctionSource?.entryId ?? ''))
          : '',
      initialDate: (_correctionRole.isEmpty || _correctionRole == active) ? _correctionDate : '',
      initialReason: (_correctionRole.isEmpty || _correctionRole == active) ? _correctionReason : '',
      initialAttemptKey: (_correctionRole.isEmpty || _correctionRole == active) ? _correctionAttemptKey : '',
      sourceVersion: widget.correctionSource?.sourceVersion ??
          (_openedCorrectionFromInspector && freshness.isNotEmpty ? freshness : null),
      sourceCurrency: widget.correctionSource?.sourceCurrency ?? 'RUB',
      originalTotalMinor: widget.correctionSource?.originalTotalMinor,
      originalLineMinor: widget.correctionSource?.originalLineMinor,
      proposedLineMinor: widget.correctionSource?.proposedLineMinor,
      periodClosed: widget.correctionSource?.periodClosed ?? false,
      periodLabel: (widget.correctionSource?.periodLabel.isNotEmpty ?? false)
          ? widget.correctionSource!.periodLabel
          : period,
      allowedFallbackPeriod: widget.correctionSource?.allowedFallbackPeriod ?? '',
      canReverse: widget.correctionSource?.canReverse ??
          (!_isProtectedViewClosed && !contextMismatch && !snapshotOffline),
      initialMode: (_correctionRole.isEmpty || _correctionRole == active)
          ? (_correctionDraftState.mode ?? widget.correctionSource?.initialMode)
          : widget.correctionSource?.initialMode,
      initialProposedAmountText: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.proposedAmountText
          : '',
      initialReview: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.review
          : false,
      initialRestriction: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.restriction
          : CorrectionRestrictionKind.none,
      initialErrorMessage: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.errorMessage
          : '',
      initialSupportRef: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.supportRef
          : '',
      initialFallbackPeriodHint: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.fallbackPeriodHint
          : '',
      initialStaleVersion: (_correctionRole.isEmpty || _correctionRole == active)
          ? _correctionDraftState.staleVersion
          : null,
      partialEmissions: widget.correctionSource?.partialEmissions,
      buildPartialPayload: widget.correctionSource?.buildPartialPayload,
      checkSourceState: widget.correctionSource?.checkSourceState ??
          (_openedCorrectionFromInspector ? _defaultCheckCorrectionSourceState : null),
      onRefreshSource: widget.correctionSource?.onRefreshSource,
      onRefreshSourceAsync: widget.correctionSource?.onRefreshSourceAsync ??
          (widget.correctionSource?.onRefreshSource == null ? _refreshCorrectionSourceAsync : null),
      onEscalate: widget.correctionSource?.onEscalate ?? _handleCorrectionEscalate,
      onStateChanged: (nextState) {
        _correctionRole = active;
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
        _correctionRole = active;
        _correctionEntry = entry;
        _correctionDate = date;
        _correctionReason = reason;
        _correctionDirty =
            entry.trim().isNotEmpty || date.trim().isNotEmpty || reason.trim().isNotEmpty;
      },
      onCancel: _closeTopPanel,
      onActionChanged: (next) {
        if (!mounted) return;
        setState(() {
          _lastAction = next;
          if (next?.status == _ActionStatus.pending ||
              next?.status == _ActionStatus.uncertain) {
            _correctionRole = active;
            _correctionAttemptKey = next!.attemptKey;
            if (next.status == _ActionStatus.uncertain) {
              _transientNotice = 'Связь оборвана при отправке. Статус операции проверяется.';
            }
          } else if (next?.status == _ActionStatus.committed) {
            _clearCorrectionDraftFields();
            _transientNotice = 'Исправление подтверждено (${next!.receiptRef}).';
          } else if (next?.status == _ActionStatus.rejected) {
            _correctionAttemptKey = '';
            _correctionAcceptedReceiptId = '';
            _correctionAcceptedAggId = '';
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
      approvalsState: _ownerApprovalsState,
      approvalsError: _ownerApprovalsError,
      approvalsSupportRef: _ownerApprovalsSupportRef,
      onRetryApprovals: widget.api is OwnerApprovalsApi
          ? () => unawaited(_loadOwnerApprovals(_contextEpoch))
          : null,
      onReturn: _closeTopPanel,
    ),
    _ => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(section.isEmpty ? '' : _sectionLabel(section), softWrap: true),
        if (selectedDay.isNotEmpty && _ownerActionUnavailableLabel.isEmpty)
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
              onPressed: () => setState(() {
                _openedCorrectionFromInspector = true;
                _setPanel('correction', pushReturn: true);
              }),
              child: const Text('Сравнить и исправить'),
            ),
          ],
        ),
        if (active == 'owner' && _ownerActionUnavailableLabel.isNotEmpty)
          OwnerActionUnavailableCard(
            actionLabel: _ownerActionUnavailableLabel,
            reason: _ownerActionUnavailableReason,
            returnLabel: ownerAllowedKeys.isNotEmpty
                ? 'Вернуться к «${ownerNavByKey(ownerActiveKey).label}»'
                : 'Закрыть',
            onReturn: _closeTopPanel,
          )
        else if (active == 'owner' && _ownerInspectorMode == 'tax_deadline')
          AfTaxDeadlinePanel(
            state: _taxDeadlineState,
            onCheckCalendar: () => setState(() {
              _setPanel('help', pushReturn: true);
            }),
            onRetry: () => unawaited(_loadTaxDeadline(_contextEpoch)),
            onBack: _closeTopPanel,
          )
        else if (active == 'owner' && _ownerInspectorMode == 'logistics_variance')
          AfLogisticsVariancePanel(
            state: _logisticsState,
            onChangePeriod: _closeTopPanel,
            onRetry: () => unawaited(_loadLogisticsVariance(_contextEpoch)),
            onBack: _closeTopPanel,
          )
        else if (active == 'owner' &&
            ownerAllowedKeys.contains(OwnerRouteKey.cash) &&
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
            snapshotMissing: _daySnapshotMissing,
            dayMissing: _dayMissingInSnapshot,
            authDenied: _dayAuthDenied,
            reconciliationBasis: _dayReconciliationBasis ?? widget.reconciliationBasis,
            showBreakdown: widget.ownerShowBreakdown,
            lastConfirmedVersion: _dayLastConfirmedVersion.isNotEmpty
                ? _dayLastConfirmedVersion
                : _deferralController.lastConfirmedVersion,
            onOpenBasis: widget.onOwnerOpenBasis ?? widget.onOpenBasis,
            onRequestAccess: widget.onOwnerRequestAccess,
            originPeriod: period,
            allowDeferralRequest: _canShowDeferralRequest,
            onRequestDeferral: _openDeferralForFlow,
            rowFocusNodes: _currentDeferralRowFocusNodes(),
            deferralSlot: _buildDeferralSlot(),
            onRefreshDay: _refreshActiveDay,
            onRefreshAll: _refreshAllOwner,
            onBackToSignal: ownerBackStack.isNotEmpty ? _backToOriginSignal : null,
          )
        else if (active != 'owner')
          for (final tab in ['Учёт', 'Связи', 'Предприятие', 'Файлы и аудит'])
            AfDisclosure(
              title: Text(tab),
              children: [
                if (tab == 'Учёт') ...[
                  AfButton(
                    key: const ValueKey('ledger_open_entry_btn'),
                    onPressed: () {
                      setState(() {
                        _journalChainState = const JournalChainState(
                          kind: JournalChainKind.loading,
                        );
                      });
                      unawaited(_loadJournalChain(_contextEpoch, _resolvedJournalDocId()));
                    },
                    child: const Text('Открыть проводку'),
                  ),
                  AfJournalEntryChainView(
                    state: _journalChainState,
                    onChangePeriod: _closeTopPanel,
                    onOpenCorrection: () => setState(() {
                      _openedCorrectionFromInspector = true;
                      _setPanel('correction', pushReturn: true);
                    }),
                    onRetry: () => unawaited(
                      _loadJournalChain(_contextEpoch, _resolvedJournalDocId()),
                    ),
                    onBack: _closeTopPanel,
                  ),
                ] else
                  Text(_activeLastDraft.isEmpty ? 'Документ не выбран' : _activeLastDraft),
              ],
            ),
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

  void _loadOrgSettings({bool loadMore = false}) {
    if (active != 'org_admin' || _isProtectedViewClosed) return;
    final focusTarget = loadMore ? _orgSettingsLoadMoreFocus : _orgSettingsActionFocus;
    unawaited(
      _orgSettingsController
          .load(
            widget.orgSettingsSource,
            orgId: widget.orgId ?? '',
            permissionsVersion: _permissionsVersion,
            loadMore: loadMore,
            onChanged: () {
              if (mounted) setState(() {});
            },
          )
          .then((_) {
            if (mounted &&
                (_orgSettingsController.status == OrgSettingsStatus.error ||
                    _orgSettingsController.status == OrgSettingsStatus.forbidden)) {
              _restoreFocusNode(focusTarget, fallback: contentFocus);
            }
          }),
    );
  }

  Widget _orgAdminSettingsView() => OrgAdminSettingsView(
    controller: _orgSettingsController,
    actionFocusNode: _orgSettingsActionFocus,
    loadMoreFocusNode: _orgSettingsLoadMoreFocus,
    onReload: () => _loadOrgSettings(),
    onLoadMore: () => _loadOrgSettings(loadMore: true),
    onStartEdit: () => setState(() => _orgSettingsController.startCompare()),
    onCancelCompareAndReload: () {
      setState(() => _orgSettingsController.cancelCompare());
      _loadOrgSettings();
      _restoreFocusNode(_orgSettingsActionFocus, fallback: contentFocus);
    },
    onProposedNameChanged: (val) => setState(() => _orgSettingsController.updateProposedName(val)),
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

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

  FocusNode _hrOrderRowFocus(String orderId) =>
      _hrOrderRowFocusNodes.putIfAbsent(
        orderId,
        () => FocusNode(debugLabel: 'hr_order_$orderId'),
      );

  void _loadHrOrders({bool loadMore = false}) {
    if (active != 'hr_payroll' ||
        !rail.contains('hr_orders') ||
        _isProtectedViewClosed) {
      return;
    }
    unawaited(
      _hrOrdersController.loadOrders(
        widget.hrOrdersSource,
        orgId: widget.orgId ?? '',
        period: period,
        permissionsVersion: _permissionsVersion,
        employeeId: _hrOrdersController.selectedEmployeeId,
        contractId: _hrOrdersController.selectedContractId,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeHrOrderPanel() {
    final mode = _hrOrdersController.panelMode;
    final orderId = _hrOrdersController.focusReturnOrderId;
    final target = mode == HrOrderPanelMode.detail && orderId.isNotEmpty
        ? _hrOrderRowFocusNodes[orderId]
        : _hrNewOrderFocus;
    setState(() => _hrOrdersController.closePanel());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _restoreFocusNode(target, fallback: contentFocus);
    });
  }

  Widget _hrOrdersView() => HrOrdersView(
    controller: _hrOrdersController,
    newOrderFocus: _hrNewOrderFocus,
    rowFocusFor: _hrOrderRowFocus,
    effectiveDateController: _hrOrderDateController,
    durationController: _hrOrderDurationController,
    onEffectiveDateChanged: (v) => setState(() => _hrOrdersController.updateDraftDate(v)),
    onDurationChanged: (v) => setState(() => _hrOrdersController.updateDraftDuration(v)),
    onReload: _loadHrOrders,
    onLoadMore: () => _loadHrOrders(loadMore: true),
    onOpenPrepare: () => setState(() {
      _hrOrdersController.openPreparePanel();
      if (_hrOrderDateController.text.isEmpty &&
          _hrOrdersController.draftEffectiveDate.isNotEmpty) {
        _hrOrderDateController.text = _hrOrdersController.draftEffectiveDate;
      }
      if (_hrOrderDurationController.text.isEmpty) {
        _hrOrderDurationController.text = _hrOrdersController.draftDurationDaysMilli;
      }
    }),
    onSelectContract: (contract) => setState(() => _hrOrdersController.selectContract(contract)),
    onSubmitPrepare: () {
      unawaited(
        _hrOrdersController.submitPrepareOrder(
          widget.hrOrdersSource,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onRereadPending: () {
      unawaited(
        _hrOrdersController.rereadPendingOrder(
          widget.hrOrdersSource,
          orgId: widget.orgId ?? '',
          orderId: _hrOrdersController.draftOrderId,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onOpenOrder: (order) => setState(() => _hrOrdersController.openOrderDetail(order)),
    onClosePanel: _closeHrOrderPanel,
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  FocusNode _hrTimesheetRowFocus(String rowId) =>
      _hrTimesheetRowFocusNodes.putIfAbsent(
        rowId,
        () => FocusNode(debugLabel: 'hr_timesheet_$rowId'),
      );

  void _loadHrTimesheets({bool loadMore = false, String departmentId = ''}) {
    if (active != 'hr_payroll' ||
        !rail.contains('timesheets') ||
        _isProtectedViewClosed) {
      return;
    }
    unawaited(
      _hrTimesheetsController.loadDeviations(
        widget.hrTimesheetsSource,
        orgId: widget.orgId ?? '',
        period: _hrTimesheetsController.selectedPeriod.isNotEmpty
            ? _hrTimesheetsController.selectedPeriod
            : period,
        departmentId: departmentId,
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeHrTimesheetPanel() {
    final rowId = _hrTimesheetsController.focusReturnRowId;
    final target = rowId.isNotEmpty
        ? _hrTimesheetRowFocusNodes[rowId]
        : _hrCheckTimeFocus;
    setState(() => _hrTimesheetsController.closeDetailPanel());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _restoreFocusNode(target, fallback: contentFocus);
    });
  }

  Widget _hrTimesheetsView() => HrTimesheetsView(
    controller: _hrTimesheetsController,
    periodController: _hrTimesheetPeriodController,
    checkTimeFocus: _hrCheckTimeFocus,
    rowFocusFor: _hrTimesheetRowFocus,
    onPeriodChanged: (v) => setState(() => _hrTimesheetsController.updatePeriod(v)),
    onReload: () => _loadHrTimesheets(),
    onLoadMore: () => _loadHrTimesheets(loadMore: true),
    onOpenSelection: () => setState(() {
      _hrTimesheetsController.openSelectionPanel();
      if (_hrTimesheetPeriodController.text.isEmpty &&
          _hrTimesheetsController.selectedPeriod.isNotEmpty) {
        _hrTimesheetPeriodController.text = _hrTimesheetsController.selectedPeriod;
      }
    }),
    onSelectDepartment: (deptId) {
      setState(() => _hrTimesheetsController.selectDepartment(deptId));
      _loadHrTimesheets(departmentId: deptId);
    },
    onOpenRow: (row) => setState(() => _hrTimesheetsController.openRowDetail(row)),
    onRequestClarification: (row) {
      unawaited(
        _hrTimesheetsController.requestClarification(
          widget.hrTimesheetsSource,
          orgId: widget.orgId ?? '',
          row: row,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onRereadPending: () {
      unawaited(
        _hrTimesheetsController.rereadClarification(
          widget.hrTimesheetsSource,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onClosePanel: _closeHrTimesheetPanel,
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  FocusNode _hrPayrollRowFocus(String rowId) =>
      _hrPayrollRowFocusNodes.putIfAbsent(
        rowId,
        () => FocusNode(debugLabel: 'hr_payroll_$rowId'),
      );

  void _loadHrPayrollRuns({bool loadMore = false}) {
    if (active != 'hr_payroll' ||
        !rail.contains('payroll_runs') ||
        _isProtectedViewClosed) {
      return;
    }
    unawaited(
      _hrPayrollRunsController.loadRuns(
        widget.hrPayrollRunsSource,
        orgId: widget.orgId ?? '',
        period: _hrPayrollRunsController.selectedPeriod.isNotEmpty
            ? _hrPayrollRunsController.selectedPeriod
            : period,
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeHrPayrollPanel() {
    final wasBasis = _hrPayrollRunsController.showBasisPanel;
    final rowId = _hrPayrollRunsController.focusReturnRowId;
    setState(() => _hrPayrollRunsController.closePanel());
    if (!wasBasis) {
      final target = rowId.isNotEmpty
          ? _hrPayrollRowFocusNodes[rowId]
          : _hrPreviewPayrollFocus;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _restoreFocusNode(target, fallback: contentFocus);
      });
    }
  }

  Widget _hrPayrollRunsView() => HrPayrollRunsView(
    controller: _hrPayrollRunsController,
    periodController: _hrPayrollPeriodController,
    previewFocus: _hrPreviewPayrollFocus,
    rowFocusFor: _hrPayrollRowFocus,
    onPeriodChanged: (v) => setState(() => _hrPayrollRunsController.updatePeriod(v)),
    onReload: () => _loadHrPayrollRuns(),
    onLoadMore: () => _loadHrPayrollRuns(loadMore: true),
    onOpenPeriodPanel: () => setState(() {
      _hrPayrollRunsController.openPeriodPanel();
      if (_hrPayrollPeriodController.text.isEmpty &&
          _hrPayrollRunsController.selectedPeriod.isNotEmpty) {
        _hrPayrollPeriodController.text = _hrPayrollRunsController.selectedPeriod;
      }
    }),
    onOpenRow: (row) => setState(() => _hrPayrollRunsController.openRowDetail(row)),
    onOpenBasis: () => setState(() => _hrPayrollRunsController.openBasis()),
    onPreviewPayroll: (row) {
      unawaited(
        _hrPayrollRunsController.previewPayroll(
          widget.hrPayrollRunsSource,
          orgId: widget.orgId ?? '',
          row: row,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onRereadPending: () {
      unawaited(
        _hrPayrollRunsController.rereadPreview(
          widget.hrPayrollRunsSource,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onClosePanel: _closeHrPayrollPanel,
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    onOpenHrOrders: rail.contains('hr_orders')
        ? () {
            if (active != 'hr_payroll' || !rail.contains('hr_orders')) return;
            setState(() {
              section = 'hr_orders';
              chat?.epoch++;
            });
            _loadHrOrders();
          }
        : null,
    onOpenTimesheets: rail.contains('timesheets')
        ? () {
            if (active != 'hr_payroll' || !rail.contains('timesheets')) return;
            setState(() {
              section = 'timesheets';
              chat?.epoch++;
            });
            _loadHrTimesheets();
          }
        : null,
    onOpenPiiCards: rail.contains('pii_cards')
        ? () {
            setState(() {
              section = 'pii_cards';
              chat?.epoch++;
            });
            _loadHrEmployees();
          }
        : null,
  );

  FocusNode _cfoPnlRowFocus(String articleId) =>
      _cfoPnlRowFocusNodes.putIfAbsent(
        articleId,
        () => FocusNode(debugLabel: 'cfo_pnl_$articleId'),
      );

  void _loadCfoMgmtPnl({bool loadMore = false}) {
    if (active != 'cfo' || !rail.contains('mgmt_pnl') || _isProtectedViewClosed) return;
    unawaited(
      _cfoMgmtPnlController.loadArticles(
        widget.cfoMgmtPnlSource,
        orgId: widget.orgId ?? '',
        period: _cfoMgmtPnlController.selectedPeriod.isNotEmpty
            ? _cfoMgmtPnlController.selectedPeriod
            : period,
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _cfoMgmtPnlView() => CfoMgmtPnlView(
    controller: _cfoMgmtPnlController,
    periodController: _cfoPnlPeriodController,
    rowFocusFor: _cfoPnlRowFocus,
    onPeriodChanged: (v) => setState(() => _cfoMgmtPnlController.updatePeriod(v)),
    onReload: () => _loadCfoMgmtPnl(),
    onLoadMore: () => _loadCfoMgmtPnl(loadMore: true),
    onOpenPeriodPanel: () => setState(() => _cfoMgmtPnlController.openPeriodPanel()),
    onOpenArticle: (row) {
      unawaited(
        _cfoMgmtPnlController.openArticle(
          widget.cfoMgmtPnlSource,
          orgId: widget.orgId ?? '',
          row: row,
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onClosePanel: () => setState(() => _cfoMgmtPnlController.closePanel()),
    onResetFilter: () {
      setState(() => _cfoMgmtPnlController.resetFilterAndClearError());
      _loadCfoMgmtPnl();
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  void _loadCfoWhatIf({bool loadMore = false}) {
    if (active != 'cfo' || !rail.contains('what_if') || _isProtectedViewClosed) return;
    unawaited(
      _cfoWhatIfController.loadPlans(
        widget.cfoWhatIfSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _cfoWhatIfView() => CfoWhatIfView(
    controller: _cfoWhatIfController,
    deltaController: _cfoWhatIfDeltaController,
    makeScenarioFocus: _cfoMakeScenarioFocus,
    onDeltaChanged: (v) => setState(() => _cfoWhatIfController.updateDelta(v)),
    onReload: () => _loadCfoWhatIf(),
    onLoadMore: () => _loadCfoWhatIf(loadMore: true),
    onOpenBaseSelector: () => setState(() => _cfoWhatIfController.openBaseSelector()),
    onSelectBasePlan: (id) => setState(() => _cfoWhatIfController.selectBasePlan(id)),
    onCalculateVariant: () {
      unawaited(
        _cfoWhatIfController.calculateVariant(
          widget.cfoWhatIfSource,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onRereadPending: () {
      unawaited(
        _cfoWhatIfController.rereadVariant(
          widget.cfoWhatIfSource,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onClosePanel: () => setState(() => _cfoWhatIfController.closePanel()),
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  void _loadPrimaryRecon({bool loadMore = false}) {
    if (active != 'primary_accountant' ||
        !rail.contains('recon') ||
        _isProtectedViewClosed) {
      return;
    }
    unawaited(
      _primaryReconController.comparePeriod(
        widget.primaryReconSource,
        orgId: widget.orgId ?? '',
        period: _primaryReconController.selectedPeriod.isNotEmpty
            ? _primaryReconController.selectedPeriod
            : period,
        permissionsVersion: _permissionsVersion,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _primaryReconView() => PrimaryReconView(
    controller: _primaryReconController,
    periodController: _primaryReconPeriodController,
    counterpartyController: _primaryReconCounterpartyController,
    onPeriodChanged: (v) => setState(() => _primaryReconController.updatePeriod(v)),
    onCounterpartyChanged: (v) => setState(() => _primaryReconController.updateCounterparty(v)),
    onCompare: () => _loadPrimaryRecon(),
    onLoadMore: () => _loadPrimaryRecon(loadMore: true),
    onOpenFilter: () => setState(() => _primaryReconController.openFilterPanel()),
    onOpenLine: (line) => setState(() => _primaryReconController.openLine(line)),
    onClosePanel: () => setState(() => _primaryReconController.closePanel()),
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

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
    onOpenHrOrders: rail.contains('hr_orders')
        ? () {
            if (active != 'hr_payroll' || !rail.contains('hr_orders')) return;
            setState(() {
              section = 'hr_orders';
              chat?.epoch++;
            });
            _loadHrOrders();
          }
        : null,
    onOpenTimesheets: rail.contains('timesheets')
        ? () {
            if (active != 'hr_payroll' || !rail.contains('timesheets')) return;
            setState(() {
              section = 'timesheets';
              chat?.epoch++;
            });
            _loadHrTimesheets();
          }
        : null,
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

  FocusNode _warehouseSellerRowFocus(String aggregateId) =>
      _warehouseSellerRowFocusNodes.putIfAbsent(
        aggregateId,
        () => FocusNode(debugLabel: 'warehouse_seller_$aggregateId'),
      );

  void _loadWarehouseSellers({bool loadMore = false, String cabinetId = ''}) {
    if (active != 'warehouse_marketplace' || _isProtectedViewClosed) return;
    unawaited(
      _warehouseSellersController.loadReports(
        widget.warehouseSellersSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        cabinetId: cabinetId,
        loadMore: loadMore,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _closeWarehouseSellerDetail() {
    final aggId = _warehouseSellersController.selectedAggregateId;
    final rowNode = aggId.isNotEmpty ? _warehouseSellerRowFocusNodes[aggId] : null;
    _warehouseSellersController.closeDetail(
      onChanged: () {
        if (mounted) setState(() {});
      },
    );
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
    });
  }

  FocusNode _warehouseStocktakeRowFocus(String stocktakeId) =>
      _warehouseStocktakeRowFocusNodes.putIfAbsent(
        stocktakeId,
        () => FocusNode(debugLabel: 'warehouse_stocktake_$stocktakeId'),
      );

  void _loadWarehouseStocktakes() {
    if (active != 'warehouse_marketplace' || _isProtectedViewClosed) return;
    unawaited(
      _warehouseStocktakeController.load(
        orgId: widget.orgId ?? '',
        source: widget.warehouseStocktakeSource,
        permissionsVersion: _permissionsVersion,
        canRecordOverride:
            widget.warehouseCanRecordStocktake ?? (active == 'warehouse_marketplace'),
        canApproveOverride:
            widget.warehouseCanApproveStocktake ?? (active == 'chief_accountant'),
      ),
    );
  }

  void _closeWarehouseStocktakeDetail() {
    final sid = _warehouseStocktakeController.selected?.stocktakeId ?? '';
    final rowNode = sid.isNotEmpty ? _warehouseStocktakeRowFocusNodes[sid] : null;
    _warehouseStocktakeController.closeDetail();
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
    _syncBankHistoryContext();
    if (!_bankHistoryInitialized && widget.bankShowHistoryInitially) {
      _bankHistoryInitialized = true;
      _showBankHistory = true;
    }
    if (!_bulkProposalsInitialized && widget.bankShowProposalsInitially) {
      _bulkProposalsInitialized = true;
      _showBankProposals = true;
    }
    if (!_batchPostingInitialized && widget.bankShowPostingInitially) {
      _batchPostingInitialized = true;
      _showBankPosting = true;
    }
    final source = _effectiveBankStatementsSource;
    if (_bankImportController.accounts.isEmpty &&
        !_bankImportController.hasPendingOutcome &&
        source != null) {
      unawaited(
        _bankImportController.loadAccounts(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    }
    final historySource = _effectiveBankHistorySource;
    if (historySource != null &&
        _bankHistoryController.items.isEmpty &&
        !_bankHistoryController.loading &&
        !_bankHistoryController.accessDenied) {
      unawaited(
        _bankHistoryController.loadMovements(
          historySource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    }
    final settlementSource = _effectiveBankSettlementSource;
    if (settlementSource != null &&
        _bankSettlementController.requests.isEmpty &&
        !_bankSettlementController.busy &&
        !_bankSettlementController.accessDenied) {
      unawaited(
        _bankSettlementController.loadRequests(
          settlementSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    }
  }

  bool _isPaymentApprovalSection(String sec) =>
      sec == 'treasury' || sec == 'approvals' || sec == 'bdds';

  PaymentApprovalTransport? _resolvePaymentApprovalSource() =>
      widget.paymentApprovalSource ?? tryCreateLivePaymentApprovalTransport(widget.api);

  void _schedulePaymentApprovalAutoLoad(PaymentApprovalTransport src, int epoch) {
    final org = widget.orgId ?? '';
    final loadKey = '$org|$active|$epoch|$section';
    if (_paymentApprovalAutoLoadKey == loadKey) return;
    if (_paymentApprovalController.pendingUnknownOutcome) return;
    if (_paymentApprovalController.busy) return;
    _paymentApprovalAutoLoadKey = loadKey;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (_paymentApprovalAutoLoadKey != loadKey) return;
      if (_paymentApprovalController.pendingUnknownOutcome) return;
      unawaited(_paymentApprovalController.loadQueue(src));
    });
  }

  Widget _bankPaymentRequestsView({required bool isWide}) {
    final src = _resolvePaymentApprovalSource();
    final epoch = _parsePolicyEpoch();
    _paymentApprovalController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: epoch,
      allowConfirm: false,
      notify: false,
    );
    if (src != null) {
      _schedulePaymentApprovalAutoLoad(src, epoch);
    }
    for (final req in _paymentApprovalController.requests) {
      _bankRequestRowFocusNodes.putIfAbsent(
        req.requestId,
        () => FocusNode(debugLabel: 'bank_req_row_${req.requestId}'),
      );
    }
    return BankPaymentRequestsView(
      controller: _paymentApprovalController,
      articleController: _bankRequestArticleController,
      amountController: _bankRequestAmountController,
      rowFocusNodes: _bankRequestRowFocusNodes,
      showCreateDraft: _bankRequestDraftOpen,
      isWideOverride: isWide,
      onReload: () {
        if (src != null) unawaited(_paymentApprovalController.loadQueue(src));
      },
      onToggleCreateDraft: () => setState(() => _bankRequestDraftOpen = !_bankRequestDraftOpen),
      onSelectRequest: (id) => _paymentApprovalController.selectRequest(id),
      onBackToList: () {
        final returnId = _paymentApprovalController.returnFocusRequestId;
        _paymentApprovalController.backToQueue();
        if (returnId.isNotEmpty) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) _restoreFocusNode(_bankRequestRowFocusNodes[returnId]);
          });
        }
      },
      onArticleChanged: (_) {},
      onAmountChanged: (_) {},
    );
  }

  bool _isTreasuryCalendarSection(String sec) =>
      (active == 'cfo' && sec == 'treasury') ||
      (active == 'bank_treasury_operator' && sec == 'calendar');

  bool _isExplicitlyIncompleteForecast(PersonaJson raw) {
    final data = raw['data'] is PersonaJson ? raw['data'] as PersonaJson : raw;
    if (data['incomplete'] == true ||
        data['isIncomplete'] == true ||
        data['truncated'] == true ||
        data['hasMore'] == true ||
        data['partial'] == true) {
      return true;
    }
    return data['complete'] == false ||
        data['isComplete'] == false ||
        data['snapshotComplete'] == false;
  }

  void _scheduleTreasuryCalendarAutoLoad() {
    if (!_isTreasuryCalendarSection(section) || _isProtectedViewClosed) return;
    final screen = pages[active]?['screen'] as PersonaJson?;
    final embeddedForecast = screen?['forecast'] as PersonaJson?;
    final hasSource = widget.api is ForecastSnapshotApi || embeddedForecast != null;
    if (!hasSource) return;
    final org = widget.orgId ?? '';
    final loadKey = '$org|$active|$_permissionsVersion|$section|$_snapshotId|$_asOfDay|$_currency';
    if (_treasuryCalendarAutoLoadKey == loadKey) return;
    _treasuryCalendarAutoLoadKey = loadKey;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (_treasuryCalendarAutoLoadKey != loadKey) return;
      if (!_isTreasuryCalendarSection(section) || _isProtectedViewClosed) return;
      unawaited(_loadTreasuryCalendarDay());
    });
  }

  Future<void> _loadTreasuryCalendarDay({bool forceReload = false}) async {
    if (!_isTreasuryCalendarSection(section) || _isProtectedViewClosed) return;
    final api = widget.api;
    final screen = pages[active]?['screen'] as PersonaJson?;
    final embeddedForecast = screen?['forecast'] as PersonaJson?;
    final forecastApi = api is ForecastSnapshotApi ? api as ForecastSnapshotApi : null;
    if (forecastApi == null && embeddedForecast == null) {
      return;
    }
    final queryAsOf = _asOfDay.isNotEmpty ? _asOfDay : selectedDay;
    if (forecastApi != null && queryAsOf.isEmpty && embeddedForecast == null) {
      return;
    }
    final queryCurrency = _currency.isNotEmpty ? _currency : 'RUB';
    final contextEpoch = _contextEpoch;
    final reqEpoch = ++_dayRequestEpoch;
    final reqOrg = widget.orgId ?? '';
    final reqRole = active;
    final reqPerm = _permissionsVersion;
    final pinnedSnapId = _snapshotId;
    if (forceReload) {
      _treasuryCalendarAutoLoadKey =
          '$reqOrg|$reqRole|$reqPerm|$section|$pinnedSnapId|$_asOfDay|$_currency';
    }
    setState(() {
      _dayLoading = true;
      _daySnapshot = null;
      _dayReconciliationBasis = null;
      _dayError = '';
      _dayErrorSupportRef = '';
      _daySnapshotMismatch = false;
      _daySnapshotMissing = false;
      _dayMissingInSnapshot = false;
      _dayIncomplete = false;
      _dayAuthDenied = false;
    });
    try {
      final raw = forecastApi != null && queryAsOf.isNotEmpty
          ? await forecastApi.loadForecastSnapshot(
              asOfDay: queryAsOf,
              currency: queryCurrency,
              horizonDays: _horizonDays,
              expectedSnapshotId: pinnedSnapId.isNotEmpty ? pinnedSnapId : null,
            )
          : embeddedForecast!;
      if (!mounted ||
          contextEpoch != _contextEpoch ||
          reqEpoch != _dayRequestEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole) {
        return;
      }
      if (_isExplicitlyIncompleteForecast(raw)) {
        setState(() {
          _daySnapshot = null;
          _dayReconciliationBasis = null;
          _dayIncomplete = true;
          _daySnapshotMismatch = false;
          _daySnapshotMissing = false;
          _dayAuthDenied = false;
          _dayError = 'Неполная версия снимка — вывод о достаточности остатка недоступен.';
        });
        return;
      }
      final snap = OwnerCashDaySnapshot.fromForecastJson(raw);
      final expectedSnapId = pinnedSnapId.isNotEmpty ? pinnedSnapId : snap.id;
      final mismatch = snap.validateMatches(
        expectedOrgId: reqOrg,
        expectedSnapshotId: expectedSnapId,
        expectedAsOfDay: queryAsOf,
        expectedCurrency: _currency,
        expectedPermissionsVersion: reqPerm,
        expectedHorizonDays: _horizonDays,
      );
      if (mismatch != null) {
        setState(() {
          _daySnapshot = null;
          _dayReconciliationBasis = null;
          _daySnapshotMismatch = true;
          _daySnapshotMissing = false;
          _dayIncomplete = false;
          _dayError = mismatch;
        });
        return;
      }
      final basis = OwnerBankReconciliationBasis.fromForecastJson(
        raw,
        expectedCurrency: snap.currency,
        expectedSnapshotId: snap.id,
      );
      setState(() {
        _daySnapshot = snap;
        _dayReconciliationBasis = basis;
        _dayLastConfirmedVersion = snap.id;
        _snapshotId = snap.id;
        if (_asOfDay.isEmpty) _asOfDay = snap.asOfDay;
        if (_currency.isEmpty) _currency = snap.currency;
        if (selectedDay.isEmpty && snap.firstGapP50Day.isNotEmpty) {
          selectedDay = snap.firstGapP50Day;
        }
        _treasuryCalendarAutoLoadKey =
            '$reqOrg|$reqRole|$reqPerm|$section|${snap.id}|$_asOfDay|$_currency';
        _daySnapshotMismatch = false;
        _daySnapshotMissing = false;
        _dayMissingInSnapshot = false;
        _dayIncomplete = false;
        _dayAuthDenied = false;
        _dayError = '';
        _dayErrorSupportRef = '';
      });
    } catch (e) {
      if (!mounted ||
          contextEpoch != _contextEpoch ||
          reqEpoch != _dayRequestEpoch ||
          (widget.orgId ?? '') != reqOrg ||
          active != reqRole) {
        return;
      }
      final authDenied = _isAuthFailure(e);
      final snapshotMissing = !authDenied &&
          e is ProblemDetails &&
          (e.status == 404 || e.code == 'aifina.treasury.forecast_missing');
      final basisMismatch = !authDenied &&
          !snapshotMissing &&
          e is FormatException &&
          e.message.startsWith('aifina.treasury.reconciliation_snapshot_mismatch');
      setState(() {
        _daySnapshot = null;
        _dayReconciliationBasis = null;
        _dayAuthDenied = authDenied;
        _daySnapshotMissing = snapshotMissing;
        _daySnapshotMismatch = basisMismatch;
        _dayMissingInSnapshot = false;
        _dayIncomplete = false;
        _dayError = snapshotMissing
            ? 'Снимок ${pinnedSnapId.isNotEmpty ? pinnedSnapId : 'прогноза'} недоступен (${_message(e)}). '
                'Раскрытие остановлено до полного обновления.'
            : (basisMismatch
                ? 'Несогласованная версия сверки банка (${e.message}). Раскрытие остановлено до полного обновления.'
                : (e is FormatException ? e.message : _message(e)));
        _dayErrorSupportRef = _safeSupportRef(e);
      });
    } finally {
      if (mounted &&
          contextEpoch == _contextEpoch &&
          reqEpoch == _dayRequestEpoch &&
          (widget.orgId ?? '') == reqOrg &&
          active == reqRole) {
        setState(() => _dayLoading = false);
      }
    }
  }

  Widget _treasuryCalendarDayView({required bool isCfo}) {
    final snap = _daySnapshot;
    _scheduleTreasuryCalendarAutoLoad();
    final needsShellReload = _protectedViewLocked || _dayAuthDenied || _daySnapshotMismatch;
    return TreasuryCalendarDayView(
      screenId: isCfo ? kCfoTreasuryScreenId : kBankCalendarScreenId,
      heading: isCfo ? 'Казначейство' : 'Календарь',
      actionLabel: isCfo ? 'Разобрать день' : 'Открыть день',
      emptyStepLabel: isCfo ? 'Выбрать дату' : 'Изменить диапазон',
      abilityLabel: isCfo
          ? 'treasury.calendar.read, основание bank.statement.read'
          : 'treasury.calendar.read',
      selectedDay: selectedDay,
      snapshot: snap,
      incompleteSnapshot: _dayIncomplete || _daySnapshotMismatch || _daySnapshotMissing,
      accessDenied: _protectedViewLocked || _dayAuthDenied,
      loading: _dayLoading,
      errorMessage: _dayError,
      onReload: () {
        if (needsShellReload) {
          _refreshAllOwner();
        } else {
          unawaited(_loadTreasuryCalendarDay(forceReload: true));
        }
      },
      onEmptyAction: () {
        if (needsShellReload) {
          _refreshAllOwner();
        } else {
          unawaited(_loadTreasuryCalendarDay(forceReload: true));
        }
      },
      onOpenDay: (_) {
        if (snap != null) {
          if (selectedDay.isEmpty && snap.firstGapP50Day.isNotEmpty) {
            setState(() => selectedDay = snap.firstGapP50Day);
          }
        } else {
          unawaited(_loadTreasuryCalendarDay(forceReload: true));
        }
      },
      onSelectFlow: isCfo && _effectiveDeferralTransport != null ? _openDeferralForFlow : null,
      deferralSlot: isCfo ? _buildDeferralSlot() : null,
    );
  }

  Widget _paymentApprovalView(PaymentApprovalTransport src) {
    final epoch = int.tryParse(_permissionsVersion.replaceAll(RegExp(r'[^0-9]'), '')) ?? 0;
    _paymentApprovalController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: epoch,
      allowConfirm: widget.paymentApprovalAllowConfirm,
      notify: false,
    );
    _schedulePaymentApprovalAutoLoad(src, epoch);
    return AfPaymentApprovalPanel(
      controller: _paymentApprovalController,
      onRefresh: () => unawaited(_paymentApprovalController.loadQueue(src)),
      onApprove: () => unawaited(_paymentApprovalController.approveSelected(src)),
      onReject: () => unawaited(_paymentApprovalController.rejectSelected(src)),
      onReReview: () => unawaited(
        _paymentApprovalController.reReviewSelected(
          src,
          expectedBudgetRevisionNo: _paymentApprovalController.activeBudgetRevisionNo,
        ),
      ),
      onSubmitReplacement: () {
        if (_paymentApprovalController.selectedRequest == null) return;
        unawaited(
          _paymentApprovalController.submitReplacement(
            src,
            newRequestId: 'pay_${Ulid().toString().toUpperCase()}',
          ),
        );
      },
      onRecoverByKey: () => unawaited(_paymentApprovalController.recoverByAttemptKey(src)),
    );
  }

  void _syncBankHistoryContext() {
    final org = widget.orgId ?? '';
    _bankHistoryController.bindContext(
      orgId: org,
      role: active,
      allowHistoryEditing: widget.bankAllowHistoryEditing,
    );
    if (widget.bankHistorySnapshotStore != null) {
      _bankHistoryController.attachSnapshotStore(widget.bankHistorySnapshotStore);
      if (_bankAttemptSearchController.text != _bankHistoryController.attemptKeySearch &&
          _bankAttemptSearchController.text.isEmpty) {
        _bankAttemptSearchController.text = _bankHistoryController.attemptKeySearch;
      }
    }
    _bankDraftController.bindContext(
      orgId: org,
      role: active,
      allowDraftCreation: widget.bankAllowDraftCreation,
      canCreateForRole: widget.bankCanCreateDraft &&
          active != 'readonly_auditor' &&
          active != 'bank_treasury_operator',
    );
    _bankSettlementController.bindContext(
      orgId: org,
      role: active,
      allowNewMatching: widget.bankAllowSettlementMatching,
      canSettleForRole: widget.bankCanSettleDebit && active != 'readonly_auditor',
    );
    _syncBulkDecisionContext();
  }

  bool get _derivedCanDecideBank =>
      _effectiveAbilities.isNotEmpty
          ? _effectiveAbilities.contains('bank.statement.post')
          : (active == 'owner' ||
              active == 'chief_accountant' ||
              active == 'primary_accountant' ||
              active == 'bank_treasury_operator');

  bool get _derivedCanQueueBank =>
      _effectiveAbilities.isNotEmpty
          ? _effectiveAbilities.contains('bank.statement.post')
          : (active == 'owner' ||
              active == 'chief_accountant' ||
              active == 'primary_accountant' ||
              active == 'bank_treasury_operator');

  bool get _derivedCanPostBatch =>
      _effectiveAbilities.isNotEmpty
          ? _effectiveAbilities.contains('doc.primary.post')
          : (active == 'owner' ||
              active == 'chief_accountant' ||
              active == 'primary_accountant');

  void _syncBulkDecisionContext() {
    _bulkDecisionController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      canDecideForRole: widget.bankBulkDecisionCanDecide ?? _derivedCanDecideBank,
      canQueueForRole: widget.bankBulkDecisionCanQueue ?? _derivedCanQueueBank,
      clientVersion: widget.bankClientVersion,
    );
    if (widget.bankBulkDecisionSnapshotStore != null) {
      _bulkDecisionController.attachSnapshotStore(widget.bankBulkDecisionSnapshotStore);
    }
    _syncBatchPostingContext();
  }

  void _syncBatchPostingContext() {
    _batchPostingController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      canPostForRole: widget.bankBatchPostingCanPost ?? _derivedCanPostBatch,
      postingEnabled: widget.bankBatchPostingEnabled,
      clientVersion: widget.bankClientVersion,
    );
  }

  Future<void> _createBulkReviewSnapshot() async {
    _syncBulkDecisionContext();
    final bulkSource = _effectiveBulkDecisionSource;
    if (bulkSource == null || _bulkDecisionController.busy || _bulkDecisionController.accessDenied) {
      return;
    }
    final importSource = _effectiveBankStatementsSource;
    if (_bankImportController.accounts.isEmpty && importSource != null && !_bankImportController.busy) {
      await _bankImportController.loadAccounts(
        importSource,
        onChanged: () {
          if (mounted) setState(() {});
        },
      );
    }
    final historySource = _effectiveBankHistorySource;
    if (_bankHistoryController.items.isEmpty &&
        historySource != null &&
        !_bankHistoryController.loading &&
        !_bankHistoryController.accessDenied) {
      await _bankHistoryController.loadMovements(
        historySource,
        onChanged: () {
          if (mounted) setState(() {});
        },
      );
    }
    if (!mounted) return;
    final selectedAcc = _bankImportController.selectedAccount ??
        (_bankImportController.accounts.isNotEmpty ? _bankImportController.accounts.first : null);
    final accountId = _bankHistoryController.accountId.isNotEmpty
        ? _bankHistoryController.accountId
        : (selectedAcc?.accountId ?? '');
    final connectionId = selectedAcc?.connectionId ?? '';
    final periodStart = _bankHistoryController.periodStart.isNotEmpty
        ? _bankHistoryController.periodStart
        : _bankImportController.periodStart;
    final periodEnd = _bankHistoryController.periodEnd.isNotEmpty
        ? _bankHistoryController.periodEnd
        : _bankImportController.periodEnd;
    if (connectionId.isEmpty || accountId.isEmpty) {
      _bulkDecisionController.errorCode = 'aifina.bank.missing_account_scope';
      _bulkDecisionController.errorMessage =
          'Выберите счёт выписки и загрузите операции для формирования предложений.';
      if (mounted) setState(() {});
      return;
    }
    final criterion = _bulkCriterionController.text.trim().isNotEmpty
        ? _bulkCriterionController.text.trim()
        : 'Однозначная статья';
    await _bulkDecisionController.createReview(
      bulkSource,
      connectionId: connectionId,
      accountId: accountId,
      periodStart: periodStart,
      periodEnd: periodEnd,
      criterion: criterion,
      proposals: buildBulkProposalsFromMovements(_bankHistoryController.items),
      onChanged: () {
        if (mounted) setState(() {});
      },
    );
  }

  Future<void> _loadBatchQueueForConfirmation({
    required String queueIntentKey,
    bool allowReconfirm = false,
  }) async {
    _syncBatchPostingContext();
    final queueSource = _effectiveBulkDecisionSource;
    if (queueSource == null) {
      _batchPostingController.errorCode = 'aifina.bank.source_unconfigured';
      _batchPostingController.errorMessage = 'Источник очереди проведения недоступен.';
      if (mounted) setState(() {});
      return;
    }
    final priorKey = allowReconfirm ? _batchPostingController.batchRecord?.intentKey : null;
    await _batchPostingController.loadQueueForConfirmation(
      queueSource,
      queueIntentKey: queueIntentKey,
      priorBatchIntentKey: priorKey,
      allowReconfirm: allowReconfirm,
      onChanged: () {
        if (mounted) setState(() {});
      },
    );
  }

  Widget _bankStatementsView({bool isWide = true}) {
    _bankImportController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      allowNewSubmission: widget.bankAllowNewSubmission,
    );
    _syncBankHistoryContext();
    if (!_bankHistoryInitialized && widget.bankShowHistoryInitially) {
      _bankHistoryInitialized = true;
      _showBankHistory = true;
    }
    if (!_bulkProposalsInitialized && widget.bankShowProposalsInitially) {
      _bulkProposalsInitialized = true;
      _showBankProposals = true;
    }
    if (!_batchPostingInitialized && widget.bankShowPostingInitially) {
      _batchPostingInitialized = true;
      _showBankPosting = true;
    }
    final source = _effectiveBankStatementsSource;
    final importWidget = BankStatementImportView(
      controller: _bankImportController,
      fileButtonFocus: _bankFileBtnFocus,
      syncButtonFocus: _bankSyncBtnFocus,
      onReloadAccounts: () => unawaited(
        _bankImportController.loadAccounts(
          source,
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
              source,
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
          source,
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
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onRecoverByIntent: () => unawaited(
        _bankImportController.recoverByIntent(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onOpenUnprocessed: () => unawaited(
        _bankImportController.openUnprocessed(
          source,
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
      onRequestAccess: () {
        _bankImportController.requestAccess(
          onChanged: () {
            if (mounted) setState(() {});
          },
        );
        widget.onBankRequestAccess?.call();
      },
    );
    final historySource = _effectiveBankHistorySource;
    final draftSource = _effectiveBankDraftSource;
    final settlementSource = _effectiveBankSettlementSource;
    final bulkSource = _effectiveBulkDecisionSource;
    final batchSource = _effectiveBatchPostingSource;
    if (historySource == null && bulkSource == null && batchSource == null) {
      return importWidget;
    }
    final openMoneyMovements = widget.onOpenMoneyMovements ??
        () => setState(() {
              section = 'cash';
            });
    final openDraftDoc = widget.onOpenDraftDocument ??
        (_) => setState(() {
              section = 'primary_docs';
            });
    final openCalendar = widget.onOpenTreasuryCalendar ??
        (_) => setState(() {
              section = 'treasury';
            });
    final historyWidget = historySource == null
        ? const AfCard(
            key: ValueKey('bank_history_no_transport'),
            child: Text('Подключение к истории выписок недоступно.'),
          )
        : BankHistoryView(
      controller: _bankHistoryController,
      attemptSearchController: _bankAttemptSearchController,
      articleCodeController: _bankArticleCodeController,
      articleLabelController: _bankArticleLabelController,
      articleReasonController: _bankArticleReasonController,
      disputeTargetTxController: _bankDisputeTargetTxController,
      disputeEvidenceController: _bankDisputeEvidenceController,
      rowFocusFor: _bankHistoryRowFocus,
      isWide: isWide,
      onOpenMoneyMovements: openMoneyMovements,
      onRequestAccess: widget.onBankRequestAccess,
      onReload: () => unawaited(
        _bankHistoryController.loadMovements(
          historySource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onLoadMore: () => unawaited(
        _bankHistoryController.loadMovements(
          historySource,
          appendPage: true,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onSelectRow: (txId) => _bankHistoryController.selectRow(
        txId,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onCloseInspector: () {
        final prevId = _bankHistoryController.focusedTxId;
        _bankHistoryController.clearSelection(
          onChanged: () {
            if (mounted) setState(() {});
          },
        );
        if (prevId.isNotEmpty) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) _restoreFocusNode(_bankHistoryRowFocus(prevId));
          });
        }
      },
      onSwitchTab: (tab) => _bankHistoryController.setTab(
        tab,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onSearchChanged: (q) => _bankHistoryController.setAttemptKeySearch(
        q,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onRereadMovement: (txId) => unawaited(
        _bankHistoryController.rereadMovement(
          historySource,
          txId: txId,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onSaveArticleRevision: (movement, code, label, reason) => unawaited(
        _bankHistoryController.saveArticleRevision(
          historySource,
          txId: movement.id,
          expectedVersion: movement.version,
          articleCode: code,
          articleLabel: label,
          reason: reason,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onStageLocalProposal: (movement, proposedArticle, proposedPurpose, proposedAmountMinor) =>
          _bankHistoryController.stageLocalProposal(
        movement: movement,
        proposedArticle: proposedArticle,
        proposedPurpose: proposedPurpose,
        proposedAmountMinor: proposedAmountMinor,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onDecideDispute: (movement, decisionKind, evidenceRef, {targetTxId}) => unawaited(
        _bankHistoryController.decideDispute(
          historySource,
          movement: movement,
          decisionKind: decisionKind,
          targetTxId: (targetTxId != null && targetTxId.isNotEmpty) ? targetTxId : null,
          bankEvidenceRef: (evidenceRef != null && evidenceRef.isNotEmpty) ? evidenceRef : null,
          reason: 'Решение оператора из истории',
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      extraInspectorActions: (movement) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (draftSource != null)
            BankDraftActionSection(
              controller: _bankDraftController,
              movement: movement,
              onCreateDraft: () => unawaited(
                _bankDraftController
                    .createDraftForTx(
                      draftSource,
                      txId: movement.id,
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    )
                    .then((link) {
                      if (link != null && mounted) {
                        _bankHistoryController.applyDraftLink(
                          movement.id,
                          link,
                          onChanged: () {
                            if (mounted) setState(() {});
                          },
                        );
                      }
                    }),
              ),
              onRereadLink: () => unawaited(
                _bankDraftController
                    .rereadDraftLink(
                      draftSource,
                      txId: movement.id,
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    )
                    .then((link) {
                      if (link != null && mounted) {
                        _bankHistoryController.applyDraftLink(
                          movement.id,
                          link,
                          onChanged: () {
                            if (mounted) setState(() {});
                          },
                        );
                      }
                    }),
              ),
              onOpenDraft: openDraftDoc,
            ),
          if (settlementSource != null) ...[
            const SizedBox(height: 8),
            BankSettlementSection(
              controller: _bankSettlementController,
              movement: movement,
              onSelectRequest: (reqId) => _bankSettlementController.selectRequest(
                reqId,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
              onSettle: (req) => unawaited(
                _bankSettlementController.settle(
                  settlementSource,
                  movement: movement,
                  request: req,
                  onChanged: () {
                    if (mounted) setState(() {});
                  },
                ),
              ),
              onRecover: () => unawaited(
                _bankSettlementController.recoverAllocation(
                  settlementSource,
                  onChanged: () {
                    if (mounted) setState(() {});
                  },
                ),
              ),
              onOpenCalendar: openCalendar,
            ),
          ],
        ],
      ),
    );
    final proposalsWidget = bulkSource == null
        ? const AfCard(
            key: ValueKey('bulk_decision_no_transport'),
            child: Text('Подключение к серверу предложений недоступно.'),
          )
        : BulkDecisionView(
            controller: _bulkDecisionController,
            isWide: isWide,
            rowFocusFor: _bulkRowFocus,
            criterionController: _bulkCriterionController,
            acceptIntentController: _bulkAcceptIntentController,
            queueIntentController: _bulkQueueIntentController,
            onCreateReview: () => unawaited(_createBulkReviewSnapshot()),
            onToggleRow: (txId) => _bulkDecisionController.toggleCandidate(
              txId,
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onSelectRow: (txId) => _bulkDecisionController.focusRow(
              txId,
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onCloseDetail: () {
              final prevId = _bulkDecisionController.focusedTxId;
              _bulkDecisionController.clearFocus(
                onChanged: () {
                  if (mounted) setState(() {});
                },
              );
              if (prevId.isNotEmpty) {
                WidgetsBinding.instance.addPostFrameCallback((_) {
                  if (mounted) _restoreFocusNode(_bulkRowFocus(prevId));
                });
              }
            },
            onSwitchView: (view) => _bulkDecisionController.setSubView(
              view,
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onCompare: () => unawaited(
              _bulkDecisionController.compareCurrent(
                bulkSource,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onReselectUnchanged: () => _bulkDecisionController.explicitlyReselectUnchanged(
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onConfirm: () => unawaited(
              _bulkDecisionController.confirmSelection(
                bulkSource,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onHandoffQueue: () => unawaited(
              _bulkDecisionController.handoffToPostingQueue(
                bulkSource,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onRereadQueue: (key) => unawaited(
              _bulkDecisionController.rereadPostingQueue(
                bulkSource,
                intentKey: key,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onRestoreAccept: (key) => unawaited(
              _bulkDecisionController.restoreAcceptFromHistory(
                bulkSource,
                intentKey: key,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onReviewDriftedRow: (drifted) {
              setState(() {
                _showBankProposals = false;
                _showBankHistory = true;
              });
              _bankHistoryController.selectRow(
                drifted.txId,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              );
            },
            onRequestAccess: widget.onBankRequestAccess,
          );
    final postingWidget = batchSource == null
        ? const AfCard(
            key: ValueKey('batch_posting_no_transport'),
            child: Text('Подключение к серверу проведения недоступно.'),
          )
        : BatchPostingView(
            controller: _batchPostingController,
            isWide: isWide,
            rowFocusFor: _batchRowFocus,
            intentController: _batchPostingIntentController,
            queueIntentController: _batchPostingQueueIntentController,
            onLoadQueue: (key) => unawaited(
              _loadBatchQueueForConfirmation(queueIntentKey: key),
            ),
            onReconfirmUpdatedQueue: () {
              final queueKey = _batchPostingQueueIntentController.text.trim().isNotEmpty
                  ? _batchPostingQueueIntentController.text.trim()
                  : (_batchPostingController.batchRecord?.queueIntentKey ??
                      _bulkDecisionController.lastQueueIntentKey);
              if (queueKey.isNotEmpty) {
                _batchPostingQueueIntentController.text = queueKey;
                unawaited(
                  _loadBatchQueueForConfirmation(
                    queueIntentKey: queueKey,
                    allowReconfirm: true,
                  ),
                );
              }
            },
            onReadHistory: (key) => unawaited(
              _batchPostingController.readHistory(
                batchSource,
                intentKey: key,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              ),
            ),
            onPostBatch: () {
              if (_batchPostingController.pendingQueueRecord != null &&
                  _batchPostingController.pendingConfirmedItems.isNotEmpty) {
                unawaited(
                  _batchPostingController.postConfirmedBatch(
                    batchSource,
                    queueIntentKey: _batchPostingController.pendingQueueIntentKey,
                    priorBatchIntentKey: _batchPostingController.pendingPriorBatchIntentKey,
                    confirmedItems: _batchPostingController.pendingConfirmedItems,
                    confirmedDigest: _batchPostingController.pendingConfirmedDigest,
                    onChanged: () {
                      if (mounted) setState(() {});
                    },
                  ),
                );
                return;
              }
              final rec = _batchPostingController.batchRecord;
              if (rec == null) return;
              unawaited(
                _batchPostingController.postConfirmedBatch(
                  batchSource,
                  queueIntentKey: rec.queueIntentKey,
                  confirmedItems: rec.rows.map((r) => r.toConfirmedItem()).toList(growable: false),
                  confirmedDigest: rec.confirmedDigest,
                  onChanged: () {
                    if (mounted) setState(() {});
                  },
                ),
              );
            },
            onFilterChanged: (f) => _batchPostingController.setFilter(
              f,
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onSelectRow: (txId) => _batchPostingController.focusRow(
              txId,
              onChanged: () {
                if (mounted) setState(() {});
              },
            ),
            onCloseDetail: () {
              final prevId = _batchPostingController.focusedTxId;
              _batchPostingController.clearFocus(
                onChanged: () {
                  if (mounted) setState(() {});
                },
              );
              if (prevId.isNotEmpty) {
                WidgetsBinding.instance.addPostFrameCallback((_) {
                  if (mounted) _restoreFocusNode(_batchRowFocus(prevId));
                });
              }
            },
            onOpenPostingGroup: widget.onOpenPostingGroup,
            onRequestAccess: widget.onBankRequestAccess,
          );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('bank_mode_import_btn'),
              selected: !_showBankHistory && !_showBankProposals && !_showBankPosting,
              onPressed: () => setState(() {
                _showBankHistory = false;
                _showBankProposals = false;
                _showBankPosting = false;
              }),
              child: const Text('Импорт'),
            ),
            AfButton(
              key: const ValueKey('bank_mode_history_btn'),
              selected: _showBankHistory && !_showBankProposals && !_showBankPosting,
              onPressed: () => setState(() {
                _showBankProposals = false;
                _showBankPosting = false;
                _showBankHistory = true;
                if (historySource != null &&
                    _bankHistoryController.items.isEmpty &&
                    !_bankHistoryController.loading) {
                  unawaited(
                    _bankHistoryController.loadMovements(
                      historySource,
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    ),
                  );
                }
              }),
              child: const Text('История'),
            ),
            AfButton(
              key: const ValueKey('bank_mode_proposals_btn'),
              selected: _showBankProposals && !_showBankPosting,
              onPressed: () {
                setState(() {
                  _showBankPosting = false;
                  _showBankProposals = true;
                  _syncBulkDecisionContext();
                });
                if (_bulkDecisionController.snapshot == null &&
                    !_bulkDecisionController.busy &&
                    !_bulkDecisionController.accessDenied) {
                  unawaited(_createBulkReviewSnapshot());
                }
              },
              child: const Text('Предложения'),
            ),
            AfButton(
              key: const ValueKey('bank_mode_posting_btn'),
              selected: _showBankPosting,
              onPressed: () {
                setState(() {
                  _showBankProposals = false;
                  _showBankPosting = true;
                  _syncBatchPostingContext();
                  if (_batchPostingQueueIntentController.text.trim().isEmpty &&
                      _bulkDecisionController.lastQueueIntentKey.isNotEmpty) {
                    _batchPostingQueueIntentController.text =
                        _bulkDecisionController.lastQueueIntentKey;
                  }
                });
                final qKey = _batchPostingQueueIntentController.text.trim();
                if (qKey.isNotEmpty &&
                    _batchPostingController.pendingQueueRecord == null &&
                    _batchPostingController.batchRecord == null &&
                    !_batchPostingController.busy &&
                    !_batchPostingController.accessDenied) {
                  unawaited(_loadBatchQueueForConfirmation(queueIntentKey: qKey));
                }
              },
              child: const Text('Ожидают подтверждения'),
            ),
          ],
        ),
        const SizedBox(height: 8),
        if (_showBankPosting)
          postingWidget
        else if (_showBankProposals)
          proposalsWidget
        else if (_showBankHistory)
          historyWidget
        else
          importWidget,
      ],
    );
  }

  bool _isPaymentHandoffSection(String name) =>
      name == 'treasury' || name == 'payment_drafts' || name == 'requests';

  int _parsePolicyEpoch() =>
      int.tryParse(_permissionsVersion.replaceAll(RegExp(r'[^0-9]'), '')) ?? 0;

  void _syncPaymentHandoffContext() {
    final prevOrg = _paymentHandoffController.orgId;
    final prevRole = _paymentHandoffController.activeRole;
    final prevEpoch = _paymentHandoffController.policyEpoch;
    final prevAssistant = _paymentHandoffController.isAssistantActor;
    final nextEpoch = _parsePolicyEpoch();
    _paymentHandoffController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      isAssistantActor: widget.isAssistantActor,
      policyEpoch: nextEpoch,
      allowDraftHandoff: widget.allowDraftHandoff,
    );
    final contextReset = (prevOrg.isNotEmpty && prevOrg != (widget.orgId ?? '')) ||
        (prevRole.isNotEmpty && prevRole != active) ||
        (prevEpoch > 0 && nextEpoch > 0 && prevEpoch != nextEpoch) ||
        (!prevAssistant && _paymentHandoffController.isAssistantActor);
    if (contextReset && _paymentProofController.text.isNotEmpty) {
      _paymentProofController.clear();
    }
  }

  void _bindAndLoadPaymentHandoff() {
    _syncPaymentHandoffContext();
    final source = _effectivePaymentHandoffSource;
    if (_paymentHandoffController.orders.isEmpty &&
        !_paymentHandoffController.hasUnknownOutcome &&
        source != null) {
      unawaited(
        _paymentHandoffController.loadOrders(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    }
  }

  Widget _paymentOrderHandoffView({required bool isWide}) {
    _syncPaymentHandoffContext();
    final source = _effectivePaymentHandoffSource;
    for (final item in _paymentHandoffController.orders) {
      _paymentRowFocus(item.orderId);
    }
    return PaymentOrderHandoffView(
      controller: _paymentHandoffController,
      isWide: isWide,
      rowFocusNodes: _paymentHandoffRowFocusNodes,
      proofController: _paymentProofController,
      onReloadOrders: () => unawaited(
        _paymentHandoffController.loadOrders(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onSelectOrder: (orderId) => unawaited(
        _paymentHandoffController.openOrder(
          source,
          orderId,
          openDetailPane: true,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onBackToList: () {
        final returnId = _paymentHandoffController.selectedOrderId;
        _paymentHandoffController.backToList(
          onChanged: () {
            if (mounted) setState(() {});
          },
        );
        if (returnId.isNotEmpty) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) _restoreFocusNode(_paymentRowFocus(returnId));
          });
        }
      },
      onPushDraft: () => unawaited(
        _paymentHandoffController
            .submitUnsignedDraft(
              source,
              humanProofToken: _paymentProofController.text,
              onChanged: () {
                if (mounted) setState(() {});
              },
            )
            .then((ok) {
              if ((ok || _paymentHandoffController.accessDenied) && mounted) {
                _paymentProofController.clear();
              }
            }),
      ),
      onAttemptCancel: () => _paymentHandoffController.attemptCancel(
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onReconcile: () {
        final detail = _paymentHandoffController.detail;
        if (detail == null) return;
        final attemptKey = _paymentHandoffController.activeAttemptKey.isNotEmpty
            ? _paymentHandoffController.activeAttemptKey
            : (detail.handoff?.attemptKey ?? '');
        final nowMs = (widget.clock?.call() ?? DateTime.now()).toUtc().millisecondsSinceEpoch;
        final poll = widget.onPaymentReconcilePoll?.call(detail, attemptKey) ??
            <String, Object?>{
              'status': 'NO_RESULT',
              'eventId': 'poll-$attemptKey-$nowMs',
              'observedAtMs': nowMs,
            };
        unawaited(
          _paymentHandoffController.reconcileStatus(
            source,
            poll: poll,
            onChanged: () {
              if (mounted) setState(() {});
            },
          ),
        );
      },
      onSelectTab: (tab) => _paymentHandoffController.setTab(
        tab,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onProofChanged: (v) => _paymentHandoffController.setProofDraft(v),
    );
  }

  void _syncBudgetPlanFactContext() {
    _budgetPlanFactController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      clientVersion: widget.budgetClientVersion,
      canRead: active == 'cfo',
      canPublish: widget.canPublishBudget && active == 'cfo',
      allowBudgetPublish: widget.allowBudgetPublish,
      allowedPeriods: widget.allowedBudgetPeriods,
    );
  }

  void _bindAndLoadBudgetPlanFact() {
    _syncBudgetPlanFactContext();
    final source = _effectiveBudgetPlanFactSource;
    if (source != null &&
        _budgetPlanFactController.limits.isEmpty &&
        !_budgetPlanFactController.hasUnknownOutcome) {
      unawaited(_budgetPlanFactController.loadWorkspace(source));
    }
  }

  Widget _budgetPlanFactView({required bool isWide}) {
    _syncBudgetPlanFactContext();
    final source = _effectiveBudgetPlanFactSource;
    for (final item in _budgetPlanFactController.limits) {
      _budgetRowFocus(item.limitId);
    }
    for (final rev in _budgetPlanFactController.history?.revisions ?? const <BudgetPlanRevision>[]) {
      _budgetRowFocus(rev.revisionId);
    }
    return ListenableBuilder(
      listenable: _budgetPlanFactController,
      builder: (context, _) => BudgetPlanFactView(
        controller: _budgetPlanFactController,
        isWide: isWide,
        rowFocusNodes: _budgetRowFocusNodes,
        planMinorController: _budgetPlanMinorController,
        basisController: _budgetBasisController,
        periodController: _budgetPeriodController,
        executionMinorController: _budgetExecutionMinorController,
        onReload: () => unawaited(_budgetPlanFactController.loadWorkspace(source)),
        onSelectLimit: (limitId) => unawaited(
          _budgetPlanFactController.selectLimit(source, limitId, openDetailPane: !isWide),
        ),
        onSelectPeriod: (p) => unawaited(_budgetPlanFactController.selectPeriod(source, p)),
        onSelectRevision: (rev) => unawaited(
          _budgetPlanFactController.selectRevision(source, rev, openDetailPane: !isWide),
        ),
        onSelectTab: (tab) => _budgetPlanFactController.setTab(tab),
        onBackToList: () {
          final retKey = _budgetPlanFactController.returnRowId.isNotEmpty
              ? _budgetPlanFactController.returnRowId
              : _budgetPlanFactController.selectedLimitId;
          _budgetPlanFactController.backToList();
          if (retKey.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              final node = _budgetRowFocusNodes[retKey];
              if (mounted && node != null && node.context != null) {
                node.requestFocus();
              }
            });
          }
        },
        onOpenPublishForm: () {
          final c = _budgetPlanFactController;
          c.openPublishForm();
          if (_budgetPeriodController.text.trim().isEmpty) {
            _budgetPeriodController.text = c.draftTargetPeriod;
          }
        },
        onClosePublishForm: () => _budgetPlanFactController.closePublishForm(),
        onPublish: () {
          final c = _budgetPlanFactController;
          c.setDraftFields(
            targetPeriod: _budgetPeriodController.text.trim(),
            planMinorText: _budgetPlanMinorController.text,
            basisRef: _budgetBasisController.text,
            executionMinorText: _budgetExecutionMinorController.text,
          );
          final nextRev = (c.history?.activeRevisionNo ?? 0) + 1;
          final rawPeriod = _budgetPeriodController.text.trim();
          final month = rawPeriod.isNotEmpty
              ? rawPeriod
              : (c.draftTargetPeriod.trim().isNotEmpty
                  ? c.draftTargetPeriod.trim()
                  : (c.selectedPeriod.isNotEmpty ? c.selectedPeriod : '2026-12'));
          final parts = month.split('-');
          final yr = int.tryParse(parts.isNotEmpty ? parts[0] : '') ?? 2026;
          final mo = int.tryParse(parts.length > 1 ? parts[1] : '') ?? 12;
          final safeMo = mo.clamp(1, 12);
          final lastDay = DateTime.utc(yr, safeMo + 1, 0).day.toString().padLeft(2, '0');
          final revId = 'brv_${Ulid().toString().toUpperCase()}';
          final opId = 'bop_${Ulid().toString().toUpperCase()}';
          final attemptKey = 'bud_${c.selectedLimitId}_${month}_v$nextRev';
          unawaited(
            c
                .publishRevision(
                  source,
                  revisionId: revId,
                  operationId: opId,
                  periodMonth: month,
                  periodStartDay: '$month-01',
                  periodEndDay: '$month-$lastDay',
                  attemptKey: attemptKey,
                )
                .then((ok) {
              if (ok && mounted) {
                _budgetPeriodController.clear();
                _budgetPlanMinorController.clear();
                _budgetBasisController.clear();
                _budgetExecutionMinorController.clear();
              }
            }),
          );
        },
        onRecoverByKey: () => unawaited(_budgetPlanFactController.recoverByAttemptKey(source)),
        onPolicyChanged: (p) {
          _budgetPlanFactController.setDraftFields(policy: p);
          if (mounted) setState(() {});
        },
        onExecutionPolicyChanged: (p) {
          _budgetPlanFactController.setDraftFields(executionPolicy: p);
          if (mounted) setState(() {});
        },
        onDraftChanged: () => _budgetPlanFactController.setDraftFields(
          targetPeriod: _budgetPeriodController.text.trim(),
          planMinorText: _budgetPlanMinorController.text,
          basisRef: _budgetBasisController.text,
          executionMinorText: _budgetExecutionMinorController.text,
        ),
      ),
    );
  }

  bool _sameHoldingDirections(List<String> a, List<String> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i] != b[i]) return false;
    }
    return true;
  }

  void _syncHoldingContext({bool notify = true}) {
    final canReadRole =
        widget.holdingCanRead &&
        (active == 'cfo' ||
            active == 'owner' ||
            active == 'chief_accountant' ||
            active == 'external_auditor' ||
            active == 'standalone_owner');
    _holdingConsolidationController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      canRead: canReadRole,
      allowedDirections: widget.holdingAllowedDirections,
      clientVersion: widget.holdingClientVersion,
      period: period.isNotEmpty ? period : null,
      asOfDate: _asOfDay.isNotEmpty ? _asOfDay : null,
      notify: notify,
    );
  }

  void _moveHoldingRowFocus(int delta) {
    final rows = _holdingConsolidationController.envelope?.rows;
    if (rows == null || rows.isEmpty) return;
    final currentId = _holdingConsolidationController.activeLineId;
    var idx = rows.indexWhere((r) => r.lineId == currentId);
    if (idx < 0) {
      idx = delta >= 0 ? 0 : rows.length - 1;
    } else {
      idx = (idx + delta).clamp(0, rows.length - 1);
    }
    final targetId = rows[idx].lineId;
    _holdingConsolidationController.openLineDetail(targetId, isNarrow: false);
    _restoreFocusNode(_holdingRowFocus(targetId));
  }

  Widget _holdingConsolidationView({required bool isWide}) {
    _syncHoldingContext(notify: false);
    final source = _effectiveHoldingSource;
    final rows = _holdingConsolidationController.envelope?.rows ?? const <HoldingDetailRow>[];
    for (final row in rows) {
      _holdingRowFocus(row.lineId);
    }
    return ListenableBuilder(
      listenable: _holdingConsolidationController,
      builder: (context, _) => HoldingConsolidationView(
        controller: _holdingConsolidationController,
        isWide: isWide,
        rowFocusNodes: _holdingRowFocusNodes,
        onShowComposition: () {
          if (source != null) {
            unawaited(_holdingConsolidationController.openComposition(source));
          }
        },
        onNewSnapshot: () {
          if (source != null) {
            unawaited(_holdingConsolidationController.refreshNewSnapshot(source));
          }
        },
        onNextPage: () {
          if (source != null) {
            unawaited(_holdingConsolidationController.loadNextPage(source));
          }
        },
        onDirectionSelected: (dir) =>
            unawaited(_holdingConsolidationController.setDirection(source, dir)),
        onPageSizeSelected: (size) =>
            unawaited(_holdingConsolidationController.setPageSize(source, size)),
        onOpenLine: (lineId) =>
            _holdingConsolidationController.openLineDetail(lineId, isNarrow: !isWide),
        onOpenPair: (pairId, fromLineId) => _holdingConsolidationController.openPair(
          pairId,
          fromLineId: fromLineId,
          isNarrow: !isWide,
        ),
        onReturnToLine: (lineId) {
          final target = _holdingConsolidationController.returnToLine(
            lineId,
            isNarrow: !isWide,
          );
          if (target.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              if (mounted) _restoreFocusNode(_holdingRowFocus(target));
            });
          }
        },
        onBack: () {
          final target = _holdingConsolidationController.backFromNarrowDetail();
          if (target.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              if (mounted) _restoreFocusNode(_holdingRowFocus(target));
            });
          }
        },
        onRollback: _holdingConsolidationController.applyRollback,
        onMoveFocus: _moveHoldingRowFocus,
      ),
    );
  }

  void _syncUkepSigningContext() {
    final canRoleSign =
        active != 'external_auditor' && active != 'primary_accountant';
    _ukepSigningController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      clientVersion: widget.ukepClientVersion,
      canRead: canRoleSign,
      canSign: widget.canSignUkep && canRoleSign,
      allowUkepSigning: widget.allowUkepSigning,
    );
  }

  void _bindAndLoadUkepSigning() {
    _syncUkepSigningContext();
    final source = _effectiveUkepSigningSource;
    if (source != null &&
        _ukepSigningController.envelopes.isEmpty &&
        !_ukepSigningController.hasPendingRecovery) {
      unawaited(_ukepSigningController.loadWorkspace(source, widget.ukepDevice));
    }
  }

  Widget _ukepSigningView({required bool isWide}) {
    _syncUkepSigningContext();
    final source = _effectiveUkepSigningSource;
    for (final env in _ukepSigningController.envelopes) {
      _ukepRowFocus(env.envelopeId);
    }
    return ListenableBuilder(
      listenable: _ukepSigningController,
      builder: (context, _) => UkepSigningView(
        controller: _ukepSigningController,
        isWide: isWide,
        rowFocusNodes: _ukepRowFocusNodes,
        onReload: () => unawaited(_ukepSigningController.loadWorkspace(source, widget.ukepDevice)),
        onSelectEnvelope: (id) => unawaited(
          _ukepSigningController.selectEnvelope(source, widget.ukepDevice, id, openDetailPane: !isWide),
        ),
        onSelectCert: (thumb) => _ukepSigningController.selectCertificate(thumb),
        onSign: () {
          final c = _ukepSigningController;
          final nowMs = (widget.clock?.call() ?? DateTime.now()).millisecondsSinceEpoch;
          final key = 'ukep_${c.selectedEnvelopeId}_${c.selectedCertThumbprint}_$nowMs';
          unawaited(c.startAndSubmitSigning(source, widget.ukepDevice, attemptKey: key));
        },
        onRecoverReceipt: () => unawaited(_ukepSigningController.recoverReceipt(source)),
        onOpenDraft: () => _ukepSigningController.openSavedDraft(),
        onOpenArtifact: (mode) => _ukepSigningController.openArtifact(mode),
        onBackToList: () {
          final retId = _ukepSigningController.returnRowId.isNotEmpty
              ? _ukepSigningController.returnRowId
              : _ukepSigningController.selectedEnvelopeId;
          _ukepSigningController.backToList();
          if (retId.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              final node = _ukepRowFocusNodes[retId];
              if (mounted && node != null && node.context != null) {
                node.requestFocus();
              }
            });
          }
        },
      ),
    );
  }

  Widget _edoCombinedSectionView({required bool isWide}) {
    final hasSign =
        _effectiveUkepSigningSource != null && active != 'primary_accountant';
    final hasHistory = _effectiveEdoHistorySource != null;
    final activeSub = (!hasHistory || (_edoSubsection != 'history' && hasSign))
        ? 'sign'
        : 'history';
    if (!hasHistory) return _ukepSigningView(isWide: isWide);
    if (!hasSign) return _edoHistoryView(isWide: isWide);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AfCard(
          key: const ValueKey('edo_subsection_switcher'),
          child: Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('edo_subsection_sign_btn'),
                primary: activeSub == 'sign',
                onPressed: () {
                  if (_edoSubsection == 'sign') return;
                  setState(() => _edoSubsection = 'sign');
                  _bindAndLoadUkepSigning();
                },
                child: const Text('Подписать'),
              ),
              AfButton(
                key: const ValueKey('edo_subsection_history_btn'),
                primary: activeSub == 'history',
                onPressed: () {
                  if (_edoSubsection == 'history') return;
                  setState(() => _edoSubsection = 'history');
                  _bindAndLoadEdoHistory();
                },
                child: const Text('Сопоставить / История обмена'),
              ),
            ],
          ),
        ),
        const SizedBox(height: 8),
        if (activeSub == 'history')
          _edoHistoryView(isWide: isWide)
        else
          _ukepSigningView(isWide: isWide),
      ],
    );
  }

  void _syncEdoHistoryContext() {
    _edoHistoryController.bindContext(
      orgId: widget.orgId ?? '',
      role: active,
      policyEpoch: _parsePolicyEpoch(),
      canRead: active != 'external_auditor',
      allowEdoSend: widget.allowEdoSend,
      clientVersion: widget.edoClientVersion,
    );
  }

  void _bindAndLoadEdoHistory() {
    _syncEdoHistoryContext();
    final source = _effectiveEdoHistorySource;
    if (source != null &&
        _edoHistoryController.envelopes.isEmpty &&
        !_edoHistoryController.hasPendingQueueCheck) {
      unawaited(_edoHistoryController.loadHistory(source));
    }
  }

  Widget _edoHistoryView({required bool isWide}) {
    _syncEdoHistoryContext();
    final source = _effectiveEdoHistorySource;
    for (final env in _edoHistoryController.envelopes) {
      _edoRowFocus(env.envelopeId);
    }
    if (_edoReplyReasonController.text != _edoHistoryController.replyReason) {
      _edoReplyReasonController.value = TextEditingValue(
        text: _edoHistoryController.replyReason,
        selection: TextSelection.collapsed(
          offset: _edoHistoryController.replyReason.length,
        ),
      );
    }
    return ListenableBuilder(
      listenable: _edoHistoryController,
      builder: (context, _) => EdoHistoryView(
        controller: _edoHistoryController,
        isWide: isWide,
        rowFocusNodes: _edoRowFocusNodes,
        onReload: () => unawaited(_edoHistoryController.loadHistory(source)),
        onCheckConnection: () => unawaited(_edoHistoryController.checkConnection(source)),
        onSelectEnvelope: (id) => _edoHistoryController.selectEnvelope(id, openDetailPane: !isWide),
        onSelectTab: (tab) => _edoHistoryController.setTab(tab),
        onBackToList: () {
          final retId = _edoHistoryController.returnRowId.isNotEmpty
              ? _edoHistoryController.returnRowId
              : _edoHistoryController.selectedEnvelopeId;
          _edoHistoryController.backToList();
          if (retId.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              final node = _edoRowFocusNodes[retId];
              if (mounted && node != null && node.context != null) {
                node.requestFocus();
              }
            });
          }
        },
        onOpenArtifact: (kind) => _edoHistoryController.openArtifact(kind),
        onCheckQueue: () => unawaited(_edoHistoryController.checkDeliveryQueue(source)),
        onOpenCorrection: () => _edoHistoryController.openAuthorizedCorrection(),
        replyReasonController: _edoReplyReasonController,
        onReplyReasonChanged: _edoHistoryController.setReplyReason,
        onSendReply: () {
          final env = _edoHistoryController.selectedEnvelope;
          if (env == null) return;
          final nowMs = (widget.clock ?? DateTime.now)().millisecondsSinceEpoch;
          final key = 'edo_reply_${env.envelopeId}_${nowMs}_${++_edoReplySeq}';
          unawaited(
            _edoHistoryController.sendReply(
              source,
              envelopeId: env.envelopeId,
              attemptKey: key,
              reasonText: _edoReplyReasonController.text.trim(),
            ),
          );
        },
      ),
    );
  }

  void _syncOcrReviewContext() {
    _ocrReviewController.setRollbackAllowUpload(widget.allowOcrUpload);
    final effectivePerm = _permissionsVersion.isNotEmpty
        ? _permissionsVersion
        : _ocrReviewController.permissionsVersion;
    _ocrReviewController.resetForScope(
      orgId: widget.orgId ?? '',
      role: active,
      permissionsVersion: effectivePerm,
    );
    final src = _effectiveOcrSource;
    if (src is FrbOcrReviewDataSource && _permissionsVersion.isNotEmpty) {
      src.permissionsVersion = _permissionsVersion;
    }
  }

  String _nextOcrAttemptKey(String op) => 'ocr_${op}_${++_ocrAttemptSeq}';

  Future<void> _triggerOcrUpload({bool replace = false}) async {
    _syncOcrReviewContext();
    final source = _effectiveOcrSource;
    if (source == null) return;
    OcrUploadPick? pick;
    final picker = widget.onPickOcrUpload;
    if (picker != null) {
      pick = await picker();
      if (!mounted) return;
      if (pick == null) return;
      _lastOcrUploadPick = pick;
    } else if (replace && _lastOcrUploadPick != null) {
      pick = _lastOcrUploadPick;
    }
    if (pick == null) {
      _ocrReviewController.uploadError = 'Выберите файл для распознавания.';
      _ocrReviewController.stage = OcrPanelStage.error;
      setState(() {});
      return;
    }
    if (source is FrbOcrReviewDataSource) {
      source.setPendingUploadMeta(
        sizeBytes: pick.sizeBytes,
        proposedTotal: pick.proposedTotal,
        readable: pick.readable,
        supplierPartyId: pick.supplierPartyId,
        sourceBytesBase64: pick.sourceBytesBase64,
      );
    }
    await _ocrReviewController.upload(
      source: source,
      fileName: pick.fileName,
      sha256Hex: pick.sha256Hex,
      mimeType: pick.mimeType,
      newAttemptKey: _nextOcrAttemptKey(replace ? 'replace' : 'upload'),
      replaceDocId: replace ? _ocrReviewController.snapshot?.docId : null,
    );
  }

  Widget _ocrReviewView({required bool isWide}) {
    _syncOcrReviewContext();
    final source = _effectiveOcrSource;
    if (source == null) return const SizedBox.shrink();
    return AfOcrMatchPanel(
      controller: _ocrReviewController,
      isWide: isWide,
      onUpload: () => unawaited(_triggerOcrUpload()),
      onReplaceFile: () => unawaited(_triggerOcrUpload(replace: true)),
      onSaveCorrection: () => unawaited(
        _ocrReviewController.saveCorrection(
          source: source,
          newAttemptKey: _nextOcrAttemptKey('save'),
        ),
      ),
      onRecover: () => unawaited(_ocrReviewController.recover(source: source)),
      onOpenMatch: () => unawaited(_ocrReviewController.openMatchComparison(source: source)),
      onConfirmBasis: () => unawaited(
        _ocrReviewController.confirmMatchBasis(
          source: source,
          newAttemptKey: _nextOcrAttemptKey('basis'),
        ),
      ),
      onPost: () => unawaited(
        _ocrReviewController.post(
          source: source,
          newAttemptKey: _nextOcrAttemptKey('post'),
        ),
      ),
      onRefresh: () => unawaited(_ocrReviewController.refreshDocument(source: source)),
      onBackToList: active == 'chief_accountant'
          ? () => setState(() {
                section = 'primary_docs';
                chat?.epoch++;
              })
          : null,
    );
  }

  void _loadAssetsStock({String? warehouseId}) {
    if (active != 'chief_accountant' || _isProtectedViewClosed) return;
    unawaited(
      _assetsStockController.explainBalance(
        widget.assetsStockSource,
        orgId: widget.orgId ?? '',
        directionId: widget.directionId,
        warehouseId: warehouseId ?? widget.warehouseId,
        permissionsVersion: _permissionsVersion,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  Widget _assetsStockView() => AssetsStockExplainView(
    controller: _assetsStockController,
    onExplain: () => _loadAssetsStock(),
    onSelectWarehouse: (whId) => _loadAssetsStock(warehouseId: whId),
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  Widget _primaryPartiesView() {
    _partiesController.bindContext(
      orgId: widget.orgId ?? '',
      permissionsVersion: _permissionsVersion,
      nameController: _partiesNameController,
      fingerprintController: _partiesFingerprintController,
    );
    final supplierApi = widget.api is SupplierPartyApi ? widget.api as SupplierPartyApi : null;
    void onChanged() {
      if (mounted) setState(() {});
    }

    return PrimaryPartiesView(
      controller: _partiesController,
      nameController: _partiesNameController,
      fingerprintController: _partiesFingerprintController,
      newPartyFocus: _partiesNewPartyFocus,
      onOpenPicker: () => setState(
        () => _partiesController.openPicker(
          nameController: _partiesNameController,
          fingerprintController: _partiesFingerprintController,
        ),
      ),
      onClosePicker: () {
        setState(() => _partiesController.closePicker());
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _restoreFocusNode(_partiesNewPartyFocus, fallback: contentFocus);
        });
      },
      onNameChanged: (v) => setState(() => _partiesController.updateName(v)),
      onFingerprintChanged: (v) => setState(() => _partiesController.updateFingerprint(v)),
      onMatch: () => unawaited(
        _partiesController.matchParties(
          supplierApi,
          orgId: widget.orgId ?? '',
          onChanged: onChanged,
        ),
      ),
      onCreate: () => unawaited(
        _partiesController.createParty(
          supplierApi,
          orgId: widget.orgId ?? '',
          onChanged: onChanged,
        ),
      ),
      onConfirmCreate: () => unawaited(
        _partiesController.createParty(
          supplierApi,
          orgId: widget.orgId ?? '',
          confirmCreate: true,
          onChanged: onChanged,
        ),
      ),
      onReconcile: () => unawaited(
        _partiesController.reconcileAttempt(
          supplierApi,
          orgId: widget.orgId ?? '',
          onChanged: onChanged,
        ),
      ),
      onRetrySameKey: () => unawaited(
        _partiesController.createParty(
          supplierApi,
          orgId: widget.orgId ?? '',
          reuseAttemptKey: true,
          onChanged: onChanged,
        ),
      ),
      onSelectCandidate: (candidate) {
        setState(() => _partiesController.selectCandidate(candidate));
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _restoreFocusNode(_partiesNewPartyFocus, fallback: contentFocus);
        });
      },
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
    onOpenSourceBasis: (move) {
      setState(() {
        _warehouseStockController.openSourceBasis(
          move,
          canReadBasis: !_warehouseStockController.basisDenied,
        );
      });
    },
    onCloseSourceBasis: () {
      final moveId = _warehouseStockController.selectedMoveId;
      final rowNode = moveId.isNotEmpty ? _warehouseStockRowFocusNodes[moveId] : null;
      setState(() => _warehouseStockController.closeSourceBasis());
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
      });
    },
    onSelectMovementsPeriod: () => _loadWarehouseStock(),
    stocktakeController: _warehouseStocktakeController,
    onStartNewStocktake: _loadWarehouseStocktakes,
    onCloseStocktakeDetail: _closeWarehouseStocktakeDetail,
    stocktakeRowFocusFor: _warehouseStocktakeRowFocus,
    sellersController: _warehouseSellersController,
    onReloadSellers: () => _loadWarehouseSellers(),
    onLoadMoreSellers: () => _loadWarehouseSellers(
      loadMore: true,
      cabinetId: _warehouseSellersController.selectedCabinetId,
    ),
    onSelectSellerCabinet: () => _loadWarehouseSellers(),
    onCompareSellerReport: (item) {
      unawaited(
        _warehouseSellersController.selectReport(
          widget.warehouseSellersSource,
          item: item,
          orgId: widget.orgId ?? '',
          permissionsVersion: _permissionsVersion,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onCloseSellerDetail: _closeWarehouseSellerDetail,
    onOpenSellerReturnBasis: (line) {
      _warehouseSellersController.openReturnBasis(
        line,
        onChanged: () {
          if (mounted) setState(() {});
        },
      );
    },
    onCloseSellerReturnBasis: () {
      _warehouseSellersController.closeReturnBasis(
        onChanged: () {
          if (mounted) setState(() {});
        },
      );
    },
    sellerRowFocusFor: _warehouseSellerRowFocus,
  );

  FocusNode _auditorDocRowFocus(String key) =>
      _auditorDocRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'auditor_doc_$key'),
      );

  void _loadAuditorDocs({bool loadMore = false}) {
    if (_isAssignmentExpired()) {
      _auditorDocsController.clearOnExpiryOrRevocation(expired: true);
      if (mounted) setState(() {});
      return;
    }
    if (active != 'external_auditor' || _isProtectedViewClosed) return;
    final p = period.isNotEmpty ? period : '2026-12';
    unawaited(
      _auditorDocsController.load(
        widget.auditorDocsSource,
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

  Widget _auditorDocsView(int nowMs) {
    _auditorDocsController.enforceExpiry(nowMs);
    return ExternalAuditorDocsView(
      controller: _auditorDocsController,
      nowUtcMs: nowMs,
      rowFocusFor: _auditorDocRowFocus,
      onReload: () => _loadAuditorDocs(),
      onLoadMore: () => _loadAuditorDocs(loadMore: true),
      onInspect: (item) {
        final rowNode = _auditorDocRowFocusNodes[item.docId];
        unawaited(
          _auditorDocsController
              .inspect(
                widget.auditorDocsSource,
                orgId: widget.orgId ?? '',
                docId: item.docId,
                version: item.version,
                permissionsVersion: _permissionsVersion,
                nowUtcMs: _serverNowUtcMs(),
                clockNowUtcMs: _serverNowUtcMs,
                expiresAtUtcMs: _assignmentExpiresAtUtcMs,
                onChanged: () {
                  if (mounted) setState(() {});
                },
              )
              .then((_) {
                if (mounted) _restoreFocusNode(rowNode, fallback: contentFocus);
              }),
        );
      },
      onRequestAttachment: () => setState(() => _auditorDocsController.requestClosedAttachment()),
      onCheckBoundaries: () => _loadAuditorDocs(),
      onOpenOsvSection: () {
        setState(() {
          section = 'trial_balance';
          chat?.epoch++;
        });
        _loadAuditorOsv();
      },
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    );
  }

  FocusNode _auditorRegRowFocus(String key) =>
      _auditorRegRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'auditor_reg_$key'),
      );

  void _loadAuditorRegisters({String? targetPeriod, bool loadMore = false}) {
    if (_isAssignmentExpired()) {
      _auditorRegistersController.clearOnExpiryOrRevocation(expired: true);
      if (mounted) setState(() {});
      return;
    }
    if (active != 'external_auditor' || _isProtectedViewClosed) return;
    final p = targetPeriod ?? (period.isNotEmpty ? period : '2026-12');
    unawaited(
      _auditorRegistersController.load(
        widget.auditorRegistersSource,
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

  Widget _auditorRegistersView(int nowMs) {
    _auditorRegistersController.enforceExpiry(nowMs);
    return ExternalAuditorRegistersView(
      controller: _auditorRegistersController,
      nowUtcMs: nowMs,
      rowFocusFor: _auditorRegRowFocus,
      onReload: (p) => _loadAuditorRegisters(targetPeriod: p),
      onLoadMore: () => _loadAuditorRegisters(loadMore: true),
      onInspectRow: (row) {
        final rowNode = _auditorRegRowFocusNodes[row.rowId];
        setState(() => _auditorRegistersController.inspectRow(row));
        _restoreFocusNode(rowNode, fallback: contentFocus);
      },
      onChangePeriod: (p) => _loadAuditorRegisters(targetPeriod: p),
      onOpenOsvSection: () {
        setState(() {
          section = 'trial_balance';
          chat?.epoch++;
        });
        _loadAuditorOsv();
      },
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    );
  }

  FocusNode _auditorHistRowFocus(String key) =>
      _auditorHistRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'auditor_hist_$key'),
      );

  void _loadAuditorHistory({bool loadMore = false}) {
    if (_isAssignmentExpired()) {
      _auditorHistoryController.clearOnExpiryOrRevocation(expired: true);
      if (mounted) setState(() {});
      return;
    }
    if (active != 'external_auditor' || _isProtectedViewClosed) return;
    unawaited(
      _auditorHistoryController.load(
        widget.auditorHistorySource,
        orgId: widget.orgId ?? '',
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

  Widget _auditorHistoryView(int nowMs) {
    _auditorHistoryController.enforceExpiry(nowMs);
    return ExternalAuditorHistoryView(
      controller: _auditorHistoryController,
      nowUtcMs: nowMs,
      rowFocusFor: _auditorHistRowFocus,
      onReload: () => _loadAuditorHistory(),
      onLoadMore: () => _loadAuditorHistory(loadMore: true),
      onCompare: (ev) {
        final rowNode = _auditorHistRowFocusNodes[ev.eventId];
        setState(() => _auditorHistoryController.compareVersions(ev, nowUtcMs: _serverNowUtcMs()));
        _restoreFocusNode(rowNode, fallback: contentFocus);
      },
      onRefineFilter: () => _loadAuditorHistory(),
      onOpenOsvSection: () {
        setState(() {
          section = 'trial_balance';
          chat?.epoch++;
        });
        _loadAuditorOsv();
      },
      onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
    );
  }

  Widget _auditorView() {
    final nowMs = _serverNowUtcMs();
    _auditorOsvController.enforceExpiry(nowMs);
    return ExternalAuditorOsvView(
      controller: _auditorOsvController,
      nowUtcMs: nowMs,
      section: section.isEmpty ? 'trial_balance' : section,
      defaultPeriod: period.isNotEmpty ? period : '2026-12',
      primaryDocsView: _auditorDocsView(nowMs),
      taxRegistersView: _auditorRegistersView(nowMs),
      auditTrailView: _auditorHistoryView(nowMs),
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

  FocusNode _instanceRoleRowFocus(String key) =>
      _instanceRoleRowFocusNodes.putIfAbsent(
        key,
        () => FocusNode(debugLabel: 'instance_role_$key'),
      );

  InstanceAdminRolesDataSource? _effectiveInstanceRolesSource() {
    if (widget.instanceRolesSource != null) return widget.instanceRolesSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      return HttpInstanceAdminRolesDataSource(api);
    }
    return null;
  }

  void _loadInstanceRoles({bool loadMore = false}) {
    if (active != 'instance_admin' || _isProtectedViewClosed) return;
    unawaited(
      _instanceRolesController
          .load(
            _effectiveInstanceRolesSource(),
            instanceId: widget.instanceId ?? '',
            permissionsVersion: _permissionsVersion,
            loadMore: loadMore,
            nowSecs: _serverNowUtcMs() ~/ 1000,
            onChanged: () {
              if (mounted) setState(() {});
            },
          )
          .then((_) {
            if (mounted &&
                (_instanceRolesController.status == InstanceRolesStatus.error ||
                    _instanceRolesController.status == InstanceRolesStatus.forbidden ||
                    _instanceRolesController.status == InstanceRolesStatus.expired)) {
              _restoreFocusNode(contentFocus);
            }
          }),
    );
  }

  Widget _instanceAdminRolesView() => InstanceAdminRolesView(
    controller: _instanceRolesController,
    instanceId: widget.instanceId ?? '',
    rowFocusFor: _instanceRoleRowFocus,
    onReload: () => _loadInstanceRoles(),
    onLoadMore: () => _loadInstanceRoles(loadMore: true),
    onCheckScope: (item) {
      final rowNode = _instanceRoleRowFocusNodes[item.id];
      setState(() {
        _instanceRolesController.checkScope(item, nowSecs: _serverNowUtcMs() ~/ 1000);
      });
      _restoreFocusNode(rowNode, fallback: contentFocus);
    },
    onCheckOwner: () => _loadInstanceRoles(),
    onSelectInstance: () {
      setState(() {
        _clearContext(preserveReceipt: _lastAction != null);
        _showAllowedWorkspaces = true;
      });
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  InstanceAdminLicensingDataSource? _effectiveInstanceLicensingSource() {
    if (widget.instanceLicensingSource != null) return widget.instanceLicensingSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      return HttpInstanceAdminLicensingDataSource(api);
    }
    return null;
  }

  void _loadInstanceLicensing({bool loadMore = false}) {
    if (active != 'instance_admin' || _isProtectedViewClosed) return;
    unawaited(
      _instanceLicensingController
          .load(
            _effectiveInstanceLicensingSource(),
            instanceId: widget.instanceId ?? '',
            permissionsVersion: _permissionsVersion,
            loadMore: loadMore,
            onChanged: () {
              if (mounted) setState(() {});
            },
          )
          .then((_) {
            if (mounted &&
                (_instanceLicensingController.status == InstanceLicensingStatus.error ||
                    _instanceLicensingController.status == InstanceLicensingStatus.forbidden ||
                    _instanceLicensingController.status == InstanceLicensingStatus.unknownOutcome)) {
              _restoreFocusNode(_instanceLicensingActionFocus, fallback: contentFocus);
            }
          }),
    );
  }

  Widget _instanceAdminLicensingView() => InstanceAdminLicensingView(
    controller: _instanceLicensingController,
    instanceId: widget.instanceId ?? '',
    actionFocusNode: _instanceLicensingActionFocus,
    onReload: () => _loadInstanceLicensing(),
    onLoadMore: () => _loadInstanceLicensing(loadMore: true),
    onShowSeats: () {
      setState(() => _instanceLicensingController.showSeats());
      _restoreFocusNode(_instanceLicensingActionFocus, fallback: contentFocus);
    },
    onCheckLicense: () => _loadInstanceLicensing(),
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  InstanceAdminSystemDataSource? _effectiveInstanceSystemSource() {
    if (widget.instanceSystemSource != null) return widget.instanceSystemSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      return HttpInstanceAdminSystemDataSource(api, clock: widget.clock);
    }
    return null;
  }

  void _loadInstanceSystem({bool loadMore = false}) {
    if (active != 'instance_admin' || _isProtectedViewClosed) return;
    unawaited(
      _instanceSystemController
          .load(
            _effectiveInstanceSystemSource(),
            instanceId: widget.instanceId ?? '',
            permissionsVersion: _permissionsVersion,
            loadMore: loadMore,
            onChanged: () {
              if (mounted) setState(() {});
            },
          )
          .then((_) {
            if (mounted &&
                (_instanceSystemController.status == InstanceSystemStatus.error ||
                    _instanceSystemController.status == InstanceSystemStatus.forbidden ||
                    _instanceSystemController.status == InstanceSystemStatus.unknownOutcome)) {
              _restoreFocusNode(_instanceSystemActionFocus, fallback: contentFocus);
            }
          }),
    );
  }

  Widget _instanceAdminSystemView() => InstanceAdminSystemView(
    controller: _instanceSystemController,
    instanceId: widget.instanceId ?? '',
    actionFocusNode: _instanceSystemActionFocus,
    onReload: () => _loadInstanceSystem(),
    onLoadMore: () => _loadInstanceSystem(loadMore: true),
    onShowStatus: () {
      setState(() => _instanceSystemController.showStatus());
      _restoreFocusNode(_instanceSystemActionFocus, fallback: contentFocus);
    },
    onCheckConnection: () => _loadInstanceSystem(),
    onOpenPluginsSection: () {
      setState(() {
        section = 'plugins';
        chat?.epoch++;
      });
      _loadInstancePlugins();
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  Widget _instanceAdminView() => InstanceAdminPluginsView(
    controller: _instancePluginsController,
    instanceId: widget.instanceId ?? '',
    section: section.isEmpty ? 'system' : section,
    systemView: _instanceAdminSystemView(),
    rolesView: _instanceAdminRolesView(),
    licensingView: _instanceAdminLicensingView(),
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

  FocusNode _orgRoleRowFocus(String key) =>
      _orgRoleRowFocusNodes.putIfAbsent(key, () => FocusNode(debugLabel: 'org_role_$key'));

  OrgAdminRolesDataSource? _effectiveOrgRolesSource() {
    if (widget.orgRolesSource != null) return widget.orgRolesSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      return HttpOrgAdminRolesDataSource(api);
    }
    return null;
  }

  void _loadOrgRoles({bool loadMore = false}) {
    if (active != 'org_admin' || _isProtectedViewClosed) return;
    unawaited(
      _orgRolesController
          .load(
            _effectiveOrgRolesSource(),
            orgId: widget.orgId ?? '',
            permissionsVersion: _permissionsVersion,
            loadMore: loadMore,
            nowSecs: _serverNowUtcMs() ~/ 1000,
            onChanged: () {
              if (mounted) setState(() {});
            },
          )
          .then((_) {
            if (mounted &&
                (_orgRolesController.status == OrgRolesStatus.error ||
                    _orgRolesController.status == OrgRolesStatus.forbidden)) {
              _restoreFocusNode(contentFocus);
            }
          }),
    );
  }

  Widget _orgAdminRolesView() => OrgAdminRolesView(
    controller: _orgRolesController,
    orgId: widget.orgId ?? '',
    rowFocusFor: _orgRoleRowFocus,
    onReload: () => _loadOrgRoles(),
    onLoadMore: () => _loadOrgRoles(loadMore: true),
    onReviewGrant: (item) {
      final rowNode = _orgRoleRowFocusNodes[item.id];
      setState(() {
        _orgRolesController.reviewGrant(
          item,
          orgId: widget.orgId ?? '',
          nowSecs: _serverNowUtcMs() ~/ 1000,
        );
      });
      _restoreFocusNode(rowNode, fallback: contentFocus);
    },
    onInviteStep: () => setState(() => _orgRolesController.noteInviteStep()),
    onOpenPluginsSection: () {
      setState(() {
        section = 'plugins';
        chat?.epoch++;
      });
      _loadOrgPlugins();
    },
    onOpenHelp: () => setState(() => _setPanel('help', pushReturn: true)),
  );

  Widget _orgAdminView() => OrgAdminPluginsView(
    controller: _orgPluginsController,
    section: section.isEmpty ? 'roles' : section,
    rolesView: _orgAdminRolesView(),
    studioView: _orgAdminStudioView(),
    settingsView: _orgAdminSettingsView(),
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
    if ((active != 'chief_accountant' && active != 'cfo') || _isProtectedViewClosed) return;
    unawaited(
      _monthCloseController.loadReadiness(
        widget.monthCloseSource,
        orgId: widget.orgId ?? '',
        period: period,
        permissionsVersion: _permissionsVersion,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _syncMonthCloseConsentContext() {
    _monthCloseConsentController.bindContext(
      orgId: widget.orgId ?? '',
      actorId: widget.monthCloseActorId.isNotEmpty ? widget.monthCloseActorId : 'actor_$active',
      role: active,
      permissionsVersion: _permissionsVersion,
      bookCode: _monthCloseController.bookCode,
      postingPeriod: period.isNotEmpty ? period : _monthCloseController.postingPeriod,
      clientVersion: widget.monthCloseClientVersion,
      allowWrite: widget.allowMonthCloseWrite,
      canAckOverride: widget.monthCloseCanAckOverride,
      canRunOverride: widget.monthCloseCanRunOverride,
    );
  }

  void _openMonthCloseConsentTab() {
    _syncMonthCloseConsentContext();
    setState(() => _monthCloseTab = McSectionTab.consent);
    if (_monthCloseConsentController.draft == null && widget.monthCloseConsentSource != null) {
      unawaited(_monthCloseConsentController.loadConsent(widget.monthCloseConsentSource));
    }
  }

  void _syncMonthCloseDecisionContext() {
    _monthCloseDecisionController.bindContext(
      orgId: widget.orgId ?? '',
      actorId: widget.monthCloseActorId.isNotEmpty ? widget.monthCloseActorId : 'actor_$active',
      role: active,
      permissionsVersion: _permissionsVersion,
      bookCode: _monthCloseController.bookCode,
      postingPeriod: period.isNotEmpty ? period : _monthCloseController.postingPeriod,
      clientVersion: widget.monthCloseClientVersion,
    );
  }

  void _openMonthCloseDecisionTab({
    String? externalPartKey,
    String? returnFindingKey,
  }) {
    _syncMonthCloseDecisionContext();
    final partKey = (externalPartKey != null && externalPartKey.isNotEmpty)
        ? externalPartKey
        : 'S';
    _monthCloseDecisionReturnFindingKey = returnFindingKey ?? '';
    setState(() => _monthCloseTab = McSectionTab.history);
    if ((_monthCloseDecisionController.latePart == null ||
            _monthCloseDecisionController.latePart!.externalPartKey != partKey) &&
        widget.monthCloseDecisionSource != null) {
      unawaited(
        _monthCloseDecisionController.loadLatePart(
          widget.monthCloseDecisionSource,
          sourceRunId: _monthCloseDecisionController.activeRunId,
          externalPartKey: partKey,
        ),
      );
    }
  }

  void _returnFromMonthCloseConsent() {
    final returnFindingKey = _monthCloseTab == McSectionTab.history
        ? _monthCloseDecisionReturnFindingKey
        : '';
    _monthCloseDecisionReturnFindingKey = '';
    final FocusNode? focus = returnFindingKey.isNotEmpty
        ? (_monthCloseRowFocusNodes[returnFindingKey] ?? _monthCloseDecisionTabFocus)
        : (_monthCloseTab == McSectionTab.history
              ? _monthCloseDecisionTabFocus
              : _monthCloseConsentTabFocus);
    setState(() => _monthCloseTab = McSectionTab.readiness);
    _restoreFocusNode(focus, fallback: contentFocus);
  }

  String _nextMonthCloseIntentKey() {
    final existing = _monthCloseConsentController.rememberedIntentKey;
    if (existing.isNotEmpty &&
        _monthCloseConsentController.attempt?.status == McAttemptStatus.unknownOutcome) {
      return existing;
    }
    _monthCloseIntentSeq++;
    return 'mc-${_monthCloseController.postingPeriod}-C$_monthCloseIntentSeq';
  }

  Widget _monthCloseSectionView({required bool isWide}) {
    if (widget.monthCloseConsentSource == null && widget.monthCloseDecisionSource == null) {
      return _monthCloseView(isWide: isWide);
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            AfButton(
              key: const ValueKey('mc_tab_readiness_btn'),
              primary: _monthCloseTab == McSectionTab.readiness,
              onPressed: _returnFromMonthCloseConsent,
              child: const Text('Готовность'),
            ),
            if (widget.monthCloseConsentSource != null)
              AfButton(
                key: const ValueKey('mc_tab_consent_btn'),
                focusNode: _monthCloseConsentTabFocus,
                primary: _monthCloseTab == McSectionTab.consent,
                onPressed: _openMonthCloseConsentTab,
                child: const Text('Подтверждение'),
              ),
            if (widget.monthCloseDecisionSource != null)
              AfButton(
                key: const ValueKey('mc_tab_decision_btn'),
                focusNode: _monthCloseDecisionTabFocus,
                primary: _monthCloseTab == McSectionTab.history,
                onPressed: _openMonthCloseDecisionTab,
                child: const Text('Решения / Сравнение'),
              ),
          ],
        ),
        if (_monthCloseTab == McSectionTab.readiness)
          _monthCloseView(isWide: isWide)
        else if (_monthCloseTab == McSectionTab.history)
          ListenableBuilder(
            listenable: _monthCloseDecisionController,
            builder: (_, _) => MonthCloseDecisionView(
              isWideOverride: isWide,
              controller: _monthCloseDecisionController,
              reasonController: _monthCloseDecisionReasonController,
              onSelectOption: _monthCloseDecisionController.selectOption,
              onRecordD1: () {
                _syncMonthCloseDecisionContext();
                final prev = _monthCloseDecisionController.attemptFor(McStepKind.decisionD1);
                if (prev != null &&
                    prev.status == McStepStatus.unknownOutcome &&
                    prev.frozenBody != null) {
                  unawaited(
                    _monthCloseDecisionController.retryDecisionD1(
                      widget.monthCloseDecisionSource,
                    ),
                  );
                  return;
                }
                final key = (prev?.status == McStepStatus.unknownOutcome)
                    ? prev!.intentKey
                    : 'd1-${++_monthCloseD1Seq}';
                unawaited(
                  _monthCloseDecisionController.recordDecisionD1(
                    widget.monthCloseDecisionSource,
                    intentKey: key,
                    reason: _monthCloseDecisionReasonController.text,
                  ),
                );
              },
              onRetryD1: () => unawaited(
                _monthCloseDecisionController.retryDecisionD1(widget.monthCloseDecisionSource),
              ),
              onPostByD1: () {
                _syncMonthCloseDecisionContext();
                final prev = _monthCloseDecisionController.attemptFor(McStepKind.postPart);
                if (prev != null &&
                    prev.status == McStepStatus.unknownOutcome &&
                    prev.frozenBody != null) {
                  unawaited(
                    _monthCloseDecisionController.retryPostLatePart(
                      widget.monthCloseDecisionSource,
                    ),
                  );
                  return;
                }
                final key = (prev?.status == McStepStatus.unknownOutcome)
                    ? prev!.intentKey
                    : 'p1-${++_monthClosePostSeq}';
                unawaited(
                  _monthCloseDecisionController.postLatePartByDecision(
                    widget.monthCloseDecisionSource,
                    postingIntentKey: key,
                    reason: _monthCloseDecisionReasonController.text,
                  ),
                );
              },
              onRetryPost: () => unawaited(
                _monthCloseDecisionController.retryPostLatePart(widget.monthCloseDecisionSource),
              ),
              onRecalculateC2: () {
                _syncMonthCloseDecisionContext();
                final prev = _monthCloseDecisionController.attemptFor(McStepKind.recloseC2);
                if (prev != null &&
                    prev.status == McStepStatus.unknownOutcome &&
                    prev.frozenBody != null) {
                  unawaited(
                    _monthCloseDecisionController.retryRecloseC2(widget.monthCloseDecisionSource),
                  );
                  return;
                }
                final key = (prev?.status == McStepStatus.unknownOutcome)
                    ? prev!.intentKey
                    : 'c2-${++_monthCloseIntentSeq}';
                unawaited(
                  _monthCloseDecisionController.recalculateC2(
                    widget.monthCloseDecisionSource,
                    intentKey: key,
                    expectedPredecessorRunId: _monthCloseDecisionController.activeRunId,
                    body: <String, Object?>{
                      'expectedPredecessorRunId': _monthCloseDecisionController.activeRunId,
                      'linkedPartKey': _monthCloseDecisionController.latePart?.externalPartKey ?? '',
                    },
                  ),
                );
              },
              onRetryC2: () => unawaited(
                _monthCloseDecisionController.retryRecloseC2(widget.monthCloseDecisionSource),
              ),
              onReconcileStep: (step) => unawaited(
                _monthCloseDecisionController.reconcileStepReceipt(
                  widget.monthCloseDecisionSource,
                  step: step,
                  commandKey: switch (step) {
                    McStepKind.decisionD1 => kMcLateDateCmd,
                    McStepKind.postPart => kMcLatePostCmd,
                    McStepKind.recloseC2 => kMcRecloseCmd,
                    McStepKind.reopenPeriod => 'ledger.period.reopen',
                  },
                ),
              ),
              onBack: _returnFromMonthCloseConsent,
            ),
          )
        else
          ListenableBuilder(
            listenable: _monthCloseConsentController,
            builder: (_, _) => MonthCloseConsentView(
              isWideOverride: isWide,
              controller: _monthCloseConsentController,
              ackReasonController: _monthCloseAckReasonController,
              onRefreshDraft: () {
                _syncMonthCloseConsentContext();
                unawaited(_monthCloseConsentController.loadConsent(widget.monthCloseConsentSource));
              },
              onAcknowledgeWarning: (exceptionId) {
                _monthCloseConsentController.acknowledgeWarning(
                  exceptionId: exceptionId,
                  reason: _monthCloseAckReasonController.text,
                  nowMs: (widget.clock?.call() ?? DateTime.now()).millisecondsSinceEpoch,
                );
              },
              onConfirmClose: () {
                _syncMonthCloseConsentContext();
                unawaited(
                  _monthCloseConsentController.confirmAndSubmit(
                    widget.monthCloseConsentSource,
                    intentKey: _nextMonthCloseIntentKey(),
                  ),
                );
              },
              onRetrySameKey: () => unawaited(
                _monthCloseConsentController.retryPendingWithSameKey(widget.monthCloseConsentSource),
              ),
              onReconcileReceipt: () => unawaited(
                _monthCloseConsentController.reconcileByReceiptKey(widget.monthCloseConsentSource),
              ),
              onOpenHistory: () {
                _syncMonthCloseConsentContext();
                unawaited(_monthCloseConsentController.loadRunHistory(widget.monthCloseConsentSource));
              },
              onBackToReadiness: _returnFromMonthCloseConsent,
            ),
          ),
      ],
    );
  }

  void _closeMonthCloseDrilldown() {
    final key = _monthCloseController.selectedFindingKey;
    final rowNode = key.isNotEmpty ? _monthCloseRowFocusNodes[key] : null;
    setState(() => _monthCloseController.closeDrilldown());
    _restoreFocusNode(rowNode, fallback: contentFocus);
  }

  TaxReturnExportDataSource? get _effectiveTaxReturnExportSource {
    if (widget.taxReturnExportSource != null) return widget.taxReturnExportSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedTaxReturnExportApi, api)) {
        _derivedTaxReturnExportApi = api;
        _derivedTaxReturnExportSource = HttpTaxReturnExportDataSource(
          api,
          archiveDocumentId: widget.taxArchiveDocumentId,
        );
      }
      return _derivedTaxReturnExportSource;
    }
    return null;
  }

  TaxReturnFilingDataSource? get _effectiveTaxReturnFilingSource {
    if (widget.taxReturnFilingSource != null) return widget.taxReturnFilingSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedTaxReturnFilingApi, api)) {
        _derivedTaxReturnFilingApi = api;
        _derivedTaxReturnFilingSource = HttpTaxReturnFilingDataSource(api);
      }
      return _derivedTaxReturnFilingSource;
    }
    return null;
  }

  OrgArchiveDataSource? get _effectiveOrgArchiveSource {
    if (widget.orgArchiveSource != null) return widget.orgArchiveSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedOrgArchiveApi, api)) {
        _derivedOrgArchiveApi = api;
        _derivedOrgArchiveSource = HttpOrgArchiveDataSource(api);
      }
      return _derivedOrgArchiveSource;
    }
    return null;
  }

  TaxReturnSignerPort get _effectiveTaxReturnSigner =>
      widget.taxReturnSigner ?? const UnavailableTaxReturnSignerPort();

  TaxReturnSubmitDataSource? get _effectiveTaxReturnSubmitSource {
    if (widget.taxReturnSubmitSource != null) return widget.taxReturnSubmitSource;
    final filing = _effectiveTaxReturnFilingSource;
    return filing is TaxReturnSubmitDataSource ? filing as TaxReturnSubmitDataSource : null;
  }

  TaxReturnReceiptsDataSource? get _effectiveTaxReturnReceiptsSource {
    if (widget.taxReturnReceiptsSource != null) return widget.taxReturnReceiptsSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedTaxReturnReceiptsApi, api)) {
        _derivedTaxReturnReceiptsApi = api;
        _derivedTaxReturnReceiptsSource = HttpTaxReturnReceiptsDataSource(api);
      }
      return _derivedTaxReturnReceiptsSource;
    }
    return null;
  }

  int get _orgArchiveNowUtcSecs {
    final nowMs = (widget.clock?.call() ?? DateTime.now()).toUtc().millisecondsSinceEpoch;
    return (nowMs + _serverClockOffsetMs) ~/ 1000;
  }

  int? get _assignmentValidToSecs =>
      _assignmentExpiresAtUtcMs != null ? _assignmentExpiresAtUtcMs! ~/ 1000 : null;

  void _syncOrgArchiveContext() {
    _orgArchiveController.syncContext(
      orgId: widget.orgId ?? '',
      role: active,
      permissionsVersion: _permissionsVersion,
    );
  }

  void _onOrgArchiveChanged() {
    if (!mounted) return;
    setState(() {});
    if (_orgArchiveController.errorText.isNotEmpty && panel == 'org_archive') {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && panel == 'org_archive' && _orgArchiveReverifyFocus.canRequestFocus) {
          _orgArchiveReverifyFocus.requestFocus();
        }
      });
    }
  }

  void _openOrgArchivePanel() {
    _syncOrgArchiveContext();
    setState(() {
      _orgArchiveMenuExpanded = false;
      _setPanel('org_archive', origin: _orgArchiveMenuTriggerFocus);
    });
    unawaited(
      _orgArchiveController.restoreSavedTask(
        _effectiveOrgArchiveSource,
        onChanged: _onOrgArchiveChanged,
      ),
    );
  }

  PartnerHandoverDataSource? get _effectivePartnerHandoverSource {
    if (widget.partnerHandoverSource != null) return widget.partnerHandoverSource;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedPartnerHandoverApi, api)) {
        _derivedPartnerHandoverApi = api;
        _derivedPartnerHandoverSource = HttpPartnerHandoverDataSource(api);
      }
      return _derivedPartnerHandoverSource;
    }
    return null;
  }

  Widget _taxReturnReceiptsSlot({required bool isWide}) {
    final source = _effectiveTaxReturnReceiptsSource;
    return ListenableBuilder(
      listenable: _taxReturnReceiptsController,
      builder: (_, _) => TaxReturnReceiptsView(
        controller: _taxReturnReceiptsController,
        queryController: _taxReturnReceiptsQueryController,
        isWide: isWide,
        onSearchByKey: () {
          final q = _taxReturnReceiptsQueryController.text.trim();
          _taxReturnReceiptsController.bindContext(
            orgId: widget.orgId ?? '',
            roleId: active,
            permissionsVersion: _permissionsVersion,
            clientVersion: widget.taxReturnClientVersion,
          );
          final isTaxId = isValidTaxId(q);
          unawaited(
            _taxReturnReceiptsController.lookupHistory(
              source,
              attemptKey: isTaxId ? '' : q,
              submissionId: isTaxId ? q : '',
            ),
          );
        },
        onLoadOutboxPage: () {
          _taxReturnReceiptsController.bindContext(
            orgId: widget.orgId ?? '',
            roleId: active,
            permissionsVersion: _permissionsVersion,
            clientVersion: widget.taxReturnClientVersion,
          );
          unawaited(_taxReturnReceiptsController.loadOutboxPage(source, reset: true));
        },
        onLoadMoreOutbox: () =>
            unawaited(_taxReturnReceiptsController.loadOutboxPage(source)),
        onSelectItem: _taxReturnReceiptsController.selectHistoryItem,
        onBack: () {
          if (_taxReturnReceiptsController.selectedHistoryItem != null) {
            _taxReturnReceiptsController.backFromDetail();
          } else {
            _taxReturnReceiptsController.closePanel();
          }
        },
        onOpenReturn: (returnId) => _taxReturnExportController.selectReturn(
          returnId,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
        onCreateAmendment: (item) => _taxReturnExportController.selectReturn(
          item.returnId,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
    );
  }

  void _syncPartnerHandoverContext() {
    _partnerHandoverController.syncContext(
      orgId: widget.orgId ?? '',
      role: active,
      permissionsVersion: _permissionsVersion,
    );
  }

  void _onPartnerHandoverChanged() {
    if (!mounted) return;
    setState(() {});
    if (_partnerHandoverController.focusRefreshAfterFailure && panel == 'partner_handover') {
      _partnerHandoverController.consumeFocusRefreshFlag();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted &&
            panel == 'partner_handover' &&
            _partnerHandoverRefreshFocus.canRequestFocus) {
          _partnerHandoverRefreshFocus.requestFocus();
        }
      });
    }
  }

  void _openPartnerHandoverPanel() {
    _syncPartnerHandoverContext();
    _partnerHandoverController.reloadSavedAttempt();
    setState(() {
      _orgArchiveMenuExpanded = false;
      _setPanel('partner_handover', origin: _orgArchiveMenuTriggerFocus);
    });
    unawaited(
      _partnerHandoverController.fetchStatus(
        _effectivePartnerHandoverSource,
        onChanged: _onPartnerHandoverChanged,
      ),
    );
  }

  Widget _taxReturnFilingSlot({required bool isWide}) {
    final source = _effectiveTaxReturnFilingSource;
    final submitSource = _effectiveTaxReturnSubmitSource;
    final signer = _effectiveTaxReturnSigner;
    return ListenableBuilder(
      listenable: Listenable.merge(<Listenable>[
        _taxReturnFilingController,
        _taxReturnSubmitController,
      ]),
      builder: (_, _) => TaxReturnFilingView(
        controller: _taxReturnFilingController,
        authorityController: _taxReturnAuthorityController,
        isWide: isWide,
        submitSlot: submitSource != null
            ? TaxReturnSubmitSection(
                controller: _taxReturnSubmitController,
                signed: _taxReturnFilingController.signedPayload,
                selectedReturnId: _taxReturnFilingController.selectedReturnId,
                expectedSha256: _taxReturnFilingController.expectedSha256,
                authorityCode: _taxReturnFilingController.authorityCode,
                onSubmit: () {
                  _taxReturnSubmitController.bindContext(
                    orgId: widget.orgId ?? '',
                    roleId: active,
                    permissionsVersion: _permissionsVersion,
                    actorKind: widget.taxReturnActorKind,
                    isAssistant: widget.taxReturnIsAssistant,
                    clientVersion: widget.taxReturnClientVersion,
                  );
                  unawaited(
                    _taxReturnSubmitController.submitSigned(
                      submitSource,
                      signed: _taxReturnFilingController.signedPayload,
                      selectedReturnId: _taxReturnFilingController.selectedReturnId,
                      expectedSha256: _taxReturnFilingController.expectedSha256,
                      authorityCode: _taxReturnFilingController.authorityCode,
                      humanProofToken: widget.taxReturnHumanProofProvider?.call() ?? '',
                      onQueueChanged: (queued) =>
                          _taxReturnFilingController.markQueued(queued: queued),
                    ),
                  );
                },
                onReconcileQ2: () => unawaited(
                  _taxReturnSubmitController.reconcilePending(
                    submitSource,
                    onQueueChanged: (queued) =>
                        _taxReturnFilingController.markQueued(queued: queued),
                  ),
                ),
                onOpenReceipts: _effectiveTaxReturnReceiptsSource != null
                    ? () {
                        final key = _taxReturnSubmitController.queuedReceipt?.attemptKey ??
                            _taxReturnSubmitController.pendingSubmission?.attemptKey ??
                            '';
                        if (key.isNotEmpty) {
                          _taxReturnReceiptsQueryController.text = key;
                        }
                        _taxReturnReceiptsController.openPanel(attemptKey: key);
                        if (key.isNotEmpty) {
                          _taxReturnReceiptsController.bindContext(
                            orgId: widget.orgId ?? '',
                            roleId: active,
                            permissionsVersion: _permissionsVersion,
                            clientVersion: widget.taxReturnClientVersion,
                          );
                          unawaited(
                            _taxReturnReceiptsController.lookupHistory(
                              _effectiveTaxReturnReceiptsSource,
                              attemptKey: key,
                            ),
                          );
                        }
                      }
                    : null,
              )
            : null,
        onPrepare: () {
          final snap = _taxReturnExportController.selectedSnapshot;
          if (snap == null) return;
          _taxReturnFilingController.bindContext(
            orgId: widget.orgId ?? '',
            roleId: active,
            permissionsVersion: _permissionsVersion,
            actorKind: widget.taxReturnActorKind,
            isAssistant: widget.taxReturnIsAssistant,
            clientVersion: widget.taxReturnClientVersion,
          );
          unawaited(
            _taxReturnFilingController.prepareForSigning(
              source,
              signer,
              snapshot: snap,
              authorityCode: _taxReturnAuthorityController.text,
            ),
          );
        },
        onAuthorityChanged: _taxReturnFilingController.setAuthorityCode,
        onSelectCert: _taxReturnFilingController.selectCertificate,
        onToggleConsent: _taxReturnFilingController.setConsentConfirmed,
        onSign: () => unawaited(_taxReturnFilingController.signSelected(signer)),
        onBack: () {
          final focusId = _taxReturnFilingController.returnFocusId;
          _taxReturnFilingController.closePanel();
          if (focusId.isNotEmpty) {
            final node = _taxReturnRowFocusNodes[focusId];
            if (node != null) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) _restoreFocusNode(node, fallback: contentFocus);
              });
            }
          }
        },
        onReturnToForm: () {
          final focusId = _taxReturnFilingController.returnFocusId;
          _taxReturnFilingController.closePanel();
          if (focusId.isNotEmpty) {
            final node = _taxReturnRowFocusNodes[focusId];
            if (node != null) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) _restoreFocusNode(node, fallback: contentFocus);
              });
            }
          }
        },
      ),
    );
  }

  void _openOsvReportFromArchive() {
    setState(() {
      _setPanel('');
      if (active == 'owner' && ownerAllowedKeys.contains(OwnerRouteKey.taxes)) {
        _goToOwnerSection(OwnerRouteKey.taxes, recordBack: true);
      } else if (rail.contains('trial_balance')) {
        section = 'trial_balance';
      } else if (rail.contains('reports')) {
        section = 'reports';
      } else if (rail.contains('taxes')) {
        section = 'taxes';
      }
    });
  }

  void _clearTaxReturnAttempts() {
    final derived = _derivedTaxReturnExportSource;
    if (derived is HttpTaxReturnExportDataSource) {
      derived.clearAttempts();
    }
    final injected = widget.taxReturnExportSource;
    if (injected is HttpTaxReturnExportDataSource) {
      injected.clearAttempts();
    }
  }

  bool get _canSeeRuleUpdatesAction =>
      widget.ruleUpdateImpactSource != null ||
      active == 'chief_accountant' ||
      active == 'org_admin' ||
      active == 'owner' ||
      active == 'instance_admin';

  RuleUpdateImpactDataSource get _effectiveRuleUpdateSource {
    if (widget.ruleUpdateImpactSource != null) return widget.ruleUpdateImpactSource!;
    final api = widget.api;
    if (api is HttpPersonaTransport) {
      if (!identical(_derivedRuleUpdateApi, api)) {
        _derivedRuleUpdateApi = api;
        _derivedRuleUpdateSource = HttpRuleUpdateImpactDataSource(
          api,
          previewFilters: widget.ruleUpdatePreviewFilters,
          signedBundlePayload: widget.ruleUpdateSignedBundle,
        );
      }
      return _derivedRuleUpdateSource!;
    }
    return const LocalUnsupportedRuleUpdateImpactDataSource();
  }

  void _clearRuleUpdateAttempts() {
    final derived = _derivedRuleUpdateSource;
    if (derived is HttpRuleUpdateImpactDataSource) {
      derived.clearAttempts();
    }
    final injected = widget.ruleUpdateImpactSource;
    if (injected is HttpRuleUpdateImpactDataSource) {
      injected.clearAttempts();
    }
  }

  String get _effectiveRuleUpdatePackCode {
    if (widget.ruleUpdatePackCode.trim().isNotEmpty) return widget.ruleUpdatePackCode.trim();
    final filterCode = widget.ruleUpdatePreviewFilters?['packCode'];
    return filterCode is String ? filterCode.trim() : '';
  }

  void _syncRuleUpdateScope() {
    _ruleUpdateController.setScope(
      orgId: widget.orgId ?? '',
      role: active,
      // Only `org_admin` holds `tax.regcontent.manage` (crates/aifina-authz/src/persona_masks.rs).
      canManageRegcontent: active == 'org_admin',
      originReturnId: _taxReturnExportController.selectedReturnId,
    );
  }

  void _toggleRuleUpdates() {
    if (_ruleUpdatesOpen) {
      _closeRuleUpdates();
      return;
    }
    _ruleUpdateOriginFocus = FocusManager.instance.primaryFocus;
    _syncRuleUpdateScope();
    setState(() => _ruleUpdatesOpen = true);
    if (_ruleUpdateController.preview == null && _effectiveRuleUpdatePackCode.isNotEmpty) {
      unawaited(
        _ruleUpdateController.loadPreview(
          _effectiveRuleUpdateSource,
          _effectiveRuleUpdatePackCode,
        ),
      );
    } else if (_effectiveRuleUpdateSource is LocalUnsupportedRuleUpdateImpactDataSource) {
      unawaited(
        _ruleUpdateController.loadPreview(
          _effectiveRuleUpdateSource,
          _effectiveRuleUpdatePackCode,
        ),
      );
    }
  }

  void _closeRuleUpdates() {
    final origin = _ruleUpdateOriginFocus;
    _ruleUpdateOriginFocus = null;
    setState(() => _ruleUpdatesOpen = false);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _restoreFocusNode(origin, fallback: contentFocus);
    });
  }

  Widget _ruleUpdateImpactView({required bool isWide}) {
    final source = _effectiveRuleUpdateSource;
    return ListenableBuilder(
      listenable: _ruleUpdateController,
      builder: (_, _) => RuleUpdateImpactView(
        controller: _ruleUpdateController,
        isWideOverride: isWide,
        wrapInScrollView: isWide,
        onRefreshPreview: () {
          _syncRuleUpdateScope();
          unawaited(
            _ruleUpdateController.loadPreview(source, _effectiveRuleUpdatePackCode),
          );
        },
        onInstall: () {
          _syncRuleUpdateScope();
          final attemptKey =
              'ru-${_ruleUpdateController.preview?.packCode ?? 'pack'}-${++_ruleUpdateSeq}';
          unawaited(_ruleUpdateController.applySelected(source, attemptKey: attemptKey));
        },
        onOpenJournal: () {
          _syncRuleUpdateScope();
          _ruleUpdateController.openJournalView();
          unawaited(_ruleUpdateController.loadJournal(source));
        },
        onBackToCalculation: _closeRuleUpdates,
      ),
    );
  }

  bool _isTaxReturnSection(String name) => name == 'taxes' || name == 'reports';

  bool get _isTaxReturnVisibleSection =>
      (active == 'owner' && ownerActiveKey == OwnerRouteKey.taxes) ||
      (active != 'owner' && _isTaxReturnSection(section));

  FocusNode _taxReturnRowFocus(String returnId) => _taxReturnRowFocusNodes.putIfAbsent(
    returnId,
    () => FocusNode(debugLabel: 'tax_return_row_$returnId'),
  );

  void _loadTaxReturnSnapshots() {
    if (_isProtectedViewClosed) return;
    unawaited(
      _taxReturnExportController.loadSnapshots(
        _effectiveTaxReturnExportSource,
        orgId: widget.orgId ?? '',
        roleId: active,
        permissionsVersion: _permissionsVersion,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
    );
  }

  void _backFromTaxReturnDetail() {
    final targetId = _taxReturnExportController.returnFocusId;
    _taxReturnExportController.backFromDetail(
      onChanged: () {
        if (mounted) setState(() {});
      },
    );
    if (_taxReturnExportController.detailPanel == TaxReturnDetailPanel.none &&
        targetId.isNotEmpty) {
      final node = _taxReturnRowFocusNodes[targetId];
      if (node != null) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _restoreFocusNode(node, fallback: contentFocus);
        });
      }
    }
  }

  Widget _taxReturnExportView({required bool isWide}) {
    final source = _effectiveTaxReturnExportSource;
    return TaxReturnExportView(
      controller: _taxReturnExportController,
      filterController: _taxReturnFilterController,
      rowFocusFor: _taxReturnRowFocus,
      isWideOverride: isWide,
      onRefresh: _loadTaxReturnSnapshots,
      onFilterChanged: (value) => setState(() => _taxReturnExportController.setFilter(value)),
      onSelectReturn: (id) => _taxReturnExportController.selectReturn(
        id,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onOpenRegister: (item, reg) => _taxReturnExportController.openRegister(
        item,
        reg,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onOpenOperation: (reg) => _taxReturnExportController.openOperation(
        reg,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onOpenErrors: (item) => _taxReturnExportController.openErrors(
        item,
        onChanged: () {
          if (mounted) setState(() {});
        },
      ),
      onExportSelected: () => unawaited(
        _taxReturnExportController.exportSelected(
          source,
          attemptKey:
              'exp-${_taxReturnExportController.selectedReturnId}-${++_taxReturnExportSeq}',
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onReconcilePending: () => unawaited(
        _taxReturnExportController.reconcilePending(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onOpenArchive: () => unawaited(
        _taxReturnExportController.openArchivePath(
          source,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      ),
      onBack: _backFromTaxReturnDetail,
      filingSlot: _effectiveTaxReturnFilingSource != null || widget.taxReturnSigner != null
          ? _taxReturnFilingSlot(isWide: isWide)
          : null,
      receiptsSlot: _effectiveTaxReturnReceiptsSource != null
          ? _taxReturnReceiptsSlot(isWide: isWide)
          : null,
    );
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
    onOpenDecision: widget.monthCloseDecisionSource == null
        ? null
        : (finding, detail) => _openMonthCloseDecisionTab(
            externalPartKey: detail?.linkedPartKey,
            returnFindingKey: finding.findingKey,
          ),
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

  FocusNode _finBridgeRowFocus(String factRef) =>
      _finBridgeRowFocusNodes.putIfAbsent(
        factRef,
        () => FocusNode(debugLabel: 'fb_row_$factRef'),
      );

  void _syncFinBridgeDraftInputs(String factRef) {
    final draft = _finBridgeController.draftFor(factRef);
    if (_fbAssigneeController.text != draft.assignee) {
      _fbAssigneeController.text = draft.assignee;
    }
    if (_fbNoteController.text != draft.note) {
      _fbNoteController.text = draft.note;
    }
  }

  void _loadFinBridgeReconciliation({String? overrideCursor}) {
    if (active != 'chief_accountant' || _isProtectedViewClosed) return;
    if (overrideCursor != null && _fbCursorController.text != overrideCursor) {
      _fbCursorController.text = overrideCursor;
    }
    unawaited(
      _finBridgeController.loadEffects(
        widget.finBridgeSource,
        orgId: widget.orgId ?? '',
        permissionsVersion: _permissionsVersion,
        overrideCursor: overrideCursor,
        onChanged: () {
          if (!mounted) return;
          setState(() {
            if (_finBridgeController.status == FbLoadStatus.forbidden) {
              _fbAssigneeController.clear();
              _fbNoteController.clear();
            }
          });
        },
      ),
    );
  }

  void _closeFinBridgeFact() {
    final factRef = _finBridgeController.selectedFactRef;
    final rowNode = factRef.isNotEmpty ? _finBridgeRowFocusNodes[factRef] : null;
    setState(() => _finBridgeController.closeFactDetail());
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _restoreFocusNode(rowNode, fallback: contentFocus);
    });
  }

  void _backFromFinBridgeToExchange() {
    setState(() {
      if (rail.contains('exchange')) {
        section = 'exchange';
      } else if (rail.contains('primary_docs')) {
        section = 'primary_docs';
      } else if (rail.isNotEmpty) {
        section = rail.first;
      }
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _restoreFocusNode(contentFocus);
    });
  }

  Widget _finBridgeView({required bool isWide}) => FinBridgeReconciliationView(
    isWideOverride: isWide,
    controller: _finBridgeController,
    streamController: _fbStreamController,
    cursorController: _fbCursorController,
    searchController: _fbSearchController,
    assigneeController: _fbAssigneeController,
    noteController: _fbNoteController,
    rowFocusFor: _finBridgeRowFocus,
    onRereadSlice: () => _loadFinBridgeReconciliation(),
    onOpenCutoff: (cutoff) => _loadFinBridgeReconciliation(overrideCursor: cutoff),
    onSelectCurrency: (cur) {
      setState(() => _finBridgeController.setCurrency(cur));
      if (_finBridgeController.snapshot != null) {
        _loadFinBridgeReconciliation();
      }
    },
    onSelectTab: (tab) => setState(() => _finBridgeController.selectTab(tab)),
    onSelectReason: (reason) => setState(() => _finBridgeController.setReasonFilter(reason)),
    onSearchChanged: (q) => setState(() => _finBridgeController.setSearchQuery(q)),
    onResetFilters: () {
      _fbSearchController.clear();
      setState(() => _finBridgeController.resetFilters());
    },
    onSelectReceipt: (receipt) => setState(() => _finBridgeController.inspectReceipt(receipt)),
    onOpenDiffFact: (diff) {
      setState(() {
        _finBridgeController.openDiffFact(diff);
        _syncFinBridgeDraftInputs(diff.sourceFactRef);
      });
    },
    onOpenOpeningFact: (opening) {
      setState(() {
        _finBridgeController.openOpeningFact(opening);
        _syncFinBridgeDraftInputs(opening.sourceFactRef);
      });
    },
    onCloseFact: _closeFinBridgeFact,
    onDraftChanged: ({assignee, note}) {
      final ref = _finBridgeController.selectedFactRef;
      setState(
        () => _finBridgeController.updateDraft(ref, assignee: assignee, note: note),
      );
    },
    onAssignCase: () {
      unawaited(
        _finBridgeController.assignSelectedCase(
          widget.finBridgeSource,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onCheckOutcome: (factRef) {
      unawaited(
        _finBridgeController.checkAttemptOutcome(
          widget.finBridgeSource,
          factRef: factRef,
          onChanged: () {
            if (mounted) setState(() {});
          },
        ),
      );
    },
    onBackToExchange: _backFromFinBridgeToExchange,
  );

  Widget _contentStack({required bool wrapOwnerScroll}) {
    if (!account && _isProtectedViewClosed) {
      return const SizedBox.shrink();
    }
    return IndexedStack(
    index: account
        ? 0
        : (_ruleUpdatesOpen && !_isProtectedViewClosed)
        ? 4
        : active == 'owner'
        ? 1
        : active == 'chief_accountant' &&
                !_hasEdoSectionContent(section) &&
                !_isBankStatementsSection(section) &&
                !(_isOcrReviewSection(section) && _effectiveOcrSource != null)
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
      if (active == 'chief_accountant' &&
          pages['chief_accountant'] != null &&
          !_hasEdoSectionContent(section) &&
          !_isBankStatementsSection(section) &&
          !(_isOcrReviewSection(section) && _effectiveOcrSource != null))
        ExcludeFocus(
          excluding: account,
          child: IndexedStack(
            index: section == 'close'
                ? 1
                : section == 'assets_stock'
                ? 2
                : _isTaxReturnSection(section) && _effectiveTaxReturnExportSource != null
                ? 3
                : section == 'finbridge_recon'
                ? 4
                : 0,
            children: [
              if (_effectiveOcrSource != null)
                Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Wrap(
                      spacing: 8,
                      runSpacing: 4,
                      children: [
                        AfButton(
                          key: const ValueKey('shell_open_ocr_review_btn'),
                          onPressed: () {
                            setState(() {
                              section = 'ocr_review';
                              chat?.epoch++;
                            });
                            _syncOcrReviewContext();
                          },
                          child: const Text('Документы → Загрузить'),
                        ),
                      ],
                    ),
                    Flexible(
                      fit: FlexFit.loose,
                      child: DetailSplitDocWorkbench(
                        key: _chiefWorkbenchKey,
                        postTarget: postTarget,
                        page: pages['chief_accountant']!,
                        api: widget.api,
                        orgId: widget.orgId,
                        orgTitle: orgTitle,
                        period: period,
                        preferredDocId: _palettePreferredDocId.isNotEmpty
                            ? _palettePreferredDocId
                            : (_restoreExpectedDocId.isNotEmpty ? _restoreExpectedDocId : null),
                        expectExactDocOnRestore:
                            _palettePreferredDocId.isEmpty && _restoreExpectedDocId.isNotEmpty,
                        restoreBaseReloaded:
                            _palettePreferredDocId.isEmpty &&
                            _restoreExpectedDocId.isNotEmpty &&
                            _restoreBaseAlreadyReloaded,
                        knownSentIds: _chiefSentIds,
                        sessionState: _chiefSession,
                        onSentIdAdded: (id) => _chiefSentIds.add(id),
                        onSentIdRemoved: (id) => _chiefSentIds.remove(id),
                        onOpenLineHelp: _openLineWarehouseHelp,
                        bookmark: (id) {
                          if (active != 'chief_accountant' || account || _isProtectedViewClosed) return;
                          if (id.isEmpty) {
                            lastDraft = '';
                            _lastDraftOrgId = '';
                            _lastDraftRole = '';
                            _restoreExpectedDocId = '';
                            _restoreBaseAlreadyReloaded = false;
                          } else {
                            lastDraft = id;
                            _lastDraftOrgId = widget.orgId ?? '';
                            _lastDraftRole = 'chief_accountant';
                          }
                        },
                        active: !account &&
                            section != 'close' &&
                            section != 'assets_stock' &&
                            !(_isTaxReturnSection(section) &&
                                _effectiveTaxReturnExportSource != null),
                      ),
                    ),
                  ],
                )
              else
                DetailSplitDocWorkbench(
                  key: _chiefWorkbenchKey,
                  postTarget: postTarget,
                  page: pages['chief_accountant']!,
                  api: widget.api,
                  orgId: widget.orgId,
                  orgTitle: orgTitle,
                  period: period,
                  preferredDocId: _palettePreferredDocId.isNotEmpty
                      ? _palettePreferredDocId
                      : (_restoreExpectedDocId.isNotEmpty ? _restoreExpectedDocId : null),
                  expectExactDocOnRestore:
                      _palettePreferredDocId.isEmpty && _restoreExpectedDocId.isNotEmpty,
                  restoreBaseReloaded:
                      _palettePreferredDocId.isEmpty &&
                      _restoreExpectedDocId.isNotEmpty &&
                      _restoreBaseAlreadyReloaded,
                  knownSentIds: _chiefSentIds,
                  sessionState: _chiefSession,
                  onSentIdAdded: (id) => _chiefSentIds.add(id),
                  onSentIdRemoved: (id) => _chiefSentIds.remove(id),
                  onOpenLineHelp: _openLineWarehouseHelp,
                  bookmark: (id) {
                    if (active != 'chief_accountant' || account || _isProtectedViewClosed) return;
                    if (id.isEmpty) {
                      lastDraft = '';
                      _lastDraftOrgId = '';
                      _lastDraftRole = '';
                      _restoreExpectedDocId = '';
                      _restoreBaseAlreadyReloaded = false;
                    } else {
                      lastDraft = id;
                      _lastDraftOrgId = widget.orgId ?? '';
                      _lastDraftRole = 'chief_accountant';
                    }
                  },
                  active: !account &&
                      section != 'close' &&
                      section != 'assets_stock' &&
                      !(_isTaxReturnSection(section) &&
                          _effectiveTaxReturnExportSource != null) &&
                      section != 'finbridge_recon',
                ),
              if (section == 'close')
                SingleChildScrollView(child: _monthCloseSectionView(isWide: wrapOwnerScroll))
              else
                const SizedBox.shrink(),
              if (section == 'assets_stock')
                SingleChildScrollView(child: _assetsStockView())
              else
                const SizedBox.shrink(),
              if (_isTaxReturnSection(section) && _effectiveTaxReturnExportSource != null)
                SingleChildScrollView(child: _taxReturnExportView(isWide: wrapOwnerScroll))
              else
                const SizedBox.shrink(),
              if (section == 'finbridge_recon')
                SingleChildScrollView(child: _finBridgeView(isWide: wrapOwnerScroll))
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
            ? SingleChildScrollView(
                child: section == 'hr_orders' && rail.contains('hr_orders')
                    ? _hrOrdersView()
                    : section == 'timesheets' && rail.contains('timesheets')
                    ? _hrTimesheetsView()
                    : section == 'payroll_runs' && rail.contains('payroll_runs')
                    ? _hrPayrollRunsView()
                    : _hrPiiView(),
              )
            : (section == 'hr_orders' && rail.contains('hr_orders')
                ? _hrOrdersView()
                : section == 'timesheets' && rail.contains('timesheets')
                ? _hrTimesheetsView()
                : section == 'payroll_runs' && rail.contains('payroll_runs')
                ? _hrPayrollRunsView()
                : _hrPiiView())
      else if (_isBankStatementsSection(section) &&
          (active == 'bank_treasury_operator' ||
              active == 'primary_accountant' ||
              active == 'chief_accountant'))
        wrapOwnerScroll
            ? SingleChildScrollView(child: _bankStatementsView(isWide: true))
            : SingleChildScrollView(child: _bankStatementsView(isWide: false))
      else if (active == 'bank_treasury_operator' && section == 'requests')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _bankPaymentRequestsView(isWide: true))
            : _bankPaymentRequestsView(isWide: false)
      else if (active == 'bank_treasury_operator' && section == 'calendar')
        wrapOwnerScroll
            ? SingleChildScrollView(child: _treasuryCalendarDayView(isCfo: false))
            : _treasuryCalendarDayView(isCfo: false)
      else if (_isPaymentHandoffSection(section) &&
          (active == 'cfo' || active == 'bank_treasury_operator'))
        wrapOwnerScroll
            ? SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 8,
                  children: [
                    _paymentOrderHandoffView(isWide: true),
                    if (active == 'cfo' && section == 'treasury')
                      _treasuryCalendarDayView(isCfo: true),
                  ],
                ),
              )
            : SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 8,
                  children: [
                    _paymentOrderHandoffView(isWide: false),
                    if (active == 'cfo' && section == 'treasury')
                      _treasuryCalendarDayView(isCfo: true),
                  ],
                ),
              )
      else if (active == 'primary_accountant' && section == 'parties')
        SingleChildScrollView(child: _primaryPartiesView())
      else if (active == 'primary_accountant' && section == 'recon' && rail.contains('recon'))
        SingleChildScrollView(child: _primaryReconView())
      else if (active == 'cfo' && section == 'mgmt_pnl' && rail.contains('mgmt_pnl'))
        SingleChildScrollView(child: _cfoMgmtPnlView())
      else if (active == 'cfo' && section == 'what_if' && rail.contains('what_if'))
        SingleChildScrollView(child: _cfoWhatIfView())
      else if (section == 'close' && active == 'cfo')
        SingleChildScrollView(child: _monthCloseSectionView(isWide: wrapOwnerScroll))
      else if (_isTaxReturnSection(section) &&
          active != 'owner' &&
          _effectiveTaxReturnExportSource != null)
        SingleChildScrollView(child: _taxReturnExportView(isWide: wrapOwnerScroll))
      else if (section == 'bdds' && active == 'cfo' && _effectiveBudgetPlanFactSource != null)
        wrapOwnerScroll
            ? SingleChildScrollView(child: _budgetPlanFactView(isWide: true))
            : SingleChildScrollView(child: _budgetPlanFactView(isWide: false))
      else if ((active == 'cfo' || active == 'owner') &&
          _isPaymentApprovalSection(section) &&
          _resolvePaymentApprovalSource() != null)
        wrapOwnerScroll
            ? SingleChildScrollView(child: _paymentApprovalView(_resolvePaymentApprovalSource()!))
            : _paymentApprovalView(_resolvePaymentApprovalSource()!)
      else if (section == 'consolidation' && _effectiveHoldingSource != null)
        wrapOwnerScroll
            ? SingleChildScrollView(child: _holdingConsolidationView(isWide: true))
            : SingleChildScrollView(child: _holdingConsolidationView(isWide: false))
      else if (_isEdoHistorySection(section) && _effectiveEdoHistorySource != null)
        wrapOwnerScroll
            ? SingleChildScrollView(child: _edoHistoryView(isWide: true))
            : SingleChildScrollView(child: _edoHistoryView(isWide: false))
      else if (_isOcrReviewSection(section) && _effectiveOcrSource != null)
        SingleChildScrollView(child: _ocrReviewView(isWide: wrapOwnerScroll))
      else if (section == 'edo' &&
          active != 'primary_accountant' &&
          _effectiveUkepSigningSource != null)
        wrapOwnerScroll
            ? SingleChildScrollView(child: _edoCombinedSectionView(isWide: true))
            : SingleChildScrollView(child: _edoCombinedSectionView(isWide: false))
      else if (active == 'primary_accountant' &&
          (section == 'primary_docs' || section.isEmpty) &&
          rail.contains('primary_docs') &&
          pages['primary_accountant'] != null)
        DetailSplitDocWorkbench(
          key: _primaryDocsWorkbenchKey,
          workbenchScreenKey: 'primary_accountant',
          postTarget: postTarget,
          page: pages['primary_accountant']!,
          api: widget.api,
          orgId: widget.orgId,
          orgTitle: orgTitle,
          period: period,
          knownSentIds: _primaryDocsSentIds,
          sessionState: _primaryDocsSession,
          onSentIdAdded: (id) => _primaryDocsSentIds.add(id),
          onSentIdRemoved: (id) => _primaryDocsSentIds.remove(id),
          onOpenLineHelp: _openLineWarehouseHelp,
          bookmark: (id) {
            if (active != 'primary_accountant' || account || _isProtectedViewClosed) return;
            if (id.isEmpty) {
              _primaryLastDraft = '';
              _primaryLastDraftOrgId = '';
            } else {
              _primaryLastDraft = id;
              _primaryLastDraftOrgId = widget.orgId ?? '';
            }
          },
          active: !account &&
              (section == 'primary_docs' || section.isEmpty) &&
              rail.contains('primary_docs'),
        )
      else if (active.isNotEmpty && active != 'chief_accountant' && active != 'owner')
        AfFormRenderer(
          schema: UiSchemaV2.fromValidatedJson(
            ((pages[active]!['screen'] as PersonaJson)['document'] as PersonaJson)['schemaJson'] as PersonaJson,
          ),
        )
      else
        const SizedBox(),
      if (_ruleUpdatesOpen && !account && !_isProtectedViewClosed)
        _ruleUpdateImpactView(isWide: wrapOwnerScroll)
      else
        const SizedBox.shrink(),
    ],
  );
  }

  Widget _ownerSectionView() {
    if (ownerAllowedKeys.isEmpty) {
      return OwnerNoAllowedSectionsCard(
        notice: ownerNavNotice.isNotEmpty
            ? ownerNavNotice
            : 'Для текущей роли нет разрешённых разделов руководителя (deny_unresolved).',
        onRetry: () => unawaited(open(notifyStart: true)),
        onOpenHelp: () => setState(() => _setPanel('help', pushReturn: panel.isNotEmpty)),
        pendingRefusedRoute: _pendingRefusedOwnerRoute,
        onRetryRoute: _pendingRefusedOwnerRoute.isNotEmpty ? _retryRefusedOwnerRoute : null,
      );
    }
    return AfOwnerSectionView(
    screen: pages[active]!['screen'] as PersonaJson,
    approvals: ownerApprovals,
    approvalsState: _ownerApprovalsState,
    approvalsError: _ownerApprovalsError,
    approvalsSupportRef: _ownerApprovalsSupportRef,
    onRetryApprovals: widget.api is OwnerApprovalsApi
        ? () => unawaited(_loadOwnerApprovals(_contextEpoch))
        : null,
    pendingRefusedRoute: _pendingRefusedOwnerRoute,
    onRetryRoute: _pendingRefusedOwnerRoute.isNotEmpty ? _retryRefusedOwnerRoute : null,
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
    onRecover: () => setState(() {
      ownerNavNotice = '';
      _pendingRefusedOwnerRoute = '';
    }),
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
    daySnapshotMissing: _daySnapshotMissing,
    dayMissingInSnapshot: _dayMissingInSnapshot,
    dayAuthDenied: _dayAuthDenied,
    dayReconciliationBasis: _dayReconciliationBasis,
    dayShowBreakdown: widget.ownerShowBreakdown,
    dayLastConfirmedVersion: _dayLastConfirmedVersion,
    onOpenDayBasis: widget.onOwnerOpenBasis,
    onRequestDayAccess: widget.onOwnerRequestAccess,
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
    reconciliationBasis: widget.reconciliationBasis,
    lastConfirmedVersion: _deferralController.lastConfirmedVersion,
    allowDeferralRequest: _canShowDeferralRequest,
    onOpenBasis: widget.onOpenBasis,
    onRequestDeferral: _openDeferralForFlow,
    deferralRowFocusNodes: _currentDeferralRowFocusNodes(),
    deferralSlot: _buildDeferralSlot(),
    taxesSlot: _effectiveTaxReturnExportSource != null
        ? _taxReturnExportView(isWide: MediaQuery.sizeOf(context).width >= 1366)
        : null,
  );
  }

  bool get _canShowDeferralRequest =>
      widget.allowDeferralRequest && _effectiveDeferralTransport != null;

  bool get _canActAsTreasurer =>
      widget.canActAsTreasurer ||
      active == 'cfo' ||
      active == 'finance' ||
      active == 'treasurer';

  Map<String, FocusNode> _currentDeferralRowFocusNodes() {
    final snap = _daySnapshot;
    if (snap == null || selectedDay.isEmpty) return _deferralRowFocusNodes;
    for (final line in snap.flowsForDay(selectedDay)) {
      if (line.sourceId.isNotEmpty) {
        _deferralRowFocus(line.sourceId);
      }
    }
    return _deferralRowFocusNodes;
  }

  DeferralSeriesSummary? _seriesFromDaySnapshot(OwnerCashDaySnapshot? snap) {
    if (snap == null) return null;
    final firstNegDay = snap.firstGapP50Day;
    final firstNegPoint = firstNegDay.isNotEmpty ? snap.findDay(firstNegDay) : null;
    return DeferralSeriesSummary(
      snapshotId: snap.id,
      openingCash: snap.freeCashB0,
      firstNegativeDay: firstNegDay,
      firstNegativeClosing: firstNegPoint?.p50 ?? snap.minBalanceP50,
      minDay: snap.minimumP50Day,
      minClosing: snap.minBalanceP50,
    );
  }

  void _openDeferralForFlow(OwnerDayFlowLine flow) {
    _deferralController.setAllowNewRequest(widget.allowDeferralRequest);
    _deferralController.syncScope(
      nextOrgId: widget.orgId ?? '',
      nextRole: active,
      nextPermissionsVersion: _permissionsVersion,
    );
    final snap = _daySnapshot;
    final availableIds = snap == null || selectedDay.isEmpty
        ? null
        : snap
            .flowsForDay(selectedDay)
            .map((l) => l.sourceId)
            .where((id) => id.isNotEmpty)
            .toSet();
    final absMinor = flow.amount.minorString.startsWith('-')
        ? flow.amount.minorString.substring(1)
        : flow.amount.minorString;
    final remainder = MoneyDto.fromJson(<String, Object?>{
      'minor': absMinor,
      'currency': flow.amount.currency,
    });
    final oblId = flow.sourceId;
    if (oblId.isNotEmpty) {
      _deferralRowFocus(oblId);
    }
    setState(() {
      _deferralController.openDraft(
        obligationId: oblId,
        sourceDay: selectedDay.isNotEmpty ? selectedDay : flow.day,
        requestedRemainder: remainder,
        snapshotId: snap?.id ?? _snapshotId,
        baselineSeries: _seriesFromDaySnapshot(snap),
        availableObligationIds: availableIds,
      );
    });
  }

  Widget? _buildDeferralSlot() {
    final transport = _effectiveDeferralTransport;
    if (transport == null) return null;
    return AfCalendarDeferralPanel(
      controller: _deferralController,
      canActAsTreasurer: _canActAsTreasurer,
      onSubmitRequest: () {
        _deferralController.setAllowNewRequest(widget.allowDeferralRequest);
        _deferralController.syncScope(
          nextOrgId: widget.orgId ?? '',
          nextRole: active,
          nextPermissionsVersion: _permissionsVersion,
        );
        unawaited(_deferralController.submitRequest(transport));
      },
      onRecoverByKey: () {
        _deferralController.syncScope(
          nextOrgId: widget.orgId ?? '',
          nextRole: active,
          nextPermissionsVersion: _permissionsVersion,
        );
        unawaited(_deferralController.recoverByAttemptKey(transport));
      },
      onRequestAccess: () => setState(() {
        ownerNavNotice = 'Обращение к казначею отправлено.';
      }),
      onRefreshSeries: () {
        _refreshAllOwner();
        final snap = _daySnapshot;
        final rem = _deferralController.requestedRemainder;
        if (snap != null && rem != null) {
          _deferralController.applyRefreshedSeries(
            nextSnapshotId: snap.id,
            nextRemainder: rem,
            nextBaseline: _seriesFromDaySnapshot(snap),
          );
        }
      },
      onTreasurerReject: () {
        final rem = _deferralController.requestedRemainder;
        if (rem == null) return;
        unawaited(
          _deferralController.decide(
            transport,
            approve: false,
            currentSnapshotId: _daySnapshot?.id ?? _deferralController.snapshotId,
            currentRemainder: rem,
          ),
        );
      },
      onTreasurerApprove: () {
        final rem = _deferralController.requestedRemainder;
        if (rem == null) return;
        unawaited(
          _deferralController.decide(
            transport,
            approve: true,
            currentSnapshotId: _daySnapshot?.id ?? _deferralController.snapshotId,
            currentRemainder: rem,
          ),
        );
      },
      onBackToRow: () {
        final oblId = _deferralController.activeObligationId;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          final node = _deferralRowFocusNodes[oblId];
          if (node != null && node.context != null) {
            node.requestFocus();
          } else {
            ownerHeadingFocus.requestFocus();
          }
        });
      },
    );
  }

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
    final canHandleOwnerBack = active == 'owner' &&
        ownerBackStack.isNotEmpty &&
        !_isProtectedViewClosed;
    final shellBody = SafeArea(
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
                          _actionBar(true),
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
                                    _isSwitchConfirmActive &&
                                        !(panel == 'correction' && _hasBlockingPendingAction),
                                    FocusScope(
                                      node: panelScopeFocus,
                                      autofocus: !_isSwitchConfirmActive ||
                                          (panel == 'correction' && _hasBlockingPendingAction),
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
                            _actionBar(false),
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
                                _isSwitchConfirmActive &&
                                    !(panel == 'correction' && _hasBlockingPendingAction),
                                FocusScope(
                                  node: panelScopeFocus,
                                  autofocus: !_isSwitchConfirmActive ||
                                      (panel == 'correction' && _hasBlockingPendingAction),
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
    );
    return AfAppRoot(
      home: AfPage(
        body: ListenableBuilder(
          listenable: Listenable.merge([_chiefCanGoBack, _primaryDocsCanGoBack]),
          child: shellBody,
          builder: (_, child) {
            final chiefCanBack = _chiefCanGoBack.value;
            final primaryDocsCanBack = _primaryDocsCanGoBack.value;
            final canHandleChiefBack = active == 'chief_accountant' &&
                section != 'close' &&
                section != 'assets_stock' &&
                !(_isTaxReturnSection(section) && _effectiveTaxReturnExportSource != null) &&
                !_isProtectedViewClosed &&
                (chiefCanBack || _chiefSession.historyBack.isNotEmpty || _chiefSession.inDetailView);
            final canHandlePrimaryDocsBack = active == 'primary_accountant' &&
                (section == 'primary_docs' || section.isEmpty) &&
                rail.contains('primary_docs') &&
                !_isOcrReviewSection(section) &&
                !_isProtectedViewClosed &&
                (primaryDocsCanBack ||
                    _primaryDocsSession.historyBack.isNotEmpty ||
                    _primaryDocsSession.inDetailView);
            final canHandleBankBack = _isBankStatementsSection(section) &&
                (active == 'bank_treasury_operator' ||
                    active == 'primary_accountant' ||
                    active == 'chief_accountant') &&
                !_isProtectedViewClosed &&
                (_bankHistoryController.focusedTxId.isNotEmpty ||
                    _bankImportController.stage == BankImportStage.preview ||
                    _bankImportController.stage == BankImportStage.accepted ||
                    _bankImportController.stage == BankImportStage.unprocessed ||
                    _bankImportController.stage == BankImportStage.queuedSync);
            final canHandleEdoBack = _hasEdoSectionContent(section) &&
                !_isProtectedViewClosed &&
                _edoHistoryController.narrowShowingDetail;
            final canHandleBack = menuOpen ||
                panel.isNotEmpty ||
                canHandleBankBack ||
                canHandleEdoBack ||
                (active == 'warehouse_marketplace' &&
                    _warehouseStockController.hasMovesOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'warehouse_marketplace' &&
                    section == 'sellers' &&
                    _warehouseSellersController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'warehouse_marketplace' &&
                    section == 'stocktakes' &&
                    _warehouseStocktakeController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'hr_payroll' &&
                    section == 'hr_orders' &&
                    rail.contains('hr_orders') &&
                    _hrOrdersController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'hr_payroll' &&
                    section == 'timesheets' &&
                    rail.contains('timesheets') &&
                    _hrTimesheetsController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'hr_payroll' &&
                    section == 'payroll_runs' &&
                    rail.contains('payroll_runs') &&
                    _hrPayrollRunsController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'cfo' &&
                    section == 'mgmt_pnl' &&
                    rail.contains('mgmt_pnl') &&
                    _cfoMgmtPnlController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'cfo' &&
                    section == 'what_if' &&
                    rail.contains('what_if') &&
                    _cfoWhatIfController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'primary_accountant' &&
                    section == 'recon' &&
                    rail.contains('recon') &&
                    _primaryReconController.hasDetailOpen &&
                    !_isProtectedViewClosed) ||
                (active == 'hr_payroll' &&
                    _hrPiiController.hasCardOpen &&
                    !_isProtectedViewClosed) ||
                ((active == 'chief_accountant' || active == 'cfo') &&
                    section == 'close' &&
                    (_monthCloseTab != McSectionTab.readiness ||
                        _monthCloseController.drilldownStatus != McDrilldownStatus.none) &&
                    !_isProtectedViewClosed) ||
                (_ruleUpdatesOpen && !_isProtectedViewClosed) ||
                (_isTaxReturnVisibleSection &&
                    _taxReturnExportController.detailPanel != TaxReturnDetailPanel.none &&
                    !_isProtectedViewClosed) ||
                canHandleChiefBack ||
                canHandlePrimaryDocsBack ||
                canHandleOwnerBack ||
                (_openedFromPaletteKey.isNotEmpty && !_isProtectedViewClosed);
            return PopScope(
              canPop: !canHandleBack,
              onPopInvokedWithResult: (didPop, _) {
                if (didPop) return;
                if (menuOpen) {
                  _closeMenu();
                } else if (panel.isNotEmpty) {
                  _closeTopPanel();
                } else if (canHandleBankBack) {
                  if (_bankHistoryController.focusedTxId.isNotEmpty) {
                    final prevId = _bankHistoryController.focusedTxId;
                    _bankHistoryController.clearSelection(
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    );
                    WidgetsBinding.instance.addPostFrameCallback((_) {
                      if (mounted) _restoreFocusNode(_bankHistoryRowFocus(prevId));
                    });
                  } else {
                    _bankImportController.backToAccounts(
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    );
                  }
                } else if (canHandleEdoBack) {
                  final retId = _edoHistoryController.returnRowId.isNotEmpty
                      ? _edoHistoryController.returnRowId
                      : _edoHistoryController.selectedEnvelopeId;
                  _edoHistoryController.backToList();
                  if (retId.isNotEmpty) {
                    WidgetsBinding.instance.addPostFrameCallback((_) {
                      if (mounted) _restoreFocusNode(_edoRowFocus(retId));
                    });
                  }
                } else if (active == 'warehouse_marketplace' &&
                    _warehouseStockController.hasMovesOpen &&
                    !_isProtectedViewClosed) {
                  _closeWarehouseMoves();
                } else if (active == 'warehouse_marketplace' &&
                    section == 'sellers' &&
                    _warehouseSellersController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  if (_warehouseSellersController.hasBasisOpen) {
                    _warehouseSellersController.closeReturnBasis(
                      onChanged: () {
                        if (mounted) setState(() {});
                      },
                    );
                  } else {
                    _closeWarehouseSellerDetail();
                  }
                } else if (active == 'warehouse_marketplace' &&
                    section == 'stocktakes' &&
                    _warehouseStocktakeController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  if (_warehouseStocktakeController.historyOpen) {
                    _warehouseStocktakeController.closeCommissionHistory();
                  } else {
                    _closeWarehouseStocktakeDetail();
                  }
                } else if (active == 'hr_payroll' &&
                    section == 'hr_orders' &&
                    rail.contains('hr_orders') &&
                    _hrOrdersController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  _closeHrOrderPanel();
                } else if (active == 'hr_payroll' &&
                    section == 'timesheets' &&
                    rail.contains('timesheets') &&
                    _hrTimesheetsController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  _closeHrTimesheetPanel();
                } else if (active == 'hr_payroll' &&
                    section == 'payroll_runs' &&
                    rail.contains('payroll_runs') &&
                    _hrPayrollRunsController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  _closeHrPayrollPanel();
                } else if (active == 'cfo' &&
                    section == 'mgmt_pnl' &&
                    rail.contains('mgmt_pnl') &&
                    _cfoMgmtPnlController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  setState(() => _cfoMgmtPnlController.closePanel());
                } else if (active == 'cfo' &&
                    section == 'what_if' &&
                    rail.contains('what_if') &&
                    _cfoWhatIfController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  setState(() => _cfoWhatIfController.closePanel());
                } else if (active == 'primary_accountant' &&
                    section == 'recon' &&
                    rail.contains('recon') &&
                    _primaryReconController.hasDetailOpen &&
                    !_isProtectedViewClosed) {
                  setState(() => _primaryReconController.closePanel());
                } else if (active == 'hr_payroll' &&
                    _hrPiiController.hasCardOpen &&
                    !_isProtectedViewClosed) {
                  _closeHrCard();
                } else if ((active == 'chief_accountant' || active == 'cfo') &&
                    section == 'close' &&
                    _monthCloseTab != McSectionTab.readiness &&
                    !_isProtectedViewClosed) {
                  _returnFromMonthCloseConsent();
                } else if ((active == 'chief_accountant' || active == 'cfo') &&
                    section == 'close' &&
                    _monthCloseController.drilldownStatus != McDrilldownStatus.none &&
                    !_isProtectedViewClosed) {
                  _closeMonthCloseDrilldown();
                } else if (_ruleUpdatesOpen && !_isProtectedViewClosed) {
                  final isWide =
                      (MediaQuery.maybeSizeOf(context)?.width ?? _kWideBreakpointPx) >=
                      _kWideBreakpointPx;
                  if (!isWide && _ruleUpdateController.showJournal) {
                    _ruleUpdateController.closeJournalView();
                  } else {
                    _closeRuleUpdates();
                  }
                } else if (_isTaxReturnVisibleSection &&
                    _taxReturnExportController.detailPanel != TaxReturnDetailPanel.none &&
                    !_isProtectedViewClosed) {
                  _backFromTaxReturnDetail();
                } else if (canHandleChiefBack &&
                    (_chiefSession.handleSystemBack?.call() ?? false)) {
                  return;
                } else if (canHandlePrimaryDocsBack &&
                    (_primaryDocsSession.handleSystemBack?.call() ?? false)) {
                  return;
                } else if (canHandleOwnerBack) {
                  _ownerGoBack();
                } else if (_openedFromPaletteKey.isNotEmpty && !_isProtectedViewClosed) {
                  _returnToGlobalPalette();
                }
              },
              child: child!,
            );
          },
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
    this.entry,
    this.contactText,
    this.onCommandAction,
    this.onOpenSupportCode,
    _LastActionState? lastAction,
  }) : _lastAction = lastAction;
  final List<String> lines;
  final bool isLocalMode;
  final String snapshotFreshness;
  final String supportRef;
  final OfflineHelpEntry? entry;
  final String? contactText;
  final VoidCallback? onCommandAction;
  final VoidCallback? onOpenSupportCode;
  final _LastActionState? _lastAction;
  @override
  Widget build(BuildContext context) {
    final resolved = entry ?? OfflineHelpCatalog.builtIn.fallback;
    final items = lines.isEmpty ? _kLocalHelpLines : [...lines.take(5), ..._kLocalHelpLines];
    final effectiveContact = contactText ?? OfflineHelpCatalog.builtIn.contactFor(resolved);
    return AfCard(
      key: const ValueKey('shell_local_help_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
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
          Text(resolved.title, key: const ValueKey('help_entry_title'), softWrap: true),
          if (resolved.purpose.isNotEmpty)
            Text('Цель · ${resolved.purpose}', key: const ValueKey('help_entry_purpose'), softWrap: true),
          if (resolved.consequence.isNotEmpty)
            Text(
              'Последствия · ${resolved.consequence}',
              key: const ValueKey('help_entry_consequence'),
              softWrap: true,
            ),
          if (resolved.requiredRight != null && resolved.requiredRight!.isNotEmpty)
            Text(
              'Право · ${resolved.requiredRight}',
              key: const ValueKey('help_entry_required_right'),
              softWrap: true,
            ),
          if (resolved.text.isNotEmpty)
            Text(resolved.text, key: const ValueKey('help_entry_text'), softWrap: true),
          if (resolved.missingRouteReason != null && resolved.missingRouteReason!.isNotEmpty)
            Text(
              resolved.missingRouteReason!,
              key: const ValueKey('help_entry_missing_route'),
              softWrap: true,
            ),
          if (effectiveContact != null && effectiveContact.isNotEmpty)
            Text(
              'Контакт · $effectiveContact',
              key: const ValueKey('help_entry_contact'),
              softWrap: true,
            ),
          if (resolved.command != null && onCommandAction != null)
            AfButton(
              key: ValueKey('help_command_btn_${resolved.command!.actionId}'),
              onPressed: onCommandAction,
              child: Text(resolved.command!.label),
            ),
          if (onOpenSupportCode != null)
            AfButton(
              key: const ValueKey('help_open_support_code_btn'),
              onPressed: onOpenSupportCode,
              child: const Text('Код обращения'),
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

typedef CorrectionSubmitCallback =
    Future<void> Function({
      required String entry,
      required String date,
      required String reason,
      required String attemptKey,
      CorrectionReversalMode? mode,
      List<PersonaJson>? partial,
    });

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
    this.partialEmissions,
    this.buildPartialPayload,
    this.checkSourceState,
    this.onStateChanged,
    this.onRefreshSource,
    this.onRefreshSourceAsync,
    this.onEscalate,
    this.onAttemptKeyChanged,
    this.onDraftChanged,
    this.onCancel,
    this.externalBusy = false,
    this.externalReconciling = false,
    this.externalResult,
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
  final List<PersonaJson>? partialEmissions;
  final List<PersonaJson>? Function(String deltaMinor, String currency)? buildPartialPayload;
  final CorrectionSourceChecker? checkSourceState;
  final ValueChanged<CorrectionDraftState>? onStateChanged;
  final VoidCallback? onRefreshSource;
  final Future<bool> Function()? onRefreshSourceAsync;
  final ValueChanged<String>? onEscalate;
  final ValueChanged<String>? onAttemptKeyChanged;
  final void Function(String entry, String date, String reason)? onDraftChanged;
  final VoidCallback? onCancel;
  final bool externalBusy;
  final bool externalReconciling;
  final String? externalResult;
  final CorrectionSubmitCallback? onSubmitCorrection;
  final Future<void> Function()? onReconcileCorrection;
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

  bool get _hasUnresolvedAttempt {
    final st = _currentAction?.status;
    return st == _ActionStatus.pending || st == _ActionStatus.uncertain;
  }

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
    if ((widget.externalResult ?? '').isNotEmpty) {
      result = widget.externalResult!;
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
    if (widget.onSubmitCorrection != null) {
      if (oldWidget._lastAction?.status != _ActionStatus.committed &&
          prior?.status == _ActionStatus.committed) {
        _review = false;
        key = '';
        _restriction = CorrectionRestrictionKind.none;
        _errorMessage = '';
        _supportRef = '';
        _staleVersion = null;
      } else if (oldWidget.initialRestriction != widget.initialRestriction ||
          oldWidget.initialErrorMessage != widget.initialErrorMessage ||
          oldWidget.initialSupportRef != widget.initialSupportRef ||
          oldWidget.initialReview != widget.initialReview ||
          oldWidget.initialFallbackPeriodHint != widget.initialFallbackPeriodHint ||
          oldWidget.initialStaleVersion != widget.initialStaleVersion) {
        _restriction = widget.initialRestriction;
        _errorMessage = widget.initialErrorMessage;
        _supportRef = widget.initialSupportRef;
        _review = widget.initialReview;
        _fallbackPeriodHint = widget.initialFallbackPeriodHint;
        _staleVersion = widget.initialStaleVersion;
      }
    }
    if ((widget.proposedLineMinor != oldWidget.proposedLineMinor ||
            widget.originalLineMinor != oldWidget.originalLineMinor ||
            widget.sourceCurrency != oldWidget.sourceCurrency) &&
        !_review &&
        !_hasUnresolvedAttempt) {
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
    if (_hasUnresolvedAttempt) return;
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
    if (_review || busy || widget.externalBusy || reconciling || widget.externalReconciling || _hasUnresolvedAttempt) return;
    setState(() {
      _mode = next;
      _clearRestriction();
    });
  }

  Future<void> _resetForRecompare() async {
    final asyncRefresh = widget.onRefreshSourceAsync;
    if (asyncRefresh != null) {
      if (busy) return;
      setState(() => busy = true);
      bool ok = false;
      try {
        ok = await asyncRefresh();
      } catch (_) {
        ok = false;
      } finally {
        if (mounted) {
          setState(() {
            busy = false;
            if (ok) {
              _review = false;
              _setKey('');
              _restriction = CorrectionRestrictionKind.none;
              _errorMessage = '';
              _supportRef = '';
              _staleVersion = null;
            } else {
              _errorMessage =
                  'Не удалось перечитать актуальную версию. Блокировка сохранена — повторите обновление.';
            }
            _emitState();
          });
        }
      }
      return;
    }
    final syncRefresh = widget.onRefreshSource;
    if (syncRefresh == null) {
      setState(() {
        _errorMessage =
            'Источник перечитывания версии недоступен. Обновите экран перед повторным исправлением.';
        _emitState();
      });
      return;
    }
    setState(() {
      _review = false;
      _setKey('');
      _restriction = CorrectionRestrictionKind.none;
      _errorMessage = '';
      _supportRef = '';
      _staleVersion = null;
      _emitState();
    });
    syncRefresh();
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
        widget.externalBusy ||
        reconciling ||
        widget.externalReconciling ||
        _hasUnresolvedAttempt ||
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
    List<PersonaJson>? resolvedPartial;
    if (_hasComparison && _mode == CorrectionReversalMode.partial) {
      final resolvedDelta = _deltaMinor?.toString() ?? '0';
      resolvedPartial = widget.buildPartialPayload != null
          ? widget.buildPartialPayload!(resolvedDelta, _currency)
          : widget.partialEmissions;
      if (resolvedPartial == null || resolvedPartial.isEmpty) {
        setState(() {
          _review = false;
          _setKey('');
          busy = false;
          _setRestriction(
            CorrectionRestrictionKind.validation,
            'Для частичного исправления требуется подготовленный состав строк (partial[]). '
            'Отправка полного сторно заблокирована — передайте расчёт или выберите «Полное сторно».',
          );
        });
        return;
      }
    }
    if (key.isEmpty) _setKey(operationId());
    final attemptKey = key;
    if (widget.onSubmitCorrection != null) {
      busy = false;
      await widget.onSubmitCorrection!(
        entry: entry,
        date: date,
        reason: reason,
        attemptKey: attemptKey,
        mode: _mode,
        partial: resolvedPartial,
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
      final PersonaJson payload = <String, Object?>{
        'entryId': entry,
        'occurredOn': date,
        'reason': reason,
        if (_mode == CorrectionReversalMode.partial &&
            resolvedPartial != null &&
            resolvedPartial.isNotEmpty)
          ...<String, Object?>{
            'mode': 'red_negative',
            'partial': resolvedPartial,
          },
      };
      final response = await widget.api.migrationOperation(
        {'write': true, 'key': 'ledger.red_storno'},
        payload,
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
    if (!isPreCheck && _isUnknownOutcomeFailure(e)) {
      final malformed = e is FormatException || (e is ProblemDetails && e.code == 'aifina.client.invalid_response');
      final note = malformed
          ? 'Ответ повреждён — операция могла сохраниться. Сверьте квитанцию без повтора.'
          : 'Ответ оборван. Сверьте квитанцию после восстановления связи без повтора.';
      setState(() {
        result =
            'Проверяем результат · $attemptKey$refSuffix. '
            'Повторная отправка не выполнялась.';
        _setRestriction(
          CorrectionRestrictionKind.uncertain,
          note,
          supportRef: ref,
        );
        _setAction(
          _LastActionState(
            goal: _goal,
            status: _ActionStatus.uncertain,
            attemptKey: attemptKey,
            errorCode: code,
            supportRef: ref,
            note: note,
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
    if (widget.onReconcileCorrection != null) {
      await widget.onReconcileCorrection!();
      return;
    }
    final current = _currentAction;
    if (reconciling ||
        widget.externalReconciling ||
        busy ||
        widget.externalBusy ||
        current == null ||
        (current.status != _ActionStatus.uncertain && current.status != _ActionStatus.pending)) {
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
      final incompatible = e is ProblemDetails && e.status == 422;
      setState(() {
        result = incompatible
            ? 'Проверяем результат · ${current.attemptKey}${code.isNotEmpty ? ' · $code' : ''}$refSuffix. '
                'Контракт чтения studio.journal требует DocumentId и не поддерживает сверку по ключу команды — повтор не выполнялся.'
            : code.isNotEmpty
            ? 'Проверяем результат · ${current.attemptKey} · $code$refSuffix. Повтор не выполнялся.'
            : 'Проверяем результат · ${current.attemptKey}$refSuffix. Нет связи — повтор не выполнялся.';
        _setAction(
          _LastActionState(
            goal: _goal,
            status: _ActionStatus.uncertain,
            attemptKey: current.attemptKey,
            errorCode: code.isNotEmpty ? code : current.errorCode,
            supportRef: ref.isNotEmpty ? ref : current.supportRef,
            note: incompatible
                ? 'Контракт чтения studio.journal не поддерживает сверку по ключу команды (ожидается API квитанций поставщика); повтор не выполнялся.'
                : 'Сверка не завершена; повтор не выполнялся.',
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
    final isReconciling = reconciling || widget.externalReconciling;
    final locked = busy || widget.externalBusy || isReconciling || _hasUnresolvedAttempt;
    final displayResult = widget.externalResult ?? result;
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
            if (!_hasUnresolvedAttempt) _setKey('');
            _notifyDraft();
          }),
        ),
        AfTextField(
          controller: _dateCtrl,
          enabled: !fieldsLocked,
          label: 'Дата исправления',
          onChanged: (v) => setState(() {
            date = v;
            if (!_hasUnresolvedAttempt) _setKey('');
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
            if (!_hasUnresolvedAttempt) _setKey('');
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
              if (!_hasUnresolvedAttempt) _setKey('');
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
                (current.status == _ActionStatus.pending && !(busy || widget.externalBusy))))
          AfButton(
            key: const ValueKey('correction_reconcile_btn'),
            onPressed: isReconciling ? null : reconcile,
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
        if (displayResult.isNotEmpty) Text(displayResult, softWrap: true),
      ],
    );
  }
}
