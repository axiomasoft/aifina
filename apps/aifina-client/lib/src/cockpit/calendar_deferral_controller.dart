/// Thin client state controller & wire DTOs for calendar payment deferral (B50a).
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-treasury/src/calendar_deferral.rs`
/// - `crates/aifina-treasury/src/calendar_deferral_decision.rs`
///
/// Keeps draft, `attemptKey`, and `pendingUnknownOutcome` strictly outside
/// destructible widgets so resize, panel close, and narrow/wide switches preserve state.
/// Zero `double`/`num` for money (`MoneyDto` decimal strings only).
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import '../transport/client_version_compat.dart';

export '../transport/client_version_compat.dart';

final RegExp _kIsoDayRe = RegExp(r'^(\d{4})-(\d{2})-(\d{2})$');

/// Lifecycle state mirroring `aifina_treasury::calendar_deferral::DeferralStatus`.
enum DeferralStatus {
  pendingTreasurer('PENDING_TREASURER', 'Ожидает решения казначея'),
  approved('APPROVED', 'Перенос согласован'),
  rejected('REJECTED', 'Перенос отклонён'),
  unverifiedLink('UNVERIFIED_LINK_DATED_CALC', 'Датированный расчёт без обещания');

  const DeferralStatus(this.wire, this.label);
  final String wire;
  final String label;

  static DeferralStatus parse(Object? raw) => switch (raw?.toString()) {
    'APPROVED' => DeferralStatus.approved,
    'REJECTED' => DeferralStatus.rejected,
    'UNVERIFIED_LINK_DATED_CALC' => DeferralStatus.unverifiedLink,
    _ => DeferralStatus.pendingTreasurer,
  };
}

/// Independent authorization flags mirroring `DeferralPermissions`.
final class DeferralPermissionsDto {
  const DeferralPermissionsDto({
    required this.canViewDay,
    required this.canRequestDeferral,
    required this.canDecideDeferral,
    required this.basisAccessible,
    required this.policyEpoch,
  });

  final bool canViewDay;
  final bool canRequestDeferral;
  final bool canDecideDeferral;
  final bool basisAccessible;
  final int policyEpoch;
}

/// Immutable date revision entry mirroring `DateHistoryEntry`.
final class DeferralDateHistoryEntry {
  const DeferralDateHistoryEntry({
    required this.revision,
    required this.effectiveDay,
    required this.reason,
    required this.actorId,
  });

  factory DeferralDateHistoryEntry.fromJson(PersonaJson json) => DeferralDateHistoryEntry(
    revision: (json['revision'] as int?) ?? 1,
    effectiveDay: (json['effectiveDay'] ?? '').toString(),
    reason: (json['reason'] ?? '').toString(),
    actorId: (json['actorId'] ?? '').toString(),
  );

  final int revision;
  final String effectiveDay;
  final String reason;
  final String actorId;
}

/// Persisted deferral record mirroring `DeferralRecord`.
final class DeferralRecordDto {
  const DeferralRecordDto({
    required this.deferralId,
    required this.attemptKey,
    required this.orgId,
    required this.obligationId,
    required this.originalDay,
    required this.requestedDay,
    required this.effectiveDay,
    required this.revision,
    required this.reason,
    required this.snapshotId,
    required this.requestedRemainder,
    required this.requestedBy,
    required this.status,
    required this.policyEpoch,
    this.decidedBy = '',
    this.decisionReason = '',
    this.dateHistory = const <DeferralDateHistoryEntry>[],
    this.linkConfirmed = true,
    this.isPromise = false,
    this.deferralRegistered = true,
  });

  factory DeferralRecordDto.fromJson(PersonaJson json) {
    final rawHist = json['dateHistory'];
    final history = <DeferralDateHistoryEntry>[];
    if (rawHist is List<Object?>) {
      for (final item in rawHist) {
        if (item is PersonaJson) {
          history.add(DeferralDateHistoryEntry.fromJson(item));
        }
      }
    }
    final status = DeferralStatus.parse(json['status']);
    final linkConfirmed = json['linkConfirmed'] is bool ? json['linkConfirmed'] as bool : true;
    final isPromise = json['isPromise'] is bool ? json['isPromise'] as bool : false;
    final deferralRegistered = json['deferralRegistered'] is bool
        ? json['deferralRegistered'] as bool
        : status != DeferralStatus.unverifiedLink;
    final rawRemainder = json['requestedRemainder'] ?? json['observedRemainder'];
    return DeferralRecordDto(
      deferralId: (json['deferralId'] ?? '').toString(),
      attemptKey: (json['attemptKey'] ?? '').toString(),
      orgId: (json['orgId'] ?? '').toString(),
      obligationId: (json['obligationId'] ?? '').toString(),
      originalDay: (json['originalDay'] ?? json['sourceDay'] ?? '').toString(),
      requestedDay: (json['requestedDay'] ?? '').toString(),
      effectiveDay: (json['effectiveDay'] ?? json['sourceDay'] ?? '').toString(),
      revision: (json['revision'] as int?) ?? 1,
      reason: (json['reason'] ?? '').toString(),
      snapshotId: (json['snapshotId'] ?? json['latestSnapshotId'] ?? '').toString(),
      requestedRemainder: rawRemainder is PersonaJson
          ? MoneyDto.fromJson(rawRemainder)
          : MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': 'RUB'}),
      requestedBy: (json['requestedBy'] ?? '').toString(),
      decidedBy: (json['decidedBy'] ?? '').toString(),
      decisionReason: (json['decisionReason'] ?? '').toString(),
      status: status,
      policyEpoch: (json['policyEpoch'] as int?) ?? 0,
      dateHistory: List<DeferralDateHistoryEntry>.unmodifiable(history),
      linkConfirmed: linkConfirmed,
      isPromise: isPromise,
      deferralRegistered: deferralRegistered,
    );
  }

  final String deferralId;
  final String attemptKey;
  final String orgId;
  final String obligationId;
  final String originalDay;
  final String requestedDay;
  final String effectiveDay;
  final int revision;
  final String reason;
  final String snapshotId;
  final MoneyDto requestedRemainder;
  final String requestedBy;
  final String decidedBy;
  final String decisionReason;
  final DeferralStatus status;
  final int policyEpoch;
  final List<DeferralDateHistoryEntry> dateHistory;
  final bool linkConfirmed;
  final bool isPromise;
  final bool deferralRegistered;
}

/// Dated series summary before/after a deferral decision (`Z125` vs `Z139`).
final class DeferralSeriesSummary {
  const DeferralSeriesSummary({
    required this.snapshotId,
    required this.openingCash,
    required this.firstNegativeDay,
    required this.firstNegativeClosing,
    required this.minDay,
    required this.minClosing,
    this.paidRPreserved,
    this.basisLinkConfirmed = true,
  });

  final String snapshotId;
  final MoneyDto openingCash;
  final String firstNegativeDay;
  final MoneyDto firstNegativeClosing;
  final String minDay;
  final MoneyDto minClosing;
  final MoneyDto? paidRPreserved;
  final bool basisLinkConfirmed;

  bool get hasDistinctGapAndMinimum =>
      firstNegativeDay.isNotEmpty && minDay.isNotEmpty && firstNegativeDay != minDay;
}

/// Outcome returned by [CalendarDeferralTransport.decideDeferral].
final class DeferralDecisionResult {
  const DeferralDecisionResult({required this.record, this.updatedSeries});

  final DeferralRecordDto record;
  final DeferralSeriesSummary? updatedSeries;
}

/// Abstract provider transport for deferral requests, recovery lookup, and treasurer decisions.
/// Business rules and authorization remain on the provider side.
abstract interface class CalendarDeferralTransport {
  Future<DeferralRecordDto> registerRequest({
    required String orgId,
    required String attemptKey,
    required String obligationId,
    required String sourceDay,
    required String requestedDay,
    required String reason,
    required String snapshotId,
    required MoneyDto requestedRemainder,
  });

  Future<DeferralRecordDto?> lookupByAttemptKey({
    required String orgId,
    required String attemptKey,
  });

  Future<DeferralDecisionResult> decideDeferral({
    required String orgId,
    required String deferralId,
    required bool approve,
    required String decisionReason,
    required String currentSnapshotId,
    required MoneyDto currentRemainder,
    String attemptKey = '',
  });
}

/// Live HTTP transport adapter calling `aifina-api` routes in
/// `crates/aifina-api/src/routes/treasury.rs` (`DEFERRAL_REQUEST`, `DEFERRAL_LOOKUP`, `DEFERRAL_DECIDE`).
final class HttpCalendarDeferralTransport implements CalendarDeferralTransport {
  const HttpCalendarDeferralTransport(
    this._api, {
    String Function()? clientVersionProvider,
  }) : _clientVersionProvider = clientVersionProvider;

  final CalendarDeferralApi _api;
  final String Function()? _clientVersionProvider;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  PersonaJson? _unwrapObject(PersonaJson envelope) {
    final raw = envelope['data'];
    if (raw == null) return null;
    if (raw is PersonaJson) return raw;
    return envelope;
  }

  @override
  Future<DeferralRecordDto> registerRequest({
    required String orgId,
    required String attemptKey,
    required String obligationId,
    required String sourceDay,
    required String requestedDay,
    required String reason,
    required String snapshotId,
    required MoneyDto requestedRemainder,
  }) async {
    final reply = await _api.requestCalendarDeferral(
      <String, Object?>{
        'attemptKey': attemptKey,
        'obligationId': obligationId,
        'sourceDay': sourceDay,
        'requestedDay': requestedDay,
        'reason': reason,
        'snapshotId': snapshotId,
        'requestedRemainder': requestedRemainder.toJson(),
      },
      idempotencyKey: attemptKey,
      clientVersion: _clientVersion,
    );
    final data = _unwrapObject(reply);
    if (data == null) {
      throw const FormatException('Empty response from POST /api/v1/treasury/deferrals');
    }
    return DeferralRecordDto.fromJson(data);
  }

  @override
  Future<DeferralRecordDto?> lookupByAttemptKey({
    required String orgId,
    required String attemptKey,
  }) async {
    final reply = await _api.lookupCalendarDeferral(attemptKey, clientVersion: _clientVersion);
    final data = _unwrapObject(reply);
    if (data == null) return null;
    return DeferralRecordDto.fromJson(data);
  }

  @override
  Future<DeferralDecisionResult> decideDeferral({
    required String orgId,
    required String deferralId,
    required bool approve,
    required String decisionReason,
    required String currentSnapshotId,
    required MoneyDto currentRemainder,
    String attemptKey = '',
  }) async {
    final effectiveKey = attemptKey.trim().isNotEmpty ? attemptKey.trim() : deferralId;
    final reply = await _api.decideCalendarDeferral(
      <String, Object?>{
        'attemptKey': effectiveKey,
        'approve': approve,
        'decisionReason': decisionReason,
      },
      idempotencyKey: 'decide_${effectiveKey}_${approve ? 'approve' : 'reject'}',
      clientVersion: _clientVersion,
    );
    final data = _unwrapObject(reply);
    if (data == null) {
      throw const FormatException('Empty response from POST /api/v1/treasury/deferrals/decide');
    }
    final record = DeferralRecordDto.fromJson(data);
    final rawCal = data['calendar'];
    DeferralSeriesSummary? updated;
    if (rawCal is PersonaJson) {
      final rawFirstNegClosing = rawCal['firstNegativeClosing'];
      final rawMinClosing = rawCal['minClosing'];
      final rawPaidR = rawCal['paidRPreserved'] ?? data['paidRPreserved'];
      final currency = record.requestedRemainder.currency;
      final minClosing = rawMinClosing is PersonaJson
          ? MoneyDto.fromJson(rawMinClosing)
          : MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currency});
      final firstNegClosing = rawFirstNegClosing is PersonaJson
          ? MoneyDto.fromJson(rawFirstNegClosing)
          : MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currency});
      updated = DeferralSeriesSummary(
        snapshotId: record.snapshotId.isNotEmpty ? record.snapshotId : currentSnapshotId,
        openingCash: MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': currency}),
        firstNegativeDay: (rawCal['firstNegativeDay'] ?? '').toString(),
        firstNegativeClosing: firstNegClosing,
        minDay: (rawCal['minDay'] ?? '').toString(),
        minClosing: minClosing,
        paidRPreserved: rawPaidR is PersonaJson ? MoneyDto.fromJson(rawPaidR) : null,
      );
    }
    return DeferralDecisionResult(record: record, updatedSeries: updated);
  }
}

enum DeferralPanelStage {
  idle,
  drafting,
  loading,
  pendingUnknown,
  decided,
  forbidden,
  conflict,
  error,
}

/// Externalized controller for calendar deferral flow (`B50a`).
/// Survives panel collapse, resize, and narrow/wide layout transitions.
class CalendarDeferralController extends ChangeNotifier {
  CalendarDeferralController({
    required this.orgId,
    required this.role,
    this.permissionsVersion = '',
    this.allowNewRequest = true,
  });

  String orgId;
  String role;
  String permissionsVersion;
  bool allowNewRequest;

  int _scopeGeneration = 0;
  int _attemptCounter = 0;

  bool panelOpen = false;
  DeferralPanelStage stage = DeferralPanelStage.idle;

  String activeObligationId = '';
  String sourceDay = '';
  String snapshotId = '';
  MoneyDto? requestedRemainder;
  String lastConfirmedVersion = '';
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;

  String draftRequestedDay = '';
  String draftReason = '';
  String draftDecisionReason = '';

  String attemptKey = '';
  bool pendingUnknownOutcome = false;
  bool basisLinkConfirmed = true;
  bool accessRequestSubmitted = false;
  bool missingObligationBlocked = false;

  DeferralRecordDto? activeRequest;
  DeferralSeriesSummary? previousSeries;
  DeferralSeriesSummary? updatedSeries;
  final List<DeferralRecordDto> history = <DeferralRecordDto>[];

  String errorCode = '';
  String errorMessage = '';
  String supportRef = '';
  int? recoveryElapsedMs;

  bool get busy => stage == DeferralPanelStage.loading;
  bool get hasPendingOutcome => pendingUnknownOutcome;
  bool get isForbidden => stage == DeferralPanelStage.forbidden;
  bool get hasConflict => stage == DeferralPanelStage.conflict;

  /// Updates active org/role/permissions scope. Clears old-scope details and
  /// invalidates any in-flight late response from the prior scope.
  void syncScope({
    required String nextOrgId,
    required String nextRole,
    String nextPermissionsVersion = '',
    bool nextBasisLinkConfirmed = true,
    String? nextClientVersion,
  }) {
    final orgChanged = nextOrgId != orgId;
    final roleChanged = nextRole != role;
    final permChanged = nextPermissionsVersion != permissionsVersion;
    var compatChanged = false;
    if (nextClientVersion != null && nextClientVersion.trim().isNotEmpty) {
      final trimmed = nextClientVersion.trim();
      if (trimmed != clientVersion) {
        clientVersion = trimmed;
        compatibility = evaluateClientVersionCompatibility(trimmed);
        incompatibleReadOnly = compatibility.blocksWrite;
        compatibilityPrompt = compatibility.actionPrompt;
        compatChanged = true;
      }
    }
    basisLinkConfirmed = nextBasisLinkConfirmed;

    if (!orgChanged && !roleChanged && !permChanged && !compatChanged) return;
    _scopeGeneration++;
    orgId = nextOrgId;
    role = nextRole;
    permissionsVersion = nextPermissionsVersion;

    if (orgChanged) {
      // Never leak state, drafts, or attempt keys across organizations.
      panelOpen = false;
      stage = DeferralPanelStage.idle;
      activeObligationId = '';
      sourceDay = '';
      snapshotId = '';
      requestedRemainder = null;
      lastConfirmedVersion = '';
      draftRequestedDay = '';
      draftReason = '';
      draftDecisionReason = '';
      attemptKey = '';
      pendingUnknownOutcome = false;
      missingObligationBlocked = false;
      activeRequest = null;
      previousSeries = null;
      updatedSeries = null;
      history.clear();
      errorCode = '';
      errorMessage = '';
      supportRef = '';
      recoveryElapsedMs = null;
      accessRequestSubmitted = false;
    } else if (roleChanged) {
      // Keep confirmed request history / pending key for same org so treasurer
      // can inspect or recover, while clearing owner draft-only errors.
      errorCode = '';
      errorMessage = '';
      supportRef = '';
      accessRequestSubmitted = false;
      if (stage == DeferralPanelStage.forbidden || stage == DeferralPanelStage.error) {
        stage = activeRequest != null
            ? DeferralPanelStage.decided
            : (pendingUnknownOutcome ? DeferralPanelStage.pendingUnknown : DeferralPanelStage.idle);
      }
    }
    notifyListeners();
  }

  /// Rollback toggle: hides new deferral request creation while keeping history & series.
  void setAllowNewRequest(bool value) {
    if (allowNewRequest == value) return;
    allowNewRequest = value;
    if (!value && stage == DeferralPanelStage.drafting) {
      panelOpen = false;
      stage = activeRequest != null ? DeferralPanelStage.decided : DeferralPanelStage.idle;
    }
    notifyListeners();
  }

  /// Opens the deferral request form for a selected row without mutating calendar data.
  /// Refuses to substitute a different obligation if [obligationId] is missing from [availableObligationIds].
  void openDraft({
    required String obligationId,
    required String sourceDay,
    required MoneyDto requestedRemainder,
    required String snapshotId,
    DeferralSeriesSummary? baselineSeries,
    Set<String>? availableObligationIds,
    bool basisLinkConfirmed = true,
  }) {
    this.basisLinkConfirmed = basisLinkConfirmed;
    if (availableObligationIds != null && !availableObligationIds.contains(obligationId)) {
      panelOpen = true;
      missingObligationBlocked = true;
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.treasury.obligation_missing';
      errorMessage = 'Выбранное обязательство отсутствует в текущем снимке. Подмена запрещена.';
      notifyListeners();
      return;
    }

    missingObligationBlocked = false;
    if (baselineSeries != null) {
      previousSeries = baselineSeries;
    }

    if (pendingUnknownOutcome) {
      // Preserve in-flight uncertain attempt across close/reopen/resize.
      panelOpen = true;
      stage = DeferralPanelStage.pendingUnknown;
      notifyListeners();
      return;
    }

    if (!allowNewRequest) {
      panelOpen = true;
      stage = activeRequest != null ? DeferralPanelStage.decided : DeferralPanelStage.idle;
      notifyListeners();
      return;
    }

    final sameObligation = activeObligationId == obligationId;
    activeObligationId = obligationId;
    this.sourceDay = sourceDay;
    this.requestedRemainder = requestedRemainder;
    this.snapshotId = snapshotId;
    if (lastConfirmedVersion.isEmpty && snapshotId.isNotEmpty) {
      lastConfirmedVersion = snapshotId;
    }
    if (!sameObligation) {
      draftRequestedDay = '';
      draftReason = '';
      attemptKey = '';
      activeRequest = null;
      updatedSeries = null;
    }
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    accessRequestSubmitted = false;
    panelOpen = true;
    stage = DeferralPanelStage.drafting;
    notifyListeners();
  }

  /// Updates the draft target day without losing it on resize or collapse.
  void setDraftRequestedDay(String value) {
    draftRequestedDay = value;
    notifyListeners();
  }

  /// Updates the draft business reason without losing it on resize or collapse.
  void setDraftReason(String value) {
    draftReason = value;
    notifyListeners();
  }

  /// Updates the treasurer decision reason.
  void setDraftDecisionReason(String value) {
    draftDecisionReason = value;
    notifyListeners();
  }

  /// Records a redacted access/treasurer escalation request after 403.
  void markAccessRequested() {
    accessRequestSubmitted = true;
    notifyListeners();
  }

  /// Closes the panel while preserving draft, `attemptKey`, and `pendingUnknownOutcome`.
  void closePanel() {
    panelOpen = false;
    notifyListeners();
  }

  String _ensureAttemptKey() {
    if (attemptKey.trim().isNotEmpty) return attemptKey;
    _attemptCounter++;
    attemptKey = 'defer_${activeObligationId}_${snapshotId}_$_attemptCounter';
    return attemptKey;
  }

  /// Submits a read-only deferral request to the provider.
  /// Never shifts the due date before an explicit treasurer approval.
  Future<void> submitRequest(CalendarDeferralTransport transport) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      notifyListeners();
      return;
    }
    if (busy || pendingUnknownOutcome || !allowNewRequest || missingObligationBlocked) return;
    final targetDay = draftRequestedDay.trim();
    final reason = draftReason.trim();
    final remainder = requestedRemainder;
    if (!_kIsoDayRe.hasMatch(targetDay) || targetDay.compareTo(sourceDay) <= 0) {
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.validation.invalid_date';
      errorMessage = 'Укажите новую дату строго позже $sourceDay.';
      notifyListeners();
      return;
    }
    if (reason.isEmpty || remainder == null) {
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.validation.reason_required';
      errorMessage = 'Укажите причину переноса.';
      notifyListeners();
      return;
    }

    final key = _ensureAttemptKey();
    final gen = _scopeGeneration;
    final reqOrg = orgId;
    final reqObl = activeObligationId;
    final reqSrc = sourceDay;
    final reqSnap = snapshotId;

    stage = DeferralPanelStage.loading;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    notifyListeners();

    try {
      final record = await transport.registerRequest(
        orgId: reqOrg,
        attemptKey: key,
        obligationId: reqObl,
        sourceDay: reqSrc,
        requestedDay: targetDay,
        reason: reason,
        snapshotId: reqSnap,
        requestedRemainder: remainder,
      );
      if (gen != _scopeGeneration) return; // Discard late response from prior scope.
      if (!record.linkConfirmed || !record.deferralRegistered) {
        basisLinkConfirmed = false;
        activeRequest = null;
        pendingUnknownOutcome = false;
        lastConfirmedVersion = record.snapshotId.isNotEmpty ? record.snapshotId : lastConfirmedVersion;
        stage = allowNewRequest ? DeferralPanelStage.drafting : DeferralPanelStage.idle;
        notifyListeners();
        return;
      }
      basisLinkConfirmed = true;
      _recordUpsert(record);
      activeRequest = record;
      lastConfirmedVersion = record.snapshotId;
      pendingUnknownOutcome = false;
      stage = DeferralPanelStage.decided;
      notifyListeners();
    } on Object catch (failure) {
      if (gen != _scopeGeneration) return; // Discard late error from prior scope.
      _handleFailure(failure, isWrite: true);
    }
  }

  /// Recovers the outcome of an interrupted request using its `attemptKey`.
  Future<void> recoverByAttemptKey(
    CalendarDeferralTransport transport, {
    String? overrideAttemptKey,
  }) async {
    final key = (overrideAttemptKey ?? attemptKey).trim();
    if (key.isEmpty || busy) return;
    attemptKey = key;
    final gen = _scopeGeneration;
    final reqOrg = orgId;
    final sw = Stopwatch()..start();

    stage = DeferralPanelStage.loading;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    notifyListeners();

    try {
      final found = await transport.lookupByAttemptKey(orgId: reqOrg, attemptKey: key);
      sw.stop();
      if (gen != _scopeGeneration) return;
      recoveryElapsedMs = sw.elapsedMilliseconds;
      if (found != null) {
        _recordUpsert(found);
        activeRequest = found;
        activeObligationId = found.obligationId;
        sourceDay = found.originalDay;
        requestedRemainder = found.requestedRemainder;
        snapshotId = found.snapshotId;
        lastConfirmedVersion = found.snapshotId;
        pendingUnknownOutcome = false;
        panelOpen = true;
        stage = DeferralPanelStage.decided;
      } else {
        // Explicit absence: keep draft so actor can decide after reviewing day/series.
        pendingUnknownOutcome = false;
        stage = allowNewRequest ? DeferralPanelStage.drafting : DeferralPanelStage.idle;
        errorMessage = 'Запрос с ключом $key не найден в истории.';
      }
      notifyListeners();
    } on Object catch (failure) {
      sw.stop();
      if (gen != _scopeGeneration) return;
      recoveryElapsedMs = sw.elapsedMilliseconds;
      _handleFailure(failure, isWrite: false);
    }
  }

  /// Applies a treasurer's reject or approve decision in a separate session.
  Future<void> decide(
    CalendarDeferralTransport transport, {
    required bool approve,
    required String currentSnapshotId,
    required MoneyDto currentRemainder,
    String? reasonOverride,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      notifyListeners();
      return;
    }
    final current = activeRequest;
    if (current == null || busy) return;
    final reason = (reasonOverride ?? draftDecisionReason).trim();
    if (reason.isEmpty) {
      stage = DeferralPanelStage.error;
      errorCode = 'aifina.validation.reason_required';
      errorMessage = 'Укажите причину решения казначея.';
      notifyListeners();
      return;
    }

    final gen = _scopeGeneration;
    final reqOrg = orgId;
    stage = DeferralPanelStage.loading;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    notifyListeners();

    try {
      final result = await transport.decideDeferral(
        orgId: reqOrg,
        deferralId: current.deferralId,
        approve: approve,
        decisionReason: reason,
        currentSnapshotId: currentSnapshotId,
        currentRemainder: currentRemainder,
        attemptKey: current.attemptKey,
      );
      if (gen != _scopeGeneration) return;
      _recordUpsert(result.record);
      activeRequest = result.record;
      pendingUnknownOutcome = false;
      if (result.updatedSeries != null) {
        updatedSeries = result.updatedSeries;
        lastConfirmedVersion = result.updatedSeries!.snapshotId;
      } else {
        lastConfirmedVersion = result.record.snapshotId;
      }
      stage = DeferralPanelStage.decided;
      notifyListeners();
    } on Object catch (failure) {
      if (gen != _scopeGeneration) return;
      _handleFailure(failure, isWrite: false);
    }
  }

  /// Applies a refreshed series snapshot after a 409 conflict without losing history.
  void applyRefreshedSeries({
    required String nextSnapshotId,
    required MoneyDto nextRemainder,
    DeferralSeriesSummary? nextBaseline,
    bool nextBasisLinkConfirmed = true,
  }) {
    snapshotId = nextSnapshotId;
    lastConfirmedVersion = nextSnapshotId;
    requestedRemainder = nextRemainder;
    basisLinkConfirmed = nextBasisLinkConfirmed;
    if (nextBaseline != null) {
      previousSeries = nextBaseline;
    }
    attemptKey = '';
    pendingUnknownOutcome = false;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    stage = allowNewRequest ? DeferralPanelStage.drafting : DeferralPanelStage.idle;
    notifyListeners();
  }

  void _recordUpsert(DeferralRecordDto record) {
    final idx = history.indexWhere((r) => r.deferralId == record.deferralId);
    if (idx >= 0) {
      history[idx] = record;
    } else {
      history.add(record);
    }
  }

  void _handleFailure(Object failure, {required bool isWrite}) {
    if (failure is ProblemDetails) {
      errorCode = failure.code;
      supportRef = failure.traceId;
      final isAuth =
          failure.status == 401 ||
          failure.status == 403 ||
          failure.code.startsWith('aifina.auth.') ||
          failure.code.contains('access_denied') ||
          failure.code.contains('forbidden');
      if (isAuth) {
        // Fail closed: clear basis details from the old scope.
        requestedRemainder = null;
        activeRequest = null;
        previousSeries = null;
        updatedSeries = null;
        errorMessage = 'Нет права на действие или основание. Дата и сумма не изменены.';
        stage = DeferralPanelStage.forbidden;
        notifyListeners();
        return;
      }
      if (failure.status == 426 || failure.code == 'aifina.contract.incompatible_version') {
        incompatibleReadOnly = true;
        compatibilityPrompt = kIncompatibleClientVersionPrompt;
        errorCode = failure.code.isNotEmpty ? failure.code : 'aifina.contract.incompatible_version';
        errorMessage = kIncompatibleClientVersionPrompt;
        stage = DeferralPanelStage.error;
        notifyListeners();
        return;
      }
      if (failure.status == 409) {
        errorMessage = failure.detail.isNotEmpty
            ? failure.detail
            : 'Данные изменились. Обновите весь ряд и запросите перенос актуального остатка.';
        stage = DeferralPanelStage.conflict;
        notifyListeners();
        return;
      }
      final isNet =
          failure.retryable ||
          failure.status == 0 ||
          failure.status == 408 ||
          failure.status == 429 ||
          failure.status >= 500;
      if (isNet) {
        if (isWrite) {
          pendingUnknownOutcome = true;
          errorMessage = 'Связь прервана. Результат неизвестен — не повторяйте отправку вручную.';
          stage = DeferralPanelStage.pendingUnknown;
        } else {
          errorMessage = 'Сервис временно недоступен. Повторите проверку результата.';
          stage = pendingUnknownOutcome ? DeferralPanelStage.pendingUnknown : DeferralPanelStage.error;
        }
        notifyListeners();
        return;
      }
      errorMessage = failure.detail.isNotEmpty ? failure.detail : failure.title;
      stage = DeferralPanelStage.error;
      notifyListeners();
      return;
    }
    if (failure is TimeoutException || failure is IOException) {
      if (isWrite) {
        pendingUnknownOutcome = true;
        errorMessage = 'Связь прервана. Результат неизвестен — проверьте результат по ключу попытки.';
        stage = DeferralPanelStage.pendingUnknown;
      } else {
        errorMessage = 'Связь прервана при чтении истории. Повторите проверку.';
        stage = pendingUnknownOutcome ? DeferralPanelStage.pendingUnknown : DeferralPanelStage.error;
      }
      notifyListeners();
      return;
    }
    errorMessage = 'Не удалось выполнить операцию.';
    stage = DeferralPanelStage.error;
    notifyListeners();
  }
}
