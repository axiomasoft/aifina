/// Controller and wire models for late-document `D1` decisions and `M1/M2` comparison (`J13a`).
///
/// Mirrors live Rust contracts:
/// - `crates/aifina-ledger/src/domain/periods/late_date_decision.rs` (`D1`, `LateDateResolution`,
///   `LateDocumentComparisonView`, `group_confirmed == false` invariant)
/// - `crates/aifina-ledger/src/domain/periods/late_posting_receipt.rs` (`LateDocumentPostingByDecisionReceipt`)
/// - `crates/aifina-ledger/src/domain/periods/period_lock_state_machine.rs` (`HardClosed`,
///   `BfoApprovedSealed`, two-actor reopen)
///
/// Zero `double`/`num` for money (strict `BigInt` + decimal string wire objects).
library;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'month_close_consent_controller.dart';

const String kMcLateDateSchemaV2 = '2';
const String kMcLateDateCmd = 'ledger.period.decide_late_date';
const String kMcLatePostCmd = 'ledger.period.post_late_document_v2';
const String kMcRecloseCmd = 'ledger.month_close.run';

const String kMcSealedBfoMsg =
    'Утверждённая отчётность (BfoApprovedSealed) исключает открытие периода и правку декабрём.';
const String kMcHardClosedMsg =
    'Жёстко закрытый период (HardClosed) не обходится решением D1.';
const String kMcSameActorReopenMsg =
    'Для открытия периода требуется второй независимый участник.';
const String kMcStaleEpochMsg =
    'Устаревшая эпоха периода: обновите состояние перед открытием или решением D1.';
const String kMcSeparatePostKeyMsg =
    'Ключ проведения P1 должен отличаться от ключа решения D1.';
const String kMcDecisionRequiredMsg =
    'Сначала запишите отдельное решение D1 (groupConfirmed=false).';
const String kMcSourceRevokedMsg =
    'Доступ к источнику отозван. Детали скрыты; после восстановления сверьте квитанцию без повторного запуска.';
const String kMcDecisionForbiddenMsg =
    'Недостаточно прав для этого действия.';
const String kMcNoSilentRedirectMsg =
    'Перенос даты в январь оставляет декабрь неизменным; молчаливый перенос запрещён.';

enum McPeriodLockState { open, softClosed, hardClosed, bfoApprovedSealed }

enum McLateDateResolution {
  admitOriginalPeriod,
  redirectOpenPeriod,
  requireReopen,
  rejectToMethodologist;

  /// Canonical Rust `#[serde(rename_all = "snake_case")]` wire value for `LateDateResolution`.
  String toWireValue() => switch (this) {
    admitOriginalPeriod => 'admit_original_period',
    redirectOpenPeriod => 'redirect_open_period',
    requireReopen => 'require_reopen',
    rejectToMethodologist => 'reject_to_methodologist',
  };

  /// Parses a canonical `snake_case` wire value emitted by Rust `LateDateResolution`.
  static McLateDateResolution fromWireValue(String raw) => switch (raw) {
    'admit_original_period' => admitOriginalPeriod,
    'redirect_open_period' => redirectOpenPeriod,
    'require_reopen' => requireReopen,
    'reject_to_methodologist' => rejectToMethodologist,
    _ => throw FormatException('Unknown LateDateResolution wire value: $raw'),
  };
}

enum McStepKind { decisionD1, postPart, recloseC2, reopenPeriod }

enum McStepStatus {
  idle,
  submitting,
  committed,
  unknownOutcome,
  rejected,
  readOnlyClient,
  forbidden,
}

final class McDecisionPermissions {
  const McDecisionPermissions({
    required this.canReadSource,
    required this.canDecideDate,
    required this.canPostLateDoc,
    required this.canReopenPeriod,
    required this.canRerunClose,
    required this.readOnlyClient,
  });

  final bool canReadSource;
  final bool canDecideDate;
  final bool canPostLateDoc;
  final bool canReopenPeriod;
  final bool canRerunClose;
  final bool readOnlyClient;

  static McDecisionPermissions resolve({
    required String role,
    required String clientVersion,
    required bool canDecideDate,
    required bool canPostLateDoc,
    required bool canReopenPeriod,
    required bool canRerunClose,
  }) {
    final ver = clientVersion.trim();
    final rw = ver == '1' || ver == '1.0';
    final ro = ver == '0.9';
    final canRead = (rw || ro) && (role == 'chief_accountant' || role == 'cfo');
    return McDecisionPermissions(
      canReadSource: canRead,
      canDecideDate: rw && canDecideDate,
      canPostLateDoc: rw && canPostLateDoc,
      canReopenPeriod: rw && canReopenPeriod,
      canRerunClose: rw && canRerunClose,
      readOnlyClient: ro || !rw,
    );
  }
}

final class McLateDateOption {
  const McLateDateOption({
    required this.date,
    required this.period,
    required this.resolution,
    required this.label,
    required this.allowed,
    this.refusalReason = '',
  });

  final String date;
  final String period;
  final McLateDateResolution resolution;
  final String label;
  final bool allowed;
  final String refusalReason;
}

final class McDeferredComparison {
  const McDeferredComparison({
    required this.localVersion,
    required this.confirmedVersion,
    required this.allowedNextAction,
    this.stornoCreated = false,
  });

  final String localVersion;
  final String confirmedVersion;
  final String allowedNextAction;
  final bool stornoCreated;
}

final class McLatePartDetail {
  const McLatePartDetail({
    required this.orgId,
    required this.bookCode,
    required this.documentId,
    required this.externalPartKey,
    required this.economicDate,
    required this.receivedOn,
    required this.documentVersion,
    required this.amount,
    required this.periodState,
    required this.periodEpoch,
    required this.policyVersion,
    required this.options,
    this.refusalReason = '',
    this.deferredComparison,
    this.acquiringReconciled = true,
  });

  final String orgId;
  final String bookCode;
  final String documentId;
  final String externalPartKey;
  final String economicDate;
  final String receivedOn;
  final String documentVersion;
  final McMoneyMinor amount;
  final McPeriodLockState periodState;
  final int periodEpoch;
  final String policyVersion;
  final List<McLateDateOption> options;
  final String refusalReason;
  final McDeferredComparison? deferredComparison;
  final bool acquiringReconciled;
}

final class McDateDecisionReceipt {
  const McDateDecisionReceipt({
    required this.decisionId,
    required this.intentKey,
    required this.selectedDate,
    required this.targetPeriod,
    required this.policyVersion,
    required this.reason,
    required this.resolution,
    required this.decisionDigest,
    required this.groupConfirmed,
    this.postingGroupId,
    this.replayed = false,
  });

  final String decisionId;
  final String intentKey;
  final String selectedDate;
  final String targetPeriod;
  final String policyVersion;
  final String reason;
  final McLateDateResolution resolution;
  final String decisionDigest;
  final bool groupConfirmed;
  final String? postingGroupId;
  final bool replayed;
}

final class McLatePostingReceipt {
  const McLatePostingReceipt({
    required this.postingIntentKey,
    required this.decisionId,
    required this.entryId,
    required this.postingGroupId,
    required this.occurredOn,
    required this.targetPeriod,
    required this.netAmount,
    this.replayed = false,
  });

  final String postingIntentKey;
  final String decisionId;
  final String entryId;
  final String postingGroupId;
  final String occurredOn;
  final String targetPeriod;
  final McMoneyMinor netAmount;
  final bool replayed;
}

final class McRunComparison {
  const McRunComparison({
    this.orgId = '',
    required this.m1RunId,
    required this.m2RunId,
    required this.m1Revenue,
    required this.m2Revenue,
    this.budgetVersion,
    this.budgetPlan,
    this.m1Actual,
    this.m2Actual,
    this.m1BudgetVariance,
    this.m2BudgetVariance,
    this.bankLineSecondSale,
    required this.linkedPartKey,
    required this.linkedDecisionId,
    required this.diffAuthor,
    required this.effectiveDate,
    required this.activeRunId,
    required this.m1ReversalCount,
    required this.sourceSaleReversed,
    this.m1Status = 'SUPERSEDED',
    this.m2Status = 'COMPLETED',
    this.replayed = false,
  });

  final String orgId;
  final String m1RunId;
  final String m2RunId;
  final McMoneyMinor m1Revenue;
  final McMoneyMinor m2Revenue;
  final String? budgetVersion;
  final McMoneyMinor? budgetPlan;
  final McMoneyMinor? m1Actual;
  final McMoneyMinor? m2Actual;
  final McMoneyMinor? m1BudgetVariance;
  final McMoneyMinor? m2BudgetVariance;
  final bool? bankLineSecondSale;
  final String linkedPartKey;
  final String linkedDecisionId;
  final String diffAuthor;
  final String effectiveDate;
  final String activeRunId;
  final int m1ReversalCount;
  final bool sourceSaleReversed;
  final String m1Status;
  final String m2Status;
  final bool replayed;

  /// Exact `BigInt` difference `M2 - M1` (zero float).
  McMoneyMinor deltaRevenue() => McMoneyMinor(
    currency: m1Revenue.currency,
    minor: (m2Revenue.toBigInt() - m1Revenue.toBigInt()).toString(),
  );
}

final class McStepAttempt {
  const McStepAttempt({
    required this.step,
    required this.intentKey,
    required this.status,
    this.sendCount = 0,
    this.receiptId = '',
    this.effects = 0,
    this.replayed = false,
    this.errorCode = '',
    this.note = '',
    this.frozenBody,
    this.decision,
    this.posting,
    this.comparison,
  });

  final McStepKind step;
  final String intentKey;
  final McStepStatus status;
  final int sendCount;
  final String receiptId;
  final int effects;
  final bool replayed;
  final String errorCode;
  final String note;
  final Map<String, Object?>? frozenBody;
  final McDateDecisionReceipt? decision;
  final McLatePostingReceipt? posting;
  final McRunComparison? comparison;
}

abstract interface class MonthCloseDecisionDataSource {
  Future<McLatePartDetail> loadLatePart({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String sourceRunId,
    required String externalPartKey,
  });

  Future<McDateDecisionReceipt> recordDateDecision({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  });

  Future<McLatePostingReceipt> postLatePartByDecision({
    required String orgId,
    required String postingIntentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  });

  Future<McRunComparison> triggerRecloseC2({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required String predecessorRunId,
    required Map<String, Object?> body,
  });

  Future<McStepAttempt> lookupStepReceipt({
    required String orgId,
    required String intentKey,
    required String commandKey,
    required String clientVersion,
  });
}

/// Host-side controller owned by `_AfDualPersonaShellState` (survives layout resize / narrow Back).
final class MonthCloseDecisionController extends ChangeNotifier {
  int _epoch = 0;
  String _orgId = '';
  String _actorId = '';
  String _role = '';
  String _permissionsVersion = '';
  String _bookCode = 'RSBU';
  String _postingPeriod = '2026-12';
  String _clientVersion = kMcClientVersion;
  bool _canDecideFlag = true;
  bool _canPostFlag = true;
  bool _canReopenFlag = false;
  bool _canRerunFlag = true;

  McLatePartDetail? _latePart;
  McLateDateOption? _selectedOption;
  McDateDecisionReceipt? _decision;
  McLatePostingReceipt? _posting;
  McRunComparison? _comparison;
  final Map<McStepKind, McStepAttempt> _attempts = <McStepKind, McStepAttempt>{};
  String _activeRunId = 'mcr_m1';
  String _decemberStateLabel = 'SOFT_CLOSED';
  bool _sourceRevoked = false;
  String _errorCode = '';
  String _errorMessage = '';

  McLatePartDetail? get latePart => _latePart;
  McLateDateOption? get selectedOption => _selectedOption;
  McDateDecisionReceipt? get decision => _decision;
  McLatePostingReceipt? get posting => _posting;
  McRunComparison? get comparison => _comparison;
  String get activeRunId => _activeRunId;
  String get decemberStateLabel => _decemberStateLabel;
  bool get sourceRevoked => _sourceRevoked;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get clientVersion => _clientVersion;
  McStepAttempt? attemptFor(McStepKind step) => _attempts[step];

  McDecisionPermissions get permissions => McDecisionPermissions.resolve(
    role: _role,
    clientVersion: _clientVersion,
    canDecideDate: _canDecideFlag,
    canPostLateDoc: _canPostFlag,
    canReopenPeriod: _canReopenFlag,
    canRerunClose: _canRerunFlag,
  );

  void bindContext({
    required String orgId,
    required String actorId,
    required String role,
    required String permissionsVersion,
    required String bookCode,
    required String postingPeriod,
    String clientVersion = kMcClientVersion,
    bool canDecideDate = true,
    bool canPostLateDoc = true,
    bool canReopenPeriod = false,
    bool canRerunClose = true,
  }) {
    final changed =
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
    _canDecideFlag = canDecideDate;
    _canPostFlag = canPostLateDoc;
    _canReopenFlag = canReopenPeriod;
    _canRerunFlag = canRerunClose;
    if (changed) _clearAll();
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
    _latePart = null;
    _selectedOption = null;
    _decision = null;
    _posting = null;
    _comparison = null;
    _attempts.clear();
    _activeRunId = 'mcr_m1';
    _decemberStateLabel = 'SOFT_CLOSED';
    _sourceRevoked = false;
    _errorCode = '';
    _errorMessage = '';
  }

  /// Hides sensitive source, receipts, and comparison details on 403 revocation while preserving intent keys.
  void revokeSourceAccess({String code = 'aifina.auth.permission_denied'}) {
    _epoch++;
    _sourceRevoked = true;
    _latePart = null;
    _selectedOption = null;
    _decision = null;
    _posting = null;
    _comparison = null;
    _errorCode = code;
    _errorMessage = kMcSourceRevokedMsg;
    notifyListeners();
  }

  void restoreSourceAccess() {
    _sourceRevoked = false;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();
  }

  void selectOption(McLateDateOption option) {
    _selectedOption = option;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();
  }

  Future<void> loadLatePart(
    MonthCloseDecisionDataSource? source, {
    required String sourceRunId,
    required String externalPartKey,
  }) async {
    if (source == null || !permissions.canReadSource) {
      revokeSourceAccess();
      return;
    }
    final epoch = _epoch;
    _errorCode = '';
    _errorMessage = '';
    try {
      final loaded = await source.loadLatePart(
        orgId: _orgId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
        sourceRunId: sourceRunId,
        externalPartKey: externalPartKey,
      );
      if (epoch != _epoch) return;
      if (loaded.orgId != _orgId) {
        revokeSourceAccess(code: 'aifina.auth.permission_denied');
        return;
      }
      _sourceRevoked = false;
      _latePart = loaded;
      _selectedOption = loaded.options.firstOrNull;
      _decemberStateLabel = loaded.periodState.name;
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
        revokeSourceAccess(code: e.code);
      } else {
        _errorCode = e is ProblemDetails ? e.code : '';
        _errorMessage = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось загрузить позднюю часть.';
        notifyListeners();
      }
    }
  }

  /// Validates two-actor reopen rules mirroring `PeriodLockStateMachine` (`Z163`).
  bool validateReopen({
    required McPeriodLockState currentState,
    required int currentEpoch,
    required int expectedEpoch,
    required String requesterActorId,
    required String approverActorId,
  }) {
    if (currentState == McPeriodLockState.bfoApprovedSealed) {
      _errorCode = 'aifina.ledger.sealed_bfo_immutable';
      _errorMessage = kMcSealedBfoMsg;
      notifyListeners();
      return false;
    }
    if (requesterActorId == approverActorId || approverActorId.trim().isEmpty) {
      _errorCode = 'aifina.ledger.invalid_period_transition';
      _errorMessage = kMcSameActorReopenMsg;
      notifyListeners();
      return false;
    }
    if (currentEpoch < 1 || currentEpoch != expectedEpoch) {
      _errorCode = 'aifina.ledger.invalid_period_transition';
      _errorMessage = kMcStaleEpochMsg;
      notifyListeners();
      return false;
    }
    _decemberStateLabel = McPeriodLockState.softClosed.name;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();
    return true;
  }

  Future<void> recordDecisionD1(
    MonthCloseDecisionDataSource? source, {
    required String intentKey,
    required String reason,
  }) async {
    final part = _latePart;
    final option = _selectedOption;
    if (permissions.readOnlyClient) {
      _attempts[McStepKind.decisionD1] = McStepAttempt(
        step: McStepKind.decisionD1,
        intentKey: intentKey,
        status: McStepStatus.readOnlyClient,
        note: kMcReadOnlyClientMsg,
      );
      notifyListeners();
      return;
    }
    if (!permissions.canDecideDate) {
      _errorCode = 'aifina.auth.permission_denied';
      _errorMessage = kMcDecisionForbiddenMsg;
      notifyListeners();
      return;
    }
    if (part == null || option == null || reason.trim().isEmpty) {
      _errorCode = 'aifina.validation.invalid_payload';
      _errorMessage = 'Выберите дату и укажите причину решения D1.';
      notifyListeners();
      return;
    }
    if (part.periodState == McPeriodLockState.bfoApprovedSealed &&
        option.resolution != McLateDateResolution.redirectOpenPeriod) {
      _errorCode = 'aifina.ledger.sealed_bfo_immutable';
      _errorMessage = kMcSealedBfoMsg;
      notifyListeners();
      return;
    }
    if (part.periodState == McPeriodLockState.hardClosed &&
        option.resolution == McLateDateResolution.admitOriginalPeriod) {
      _errorCode = 'aifina.ledger.period_closed';
      _errorMessage = kMcHardClosedMsg;
      notifyListeners();
      return;
    }
    if (source == null) return;
    final body = <String, Object?>{
      'schemaVersion': kMcLateDateSchemaV2,
      'intentKey': intentKey,
      'orgId': _orgId,
      'actorId': _actorId,
      'bookCode': _bookCode,
      'documentId': part.documentId,
      'externalPartKey': part.externalPartKey,
      'economicDate': part.economicDate,
      'receivedOn': part.receivedOn,
      'selectedDate': option.date,
      'policyVersion': part.policyVersion,
      'reason': reason.trim(),
      'expectedPeriodEpoch': part.periodEpoch,
      'expectedDocumentVersion': part.documentVersion,
      'amount': part.amount.toWireJson(),
      'resolution': option.resolution.toWireValue(),
    };
    await _runD1(source, intentKey: intentKey, body: body, priorSend: 0);
  }

  Future<void> retryDecisionD1(MonthCloseDecisionDataSource? source) async {
    final prev = _attempts[McStepKind.decisionD1];
    if (source == null || prev == null || prev.frozenBody == null) return;
    await _runD1(source, intentKey: prev.intentKey, body: prev.frozenBody!, priorSend: prev.sendCount);
  }

  Future<void> _runD1(
    MonthCloseDecisionDataSource source, {
    required String intentKey,
    required Map<String, Object?> body,
    required int priorSend,
  }) async {
    final epoch = _epoch;
    final sendCount = priorSend + 1;
    _errorCode = '';
    _errorMessage = '';
    _attempts[McStepKind.decisionD1] = McStepAttempt(
      step: McStepKind.decisionD1,
      intentKey: intentKey,
      status: McStepStatus.submitting,
      sendCount: sendCount,
      frozenBody: body,
    );
    notifyListeners();
    try {
      final receipt = await source.recordDateDecision(
        orgId: _orgId,
        intentKey: intentKey,
        clientVersion: _clientVersion,
        body: body,
      );
      if (epoch != _epoch) return;
      if (receipt.groupConfirmed || receipt.postingGroupId != null) {
        _errorCode = 'aifina.ledger.date_decision_must_not_confirm_group';
        _errorMessage = 'Решение D1 не может само подтверждать группу проводок.';
        _attempts[McStepKind.decisionD1] = McStepAttempt(
          step: McStepKind.decisionD1,
          intentKey: intentKey,
          status: McStepStatus.rejected,
          sendCount: sendCount,
          errorCode: _errorCode,
          note: _errorMessage,
          frozenBody: body,
        );
        notifyListeners();
        return;
      }
      _decision = receipt;
      _attempts[McStepKind.decisionD1] = McStepAttempt(
        step: McStepKind.decisionD1,
        intentKey: intentKey,
        status: McStepStatus.committed,
        sendCount: sendCount,
        receiptId: receipt.decisionId,
        effects: receipt.replayed ? 0 : 1,
        replayed: receipt.replayed,
        note: receipt.resolution == McLateDateResolution.redirectOpenPeriod
            ? kMcNoSilentRedirectMsg
            : 'D1 записано без проведения группы проводок.',
        frozenBody: body,
      );
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _handleStepFailure(McStepKind.decisionD1, intentKey, body, sendCount, e);
    }
  }

  Future<void> postLatePartByDecision(
    MonthCloseDecisionDataSource? source, {
    required String postingIntentKey,
    required String reason,
  }) async {
    final d = _decision;
    final p = _latePart;
    if (d == null || p == null) {
      _errorCode = 'aifina.ledger.late_date_decision_required';
      _errorMessage = kMcDecisionRequiredMsg;
      notifyListeners();
      return;
    }
    if (postingIntentKey.trim().isEmpty || postingIntentKey == d.intentKey) {
      _errorCode = 'aifina.ledger.separate_posting_key_required';
      _errorMessage = kMcSeparatePostKeyMsg;
      notifyListeners();
      return;
    }
    if (!permissions.canPostLateDoc) {
      _errorCode = 'aifina.auth.permission_denied';
      _errorMessage = kMcDecisionForbiddenMsg;
      notifyListeners();
      return;
    }
    if (source == null) return;
    final body = <String, Object?>{
      'schemaVersion': kMcLateDateSchemaV2,
      'postingIntentKey': postingIntentKey,
      'orgId': _orgId,
      'actorId': _actorId,
      'bookCode': _bookCode,
      'documentId': p.documentId,
      'externalPartKey': p.externalPartKey,
      'decisionId': d.decisionId,
      'expectedDecisionDigest': d.decisionDigest,
      'expectedPolicyVersion': p.policyVersion,
      'expectedPeriodEpoch': p.periodEpoch,
      'expectedDocumentVersion': p.documentVersion,
      'amount': p.amount.toWireJson(),
      'reason': reason.trim(),
      'recheckToken': 'recheck-$postingIntentKey',
    };
    await _runPostPart(
      source,
      postingIntentKey: postingIntentKey,
      body: body,
      priorSend: 0,
    );
  }

  Future<void> retryPostLatePart(MonthCloseDecisionDataSource? source) async {
    final prev = _attempts[McStepKind.postPart];
    if (source == null || prev == null || prev.frozenBody == null) return;
    if (permissions.readOnlyClient) {
      _attempts[McStepKind.postPart] = McStepAttempt(
        step: McStepKind.postPart,
        intentKey: prev.intentKey,
        status: McStepStatus.readOnlyClient,
        sendCount: prev.sendCount,
        note: kMcReadOnlyClientMsg,
        frozenBody: prev.frozenBody,
      );
      notifyListeners();
      return;
    }
    if (!permissions.canPostLateDoc) {
      _errorCode = 'aifina.auth.permission_denied';
      _errorMessage = kMcDecisionForbiddenMsg;
      notifyListeners();
      return;
    }
    await _runPostPart(
      source,
      postingIntentKey: prev.intentKey,
      body: prev.frozenBody!,
      priorSend: prev.sendCount,
    );
  }

  Future<void> _runPostPart(
    MonthCloseDecisionDataSource source, {
    required String postingIntentKey,
    required Map<String, Object?> body,
    required int priorSend,
  }) async {
    final epoch = _epoch;
    final sendCount = priorSend + 1;
    _errorCode = '';
    _errorMessage = '';
    _attempts[McStepKind.postPart] = McStepAttempt(
      step: McStepKind.postPart,
      intentKey: postingIntentKey,
      status: McStepStatus.submitting,
      sendCount: sendCount,
      frozenBody: body,
    );
    notifyListeners();
    try {
      final receipt = await source.postLatePartByDecision(
        orgId: _orgId,
        postingIntentKey: postingIntentKey,
        clientVersion: _clientVersion,
        body: body,
      );
      if (epoch != _epoch) return;
      _posting = receipt;
      _attempts[McStepKind.postPart] = McStepAttempt(
        step: McStepKind.postPart,
        intentKey: postingIntentKey,
        status: McStepStatus.committed,
        sendCount: sendCount,
        receiptId: receipt.postingGroupId,
        effects: receipt.replayed ? 0 : 1,
        replayed: receipt.replayed,
        note: 'Группа S проведена один раз; M1 остаётся прежней до C2.',
        frozenBody: body,
      );
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _handleStepFailure(McStepKind.postPart, postingIntentKey, body, sendCount, e);
    }
  }

  Future<void> recalculateC2(
    MonthCloseDecisionDataSource? source, {
    required String intentKey,
    required String expectedPredecessorRunId,
    required Map<String, Object?> body,
  }) async {
    if (permissions.readOnlyClient) {
      _attempts[McStepKind.recloseC2] = McStepAttempt(
        step: McStepKind.recloseC2,
        intentKey: intentKey,
        status: McStepStatus.readOnlyClient,
        note: kMcReadOnlyClientMsg,
      );
      notifyListeners();
      return;
    }
    if (!permissions.canRerunClose) {
      _errorCode = 'aifina.auth.permission_denied';
      _errorMessage = kMcDecisionForbiddenMsg;
      notifyListeners();
      return;
    }
    if (expectedPredecessorRunId != _activeRunId) {
      _errorCode = 'aifina.ledger.predecessor_mismatch';
      _errorMessage = kMcPredecessorDriftMsg;
      notifyListeners();
      return;
    }
    if (source == null) return;
    await _runC2(source, intentKey: intentKey, predecessor: expectedPredecessorRunId, body: body, priorSend: 0);
  }

  Future<void> retryRecloseC2(MonthCloseDecisionDataSource? source) async {
    final prev = _attempts[McStepKind.recloseC2];
    if (source == null || prev == null || prev.frozenBody == null) return;
    await _runC2(
      source,
      intentKey: prev.intentKey,
      predecessor: (prev.frozenBody!['expectedPredecessorRunId'] as String?) ?? _activeRunId,
      body: prev.frozenBody!,
      priorSend: prev.sendCount,
    );
  }

  Future<void> _runC2(
    MonthCloseDecisionDataSource source, {
    required String intentKey,
    required String predecessor,
    required Map<String, Object?> body,
    required int priorSend,
  }) async {
    final epoch = _epoch;
    final sendCount = priorSend + 1;
    _errorCode = '';
    _errorMessage = '';
    _attempts[McStepKind.recloseC2] = McStepAttempt(
      step: McStepKind.recloseC2,
      intentKey: intentKey,
      status: McStepStatus.submitting,
      sendCount: sendCount,
      frozenBody: body,
    );
    notifyListeners();
    try {
      final cmp = await source.triggerRecloseC2(
        orgId: _orgId,
        intentKey: intentKey,
        clientVersion: _clientVersion,
        predecessorRunId: predecessor,
        body: body,
      );
      if (epoch != _epoch) return;
      if (_orgId.isNotEmpty && cmp.orgId.isNotEmpty && cmp.orgId != _orgId) {
        revokeSourceAccess(code: 'aifina.auth.permission_denied');
        return;
      }
      _comparison = cmp;
      _activeRunId = cmp.activeRunId;
      _attempts[McStepKind.recloseC2] = McStepAttempt(
        step: McStepKind.recloseC2,
        intentKey: intentKey,
        status: McStepStatus.committed,
        sendCount: sendCount,
        receiptId: cmp.m2RunId,
        effects: cmp.replayed ? 0 : 1,
        replayed: cmp.replayed,
        note: 'M2 активна; заменённые записи M1 сторнированы 1-к-1.',
        frozenBody: body,
      );
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _handleStepFailure(McStepKind.recloseC2, intentKey, body, sendCount, e);
    }
  }

  Future<void> reconcileStepReceipt(
    MonthCloseDecisionDataSource? source, {
    required McStepKind step,
    required String commandKey,
    String? overrideIntentKey,
  }) async {
    final key = (overrideIntentKey ?? _attempts[step]?.intentKey ?? '').trim();
    if (source == null || key.isEmpty) return;
    final epoch = _epoch;
    try {
      final res = await source.lookupStepReceipt(
        orgId: _orgId,
        intentKey: key,
        commandKey: commandKey,
        clientVersion: _clientVersion,
      );
      if (epoch != _epoch) return;
      final resCmp = res.comparison;
      if (_orgId.isNotEmpty &&
          resCmp != null &&
          resCmp.orgId.isNotEmpty &&
          resCmp.orgId != _orgId) {
        revokeSourceAccess(code: 'aifina.auth.permission_denied');
        return;
      }
      if (res.status == McStepStatus.committed ||
          res.decision != null ||
          res.posting != null ||
          resCmp != null) {
        _sourceRevoked = false;
        _errorCode = '';
        _errorMessage = '';
      }
      _attempts[step] = McStepAttempt(
        step: step,
        intentKey: key,
        status: res.status,
        sendCount: _attempts[step]?.sendCount ?? 0,
        receiptId: res.receiptId,
        effects: res.effects,
        replayed: res.replayed,
        errorCode: res.errorCode,
        note: res.note,
        frozenBody: _attempts[step]?.frozenBody,
        decision: res.decision,
        posting: res.posting,
        comparison: resCmp,
      );
      if (res.decision != null) _decision = res.decision;
      if (res.posting != null) _posting = res.posting;
      if (resCmp != null) {
        _comparison = resCmp;
        _activeRunId = resCmp.activeRunId;
      }
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
        revokeSourceAccess(code: e.code);
      } else {
        _errorCode = e is ProblemDetails ? e.code : '';
        _errorMessage = 'Не удалось сверить квитанцию по ключу $key.';
        notifyListeners();
      }
    }
  }

  void _handleStepFailure(
    McStepKind step,
    String intentKey,
    Map<String, Object?> body,
    int sendCount,
    Object e,
  ) {
    if (e is ProblemDetails && e.status == 426) {
      _attempts[step] = McStepAttempt(
        step: step,
        intentKey: intentKey,
        status: McStepStatus.readOnlyClient,
        sendCount: sendCount,
        errorCode: e.code,
        note: kMcReadOnlyClientMsg,
        frozenBody: body,
      );
    } else if (e is ProblemDetails && (e.status == 401 || e.status == 403)) {
      _attempts[step] = McStepAttempt(
        step: step,
        intentKey: intentKey,
        status: McStepStatus.forbidden,
        sendCount: sendCount,
        errorCode: e.code,
        note: kMcDecisionForbiddenMsg,
      );
      revokeSourceAccess(code: e.code);
      return;
    } else if (e is ProblemDetails && (e.status == 503 || e.status == 408 || e.retryable)) {
      _attempts[step] = McStepAttempt(
        step: step,
        intentKey: intentKey,
        status: McStepStatus.unknownOutcome,
        sendCount: sendCount,
        errorCode: e.code,
        note: 'Ответ прерван. Повторите шаг с тем же ключом или сверьте квитанцию.',
        frozenBody: body,
      );
    } else {
      _attempts[step] = McStepAttempt(
        step: step,
        intentKey: intentKey,
        status: McStepStatus.rejected,
        sendCount: sendCount,
        errorCode: e is ProblemDetails ? e.code : '',
        note: e is ProblemDetails && e.detail.isNotEmpty ? e.detail : 'Действие отклонено.',
        frozenBody: body,
      );
    }
    notifyListeners();
  }
}
