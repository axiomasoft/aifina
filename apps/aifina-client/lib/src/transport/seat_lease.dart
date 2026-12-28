/// Floating seat lease lifecycle for network Flutter sessions (`apps/aifina-client`).
///
/// Mirrors `apps/aifina-web/src/transport/seatLease.ts` and backend contracts in
/// `crates/aifina-api/src/routes/licensing_seats.rs` /
/// `crates/aifina-ports/src/licensing/seat_lease.rs`.
///
/// Local SQLite (`FrbNativeTransport` / `NativePersonaTransport`) NEVER uses this
/// manager and NEVER requires a cloud seat lease. Bearer tokens (`leaseToken`) stay
/// strictly in private memory and are never logged, rendered, or exposed in UI state.
library;

import 'dart:async';
import 'dart:convert' show jsonEncode;
import 'dart:io' show IOException;

import 'package:aifina_contracts/aifina_contracts.dart';

/// Product code accepted by `crates/aifina-store-pg/src/licensing/seat_lease_repo.rs`.
const String kSeatProductCode = 'aifina';

final RegExp _kLeaseIdRe = RegExp(r'^lse_[0-7][0-9A-HJKMNP-TV-Z]{25}$');

/// Client surface wire values matching `aifina_ports::licensing::seat_lease::ClientKind`.
enum SeatClientKind {
  flutterDesktop('flutter_desktop'),
  flutterMobile('flutter_mobile');

  const SeatClientKind(this.wireValue);
  final String wireValue;
}

/// Canonical RFC 8785 key-ordered JSON string for flat seat grant DTOs (strings + ints only).
String canonicalSeatGrantJson(SeatLeaseGrant grant) => jsonEncode(<String, Object?>{
      'expiresAtSecs': grant.expiresAtSecs,
      'fencingSeq': grant.fencingSeq,
      'heartbeatAfterSec': grant.heartbeatAfterSec,
      'leaseId': grant.leaseId,
      'leaseToken': grant.leaseToken,
      'placementEpoch': grant.placementEpoch,
      'poolEpoch': grant.poolEpoch,
    });

int _defaultNowSecs() => DateTime.now().millisecondsSinceEpoch ~/ 1000;

/// Opaque server-issued seat lease grant. `leaseToken` is redacted from `toString()`.
final class SeatLeaseGrant {
  const SeatLeaseGrant({
    required this.leaseId,
    required this.leaseToken,
    required this.fencingSeq,
    required this.poolEpoch,
    required this.placementEpoch,
    required this.heartbeatAfterSec,
    required this.expiresAtSecs,
  });

  final String leaseId;
  final String leaseToken;
  final int fencingSeq;
  final int poolEpoch;
  final int placementEpoch;
  final int heartbeatAfterSec;
  final int expiresAtSecs;

  factory SeatLeaseGrant.fromJson(Map<String, Object?> raw, {int? nowSecs}) {
    final int now = nowSecs ?? _defaultNowSecs();
    final Object? leaseId = raw['leaseId'];
    final Object? leaseToken = raw['leaseToken'];
    final Object? fencingSeq = raw['fencingSeq'];
    final Object? poolEpoch = raw['poolEpoch'];
    final Object? placementEpoch = raw['placementEpoch'];
    final Object? heartbeatAfterSec = raw['heartbeatAfterSec'];
    final Object? expiresAtSecs = raw['expiresAtSecs'];
    if (leaseId is! String ||
        !_kLeaseIdRe.hasMatch(leaseId) ||
        leaseToken is! String ||
        leaseToken.isEmpty ||
        fencingSeq is! int ||
        fencingSeq < 0 ||
        poolEpoch is! int ||
        poolEpoch < 0 ||
        placementEpoch is! int ||
        placementEpoch < 0 ||
        heartbeatAfterSec is! int ||
        heartbeatAfterSec <= 0 ||
        expiresAtSecs is! int ||
        expiresAtSecs <= now) {
      throw const FormatException('Invalid seat lease grant');
    }
    return SeatLeaseGrant(
      leaseId: leaseId,
      leaseToken: leaseToken,
      fencingSeq: fencingSeq,
      poolEpoch: poolEpoch,
      placementEpoch: placementEpoch,
      heartbeatAfterSec: heartbeatAfterSec,
      expiresAtSecs: expiresAtSecs,
    );
  }

  /// Safe diagnostic string with `leaseToken` strictly redacted.
  @override
  String toString() =>
      'SeatLeaseGrant(leaseId: $leaseId, fencingSeq: $fencingSeq, '
      'poolEpoch: $poolEpoch, placementEpoch: $placementEpoch, '
      'expiresAtSecs: $expiresAtSecs)';
}

/// Public occupancy summary returned by `GET /api/v1/licensing/seats` (zero bearer material).
final class SeatSummary {
  const SeatSummary({
    required this.leaseId,
    required this.clientKind,
    required this.expiresAtSecs,
    this.status,
    this.fencingSeq,
    this.evictionReason,
  });

  final String leaseId;
  final String clientKind;
  final int expiresAtSecs;
  final String? status;
  final int? fencingSeq;
  final String? evictionReason;

  static List<SeatSummary> parseList(Object? raw) {
    if (raw is! List<Object?>) return const <SeatSummary>[];
    final List<SeatSummary> out = <SeatSummary>[];
    for (final Object? item in raw) {
      if (item is! Map<String, Object?>) continue;
      final Object? leaseId = item['leaseId'];
      final Object? clientKind = item['clientKind'];
      final Object? expiresAtSecs = item['expiresAtSecs'];
      if (leaseId is! String || clientKind is! String || expiresAtSecs is! int) continue;
      final Object? rawStatus = item['status'];
      final Object? rawSeq = item['fencingSeq'];
      final Object? rawReason = item['evictionReason'];
      out.add(SeatSummary(
        leaseId: leaseId,
        clientKind: clientKind,
        expiresAtSecs: expiresAtSecs,
        status: rawStatus is String && rawStatus.trim().isNotEmpty ? rawStatus.trim() : null,
        fencingSeq: rawSeq is int && rawSeq >= 0 ? rawSeq : null,
        evictionReason: rawReason is String && rawReason.trim().isNotEmpty ? rawReason.trim() : null,
      ));
    }
    return out;
  }
}

/// Network seat lease API port implemented strictly by cloud HTTP transports (never SQLite).
abstract interface class SeatLeaseApi {
  Future<List<SeatSummary>> active();
  Future<SeatLeaseGrant> acquire(String executionContextId, {SeatClientKind clientKind});
  Future<SeatLeaseGrant> heartbeat(SeatLeaseGrant grant);
  Future<void> release(SeatLeaseGrant grant);
}

/// Optional capability exposed by cloud `PersonaTransport` implementations only.
abstract interface class SeatLeaseProvider {
  SeatLeaseApi get seats;
}

/// Optional capability allowing cloud draft posting to bind `X-Seat-Grant`.
abstract interface class SeatBoundDraftPoster {
  Future<Map<String, Object?>> postDraftWithSeat(
    Map<String, Object?> draft, {
    SeatLeaseGrant? seatGrant,
  });
}

enum SeatLeaseStatus {
  idle,
  acquiring,
  active,
  exhausted,
  contested,
  revoked,
  error,
}

enum SeatErrorKind {
  poolExhausted,
  slotContested,
  leaseInvalid,
  licenseInvalid,
  unavailable,
}

/// UI-safe snapshot of seat lease state (zero bearer tokens).
final class SeatSnapshot {
  const SeatSnapshot({
    required this.status,
    this.expiresAtSecs,
    this.heartbeatAfterSec,
    this.occupiedCount = 0,
    this.earliestExpirySecs,
    this.errorCode = '',
    this.requestId = '',
    this.acquireUnknown = false,
    this.activeCheckedBeforeRetry = false,
  });

  const SeatSnapshot.idle()
      : status = SeatLeaseStatus.idle,
        expiresAtSecs = null,
        heartbeatAfterSec = null,
        occupiedCount = 0,
        earliestExpirySecs = null,
        errorCode = '',
        requestId = '',
        acquireUnknown = false,
        activeCheckedBeforeRetry = false;

  final SeatLeaseStatus status;
  final int? expiresAtSecs;
  final int? heartbeatAfterSec;
  final int occupiedCount;
  final int? earliestExpirySecs;
  final String errorCode;
  final String requestId;
  final bool acquireUnknown;
  final bool activeCheckedBeforeRetry;
}

bool isSeatBlockedStatus(SeatLeaseStatus status) =>
    status == SeatLeaseStatus.exhausted ||
    status == SeatLeaseStatus.contested ||
    status == SeatLeaseStatus.revoked ||
    status == SeatLeaseStatus.error;

bool isSeatError(Object error) {
  if (error is! ProblemDetails) return false;
  return error.code == 'SEAT_POOL_EXHAUSTED' ||
      error.code == 'SLOT_CONTESTED' ||
      error.code == 'SEAT_LEASE_INVALID' ||
      error.code == 'SEAT_LEASE_EXPIRED' ||
      error.status == 429;
}

SeatErrorKind classifySeatError(Object error) {
  if (error is ProblemDetails) {
    if (error.code == 'SEAT_POOL_EXHAUSTED' || error.status == 429) {
      return SeatErrorKind.poolExhausted;
    }
    if (error.code == 'SLOT_CONTESTED' || error.status == 409) {
      return SeatErrorKind.slotContested;
    }
    if (error.code == 'SEAT_LEASE_INVALID' || error.code == 'SEAT_LEASE_EXPIRED') {
      return SeatErrorKind.leaseInvalid;
    }
    if (error.status == 403) {
      return SeatErrorKind.licenseInvalid;
    }
  }
  return SeatErrorKind.unavailable;
}

bool isUnknownAcquireOutcome(Object error) {
  if (error is TimeoutException || error is IOException || error is FormatException) {
    return true;
  }
  if (error is ProblemDetails) {
    if (error.status == 429 ||
        error.status == 409 ||
        error.status == 403 ||
        error.status == 400 ||
        error.status == 422) {
      return false;
    }
    return error.status == 0 ||
        error.status == 408 ||
        error.status >= 500 ||
        error.code == 'aifina.client.invalid_response';
  }
  return true;
}

/// Formats UTC epoch seconds as `HH:MM:SS UTC` matching Web `formatSeatExpiry`.
String formatSeatExpiry(int? epochSecs) {
  if (epochSecs == null) return '';
  final String iso = DateTime.fromMillisecondsSinceEpoch(epochSecs * 1000, isUtc: true).toIso8601String();
  return '${iso.substring(11, 19)} UTC';
}

/// Exception thrown internally when a stale generation tries to complete after invalidation.
final class SeatSessionStaleException implements Exception {
  const SeatSessionStaleException();
  @override
  String toString() => 'Seat session changed';
}

/// Manages floating seat acquire, scheduled heartbeat, expiry fencing, and unknown-outcome
/// recovery (`active()` before retry) for a single network scope (`orgId`).
final class SeatLeaseManager {
  SeatLeaseManager({
    required this.api,
    required this.executionContextId,
    this.clientKind = SeatClientKind.flutterDesktop,
    this.onChange,
    int Function()? nowSecs,
  }) : _nowSecs = nowSecs ?? _defaultNowSecs;

  final SeatLeaseApi api;
  final String executionContextId;
  final SeatClientKind clientKind;
  void Function(SeatSnapshot snapshot)? onChange;
  final int Function() _nowSecs;

  SeatLeaseGrant? _current;
  int? _lastKnownExpirySecs;
  bool _acquireUnknown = false;
  Timer? _heartbeatTimer;
  Timer? _expiryTimer;
  int _generation = 0;
  int? _inFlightRenewVersion;
  Future<SeatLeaseGrant>? _inFlightRenew;
  SeatSnapshot _snapshot = const SeatSnapshot.idle();
  bool _disposed = false;

  SeatSnapshot get snapshot => _snapshot;
  int? get lastKnownExpirySecs => _lastKnownExpirySecs;
  bool get acquireUnknown => _acquireUnknown;

  bool get hasActiveGrant {
    final SeatLeaseGrant? g = _current;
    return g != null && g.expiresAtSecs > _nowSecs();
  }

  /// Returns the current unexpired grant, or `null` if missing/expired.
  SeatLeaseGrant? get currentGrant {
    final SeatLeaseGrant? g = _current;
    if (g == null || g.expiresAtSecs <= _nowSecs()) return null;
    return g;
  }

  void _emit(SeatSnapshot next) {
    _snapshot = next;
    if (!_disposed) onChange?.call(next);
  }

  void _stopTimers() {
    _heartbeatTimer?.cancel();
    _heartbeatTimer = null;
    _expiryTimer?.cancel();
    _expiryTimer = null;
  }

  void _armExpiryTransition(SeatLeaseGrant grant, int version) {
    _expiryTimer?.cancel();
    final int remainingSec = grant.expiresAtSecs - _nowSecs();
    final int remainingMs = remainingSec <= 0 ? 0 : remainingSec * 1000;
    _expiryTimer = Timer(Duration(milliseconds: remainingMs), () {
      if (_disposed || version != _generation) return;
      _generation++;
      _current = null;
      _lastKnownExpirySecs = null;
      _inFlightRenew = null;
      _inFlightRenewVersion = null;
      _stopTimers();
      _emit(const SeatSnapshot(
        status: SeatLeaseStatus.revoked,
        errorCode: 'SEAT_LEASE_EXPIRED',
      ));
    });
  }

  void _scheduleHeartbeat(SeatLeaseGrant grant, int version) {
    _stopTimers();
    if (_disposed) return;
    _heartbeatTimer = Timer(Duration(seconds: grant.heartbeatAfterSec), () {
      if (_disposed || version != _generation || !identical(_current, grant)) return;
      unawaited(
        _renew(grant, version).catchError((Object _) => grant),
      );
    });
  }

  Future<({int count, int? earliest, bool ok})> _loadOccupancy(int version) async {
    try {
      final List<SeatSummary> list = await api.active();
      if (_disposed || version != _generation) {
        return (count: 0, earliest: null, ok: false);
      }
      final int now = _nowSecs();
      int? earliest;
      for (final SeatSummary s in list) {
        if (s.expiresAtSecs > now) {
          if (earliest == null || s.expiresAtSecs < earliest) earliest = s.expiresAtSecs;
        }
      }
      return (count: list.length, earliest: earliest, ok: true);
    } on Object {
      return (count: 0, earliest: null, ok: false);
    }
  }

  SeatLeaseStatus _statusForError(SeatErrorKind kind, bool isRenewal, bool beforeExpiry) {
    switch (kind) {
      case SeatErrorKind.poolExhausted:
        return SeatLeaseStatus.exhausted;
      case SeatErrorKind.slotContested:
        return SeatLeaseStatus.contested;
      case SeatErrorKind.leaseInvalid:
      case SeatErrorKind.licenseInvalid:
        return SeatLeaseStatus.revoked;
      case SeatErrorKind.unavailable:
        if (isRenewal) return beforeExpiry ? SeatLeaseStatus.error : SeatLeaseStatus.revoked;
        return SeatLeaseStatus.error;
    }
  }

  Future<void> _applyFailure(Object error, int version, {required bool isRenewal}) async {
    if (_disposed || version != _generation) return;
    final SeatLeaseGrant? prevGrant = _current;
    final SeatErrorKind kind = classifySeatError(error);
    final bool unknownAcquire = !isRenewal && isUnknownAcquireOutcome(error);
    final bool beforeExpiry = isRenewal &&
        kind == SeatErrorKind.unavailable &&
        prevGrant != null &&
        prevGrant.expiresAtSecs > _nowSecs();

    // Fence generation BEFORE any await so late responses cannot revive an invalidated lease.
    final int failVersion = ++_generation;
    _current = beforeExpiry ? prevGrant : null;
    _inFlightRenew = null;
    _inFlightRenewVersion = null;
    _stopTimers();
    if (unknownAcquire) _acquireUnknown = true;

    final SeatLeaseStatus nextStatus = _statusForError(kind, isRenewal, beforeExpiry);
    if (nextStatus == SeatLeaseStatus.revoked) {
      _lastKnownExpirySecs = null;
      _acquireUnknown = false;
    } else if (beforeExpiry) {
      _lastKnownExpirySecs = prevGrant.expiresAtSecs;
      _armExpiryTransition(prevGrant, failVersion);
    }

    final String errorCode = error is ProblemDetails ? error.code : 'SEAT_UNAVAILABLE';
    final String requestId = error is ProblemDetails ? error.traceId : '';
    final ({int count, int? earliest, bool ok}) occupancy =
        (kind == SeatErrorKind.poolExhausted || unknownAcquire)
            ? await _loadOccupancy(failVersion)
            : (count: 0, earliest: null, ok: false);
    if (_disposed || failVersion != _generation) return;

    _emit(SeatSnapshot(
      status: nextStatus,
      expiresAtSecs: beforeExpiry ? prevGrant.expiresAtSecs : null,
      occupiedCount: occupancy.count,
      earliestExpirySecs: occupancy.earliest,
      errorCode: errorCode,
      requestId: requestId,
      acquireUnknown: _acquireUnknown,
      activeCheckedBeforeRetry: unknownAcquire && occupancy.ok,
    ));
  }

  Future<SeatLeaseGrant> _renew(SeatLeaseGrant grant, int version) {
    if (_disposed || version != _generation) {
      return Future<SeatLeaseGrant>.error(const SeatSessionStaleException());
    }
    if (_inFlightRenew != null && _inFlightRenewVersion == version) {
      return _inFlightRenew!;
    }
    _stopTimers();
    final Future<SeatLeaseGrant> task = () async {
      try {
        final SeatLeaseGrant next = await api.heartbeat(grant);
        if (_disposed || version != _generation) throw const SeatSessionStaleException();
        _current = next;
        _lastKnownExpirySecs = next.expiresAtSecs;
        _acquireUnknown = false;
        _emit(SeatSnapshot(
          status: SeatLeaseStatus.active,
          expiresAtSecs: next.expiresAtSecs,
          heartbeatAfterSec: next.heartbeatAfterSec,
        ));
        _scheduleHeartbeat(next, version);
        return next;
      } on SeatSessionStaleException {
        rethrow;
      } on Object catch (error) {
        if (!_disposed && version == _generation) {
          await _applyFailure(error, version, isRenewal: true);
        }
        rethrow;
      }
    }();
    _inFlightRenewVersion = version;
    _inFlightRenew = task;
    void clear() {
      if (identical(_inFlightRenew, task)) {
        _inFlightRenew = null;
        _inFlightRenewVersion = null;
      }
    }
    unawaited(task.then((_) => clear(), onError: (_) => clear()));
    return task;
  }

  /// Acquires a new lease or recovers after an unknown outcome (`active()` checked FIRST).
  Future<SeatLeaseGrant> acquire() async {
    final bool mustCheckActiveFirst = _acquireUnknown;
    final int version = ++_generation;
    _inFlightRenew = null;
    _inFlightRenewVersion = null;
    _stopTimers();
    _emit(SeatSnapshot(
      status: SeatLeaseStatus.acquiring,
      expiresAtSecs: _snapshot.expiresAtSecs,
      heartbeatAfterSec: _snapshot.heartbeatAfterSec,
      occupiedCount: _snapshot.occupiedCount,
      earliestExpirySecs: _snapshot.earliestExpirySecs,
      acquireUnknown: _acquireUnknown,
      activeCheckedBeforeRetry: _snapshot.activeCheckedBeforeRetry,
    ));

    ({int count, int? earliest, bool ok})? checkedOccupancy;
    if (mustCheckActiveFirst) {
      try {
        final List<SeatSummary> list = await api.active();
        if (_disposed || version != _generation) throw const SeatSessionStaleException();
        final int now = _nowSecs();
        int? earliest;
        for (final SeatSummary s in list) {
          if (s.expiresAtSecs > now && (earliest == null || s.expiresAtSecs < earliest)) {
            earliest = s.expiresAtSecs;
          }
        }
        checkedOccupancy = (count: list.length, earliest: earliest, ok: true);
        _acquireUnknown = false;
      } on SeatSessionStaleException {
        rethrow;
      } on Object catch (activeError) {
        if (!_disposed && version == _generation) {
          final int failVersion = ++_generation;
          _current = null;
          _inFlightRenew = null;
          _inFlightRenewVersion = null;
          _stopTimers();
          final SeatErrorKind kind = classifySeatError(activeError);
          final bool keepUnknown =
              kind != SeatErrorKind.licenseInvalid && kind != SeatErrorKind.leaseInvalid;
          _acquireUnknown = keepUnknown;
          _emit(SeatSnapshot(
            status: (kind == SeatErrorKind.licenseInvalid || kind == SeatErrorKind.leaseInvalid)
                ? SeatLeaseStatus.revoked
                : SeatLeaseStatus.error,
            errorCode: activeError is ProblemDetails ? activeError.code : 'SEAT_UNAVAILABLE',
            requestId: activeError is ProblemDetails ? activeError.traceId : '',
            acquireUnknown: keepUnknown,
          ));
          if (failVersion != _generation) throw const SeatSessionStaleException();
        }
        rethrow;
      }
    }

    try {
      final SeatLeaseGrant grant = await api.acquire(executionContextId, clientKind: clientKind);
      if (_disposed || version != _generation) throw const SeatSessionStaleException();
      _current = grant;
      _lastKnownExpirySecs = grant.expiresAtSecs;
      _acquireUnknown = false;
      _emit(SeatSnapshot(
        status: SeatLeaseStatus.active,
        expiresAtSecs: grant.expiresAtSecs,
        heartbeatAfterSec: grant.heartbeatAfterSec,
        occupiedCount: checkedOccupancy?.count ?? 0,
        earliestExpirySecs: checkedOccupancy?.earliest,
        activeCheckedBeforeRetry: checkedOccupancy?.ok ?? false,
      ));
      _scheduleHeartbeat(grant, version);
      return grant;
    } on SeatSessionStaleException {
      rethrow;
    } on Object catch (error) {
      if (!_disposed && version == _generation) {
        await _applyFailure(error, version, isRenewal: false);
      }
      rethrow;
    }
  }

  /// Ensures a freshly renewed, unexpired lease before a protected write.
  Future<SeatLeaseGrant> ensureForWrite() async {
    final SeatLeaseGrant? g = _current;
    if (g != null && g.expiresAtSecs > _nowSecs()) {
      return _renew(g, _generation);
    }
    return acquire();
  }

  /// Applies a seat/admission error returned by a protected write call.
  Future<void> handleWriteProblem(Object error) =>
      _applyFailure(error, _generation, isRenewal: true);

  /// Forces an immediate expiry check against the clock (useful in deterministic tests and resume).
  void checkExpiry() {
    final SeatLeaseGrant? g = _current;
    if (_disposed || g == null) return;
    if (g.expiresAtSecs <= _nowSecs()) {
      _generation++;
      _current = null;
      _lastKnownExpirySecs = null;
      _inFlightRenew = null;
      _inFlightRenewVersion = null;
      _stopTimers();
      _emit(const SeatSnapshot(
        status: SeatLeaseStatus.revoked,
        errorCode: 'SEAT_LEASE_EXPIRED',
      ));
    }
  }

  /// Releases the current seat best-effort and fences all in-flight operations.
  Future<void> release() async {
    final SeatLeaseGrant? grant = _current;
    _generation++;
    _current = null;
    _lastKnownExpirySecs = null;
    _acquireUnknown = false;
    _inFlightRenew = null;
    _inFlightRenewVersion = null;
    _stopTimers();
    _emit(const SeatSnapshot.idle());
    if (grant == null) return;
    try {
      await api.release(grant);
    } on Object {
      // Best-effort release: server already fences expired or revoked leases.
    }
  }

  /// Invalidates local lease state immediately without calling the server (e.g. scope revoke).
  void invalidate() {
    _generation++;
    _current = null;
    _lastKnownExpirySecs = null;
    _acquireUnknown = false;
    _inFlightRenew = null;
    _inFlightRenewVersion = null;
    _stopTimers();
    _emit(const SeatSnapshot.idle());
  }

  void dispose() {
    _disposed = true;
    _generation++;
    _inFlightRenew = null;
    _inFlightRenewVersion = null;
    _stopTimers();
  }
}
