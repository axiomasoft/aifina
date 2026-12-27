/// Controller, wire models, and fail-closed validation for month-close consent (`J12a`).
///
/// Mirrors the live Rust contracts:
/// - `crates/aifina-ledger/src/domain/month_close/consent.rs` (`CloseConfirmationV2`,
///   `BudgetSliceRef`, `CloseReceiptV2`, `LEGACY_ORIGIN_UNKNOWN`)
/// - `crates/aifina-ledger/src/domain/month_close/readiness.rs` (`WarningAcknowledgement`)
/// - `crates/aifina-store-{pg,sqlite}/src/adapters/month_close/reads.rs` (`fin.month_close_run`)
/// - `crates/aifina-api/src/routes/action_results.rs` (`X-Aifina-Client-Version`, HTTP `426`)
///
/// Strictly zero `double`/`num` for money (canonical `BigInt` + decimal string wire objects).
library;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';

const String kMcConsentSchemaV2 = '2';
const String kMcClientVersion = '1.0';
const String kMcLegacyOriginUnknown = 'LEGACY_V1_UNKNOWN';
const String kMcClientVersionHeader = 'X-Aifina-Client-Version';

const String kMcStalePolicyMsg =
    'Политика изменилась после проверки готовности. Обновите срез и подтвердите закрытие заново.';
const String kMcReconciliationDriftMsg =
    'Результат сверки изменился при равном финансовом отпечатке. Действие остановлено до нового подтверждения.';
const String kMcPredecessorDriftMsg =
    'Активный запуск месяца изменился. Старое согласие отклонено; обновите срез и историю.';
const String kMcBlockedWithAckMsg =
    'Есть блокирующее препятствие: принятое предупреждение не даёт права на запуск закрытия.';
const String kMcUnackedWarningMsg =
    'Есть неподтверждённое предупреждение. Запишите решение с автором, версией и причиной.';
const String kMcWriteDisabledMsg =
    'Запись закрытия временно отключена. Чтение квитанции по исходному ключу и истории сохранено.';
const String kMcReadOnlyClientMsg =
    'Версия клиента работает только на чтение (426). Чтение истории и квитанций сохранено.';
const String kMcConsentForbiddenMsg =
    'Недостаточно прав для подтверждения закрытия. Детали скрыты.';
const String kMcMissingRunMsg =
    'Запрошенный запуск не найден. Активный запуск не подставляется автоматически.';

final RegExp _kMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');

enum McSectionTab { readiness, consent, history }

enum McAttemptStatus {
  idle,
  submitting,
  committed,
  unknownOutcome,
  rejected,
  writeDisabled,
  readOnlyClient,
  forbidden,
}

bool _isAuthProblem(Object err) =>
    err is ProblemDetails &&
    (err.status == 401 ||
        err.status == 403 ||
        err.code.startsWith('aifina.auth.') ||
        err.code.startsWith('axioma.auth.'));

bool _isUnknownOutcome(Object err) {
  if (err is FormatException) return true;
  if (err is! ProblemDetails) return true;
  if (_isAuthProblem(err) || err.status == 426 || err.status == 409 || err.status == 422) {
    return false;
  }
  return err.retryable ||
      err.status == 0 ||
      err.status == 408 ||
      err.status == 429 ||
      err.status >= 500;
}

String _safeCode(Object err) =>
    err is ProblemDetails && _kSafeCodeRe.hasMatch(err.code) ? err.code : '';

/// Canonical L0 wire money (`{"currency":"RUB","minor":"10000000"}`).
final class McMoneyMinor {
  const McMoneyMinor({required this.currency, required this.minor});

  final String currency;
  final String minor;

  bool get isValid => currency.length == 3 && _kMinorRe.hasMatch(minor);

  BigInt toBigInt() => BigInt.parse(minor);

  Map<String, String> toWireJson() => <String, String>{
    'currency': currency,
    'minor': minor,
  };

  static McMoneyMinor? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final cur = raw['currency'];
    final minor = raw['minor'];
    if (cur is! String || minor is! String) return null;
    final m = McMoneyMinor(currency: cur, minor: minor);
    return m.isValid ? m : null;
  }
}

/// Budget snapshot bound to close check and confirmation (`BudgetSliceRef`).
final class McBudgetSlice {
  const McBudgetSlice({
    required this.budgetVersion,
    required this.planAmount,
    required this.actualAmount,
  });

  final String budgetVersion;
  final McMoneyMinor planAmount;
  final McMoneyMinor actualAmount;

  /// Exact `actual - plan` in minor units (`BigInt`, zero float).
  McMoneyMinor varianceAmount() {
    if (planAmount.currency != actualAmount.currency) {
      throw const FormatException('budget currency mismatch');
    }
    return McMoneyMinor(
      currency: planAmount.currency,
      minor: (actualAmount.toBigInt() - planAmount.toBigInt()).toString(),
    );
  }

  Map<String, Object?> toWireJson() => <String, Object?>{
    'budgetVersion': budgetVersion,
    'planAmount': planAmount.toWireJson(),
    'actualAmount': actualAmount.toWireJson(),
  };

  static McBudgetSlice? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final ver = raw['budgetVersion'];
    final plan = McMoneyMinor.fromJson(raw['planAmount']);
    final actual = McMoneyMinor.fromJson(raw['actualAmount']);
    if (ver is! String || ver.isEmpty || plan == null || actual == null) return null;
    if (plan.currency != actual.currency) return null;
    return McBudgetSlice(budgetVersion: ver, planAmount: plan, actualAmount: actual);
  }
}

/// Explicit warning acknowledgement matching Rust `WarningAcknowledgement`.
final class McWarningAck {
  const McWarningAck({
    required this.exceptionId,
    required this.authorId,
    required this.policyVersion,
    required this.snapshotDigest,
    required this.reason,
    required this.recordedAtMs,
  });

  final String exceptionId;
  final String authorId;
  final String policyVersion;
  final String snapshotDigest;
  final String reason;
  final int recordedAtMs;

  Map<String, Object?> toWireJson() => <String, Object?>{
    'exceptionId': exceptionId,
    'authorId': authorId,
    'policyVersion': policyVersion,
    'snapshotDigest': snapshotDigest,
    'reason': reason,
    'recordedAtMs': recordedAtMs,
  };
}

/// Separate view vs action permissions evaluated per role and client contract version.
final class McRoleCapabilities {
  const McRoleCapabilities({
    required this.canView,
    required this.canAckWarning,
    required this.canRunClose,
    required this.canReadHistory,
    required this.readOnlyClient,
  });

  final bool canView;
  final bool canAckWarning;
  final bool canRunClose;
  final bool canReadHistory;
  final bool readOnlyClient;

  /// Resolves role capabilities strictly without expanding rights in UI.
  static McRoleCapabilities resolve({
    required String role,
    required String clientVersion,
    required bool allowWrite,
    bool? canAckOverride,
    bool? canRunOverride,
  }) {
    final ver = clientVersion.trim();
    final isReadWriteClient = ver == '1' || ver == '1.0';
    final isReadOnlyClient = ver == '0.9';
    if (!isReadWriteClient && !isReadOnlyClient) {
      return const McRoleCapabilities(
        canView: false,
        canAckWarning: false,
        canRunClose: false,
        canReadHistory: false,
        readOnlyClient: true,
      );
    }
    final isChief = role == 'chief_accountant';
    final isCfo = role == 'cfo';
    final canView = isChief || isCfo;
    final canWriteBase = allowWrite && isReadWriteClient;
    return McRoleCapabilities(
      canView: canView,
      canAckWarning: canWriteBase && (canAckOverride ?? isChief),
      canRunClose: canWriteBase && (canRunOverride ?? isCfo),
      canReadHistory: canView,
      readOnlyClient: isReadOnlyClient,
    );
  }
}

final class McConsentExceptionItem {
  const McConsentExceptionItem({
    required this.exceptionId,
    required this.ruleCode,
    required this.blocking,
    required this.message,
  });

  final String exceptionId;
  final String ruleCode;
  final bool blocking;
  final String message;
}

/// Frozen close-consent snapshot prepared for explicit human confirmation (`CloseConfirmationV2`).
final class McConsentDraft {
  const McConsentDraft({
    required this.schemaVersion,
    required this.orgId,
    required this.actorId,
    required this.bookCode,
    required this.postingPeriod,
    required this.functionalCurrency,
    required this.isYearReformation,
    required this.policyVersion,
    this.predecessorRunId,
    required this.budget,
    required this.readinessSnapshotDigest,
    required this.financialFingerprint,
    this.exceptions = const <McConsentExceptionItem>[],
    this.acknowledgements = const <McWarningAck>[],
    this.consequences = const <String>[],
    this.nextPeriodPlanNote = '',
  });

  final String schemaVersion;
  final String orgId;
  final String actorId;
  final String bookCode;
  final String postingPeriod;
  final String functionalCurrency;
  final bool isYearReformation;
  final String policyVersion;
  final String? predecessorRunId;
  final McBudgetSlice budget;
  final String readinessSnapshotDigest;
  final String financialFingerprint;
  final List<McConsentExceptionItem> exceptions;
  final List<McWarningAck> acknowledgements;
  final List<String> consequences;
  final String nextPeriodPlanNote;

  bool get hasBlocking => exceptions.any((e) => e.blocking);

  /// Projects strictly to Rust `CloseConfirmationV2` (`deny_unknown_fields`).
  Map<String, Object?> toCloseConfirmationV2Wire({
    required String intentKey,
    required List<McWarningAck> warningAcknowledgements,
    String? auditReason,
  }) => <String, Object?>{
    'schemaVersion': kMcConsentSchemaV2,
    'intentKey': intentKey,
    'orgId': orgId,
    'actorId': actorId,
    'bookCode': bookCode,
    'postingPeriod': postingPeriod,
    'functionalCurrency': functionalCurrency,
    'isYearReformation': isYearReformation,
    'expectedPolicyVersion': policyVersion,
    if (predecessorRunId != null && predecessorRunId!.isNotEmpty)
      'expectedPredecessorRunId': predecessorRunId,
    'budget': budget.toWireJson(),
    'readinessSnapshotDigest': readinessSnapshotDigest,
    'financialFingerprint': financialFingerprint,
    'warningAcknowledgements': <Object?>[
      for (final ack in warningAcknowledgements) ack.toWireJson(),
    ],
    if (auditReason != null && auditReason.trim().isNotEmpty) 'auditReason': auditReason.trim(),
  };
}

/// One row from `GET /api/v1/ledger/month-close/runs` (`fin.month_close_run`).
final class McRunHistoryEntry {
  const McRunHistoryEntry({
    required this.id,
    required this.bookCode,
    required this.postingPeriod,
    required this.status,
    required this.originStatus,
    required this.schemaVersion,
    required this.originConfirmed,
    required this.refreshRequired,
    required this.detailAllowed,
    this.supersededRunId,
    this.authorId,
    this.intentKey,
    this.policyVersion,
    this.budgetVersion,
    this.budgetVariance,
    this.readinessSnapshotDigest,
    this.outcomeKind,
    this.inputFingerprint = '',
    this.reversedEntryCount = 0,
    this.emittedEntryIds = const <String>[],
  });

  final String id;
  final String bookCode;
  final String postingPeriod;
  final String status;
  final String originStatus;
  final int schemaVersion;
  final bool originConfirmed;
  final bool refreshRequired;
  final bool detailAllowed;
  final String? supersededRunId;
  final String? authorId;
  final String? intentKey;
  final String? policyVersion;
  final String? budgetVersion;
  final McMoneyMinor? budgetVariance;
  final String? readinessSnapshotDigest;
  final String? outcomeKind;
  final String inputFingerprint;
  final int reversedEntryCount;
  final List<String> emittedEntryIds;

  bool get isLegacyUnknown => !originConfirmed || originStatus == kMcLegacyOriginUnknown;

  static McRunHistoryEntry fromJson(Map<String, Object?> raw) {
    final origin = raw['originStatus'] is String
        ? raw['originStatus'] as String
        : kMcLegacyOriginUnknown;
    final confirmed = raw['originConfirmed'] == true && origin == 'CONFIRMED_V2';
    final emitted = <String>[
      if (raw['emittedEntryIds'] is List)
        for (final id in raw['emittedEntryIds'] as List)
          if (id is String) id,
    ];
    return McRunHistoryEntry(
      id: raw['id'] is String ? raw['id'] as String : '',
      bookCode: raw['bookCode'] is String ? raw['bookCode'] as String : '',
      postingPeriod: raw['postingPeriod'] is String ? raw['postingPeriod'] as String : '',
      status: raw['status'] is String ? raw['status'] as String : '',
      originStatus: origin,
      schemaVersion: raw['schemaVersion'] is int ? raw['schemaVersion'] as int : 1,
      originConfirmed: confirmed,
      refreshRequired: raw['refreshRequired'] == true || !confirmed,
      detailAllowed: raw['detailAllowed'] == true,
      supersededRunId: raw['supersededRunId'] is String ? raw['supersededRunId'] as String : null,
      authorId: raw['authorId'] is String ? raw['authorId'] as String : null,
      intentKey: raw['intentKey'] is String ? raw['intentKey'] as String : null,
      policyVersion: raw['policyVersion'] is String ? raw['policyVersion'] as String : null,
      budgetVersion: raw['budgetVersion'] is String ? raw['budgetVersion'] as String : null,
      budgetVariance: McMoneyMinor.fromJson(raw['budgetVariance']),
      readinessSnapshotDigest: raw['readinessSnapshotDigest'] is String
          ? raw['readinessSnapshotDigest'] as String
          : null,
      outcomeKind: raw['outcomeKind'] is String ? raw['outcomeKind'] as String : null,
      inputFingerprint: raw['inputFingerprint'] is String ? raw['inputFingerprint'] as String : '',
      reversedEntryCount: raw['reversedEntryCount'] is int ? raw['reversedEntryCount'] as int : 0,
      emittedEntryIds: emitted,
    );
  }
}

/// Durable attempt state kept outside destroyed panel widgets across resize/Back.
final class McConsentAttempt {
  const McConsentAttempt({
    required this.intentKey,
    required this.status,
    this.sendCount = 0,
    this.receiptId = '',
    this.closeRunId = '',
    this.supersededRunId = '',
    this.idempotencyReplayed = false,
    this.effects = 0,
    this.errorCode = '',
    this.note = '',
    this.originConfirmed = true,
    this.refreshRequired = false,
    this.frozenBody,
  });

  final String intentKey;
  final McAttemptStatus status;
  final int sendCount;
  final String receiptId;
  final String closeRunId;
  final String supersededRunId;
  final bool idempotencyReplayed;
  final int effects;
  final String errorCode;
  final String note;
  final bool originConfirmed;
  final bool refreshRequired;
  final Map<String, Object?>? frozenBody;
}

final class McConsentValidationResult {
  const McConsentValidationResult.ok() : ok = true, code = '', message = '', requireRefresh = false;
  const McConsentValidationResult.reject({
    required this.code,
    required this.message,
    this.requireRefresh = false,
  }) : ok = false;

  final bool ok;
  final String code;
  final String message;
  final bool requireRefresh;
}

abstract interface class MonthCloseConsentDataSource {
  Future<McConsentDraft> loadConsentDraft({
    required String orgId,
    required String actorId,
    required String bookCode,
    required String postingPeriod,
  });

  Future<List<McRunHistoryEntry>> loadRunHistory({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    String? closeRunId,
  });

  Future<McConsentAttempt> submitCloseConsent({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  });

  Future<McConsentAttempt> lookupAttemptReceipt({
    required String orgId,
    required String intentKey,
    required String clientVersion,
  });
}

/// Host-side controller owned by `_AfDualPersonaShellState` (never destroyed by layout switch).
final class MonthCloseConsentController extends ChangeNotifier {
  int _epoch = 0;
  String _orgId = '';
  String _actorId = '';
  String _role = '';
  String _permissionsVersion = '';
  String _bookCode = 'RSBU';
  String _postingPeriod = '2026-12';
  String _clientVersion = kMcClientVersion;
  bool _allowWrite = true;
  bool? _canAckOverride;
  bool? _canRunOverride;

  McConsentDraft? _draft;
  List<McRunHistoryEntry> _runs = const <McRunHistoryEntry>[];
  McRunHistoryEntry? _selectedRun;
  McConsentAttempt? _attempt;
  final List<McWarningAck> _warningAcks = <McWarningAck>[];

  String _currentPolicyVersion = '';
  String _latestReconciliationDigest = '';
  String _latestFinancialFingerprint = '';
  String? _activePredecessorRunId;
  bool _latestHasBlocking = false;
  bool _loading = false;
  bool _submitting = false;
  String _errorCode = '';
  String _errorMessage = '';
  String _historyMissingId = '';
  bool _refreshRequired = false;

  McConsentDraft? get draft => _draft;
  List<McRunHistoryEntry> get runs => List<McRunHistoryEntry>.unmodifiable(_runs);
  McRunHistoryEntry? get selectedRun => _selectedRun;
  McConsentAttempt? get attempt => _attempt;
  List<McWarningAck> get warningAcks => List<McWarningAck>.unmodifiable(_warningAcks);
  String get clientVersion => _clientVersion;
  String get currentPolicyVersion => _currentPolicyVersion;
  bool get loading => _loading;
  bool get submitting => _submitting;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get historyMissingId => _historyMissingId;
  bool get refreshRequired => _refreshRequired;
  String get rememberedIntentKey => _attempt?.intentKey ?? '';

  McRoleCapabilities get capabilities => McRoleCapabilities.resolve(
    role: _role,
    clientVersion: _clientVersion,
    allowWrite: _allowWrite,
    canAckOverride: _canAckOverride,
    canRunOverride: _canRunOverride,
  );

  void bindContext({
    required String orgId,
    required String actorId,
    required String role,
    required String permissionsVersion,
    required String bookCode,
    required String postingPeriod,
    String clientVersion = kMcClientVersion,
    bool allowWrite = true,
    bool? canAckOverride,
    bool? canRunOverride,
  }) {
    final identityChanged =
        (_orgId.isNotEmpty && _orgId != orgId) ||
        (_actorId.isNotEmpty && _actorId != actorId) ||
        (_role.isNotEmpty && _role != role) ||
        (_permissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _permissionsVersion != permissionsVersion);
    _orgId = orgId;
    _actorId = actorId;
    _role = role;
    _permissionsVersion = permissionsVersion;
    _bookCode = bookCode;
    if (postingPeriod.isNotEmpty) _postingPeriod = postingPeriod;
    _clientVersion = clientVersion;
    _allowWrite = allowWrite;
    _canAckOverride = canAckOverride;
    _canRunOverride = canRunOverride;
    if (identityChanged) {
      _clearAll();
    }
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _orgId = orgId;
    _actorId = '';
    _role = '';
    _permissionsVersion = permissionsVersion;
    if (period.isNotEmpty) _postingPeriod = period;
    _clearAll();
    notifyListeners();
  }

  void _clearAll() {
    _epoch++;
    _draft = null;
    _runs = const <McRunHistoryEntry>[];
    _selectedRun = null;
    _attempt = null;
    _warningAcks.clear();
    _currentPolicyVersion = '';
    _latestReconciliationDigest = '';
    _latestFinancialFingerprint = '';
    _activePredecessorRunId = null;
    _latestHasBlocking = false;
    _loading = false;
    _submitting = false;
    _errorCode = '';
    _errorMessage = '';
    _historyMissingId = '';
    _refreshRequired = false;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied', String? message}) {
    _epoch++;
    _draft = null;
    _runs = const <McRunHistoryEntry>[];
    _selectedRun = null;
    _warningAcks.clear();
    _loading = false;
    _submitting = false;
    _errorCode = code;
    _errorMessage = message ?? kMcConsentForbiddenMsg;
    notifyListeners();
  }

  void updateLiveSlice({
    String? policyVersion,
    String? reconciliationDigest,
    String? financialFingerprint,
    String? activePredecessorRunId,
    bool updatePredecessor = false,
    bool? hasBlocking,
  }) {
    if (policyVersion != null) _currentPolicyVersion = policyVersion;
    if (reconciliationDigest != null) _latestReconciliationDigest = reconciliationDigest;
    if (financialFingerprint != null) _latestFinancialFingerprint = financialFingerprint;
    if (updatePredecessor) _activePredecessorRunId = activePredecessorRunId;
    if (hasBlocking != null) _latestHasBlocking = hasBlocking;
    notifyListeners();
  }

  Future<void> loadConsent(MonthCloseConsentDataSource? source) async {
    if (source == null || !capabilities.canView) {
      if (!capabilities.canView) {
        clearOnRevocation();
      }
      return;
    }
    final epoch = _epoch;
    _loading = true;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();
    try {
      final loaded = await source.loadConsentDraft(
        orgId: _orgId,
        actorId: _actorId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
      );
      if (epoch != _epoch) return;
      if (loaded.orgId != _orgId) {
        _draft = null;
        _errorCode = 'aifina.auth.permission_denied';
        _errorMessage = kMcConsentForbiddenMsg;
        _loading = false;
        notifyListeners();
        return;
      }
      _draft = loaded;
      _warningAcks
        ..clear()
        ..addAll(loaded.acknowledgements);
      _currentPolicyVersion = loaded.policyVersion;
      _latestReconciliationDigest = loaded.readinessSnapshotDigest;
      _latestFinancialFingerprint = loaded.financialFingerprint;
      _activePredecessorRunId = loaded.predecessorRunId;
      _latestHasBlocking = loaded.hasBlocking;
      _refreshRequired = false;
      _loading = false;
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _loading = false;
      if (_isAuthProblem(e)) {
        clearOnRevocation(code: _safeCode(e));
      } else {
        _errorCode = _safeCode(e);
        _errorMessage = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось загрузить состав подтверждения.';
        notifyListeners();
      }
    }
  }

  bool acknowledgeWarning({
    required String exceptionId,
    required String reason,
    required int nowMs,
  }) {
    final currentDraft = _draft;
    if (currentDraft == null || !capabilities.canAckWarning) return false;
    if (_actorId.trim().isEmpty || reason.trim().isEmpty) return false;
    final exc = currentDraft.exceptions.where((e) => e.exceptionId == exceptionId).firstOrNull;
    if (exc == null || exc.blocking) return false;
    _warningAcks.removeWhere((a) => a.exceptionId == exceptionId);
    _warningAcks.add(
      McWarningAck(
        exceptionId: exceptionId,
        authorId: _actorId,
        policyVersion: currentDraft.policyVersion,
        snapshotDigest: currentDraft.readinessSnapshotDigest,
        reason: reason.trim(),
        recordedAtMs: nowMs,
      ),
    );
    notifyListeners();
    return true;
  }

  McConsentValidationResult validateBeforeSubmit() {
    final caps = capabilities;
    if (caps.readOnlyClient) {
      return const McConsentValidationResult.reject(
        code: 'aifina.contract.incompatible_version',
        message: kMcReadOnlyClientMsg,
      );
    }
    if (!caps.canRunClose) {
      return const McConsentValidationResult.reject(
        code: 'aifina.auth.permission_denied',
        message: kMcConsentForbiddenMsg,
      );
    }
    final d = _draft;
    if (d == null ||
        d.schemaVersion != kMcConsentSchemaV2 ||
        d.readinessSnapshotDigest.isEmpty ||
        d.financialFingerprint.isEmpty) {
      return const McConsentValidationResult.reject(
        code: 'aifina.validation.invalid_payload',
        message: 'Неполный снимок v2: обновите проверку готовности перед подтверждением.',
        requireRefresh: true,
      );
    }
    if (_currentPolicyVersion.isNotEmpty && d.policyVersion != _currentPolicyVersion) {
      return const McConsentValidationResult.reject(
        code: 'aifina.ledger.policy_epoch_changed',
        message: kMcStalePolicyMsg,
        requireRefresh: true,
      );
    }
    if (_latestReconciliationDigest.isNotEmpty &&
        d.readinessSnapshotDigest != _latestReconciliationDigest) {
      return const McConsentValidationResult.reject(
        code: 'aifina.ledger.readiness_stale',
        message: kMcReconciliationDriftMsg,
        requireRefresh: true,
      );
    }
    if (_latestFinancialFingerprint.isNotEmpty &&
        d.financialFingerprint != _latestFinancialFingerprint) {
      return const McConsentValidationResult.reject(
        code: 'aifina.ledger.readiness_stale',
        message: kMcReconciliationDriftMsg,
        requireRefresh: true,
      );
    }
    if (d.predecessorRunId != _activePredecessorRunId) {
      return const McConsentValidationResult.reject(
        code: 'aifina.ledger.predecessor_mismatch',
        message: kMcPredecessorDriftMsg,
        requireRefresh: true,
      );
    }
    if (_latestHasBlocking || d.hasBlocking) {
      return const McConsentValidationResult.reject(
        code: 'aifina.ledger.readiness_blocked',
        message: kMcBlockedWithAckMsg,
        requireRefresh: true,
      );
    }
    for (final exc in d.exceptions.where((e) => !e.blocking)) {
      final acked = _warningAcks.any(
        (a) =>
            a.exceptionId == exc.exceptionId &&
            a.policyVersion == d.policyVersion &&
            a.snapshotDigest == d.readinessSnapshotDigest &&
            a.authorId.trim().isNotEmpty &&
            a.reason.trim().isNotEmpty,
      );
      if (!acked) {
        return const McConsentValidationResult.reject(
          code: 'aifina.ledger.acknowledgement_mismatch',
          message: kMcUnackedWarningMsg,
        );
      }
    }
    return const McConsentValidationResult.ok();
  }

  Future<void> confirmAndSubmit(
    MonthCloseConsentDataSource? source, {
    required String intentKey,
    String? auditReason,
  }) async {
    final check = validateBeforeSubmit();
    if (!check.ok) {
      _refreshRequired = check.requireRefresh;
      _errorCode = check.code;
      _errorMessage = check.message;
      _attempt = McConsentAttempt(
        intentKey: intentKey,
        status: check.code == 'aifina.contract.incompatible_version'
            ? McAttemptStatus.readOnlyClient
            : (check.code == 'aifina.auth.permission_denied'
                  ? McAttemptStatus.forbidden
                  : McAttemptStatus.rejected),
        errorCode: check.code,
        note: check.message,
        refreshRequired: check.requireRefresh,
      );
      notifyListeners();
      return;
    }
    if (source == null || _draft == null) return;
    final body = _draft!.toCloseConfirmationV2Wire(
      intentKey: intentKey,
      warningAcknowledgements: _warningAcks,
      auditReason: auditReason,
    );
    await _dispatchBody(source, intentKey: intentKey, body: body, priorSendCount: 0);
  }

  Future<void> retryPendingWithSameKey(MonthCloseConsentDataSource? source) async {
    final current = _attempt;
    if (source == null || current == null || current.frozenBody == null) return;
    await _dispatchBody(
      source,
      intentKey: current.intentKey,
      body: current.frozenBody!,
      priorSendCount: current.sendCount,
    );
  }

  Future<void> _dispatchBody(
    MonthCloseConsentDataSource source, {
    required String intentKey,
    required Map<String, Object?> body,
    required int priorSendCount,
  }) async {
    final epoch = _epoch;
    final nextSend = priorSendCount + 1;
    _submitting = true;
    _errorCode = '';
    _errorMessage = '';
    _attempt = McConsentAttempt(
      intentKey: intentKey,
      status: McAttemptStatus.submitting,
      sendCount: nextSend,
      frozenBody: body,
    );
    notifyListeners();
    try {
      final res = await source.submitCloseConsent(
        orgId: _orgId,
        intentKey: intentKey,
        clientVersion: _clientVersion,
        body: body,
      );
      if (epoch != _epoch) return;
      _submitting = false;
      _attempt = McConsentAttempt(
        intentKey: intentKey,
        status: res.status,
        sendCount: nextSend,
        receiptId: res.receiptId,
        closeRunId: res.closeRunId,
        supersededRunId: res.supersededRunId,
        idempotencyReplayed: res.idempotencyReplayed,
        effects: res.effects,
        errorCode: res.errorCode,
        note: res.note,
        originConfirmed: res.originConfirmed,
        refreshRequired: res.refreshRequired,
        frozenBody: body,
      );
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _submitting = false;
      if (e is ProblemDetails && e.status == 426) {
        _attempt = McConsentAttempt(
          intentKey: intentKey,
          status: McAttemptStatus.readOnlyClient,
          sendCount: nextSend,
          errorCode: _safeCode(e),
          note: kMcReadOnlyClientMsg,
          frozenBody: body,
        );
      } else if (e is ProblemDetails && e.code == 'aifina.ledger.close_intake_disabled') {
        _attempt = McConsentAttempt(
          intentKey: intentKey,
          status: McAttemptStatus.writeDisabled,
          sendCount: nextSend,
          errorCode: e.code,
          note: kMcWriteDisabledMsg,
          frozenBody: body,
        );
      } else if (_isAuthProblem(e)) {
        _attempt = McConsentAttempt(
          intentKey: intentKey,
          status: McAttemptStatus.forbidden,
          sendCount: nextSend,
          errorCode: _safeCode(e),
          note: kMcConsentForbiddenMsg,
        );
        clearOnRevocation(code: _safeCode(e));
        return;
      } else if (_isUnknownOutcome(e)) {
        _attempt = McConsentAttempt(
          intentKey: intentKey,
          status: McAttemptStatus.unknownOutcome,
          sendCount: nextSend,
          errorCode: _safeCode(e),
          note: 'Ответ прерван. Повторите с тем же ключом или проверьте квитанцию.',
          frozenBody: body,
        );
      } else {
        _attempt = McConsentAttempt(
          intentKey: intentKey,
          status: McAttemptStatus.rejected,
          sendCount: nextSend,
          errorCode: _safeCode(e),
          note: e is ProblemDetails && e.detail.isNotEmpty
              ? e.detail
              : 'Запрос закрытия отклонён ядром.',
          refreshRequired: e is ProblemDetails && e.status == 409,
          frozenBody: body,
        );
        _refreshRequired = e is ProblemDetails && e.status == 409;
      }
      notifyListeners();
    }
  }

  Future<void> reconcileByReceiptKey(
    MonthCloseConsentDataSource? source, {
    String? overrideIntentKey,
  }) async {
    final key = (overrideIntentKey ?? _attempt?.intentKey ?? '').trim();
    if (source == null || key.isEmpty) return;
    final epoch = _epoch;
    final prevSend = _attempt?.sendCount ?? 0;
    final prevBody = _attempt?.frozenBody;
    try {
      final res = await source.lookupAttemptReceipt(
        orgId: _orgId,
        intentKey: key,
        clientVersion: _clientVersion,
      );
      if (epoch != _epoch) return;
      _attempt = McConsentAttempt(
        intentKey: key,
        status: res.status,
        sendCount: prevSend,
        receiptId: res.receiptId,
        closeRunId: res.closeRunId,
        supersededRunId: res.supersededRunId,
        idempotencyReplayed: res.idempotencyReplayed,
        effects: res.effects,
        errorCode: res.errorCode,
        note: res.note,
        originConfirmed: res.originConfirmed,
        refreshRequired: res.refreshRequired,
        frozenBody: prevBody,
      );
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (e is ProblemDetails && e.status == 426) {
        _attempt = McConsentAttempt(
          intentKey: key,
          status: McAttemptStatus.readOnlyClient,
          sendCount: prevSend,
          errorCode: _safeCode(e),
          note: kMcReadOnlyClientMsg,
          frozenBody: prevBody,
        );
        notifyListeners();
      } else if (_isAuthProblem(e)) {
        clearOnRevocation(code: _safeCode(e));
      } else {
        _errorCode = _safeCode(e);
        _errorMessage = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось сверить квитанцию по ключу $key.';
        notifyListeners();
      }
    }
  }

  Future<void> loadRunHistory(
    MonthCloseConsentDataSource? source, {
    String? closeRunId,
  }) async {
    if (source == null || !capabilities.canReadHistory) return;
    final epoch = _epoch;
    _historyMissingId = '';
    _errorCode = '';
    _errorMessage = '';
    try {
      final loaded = await source.loadRunHistory(
        orgId: _orgId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
        closeRunId: closeRunId,
      );
      if (epoch != _epoch) return;
      if (closeRunId != null && closeRunId.isNotEmpty) {
        final match = loaded.where((r) => r.id == closeRunId).firstOrNull;
        if (match == null) {
          _selectedRun = null;
          _historyMissingId = closeRunId;
          _errorCode = 'aifina.ledger.close_run_not_found';
          _errorMessage = kMcMissingRunMsg;
        } else {
          _selectedRun = match;
        }
      } else {
        _runs = loaded;
        if (_selectedRun != null && !loaded.any((r) => r.id == _selectedRun!.id)) {
          _selectedRun = null;
        }
      }
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (e is ProblemDetails && e.status == 404 && closeRunId != null && closeRunId.isNotEmpty) {
        _selectedRun = null;
        _historyMissingId = closeRunId;
        _errorCode = 'aifina.ledger.close_run_not_found';
        _errorMessage = kMcMissingRunMsg;
        notifyListeners();
      } else if (_isAuthProblem(e)) {
        clearOnRevocation(code: _safeCode(e));
      } else {
        _errorCode = _safeCode(e);
        _errorMessage = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось загрузить историю запусков.';
        notifyListeners();
      }
    }
  }
}
