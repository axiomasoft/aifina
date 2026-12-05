import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Content-addressed blob reference (`vault://sha256/<hex>`).
extension type const CustodyBlobRef(String value) {}

/// Retention hold mode for immutable custody storage.
enum CustodyHoldMode {
  /// Standard WORM retention lock.
  wormRetention,

  /// Legal hold preventing deletion until explicitly lifted.
  legalHold,
}

/// Receipt returned after storing an immutable blob.
@immutable
final class CustodyPutReceipt {
  /// Creates a custody put receipt.
  const CustodyPutReceipt({
    required this.blobRef,
    required this.sha256Hex,
    required this.sizeBytes,
    required this.deduplicated,
  });

  /// Canonical content-addressed blob reference.
  final CustodyBlobRef blobRef;

  /// Lowercase SHA-256 hex digest.
  final String sha256Hex;

  /// Exact byte length stored.
  final int sizeBytes;

  /// Whether an identical blob already existed.
  final bool deduplicated;
}

/// Result of applying a retention or legal hold on a blob.
@immutable
final class CustodyHoldReceipt {
  /// Creates a custody hold receipt.
  const CustodyHoldReceipt({
    required this.blobRef,
    required this.mode,
    required this.retainUntilEpochSeconds,
    required this.lockedHttp423,
  });

  /// Target blob reference.
  final CustodyBlobRef blobRef;

  /// Applied hold mode.
  final CustodyHoldMode mode;

  /// Unix epoch seconds until which mutation/deletion is blocked.
  final int retainUntilEpochSeconds;

  /// True when WORM lock is active (`HTTP 423 Locked` on delete/overwrite).
  final bool lockedHttp423;
}

/// Integrity verification report for a stored blob.
@immutable
final class CustodyIntegrityVerdict {
  /// Creates an integrity verdict.
  const CustodyIntegrityVerdict({
    required this.blobRef,
    required this.intact,
    required this.expectedSha256Hex,
    required this.actualSha256Hex,
  });

  /// Target blob reference.
  final CustodyBlobRef blobRef;

  /// True when stored digest matches expected digest.
  final bool intact;

  /// Expected SHA-256 hex digest.
  final String expectedSha256Hex;

  /// Actual computed SHA-256 hex digest.
  final String actualSha256Hex;
}

/// Port for immutable WORM / CAS file custody (Vaulter, On-Prem CAS, Local CAS).
abstract interface class FileCustodyPort {
  /// Stores an immutable blob and returns its `vault://sha256/...` reference.
  Future<Result<CustodyPutReceipt>> putImmutableBlob({
    required OrgId orgId,
    required Uint8List bytes,
    required String contentType,
    required String idempotencyKey,
  });

  /// Streams the raw bytes of a stored immutable blob.
  Stream<Uint8List> getBlobStream({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
  });

  /// Applies a retention or legal hold; locked blobs reject mutation with 423.
  Future<Result<CustodyHoldReceipt>> applyRetentionHold({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
    required CustodyHoldMode mode,
    required int retainUntilEpochSeconds,
  });

  /// Verifies cryptographic integrity of a stored blob.
  Future<Result<CustodyIntegrityVerdict>> verifyCustodyIntegrity({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
  });
}
