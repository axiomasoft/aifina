import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Licensing grace/enforcement mode for the tenant envelope.
enum EntitlementMode {
  /// Full active entitlement.
  active,

  /// Offline grace period; read-only or restricted writes.
  graceReadOnly,

  /// Expired or revoked license.
  suspended,
}

/// Resolved entitlement envelope for an organization.
@immutable
final class EntitlementEnvelope {
  /// Creates an entitlement envelope.
  const EntitlementEnvelope({
    required this.orgId,
    required this.planCode,
    required this.mode,
    required this.enabledSlots,
    required this.quotas,
    required this.expiresAtEpochSeconds,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Active tariff/plan code.
  final String planCode;

  /// Current enforcement mode.
  final EntitlementMode mode;

  /// Enabled module/feature slots.
  final Set<String> enabledSlots;

  /// Named integer quotas (e.g. `max_users`, `max_orgs`, `ai_tokens_month`).
  final Map<String, int> quotas;

  /// Expiration timestamp in Unix epoch seconds.
  final int expiresAtEpochSeconds;
}

/// Result of a quota check for a specific metric.
@immutable
final class QuotaCheckVerdict {
  /// Creates a quota check verdict.
  const QuotaCheckVerdict({
    required this.quotaKey,
    required this.allowed,
    required this.used,
    required this.limit,
  });

  /// Quota metric key.
  final String quotaKey;

  /// True when `used + requested <= limit`.
  final bool allowed;

  /// Current usage count.
  final int used;

  /// Configured maximum limit.
  final int limit;
}

/// Port for licensing, offline `.axlic` activation, slot gating, and quotas.
abstract interface class EntitlementPort {
  /// Resolves the active entitlement envelope for `orgId`.
  Future<Result<EntitlementEnvelope>> resolveActiveEnvelope(OrgId orgId);

  /// Activates an offline signed `.axlic` license payload.
  Future<Result<EntitlementEnvelope>> activateOfflineAxlic({
    required OrgId orgId,
    required String axlicPayload,
  });

  /// Checks whether a module or capability slot is enabled.
  Future<Result<bool>> checkSlotEnabled({
    required OrgId orgId,
    required String slotKey,
  });

  /// Checks whether `delta` fits within the configured quota for `quotaKey`.
  Future<Result<QuotaCheckVerdict>> checkQuota({
    required OrgId orgId,
    required String quotaKey,
    int delta = 1,
  });
}
