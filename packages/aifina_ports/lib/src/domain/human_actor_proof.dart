import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Cryptographic proof that a human actor (never AI) explicitly confirmed
/// a high-risk external legal or banking action (`ai_forbidden = true`).
@immutable
final class HumanActorProof {
  /// Creates a human actor proof.
  const HumanActorProof({
    required this.actorUserId,
    required this.sessionId,
    required this.proofToken,
    required this.issuedAtEpochSeconds,
    this.maxAgeSeconds = 300,
  });

  /// Authenticated human user ULID.
  final Ulid actorUserId;

  /// Active human session ULID.
  final Ulid sessionId;

  /// Non-empty signed step-up MFA / WebAuthn / confirmation token.
  final String proofToken;

  /// Unix epoch seconds when the human confirmation was issued.
  final int issuedAtEpochSeconds;

  /// Hard ceiling on proof age in seconds (300s).
  static const int hardMaxAgeSeconds = 300;

  /// Maximum allowed proof age in seconds (default 300s, clamped to 300s).
  final int maxAgeSeconds;

  /// Returns true when the token is non-empty and not expired at `nowEpochSeconds`.
  bool isValidAt(int nowEpochSeconds) {
    if (proofToken.trim().isEmpty) return false;
    if (maxAgeSeconds <= 0) return false;
    final effectiveMaxAge =
        maxAgeSeconds > hardMaxAgeSeconds ? hardMaxAgeSeconds : maxAgeSeconds;
    final age = nowEpochSeconds - issuedAtEpochSeconds;
    return age >= 0 && age <= effectiveMaxAge;
  }
}
