import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Client signing surface for GOST R 34.10-2012 QES.
enum SigningSurface {
  /// Browser CryptoPro MV3 extension or local native bridge.
  webMv3OrBridge,

  /// Desktop PKCS#11 FFI (e.g. Rutoken ECP 3.0).
  desktopPkcs11Ffi,

  /// Mobile NFC token.
  mobileNfc,

  /// Asynchronous Gosklyuch mobile push (24h TTL).
  gosklyuchPush,
}

/// Summary of an available qualified GOST R 34.10-2012 certificate.
@immutable
final class GostCertificateSummary {
  /// Creates a GOST certificate summary.
  const GostCertificateSummary({
    required this.thumbprintStribog,
    required this.subjectCn,
    required this.inn,
    required this.validFromEpochSeconds,
    required this.validToEpochSeconds,
    required this.surface,
  });

  /// Stribog (GOST R 34.11-2012) thumbprint hex.
  final String thumbprintStribog;

  /// Certificate subject common name.
  final String subjectCn;

  /// Subject INN (10 or 12 digits).
  final String inn;

  /// Validity start in Unix epoch seconds.
  final int validFromEpochSeconds;

  /// Validity end in Unix epoch seconds.
  final int validToEpochSeconds;

  /// Signing surface hosting this certificate.
  final SigningSurface surface;
}

/// One-time signing challenge JWS with surface-appropriate TTL (60s local, 24h Gosklyuch).
@immutable
final class OneTimeSignChallenge {
  /// Creates a one-time sign challenge.
  const OneTimeSignChallenge({
    required this.challengeId,
    required this.jwsCompact,
    required this.issuedAtEpochSeconds,
    required this.ttlSeconds,
  });

  /// Unique challenge identifier.
  final Ulid challengeId;

  /// Compact JWS challenge payload.
  final String jwsCompact;

  /// Issue timestamp in Unix epoch seconds.
  final int issuedAtEpochSeconds;

  /// Time-to-live in seconds (60s for local surfaces, 86400s for Gosklyuch).
  final int ttlSeconds;
}

/// Detached CAdES-BES CMS signature produced by hardware token / CSP.
@immutable
final class DetachedCadesBesSignature {
  /// Creates a detached CAdES-BES signature.
  const DetachedCadesBesSignature({
    required this.cmsBytes,
    required this.certThumbprintStribog,
    required this.signedAtEpochSeconds,
  });

  /// Raw detached CMS CAdES-BES bytes.
  final Uint8List cmsBytes;

  /// Certificate Stribog thumbprint used to sign.
  final String certThumbprintStribog;

  /// Signing timestamp in Unix epoch seconds.
  final int signedAtEpochSeconds;
}

/// Client-side GOST R 34.10-2012 `CAdES-BES` signing port (ADR-035).
abstract interface class GostSignerPort {
  /// Lists available qualified GOST R 34.10-2012 (256/512) certificates.
  Future<Result<List<GostCertificateSummary>>> listAvailableCertificates();

  /// Computes a detached CAdES-BES signature inside an unextractable hardware key.
  Future<Result<DetachedCadesBesSignature>> signDetachedCadesBes({
    required String certThumbprintStribog,
    required Uint8List exactPayloadBytes,
    required SigningSurface surface,
    required OneTimeSignChallenge challengeJws,
  });
}
