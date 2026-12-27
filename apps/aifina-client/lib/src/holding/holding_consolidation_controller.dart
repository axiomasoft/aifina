/// Out-of-widget controller for «Группа компаний → Показать состав» (B53a).
///
/// Survives `1366 <-> narrow` resize, panel close/reopen, and route rebuilds.
/// Owns attempt key matching, last confirmed version tracking, stale async guards,
/// revocation cleanup, empty-continuation/cursor-loop detection, and narrow-screen
/// sequential back-navigation state. Zero business logic, zero `double`/`num` for money.
library;

import 'package:flutter/foundation.dart';
import 'package:ulid/ulid.dart';

import '../transport/aifina_transport.dart';
import 'holding_consolidation_models.dart';
import 'holding_consolidation_sources.dart';

final UlidFactory _kAttemptUlids = UlidFactory(monotonic: true);

final class HoldingFailureInfo {
  const HoldingFailureInfo({
    required this.status,
    required this.code,
    required this.message,
    required this.retryable,
    this.hint,
    this.supportedServerEntry,
  });

  final int status;
  final String code;
  final String message;
  final bool retryable;
  final String? hint;
  final String? supportedServerEntry;

  bool get isForbidden => status == 403 || code.contains('permission_denied') || code.contains('auth.');
  bool get isSessionExpired => status == 401;
  bool get isCursorInvalid => status == 409 || code.startsWith('ERR_CURSOR_');
  bool get isPerimeterUnavailable => status == 501 || code == 'aifina.holding.perimeter_unavailable';
  bool get isIncompatible => status == 426 || code.contains('incompatible_version') || code.contains('missing_completeness');
}

class HoldingConsolidationController extends ChangeNotifier {
  HoldingConsolidationController({DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;

  String _orgId = '';
  String _role = '';
  int _policyEpoch = 0;
  bool _canRead = true;
  List<String> _allowedDirections = const <String>[];
  String _clientVersion = '1.0';

  String _postingPeriod = '2026-12';
  String _asOfDate = '';
  String _grouping = 'ROLLUP';
  String _directionId = '';
  int _pageSize = kDefaultHoldingPageSize;

  bool _disclosureOpen = false;
  HoldingViewStatus _status = HoldingViewStatus.idle;
  HoldingConsolidatedEnvelope? _envelope;
  HoldingFailureInfo? _failure;
  String _notice = '';

  String _attemptKey = '';
  String? _lastConfirmedVersion;
  String _activeLineId = '';
  String _activePairId = '';
  String _pendingReturnLineId = '';
  HoldingNarrowPane _narrowPane = HoldingNarrowPane.list;

  bool _inFlight = false;
  int _requestSeq = 0;
  int _contextEpoch = 0;
  final Set<String> _seenCursors = <String>{};
  DateTime? _revokedAt;
  int? _lastRecoveryMs;

  /// Read-only view: zero write effects ever executed.
  int get writeEffectCount => 0;

  String get orgId => _orgId;
  String get role => _role;
  int get policyEpoch => _policyEpoch;
  bool get canRead => _canRead;
  List<String> get allowedDirections => _allowedDirections;
  String get clientVersion => _clientVersion;
  HoldingCompatDecision get compatibility => evaluateHoldingClientCompatibility(_clientVersion);

  String get postingPeriod => _postingPeriod;
  String get asOfDate => _asOfDate;
  String get grouping => _grouping;
  String get directionId => _directionId;
  int get pageSize => _pageSize;

  bool get disclosureOpen => _disclosureOpen;
  HoldingViewStatus get status => _status;
  HoldingConsolidatedEnvelope? get envelope => _envelope;
  HoldingFailureInfo? get failure => _failure;
  String get notice => _notice;

  String get attemptKey => _attemptKey;
  String? get lastConfirmedVersion => _lastConfirmedVersion;
  String get activeLineId => _activeLineId;
  String get activePairId => _activePairId;
  String get pendingReturnLineId => _pendingReturnLineId;
  HoldingNarrowPane get narrowPane => _narrowPane;
  bool get inFlight => _inFlight;
  int? get lastRecoveryMs => _lastRecoveryMs;

  HoldingScopeContext get scopeContext => HoldingScopeContext(
    orgId: _orgId,
    role: _role,
    policyEpoch: _policyEpoch,
    canRead: _canRead,
    allowedDirections: _allowedDirections,
    clientVersion: _clientVersion,
  );

  HoldingDetailRow? get activeRow {
    final env = _envelope;
    if (env == null || _activeLineId.isEmpty) return null;
    for (final row in env.rows) {
      if (row.lineId == _activeLineId) return row;
    }
    return null;
  }

  HoldingPairSummary? get activePair {
    final env = _envelope;
    if (env == null || _activePairId.isEmpty) return null;
    return env.pairs[_activePairId];
  }

  String _nextAttemptKey() => 'att_${_kAttemptUlids.next().toString().toUpperCase()}';

  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required bool canRead,
    List<String> allowedDirections = const <String>[],
    String clientVersion = '1.0',
    String? period,
    String? asOfDate,
    bool notify = true,
  }) {
    final orgChanged = _orgId.isNotEmpty && orgId != _orgId;
    final epochChanged = _policyEpoch > 0 && policyEpoch != _policyEpoch;
    final roleChanged = _role.isNotEmpty && role != _role;
    final readRevoked = _canRead && !canRead;

    _orgId = orgId;
    _role = role;
    _policyEpoch = policyEpoch;
    _canRead = canRead;
    _allowedDirections = List<String>.unmodifiable(allowedDirections);
    _clientVersion = clientVersion;
    if (period != null && period.trim().isNotEmpty) {
      _postingPeriod = period.trim();
    }
    if (asOfDate != null && asOfDate.trim().isNotEmpty) {
      _asOfDate = asOfDate.trim();
    }

    if (orgChanged) {
      _resetAllForOrgChange();
      if (notify) notifyListeners();
      return;
    }

    if (epochChanged || roleChanged || readRevoked) {
      _contextEpoch++;
      _inFlight = false;
      _closeDisclosureForRevocation(
        reasonMessage: readRevoked
            ? 'Доступ к составу группы отозван. Старое раскрытие закрыто.'
            : 'Права или версия политики изменились (p$policyEpoch). Старое продолжение недействительно — запросите новый снимок.',
        code: readRevoked ? 'aifina.auth.permission_denied' : 'ERR_CURSOR_EPOCH_CHANGED',
        httpStatus: readRevoked ? 403 : 409,
      );
      if (_directionId.isNotEmpty &&
          _allowedDirections.isNotEmpty &&
          !_allowedDirections.contains(_directionId)) {
        _directionId = '';
      }
      if (notify) notifyListeners();
    }
  }

  void _resetAllForOrgChange() {
    _contextEpoch++;
    _requestSeq++;
    _inFlight = false;
    _disclosureOpen = false;
    _status = HoldingViewStatus.idle;
    _envelope = null;
    _failure = null;
    _notice = '';
    _attemptKey = '';
    _lastConfirmedVersion = null;
    _activeLineId = '';
    _activePairId = '';
    _pendingReturnLineId = '';
    _directionId = '';
    _narrowPane = HoldingNarrowPane.list;
    _seenCursors.clear();
    _revokedAt = null;
    _lastRecoveryMs = null;
  }

  void clearOnRevocation({String message = 'Доступ отозван. Старое раскрытие закрыто.'}) {
    _contextEpoch++;
    _requestSeq++;
    _inFlight = false;
    _closeDisclosureForRevocation(
      reasonMessage: message,
      code: 'aifina.auth.permission_denied',
      httpStatus: 403,
    );
    notifyListeners();
  }

  void _closeDisclosureForRevocation({
    required String reasonMessage,
    required String code,
    required int httpStatus,
  }) {
    _disclosureOpen = false;
    _envelope = null;
    _seenCursors.clear();
    _activePairId = '';
    _narrowPane = HoldingNarrowPane.list;
    _revokedAt ??= _clock();
    _status = HoldingViewStatus.error;
    _failure = HoldingFailureInfo(
      status: httpStatus,
      code: code,
      message: reasonMessage,
      retryable: false,
      hint: 'Запросите новый снимок для доступной области.',
    );
    _notice = '';
  }

  void handleSessionExpired([String message = 'Сессия истекла. Выполните вход, чтобы продолжить.']) {
    _contextEpoch++;
    _requestSeq++;
    _inFlight = false;
    _disclosureOpen = false;
    _envelope = null;
    _seenCursors.clear();
    _status = HoldingViewStatus.sessionExpired;
    _failure = HoldingFailureInfo(
      status: 401,
      code: 'aifina.auth.session_expired',
      message: message,
      retryable: false,
    );
    notifyListeners();
  }

  void setPeriod(String nextPeriod) {
    final trimmed = nextPeriod.trim();
    if (trimmed.isEmpty || trimmed == _postingPeriod) return;
    _postingPeriod = trimmed;
    _seenCursors.clear();
    notifyListeners();
  }

  void setGrouping(String nextGrouping) {
    final normalized = nextGrouping == 'CUBE' ? 'CUBE' : 'ROLLUP';
    if (normalized == _grouping) return;
    _grouping = normalized;
    _seenCursors.clear();
    notifyListeners();
  }

  Future<void> setDirection(HoldingConsolidationDataSource? source, String nextDir) async {
    final trimmed = nextDir.trim();
    if (trimmed.isNotEmpty &&
        _allowedDirections.isNotEmpty &&
        !_allowedDirections.contains(trimmed)) {
      _failure = HoldingFailureInfo(
        status: 403,
        code: 'aifina.auth.permission_denied',
        message: 'Направление «$trimmed» недоступно для текущей области прав.',
        retryable: false,
      );
      _status = HoldingViewStatus.error;
      _notice = '';
      notifyListeners();
      return;
    }
    _directionId = trimmed;
    _seenCursors.clear();
    _activeLineId = '';
    _activePairId = '';
    _narrowPane = HoldingNarrowPane.list;
    if (source != null) {
      await openComposition(source, newSnapshot: true);
    } else {
      notifyListeners();
    }
  }

  Future<void> setPageSize(HoldingConsolidationDataSource? source, int nextSize) async {
    final normalized = normalizeHoldingPageSize(nextSize);
    if (normalized == _pageSize) return;
    _pageSize = normalized;
    _seenCursors.clear();
    if (source != null && _disclosureOpen) {
      await openComposition(source, newSnapshot: true);
    } else {
      notifyListeners();
    }
  }

  /// Applies a direct link safely (never throws, never silently substitutes an unauthorized scope).
  Future<void> applyRouteLink(
    HoldingConsolidationDataSource? source,
    String rawQuery,
  ) async {
    final link = parseHoldingRouteLink(rawQuery);
    if (link.malformed) {
      _notice = 'Некорректная прямая ссылка на состав группы — показана текущая безопасная область.';
      notifyListeners();
      return;
    }
    if (link.direction.isNotEmpty &&
        _allowedDirections.isNotEmpty &&
        !_allowedDirections.contains(link.direction)) {
      _closeDisclosureForRevocation(
        reasonMessage: 'Прямая ссылка указывает на недоступное направление «${link.direction}». Автоподмена запрещена.',
        code: 'aifina.auth.permission_denied',
        httpStatus: 403,
      );
      notifyListeners();
      return;
    }
    if (link.period.isNotEmpty) _postingPeriod = link.period;
    _directionId = link.direction;
    _pageSize = link.pageSize;
    if (link.lineId.isNotEmpty) {
      _activeLineId = link.lineId;
      _pendingReturnLineId = link.lineId;
    }
    if (link.pairId.isNotEmpty) {
      _activePairId = link.pairId;
    }
    if (source != null) {
      await openComposition(
        source,
        snapshotId: link.snapshotId.isNotEmpty ? link.snapshotId : null,
      );
    } else {
      notifyListeners();
    }
  }

  Future<void> openComposition(
    HoldingConsolidationDataSource source, {
    String? cursor,
    String? snapshotId,
    bool newSnapshot = false,
  }) async {
    final compat = compatibility;
    if (!compat.readAllowed) {
      _disclosureOpen = false;
      _envelope = null;
      _status = HoldingViewStatus.incompatible;
      _failure = HoldingFailureInfo(
        status: 426,
        code: 'aifina.contract.incompatible_version',
        message: compat.prompt ?? 'Несовместимая версия клиента.',
        retryable: false,
        supportedServerEntry: kHoldingSupportedServerEntry,
      );
      notifyListeners();
      return;
    }
    if (!_canRead) {
      _closeDisclosureForRevocation(
        reasonMessage: 'Нет разрешения на чтение состава группы.',
        code: 'aifina.auth.permission_denied',
        httpStatus: 403,
      );
      notifyListeners();
      return;
    }
    final effCursor = newSnapshot ? null : cursor;
    final effSnapshot = newSnapshot ? null : snapshotId;
    if (effCursor != null && effCursor.isNotEmpty && _seenCursors.contains(effCursor)) {
      _envelope = _envelope == null
          ? null
          : closeGrandTotalEnvelope(
              _envelope!,
              reason: HoldingIncompleteReason.incompleteRead,
            );
      _failure = const HoldingFailureInfo(
        status: 409,
        code: 'ERR_CURSOR_SCOPE_CHANGED',
        message: 'Повтор курсора продолжения — чтение остановлено.',
        retryable: false,
        hint: 'Запросите новый снимок.',
      );
      _status = HoldingViewStatus.error;
      notifyListeners();
      return;
    }
    if (effCursor != null && effCursor.isNotEmpty) {
      _seenCursors.add(effCursor);
    } else {
      _seenCursors.clear();
    }

    final seq = ++_requestSeq;
    final epoch = _contextEpoch;
    final attempt = _nextAttemptKey();
    _attemptKey = attempt;
    _inFlight = true;
    _status = HoldingViewStatus.loading;
    _failure = null;
    _notice = '';
    notifyListeners();

    final input = HoldingQueryInput(
      postingPeriod: _postingPeriod,
      grouping: _grouping,
      pageSize: _pageSize,
      attemptKey: attempt,
      directionId: _directionId,
      cursor: effCursor,
      snapshotId: effSnapshot,
      lastConfirmedVersion: _lastConfirmedVersion,
      expectedPolicyEpoch: _policyEpoch > 0 ? _policyEpoch : null,
      clientVersion: _clientVersion,
    );

    try {
      var env = await source.readConsolidated(scopeContext, input);
      if (seq != _requestSeq || epoch != _contextEpoch) return;

      // Empty continuation guard (Z142): continuation page with zero rows and no reason -> incomplete_read.
      if (effCursor != null &&
          effCursor.isNotEmpty &&
          env.rows.isEmpty &&
          env.scope.reason == null) {
        env = closeGrandTotalEnvelope(
          env,
          reason: HoldingIncompleteReason.incompleteRead,
        );
      }

      // If envelope signals revoked/forbidden with no rows, close stale disclosure immediately.
      if (env.scope.emptyKind == HoldingEmptyKind.forbidden) {
        _disclosureOpen = true;
        _envelope = env;
        _seenCursors.clear();
        _activePairId = '';
        _narrowPane = HoldingNarrowPane.list;
        _status = HoldingViewStatus.loaded;
        _inFlight = false;
        _revokedAt ??= _clock();
        notifyListeners();
        return;
      }

      _envelope = env;
      _disclosureOpen = true;
      _status = HoldingViewStatus.loaded;
      _failure = null;
      _inFlight = false;

      if (env.isComplete && env.reconciliationDigest != null) {
        _lastConfirmedVersion = env.reconciliationDigest;
      } else if (env.lastConfirmedVersion != null) {
        _lastConfirmedVersion = env.lastConfirmedVersion;
      }

      if (_revokedAt != null) {
        _lastRecoveryMs = _clock().difference(_revokedAt!).inMilliseconds.clamp(0, 600000);
        _revokedAt = null;
      }
      notifyListeners();
    } catch (err) {
      if (seq != _requestSeq || epoch != _contextEpoch) return;
      _inFlight = false;
      final info = _classifyError(err);
      if (info.isSessionExpired) {
        handleSessionExpired(info.message);
        return;
      }
      if (info.isForbidden || info.isCursorInvalid) {
        _closeDisclosureForRevocation(
          reasonMessage: info.message,
          code: info.code,
          httpStatus: info.status,
        );
        notifyListeners();
        return;
      }
      if (info.isIncompatible) {
        _disclosureOpen = false;
        _envelope = null;
        _status = HoldingViewStatus.incompatible;
        _failure = info;
        notifyListeners();
        return;
      }
      _failure = info;
      _status = HoldingViewStatus.error;
      if (info.isPerimeterUnavailable) {
        _disclosureOpen = false;
        _envelope = null;
      }
      notifyListeners();
    }
  }

  Future<void> loadNextPage(HoldingConsolidationDataSource source) async {
    final env = _envelope;
    final nextCursor = env?.scope.cursor;
    if (env == null || nextCursor == null || nextCursor.isEmpty || !env.scope.cursorValid) {
      return;
    }
    await openComposition(
      source,
      cursor: nextCursor,
      snapshotId: env.scope.snapshotId,
    );
  }

  Future<void> refreshNewSnapshot(HoldingConsolidationDataSource source) =>
      openComposition(source, newSnapshot: true);

  void openLineDetail(String lineId, {required bool isNarrow}) {
    _activeLineId = lineId;
    _pendingReturnLineId = lineId;
    if (isNarrow) {
      _narrowPane = HoldingNarrowPane.rowDetail;
    }
    notifyListeners();
  }

  void openPair(String pairId, {String? fromLineId, required bool isNarrow}) {
    final origin = (fromLineId != null && fromLineId.isNotEmpty)
        ? fromLineId
        : _activeLineId;
    if (origin.isNotEmpty) {
      _activeLineId = origin;
      _pendingReturnLineId = origin;
    }
    _activePairId = pairId;
    if (isNarrow) {
      _narrowPane = HoldingNarrowPane.pairDetail;
    }
    notifyListeners();
  }

  String returnToLine(String lineId, {required bool isNarrow}) {
    final target = lineId.isNotEmpty ? lineId : _pendingReturnLineId;
    _activePairId = '';
    if (target.isNotEmpty) {
      _activeLineId = target;
      _pendingReturnLineId = target;
    }
    if (isNarrow) {
      _narrowPane = HoldingNarrowPane.list;
    }
    notifyListeners();
    return target;
  }

  String backFromNarrowDetail() {
    if (_narrowPane == HoldingNarrowPane.pairDetail) {
      _activePairId = '';
      _narrowPane = _activeLineId.isNotEmpty
          ? HoldingNarrowPane.rowDetail
          : HoldingNarrowPane.list;
      notifyListeners();
      return _activeLineId;
    }
    if (_narrowPane == HoldingNarrowPane.rowDetail) {
      final ret = _pendingReturnLineId.isNotEmpty ? _pendingReturnLineId : _activeLineId;
      _narrowPane = HoldingNarrowPane.list;
      notifyListeners();
      return ret;
    }
    return _pendingReturnLineId;
  }

  void applyRollback() {
    final env = _envelope;
    if (env == null) return;
    _envelope = closeGrandTotalEnvelope(env);
    _notice = 'Неподтверждённый итог снят. Выбор доступной области сохранён.';
    notifyListeners();
  }

  HoldingFailureInfo _classifyError(Object err) {
    if (err is ProblemDetails) {
      final supportedEntry = err.status == 501 ? kHoldingSupportedServerEntry : null;
      return HoldingFailureInfo(
        status: err.status,
        code: err.code,
        message: err.detail.isNotEmpty ? err.detail : err.title,
        retryable: err.retryable || err.status == 503 || err.status == 408 || err.status == 429,
        hint: (err.hint?.isNotEmpty ?? false) ? err.hint : null,
        supportedServerEntry: supportedEntry,
      );
    }
    return const HoldingFailureInfo(
      status: 503,
      code: 'aifina.network.unavailable',
      message: 'Сервис консолидации временно недоступен. Повторите попытку позже.',
      retryable: true,
    );
  }
}
