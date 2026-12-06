import 'dart:convert';
import 'dart:typed_data';

import 'package:aifina_ports/aifina_ports.dart';
import 'package:aifina_rust_bridge/src/ffi_bindings.dart';
import 'package:axioma_utils/axioma_utils.dart';
import 'package:meta/meta.dart';

/// Real `.atcp` RAM cache entry for a statutory Typst 0.15.1 template (`M10`).
@immutable
final class TypstTemplateEntry {
  /// Creates a Typst template entry loaded from an `.atcp` pack.
  const TypstTemplateEntry({
    required this.mainTyp,
    this.virtualFiles = const <String, Uint8List>{},
    this.docKind,
    this.stampMode,
    this.embeddedXmlFilename,
  });

  /// Exact Typst source (`main.typ`) from `.atcp`.
  final String mainTyp;

  /// Optional read-only virtual files bundled with the template.
  final Map<String, Uint8List> virtualFiles;

  /// Optional `DocKind` label (`osv`, `upd503`, `ukd502`, etc.).
  final String? docKind;

  /// Optional `StampMode` label (`none`, `blue_esig`, etc.).
  final String? stampMode;

  /// Optional embedded XML attachment filename for hybrid PDF/A-3u.
  final String? embeddedXmlFilename;
}

/// Trust store and cryptographic context for GOST CAdES-X Long / CAdES-A and MChD 003 (`M8`).
@immutable
final class RustComputeCryptoConfig {
  /// Creates a crypto trust store & context configuration.
  const RustComputeCryptoConfig({
    this.trustedRootsDer = const <Uint8List>[],
    this.chainCertsDer = const <Uint8List>[],
    this.defaultSignedContentBytes,
    this.defaultEscTspDer,
    this.defaultArchiveTspDer,
    this.defaultSignerInnFl = '',
    this.defaultSignerSnils = '',
    this.defaultRequiredAuthorityCode = '03',
    this.defaultTPrecheckUtcIso,
    this.defaultDealAmountMinor,
  });

  /// Trusted FNS / Mintcifry root CA certificates in X.509 DER format.
  final List<Uint8List> trustedRootsDer;

  /// Intermediate CA certificates in X.509 DER format.
  final List<Uint8List> chainCertsDer;

  /// Optional default untouched signed content bytes for raw-DER `enhanceCadesXLong` requests.
  final Uint8List? defaultSignedContentBytes;

  /// Optional default ESC `TimeStampToken` DER for raw-DER `enhanceCadesXLong` requests.
  final Uint8List? defaultEscTspDer;

  /// Optional default archival `TimeStampToken` DER for `CAdES-A` upgrade requests.
  final Uint8List? defaultArchiveTspDer;

  /// Default representative INN FL (12 digits) for raw-DER `validateMchd003` requests.
  final String defaultSignerInnFl;

  /// Default representative SNILS (11 digits) for raw-DER `validateMchd003` requests.
  final String defaultSignerSnils;

  /// Default required ESNSI authority code for `validateMchd003` (e.g. `"03"`).
  final String defaultRequiredAuthorityCode;

  /// Optional default `t_precheck` UTC ISO-8601 timestamp for `validateMchd003`.
  final String? defaultTPrecheckUtcIso;

  /// Optional default deal amount in minor kopecks for monetary authority limit checks.
  final int? defaultDealAmountMinor;
}

/// Shared adapter configuration for `.atcp` RAM templates, XSD catalogs, and GOST trust roots.
@immutable
final class RustComputeAdapterConfig {
  /// Creates a compute adapter configuration.
  const RustComputeAdapterConfig({
    this.typstTemplateCache = const <String, TypstTemplateEntry>{},
    this.xsdCatalogCache = const <String, String>{},
    this.cryptoConfig = const RustComputeCryptoConfig(),
  });

  /// `.atcp` RAM cache mapping `templateId` -> real [TypstTemplateEntry] (`M10`).
  final Map<String, TypstTemplateEntry> typstTemplateCache;

  /// Optional `.atcp` XSD catalog cache mapping `xsdSchemaId` -> raw `.xsd` or JSON catalog (`M9`).
  final Map<String, String> xsdCatalogCache;

  /// Trust roots & cryptographic context for `enhanceCadesXLong` and `validateMchd003` (`M8`).
  final RustComputeCryptoConfig cryptoConfig;
}

/// Canonical RFC 8785 JCS serializer for all external Dart <-> Rust seams (`M16`).
String encodeCanonicalJcs(Object? value) => Rfc8785Jcs.encode(value);

/// Canonical RFC 8785 JCS UTF-8 byte serializer for all external Dart <-> Rust seams (`M16`).
Uint8List encodeCanonicalJcsUtf8(Object? value) => Rfc8785Jcs.encodeUtf8(value);

/// Builds a canonical RFC 8785 JCS CAdES evidence envelope suitable for passing per-request
/// signed content, trusted roots, ESC/archive timestamps, and OCSP evidence via
/// `CadesEnhanceRequest.tspResponseBytes` (`M8`).
Uint8List encodeCadesEvidenceEnvelopeJcs({
  required Uint8List contentBytes,
  required Uint8List signatureTspDer,
  required Uint8List ocspResponseDer,
  required Uint8List escTspDer,
  required List<Uint8List> trustedRootsDer,
  List<Uint8List> chainCertsDer = const <Uint8List>[],
  Uint8List? archiveTspDer,
}) {
  return encodeCanonicalJcsUtf8(<String, Object?>{
    'content_bytes_hex': encodeHex(contentBytes),
    'tsp_ocsp_bundle': <String, Object?>{
      if (archiveTspDer != null && archiveTspDer.isNotEmpty)
        'archive_tsp_der_hex': encodeHex(archiveTspDer),
      'chain_certs_der_hex': chainCertsDer.map(encodeHex).toList(),
      'esc_tsp_der_hex': encodeHex(escTspDer),
      'ocsp_response_der_hex': encodeHex(ocspResponseDer),
      'signature_tsp_der_hex': encodeHex(signatureTspDer),
      'trusted_roots_der_hex': trustedRootsDer.map(encodeHex).toList(),
    },
  });
}

/// Builds a canonical RFC 8785 JCS MChD 003 validation envelope suitable for passing per-request
/// detached signature, signer INN/SNILS, trusted roots, authority code, and CPRR status via
/// `MchdValidationRequest.signatureBytes` (`M8`).
Uint8List encodeMchdSignatureEnvelopeJcs({
  required Uint8List detachedSignatureDer,
  required List<Uint8List> trustedRootsDer,
  required String signerInnFl,
  required String signerSnils,
  required String requiredAuthorityCode,
  String? tPrecheckUtcIso,
  String? tTspUtcIso,
  int? dealAmountMinor,
  List<Uint8List> intermediatesDer = const <Uint8List>[],
  Map<String, Object?>? cprrEvidence,
  List<Map<String, Object?>> delegationChain = const <Map<String, Object?>>[],
}) {
  return encodeCanonicalJcsUtf8(<String, Object?>{
    if (cprrEvidence != null) 'cprr_evidence': cprrEvidence,
    if (dealAmountMinor != null) 'deal_amount_minor_i64': dealAmountMinor,
    if (delegationChain.isNotEmpty) 'delegation_chain': delegationChain,
    if (intermediatesDer.isNotEmpty)
      'intermediates_der_hex': intermediatesDer.map(encodeHex).toList(),
    'mchd_detached_sig_der_hex': encodeHex(detachedSignatureDer),
    'required_authority_code': requiredAuthorityCode,
    'signer_inn_fl': signerInnFl,
    'signer_snils': signerSnils,
    if (tPrecheckUtcIso != null) 't_precheck_utc_iso': tPrecheckUtcIso,
    if (tTspUtcIso != null) 't_tsp_utc_iso': tTspUtcIso,
    'trusted_roots_der_hex': trustedRootsDer.map(encodeHex).toList(),
  });
}

/// Builds the canonical JCS Typst bundle map shared by FFI and Sidecar (`M10`, `M16`).
Map<String, Object?> buildTypstBundlePayload(
  TypstRenderRequest request,
  RustComputeAdapterConfig config,
) {
  final trimmedId = request.templateId.trim();
  if (trimmedId.startsWith('{')) {
    final decoded = jsonDecode(trimmedId);
    if (decoded is Map<String, Object?>) {
      return decoded;
    }
  }

  final cached = config.typstTemplateCache[request.templateId];
  final vfilesHex = <String, String>{};
  if (cached != null) {
    for (final entry in cached.virtualFiles.entries) {
      vfilesHex[entry.key] = encodeHex(entry.value);
    }
  }

  return <String, Object?>{
    'doc_id': 'doc-${request.templateId}',
    if (cached?.docKind != null) 'doc_kind': cached!.docKind,
    if (cached?.embeddedXmlFilename != null)
      'embedded_xml_filename': cached!.embeddedXmlFilename,
    if (cached != null) 'main_typ': cached.mainTyp,
    'revision': 1,
    if (cached?.stampMode != null) 'stamp_mode': cached!.stampMode,
    'template_id': request.templateId,
    if (vfilesHex.isNotEmpty) 'virtual_files_hex': vfilesHex,
  };
}

/// Builds the canonical JCS XML/XSD validation envelope honoring `xsdSchemaId` and
/// `expectedEncoding` identically across FFI and Sidecar (`M9`, `M16`).
Uint8List buildXmlXsdValidationEnvelope(
  XmlXsdValidationRequest request,
  RustComputeAdapterConfig config,
) {
  final rawSchemaId = request.xsdSchemaId.trim();
  final expectedEnc = request.expectedEncoding.trim();

  Object? catalogPack;
  String? schemaIdSelector;

  if (rawSchemaId.startsWith('{')) {
    final decoded = jsonDecode(rawSchemaId);
    if (decoded is Map<String, Object?>) {
      catalogPack = decoded;
    }
  } else if (rawSchemaId.startsWith('<')) {
    catalogPack = rawSchemaId;
  } else if (rawSchemaId.isNotEmpty) {
    schemaIdSelector = rawSchemaId;
    final cached = config.xsdCatalogCache[rawSchemaId];
    if (cached != null && cached.trim().isNotEmpty) {
      catalogPack = cached.trim().startsWith('{') ? jsonDecode(cached) : cached;
    }
  }

  return encodeCanonicalJcsUtf8(<String, Object?>{
    if (catalogPack != null) 'catalog_pack': catalogPack,
    if (expectedEnc.isNotEmpty) 'expected_encoding': expectedEnc,
    if (schemaIdSelector != null) 'schema_id': schemaIdSelector,
  });
}

/// Resolves CAdES content bytes and `TspOcspEvidenceBundle` from either a JCS envelope or raw
/// DER bytes + [RustComputeCryptoConfig] (`M8`).
({Uint8List contentBytes, Map<String, Object?> bundleObj})
resolveCadesEnhanceInputs(
  CadesEnhanceRequest request,
  RustComputeCryptoConfig cryptoConfig,
) {
  final tspText = utf8
      .decode(request.tspResponseBytes, allowMalformed: true)
      .trim();
  if (tspText.startsWith('{')) {
    final parsed = jsonDecode(tspText) as Map<String, Object?>;
    final contentHex = (parsed['content_bytes_hex'] as String?) ?? '';
    final contentBytes = contentHex.isNotEmpty
        ? decodeHex(contentHex)
        : (cryptoConfig.defaultSignedContentBytes ?? Uint8List(0));
    final rawBundle = Map<String, Object?>.from(
      (parsed['tsp_ocsp_bundle'] as Map<String, Object?>?) ?? parsed,
    );
    final existingRoots =
        (rawBundle['trusted_roots_der_hex'] as List<Object?>?) ??
        const <Object?>[];
    if (existingRoots.isEmpty && cryptoConfig.trustedRootsDer.isNotEmpty) {
      rawBundle['trusted_roots_der_hex'] = cryptoConfig.trustedRootsDer
          .map(encodeHex)
          .toList();
    }
    final existingChain =
        (rawBundle['chain_certs_der_hex'] as List<Object?>?) ??
        const <Object?>[];
    if (existingChain.isEmpty && cryptoConfig.chainCertsDer.isNotEmpty) {
      rawBundle['chain_certs_der_hex'] = cryptoConfig.chainCertsDer
          .map(encodeHex)
          .toList();
    }
    if ((rawBundle['ocsp_response_der_hex'] as String? ?? '').isEmpty &&
        request.ocspOrCrlBytes.isNotEmpty) {
      rawBundle['ocsp_response_der_hex'] = encodeHex(request.ocspOrCrlBytes);
    }
    return (contentBytes: contentBytes, bundleObj: rawBundle);
  }

  return (
    contentBytes: cryptoConfig.defaultSignedContentBytes ?? Uint8List(0),
    bundleObj: <String, Object?>{
      if (cryptoConfig.defaultArchiveTspDer != null &&
          cryptoConfig.defaultArchiveTspDer!.isNotEmpty)
        'archive_tsp_der_hex': encodeHex(cryptoConfig.defaultArchiveTspDer!),
      'chain_certs_der_hex': cryptoConfig.chainCertsDer
          .map(encodeHex)
          .toList(),
      'esc_tsp_der_hex': cryptoConfig.defaultEscTspDer != null
          ? encodeHex(cryptoConfig.defaultEscTspDer!)
          : '',
      'ocsp_response_der_hex': encodeHex(request.ocspOrCrlBytes),
      'signature_tsp_der_hex': encodeHex(request.tspResponseBytes),
      'trusted_roots_der_hex': cryptoConfig.trustedRootsDer
          .map(encodeHex)
          .toList(),
    },
  );
}

/// Resolves the canonical MChD 003 payload map from either a JCS envelope in
/// `request.signatureBytes` or raw DER signature + [RustComputeCryptoConfig] (`M8`).
Map<String, Object?> resolveMchdValidationPayload(
  MchdValidationRequest request,
  RustComputeCryptoConfig cryptoConfig,
) {
  final tSigIso = formatEpochSecondsUtcIso(request.signingTimeEpochSeconds);
  final revokedIso = request.revokedEffectiveAtEpochSeconds != null
      ? formatEpochSecondsUtcIso(request.revokedEffectiveAtEpochSeconds!)
      : null;

  final sigText = utf8
      .decode(request.signatureBytes, allowMalformed: true)
      .trim();
  if (sigText.startsWith('{')) {
    final parsed = Map<String, Object?>.from(
      jsonDecode(sigText) as Map<String, Object?>,
    );
    final roots =
        (parsed['trusted_roots_der_hex'] as List<Object?>?) ??
        const <Object?>[];
    if (roots.isEmpty && cryptoConfig.trustedRootsDer.isNotEmpty) {
      parsed['trusted_roots_der_hex'] = cryptoConfig.trustedRootsDer
          .map(encodeHex)
          .toList();
    }
    parsed.putIfAbsent('t_precheck_utc_iso', () => tSigIso);
    parsed.putIfAbsent('t_tsp_utc_iso', () => tSigIso);
    parsed.putIfAbsent(
      'required_authority_code',
      () => cryptoConfig.defaultRequiredAuthorityCode,
    );
    parsed.putIfAbsent(
      'cprr_evidence',
      () => <String, Object?>{
        if (revokedIso != null) 'revoked_effective_at_utc_iso': revokedIso,
        'status': revokedIso == null ? 'ACTIVE' : 'REVOKED',
      },
    );
    return parsed;
  }

  return <String, Object?>{
    'cprr_evidence': <String, Object?>{
      if (revokedIso != null) 'revoked_effective_at_utc_iso': revokedIso,
      'status': revokedIso == null ? 'ACTIVE' : 'REVOKED',
    },
    if (cryptoConfig.defaultDealAmountMinor != null)
      'deal_amount_minor_i64': cryptoConfig.defaultDealAmountMinor,
    if (cryptoConfig.chainCertsDer.isNotEmpty)
      'intermediates_der_hex': cryptoConfig.chainCertsDer
          .map(encodeHex)
          .toList(),
    'mchd_detached_sig_der_hex': encodeHex(request.signatureBytes),
    'required_authority_code': cryptoConfig.defaultRequiredAuthorityCode,
    'signer_inn_fl': cryptoConfig.defaultSignerInnFl,
    'signer_snils': cryptoConfig.defaultSignerSnils,
    't_precheck_utc_iso': cryptoConfig.defaultTPrecheckUtcIso ?? tSigIso,
    't_tsp_utc_iso': tSigIso,
    'trusted_roots_der_hex': cryptoConfig.trustedRootsDer
        .map(encodeHex)
        .toList(),
  };
}

/// Decodes the embedded canonical `ThreeGateReconReport` JSON from the Apache Arrow 54.2 IPC
/// stream returned by `RustComputePort.queryArrowOlap` for `mig3_gate_recon` (`B4`).
///
/// Returns `null` if [arrowIpcStreamBytes] does not contain a 3-Gate reconciliation report.
Map<String, Object?>? decodeThreeGateReconReportFromArrowIpc(
  Uint8List arrowIpcStreamBytes,
) {
  if (arrowIpcStreamBytes.isEmpty) {
    return null;
  }
  final text = utf8.decode(arrowIpcStreamBytes, allowMalformed: true);
  // Locate the canonical RFC 8785 JCS object starting with `{"gate1":{` embedded in the
  // Arrow IPC RecordBatch `report_jcs` UTF-8 value buffer.
  final start = text.indexOf('{"gate1":{');
  if (start < 0) {
    return null;
  }
  var depth = 0;
  var inString = false;
  var escaped = false;
  for (var i = start; i < text.length; i++) {
    final code = text.codeUnitAt(i);
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (code == 0x5c) {
        escaped = true;
      } else if (code == 0x22) {
        inString = false;
      }
      continue;
    }
    if (code == 0x22) {
      inString = true;
    } else if (code == 0x7b) {
      depth++;
    } else if (code == 0x7d) {
      depth--;
      if (depth == 0) {
        final jsonSlice = text.substring(start, i + 1);
        final decoded = jsonDecode(jsonSlice);
        if (decoded is Map<String, Object?>) {
          return decoded;
        }
        return null;
      }
    }
  }
  return null;
}
