/// Contracts, immutable DTOs, and formatting helpers for organization full-archive
/// exports (`I36c`, Z92/Z94), strictly separated from filtered report exports.
///
/// Zero `double`/`num` for money (decimal minor-unit strings only).
library;

import '../transport/aifina_transport.dart';

const String kOrgArchiveSchemaVersion = 'aifina.org_archive.v1';
const String kOrgArchiveCapability = 'org.archive.full_export';
const String kOrgArchiveLocalLimitationMsg =
    'Прямой локальный поток выдачи архива через FRB не подключён в этой сборке. '
    'Доступные проверенные каналы: сетевой API (/api/v1/org/archive/exports) и локальное ядро '
    '(aifina-store-sqlite::SqliteOrgArchiveStore с проверками допуска I36a).';
const String kOrgArchiveNoSupportChannelMsg =
    'Поддержка недоступна (канал не настроен); передача архива через обращение запрещена.';

final RegExp _kSafeArchiveIdRe = RegExp(r'^[A-Za-z0-9._:-]{1,128}$');
final RegExp _kDigitsRe = RegExp(r'^[0-9]+$');

int _idempSeq = 0;

/// Builds an `Idempotency-Key` matching `aifina-api` Barrier 6 (`16..=128` printable ASCII).
String makeArchiveIdempotencyKey([String prefix = 'org-archive']) {
  final safePrefix = prefix.replaceAll(RegExp(r'[^A-Za-z0-9._:-]'), '-');
  final capped = safePrefix.length > 48 ? safePrefix.substring(0, 48) : safePrefix;
  final head = capped.isEmpty ? 'org-archive' : capped;
  final stamp = DateTime.now().toUtc().microsecondsSinceEpoch.toRadixString(36);
  final key = '$head-$stamp-${(++_idempSeq).toRadixString(36)}';
  final bounded = key.length > 128 ? key.substring(0, 128) : key;
  return bounded.length >= 16 ? bounded : bounded.padRight(16, '0');
}

/// Formats canonical ISO 4217 integer minor units string without `double`/`num`.
String formatArchiveMinorMoney(String minor, [String currency = 'RUB']) {
  final neg = minor.startsWith('-');
  final digits = neg ? minor.substring(1) : minor;
  if (!_kDigitsRe.hasMatch(digits)) return '$minor $currency';
  final scale = iso4217MinorDigits(currency);
  if (scale == 0) return '${neg ? '-' : ''}$digits $currency';
  final padded = digits.padLeft(scale + 1, '0');
  final split = padded.length - scale;
  final whole = padded.substring(0, split);
  final frac = padded.substring(split);
  return '${neg ? '-' : ''}$whole.$frac $currency';
}

/// Formats Unix epoch seconds UTC into compact ISO-8601 UTC string (`YYYY-MM-DDTHH:MM:SSZ`).
String formatArchiveUtcSecs(int epochSecs) {
  final dt = DateTime.fromMillisecondsSinceEpoch(epochSecs * 1000, isUtc: true);
  final raw = dt.toIso8601String();
  final dot = raw.indexOf('.');
  return dot >= 0 ? '${raw.substring(0, dot)}Z' : raw;
}

bool isArchiveOwnerRole(String role) =>
    role == 'owner' || role == 'builtin.owner' || role == 'org_owner';

final class ArchiveLastConfirmedOp {
  const ArchiveLastConfirmedOp({required this.opId, required this.position});

  final String opId;
  final int position;

  static ArchiveLastConfirmedOp? fromJson(Object? raw) {
    if (raw is! Map<Object?, Object?>) return null;
    final opId = raw['opId'];
    final pos = raw['position'];
    if (opId is String && opId.isNotEmpty && pos is int && pos >= 0) {
      return ArchiveLastConfirmedOp(opId: opId, position: pos);
    }
    return null;
  }
}

final class ArchiveAuditEntry {
  const ArchiveAuditEntry({
    required this.exportId,
    required this.orgId,
    required this.actorId,
    required this.roleId,
    required this.action,
    required this.outcome,
    required this.reasonCode,
    required this.grantVersion,
    required this.atUtc,
    required this.bundleVersion,
    required this.lastConfirmedOp,
    this.partIndex,
  });

  final String exportId;
  final String orgId;
  final String actorId;
  final String roleId;
  final String action;
  final int? partIndex;
  final String outcome;
  final String reasonCode;
  final int grantVersion;
  final int atUtc;
  final String bundleVersion;
  final ArchiveLastConfirmedOp lastConfirmedOp;
}

final class ArchiveExportSummary {
  const ArchiveExportSummary({
    required this.exportId,
    required this.orgId,
    required this.requiredCapability,
    required this.bundleVersion,
    required this.snapshotPosition,
    required this.manifestBlake3Hex,
    required this.grantVersion,
    required this.grantedToActorId,
    required this.grantedToRoleId,
    required this.partCount,
    required this.expiresAtUtc,
    required this.lastConfirmedOp,
    required this.closed,
    required this.grantActive,
    required this.serviceTerminated,
    required this.salesActivated,
    required this.writeAccessEnabled,
    this.postTerminationAuthRef,
    this.archiveSizeBytes,
    this.createdAtUtc,
    this.completeness,
    this.retrievalMode,
    this.documentCount,
    this.artifactCount,
    this.pendingQueueCount,
    this.controlTotalMinor,
    this.currency,
  });

  final String exportId;
  final String orgId;
  final String requiredCapability;
  final String bundleVersion;
  final int snapshotPosition;
  final String manifestBlake3Hex;
  final int grantVersion;
  final String grantedToActorId;
  final String grantedToRoleId;
  final int partCount;
  final int expiresAtUtc;
  final String? postTerminationAuthRef;
  final ArchiveLastConfirmedOp lastConfirmedOp;
  final bool closed;
  final bool grantActive;
  final bool serviceTerminated;
  final bool salesActivated;
  final bool writeAccessEnabled;
  final int? archiveSizeBytes;
  final int? createdAtUtc;
  final String? completeness;
  final String? retrievalMode;
  final int? documentCount;
  final int? artifactCount;
  final int? pendingQueueCount;
  final String? controlTotalMinor;
  final String? currency;
}

final class ArchiveExportHistory {
  const ArchiveExportHistory({
    required this.exportId,
    required this.orgId,
    required this.bundleVersion,
    required this.closed,
    required this.events,
    required this.salesActivated,
  });

  final String exportId;
  final String orgId;
  final String bundleVersion;
  final bool closed;
  final List<ArchiveAuditEntry> events;
  final bool salesActivated;
}

final class ArchivePartDownload {
  const ArchivePartDownload({
    required this.bytes,
    required this.bundleVersion,
    required this.grantVersion,
    required this.salesActivated,
  });

  final List<int> bytes;
  final String bundleVersion;
  final String grantVersion;
  final bool salesActivated;
}

final class SavedArchiveTaskRef {
  const SavedArchiveTaskRef({
    required this.exportId,
    required this.idempotencyKey,
    required this.postTerminationAuthRef,
  });

  final String exportId;
  final String idempotencyKey;
  final String postTerminationAuthRef;
}

/// Safe pointer store (no secrets, no archive bytes) for restoring task state after restart.
abstract interface class OrgArchiveTaskStore {
  SavedArchiveTaskRef? read(String orgId);
  void write(String orgId, SavedArchiveTaskRef? ref);
}

final class InMemoryOrgArchiveTaskStore implements OrgArchiveTaskStore {
  final Map<String, SavedArchiveTaskRef> _entries = <String, SavedArchiveTaskRef>{};

  @override
  SavedArchiveTaskRef? read(String orgId) => orgId.isEmpty ? null : _entries[orgId];

  @override
  void write(String orgId, SavedArchiveTaskRef? ref) {
    if (orgId.isEmpty) return;
    if (ref == null || (ref.exportId.isEmpty && ref.postTerminationAuthRef.isEmpty)) {
      _entries.remove(orgId);
      return;
    }
    final safeExportId = _kSafeArchiveIdRe.hasMatch(ref.exportId) ? ref.exportId : '';
    _entries[orgId] = SavedArchiveTaskRef(
      exportId: safeExportId,
      idempotencyKey: ref.idempotencyKey.length > 128
          ? ref.idempotencyKey.substring(0, 128)
          : ref.idempotencyKey,
      postTerminationAuthRef: ref.postTerminationAuthRef.length > 128
          ? ref.postTerminationAuthRef.substring(0, 128)
          : ref.postTerminationAuthRef,
    );
  }
}

/// Typed problem exception carrying backend `lastConfirmedOp` when permitted (never on org_mismatch).
final class OrgArchiveProblemException implements Exception {
  const OrgArchiveProblemException({
    required this.status,
    required this.code,
    required this.detail,
    this.traceId = '',
    this.bundleVersion = '',
    this.lastConfirmedOp,
    this.salesActivated = false,
  });

  final int status;
  final String code;
  final String detail;
  final String traceId;
  final String bundleVersion;
  final ArchiveLastConfirmedOp? lastConfirmedOp;
  final bool salesActivated;

  @override
  String toString() => '[$status] $code: $detail';
}

abstract interface class OrgArchiveDataSource {
  Future<ArchiveExportSummary> createExport({
    required String orgId,
    required String idempotencyKey,
    required int snapshotPosition,
    int? ttlSecs,
    String? postTerminationAuthRef,
  });
  Future<ArchiveExportSummary> getStatus({required String orgId, required String exportId});
  Future<ArchivePartDownload> downloadPart({
    required String orgId,
    required String exportId,
    required int partIndex,
  });
  Future<ArchiveExportSummary> reauthorize({
    required String orgId,
    required String exportId,
    required String grantedToActorId,
    required String grantedToRoleId,
    String? postTerminationAuthRef,
  });
  Future<ArchiveExportSummary> closeExport({required String orgId, required String exportId});
  Future<ArchiveExportHistory> getHistory({required String orgId, required String exportId});
}
