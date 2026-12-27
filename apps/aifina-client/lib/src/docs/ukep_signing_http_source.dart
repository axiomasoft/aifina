/// Live HTTP adapter for B62a UKEP certificate selection, signing intent
/// preparation, detached signature submission, verified receipt recovery, and
/// signature history against `aifina-api`:
/// - `GET  /api/v1/edo/envelopes`
/// - `GET  /api/v1/edo/mchd`
/// - `POST /api/v1/edo/envelopes/{envId}/prepare-sign`
/// - `POST /api/v1/edo/envelopes/{envId}/submit-signature`
/// - `GET  /api/v1/edo/signatures?envelopeId=...`
/// - `GET  /api/v1/actions/{attemptKey}/result`
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'ukep_signing_models.dart';

const String kUkepSubmitCommandKey = 'edo.document.sign_ukep';

/// Real HTTP data source backed directly by `aifina-api` UKEP & EDO routes.
final class HttpUkepSigningDataSource implements UkepSigningDataSource {
  HttpUkepSigningDataSource(
    this._api, {
    ActionResultApi? actionResults,
    String Function()? clientVersionProvider,
    String? Function()? humanActorProofProvider,
    String? Function()? originProvider,
    String? Function()? signingDeviceKeyProvider,
    String? Function()? signingApprovalProvider,
  }) : _actionResults =
           actionResults ?? (_api is ActionResultApi ? _api as ActionResultApi : null),
       _clientVersionProvider = clientVersionProvider,
       _humanActorProofProvider = humanActorProofProvider,
       _originProvider = originProvider,
       _signingDeviceKeyProvider = signingDeviceKeyProvider,
       _signingApprovalProvider = signingApprovalProvider;

  final UkepSigningApi _api;
  final ActionResultApi? _actionResults;
  final String Function()? _clientVersionProvider;
  final String? Function()? _humanActorProofProvider;
  final String? Function()? _originProvider;
  final String? Function()? _signingDeviceKeyProvider;
  final String? Function()? _signingApprovalProvider;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  PersonaJson _unwrapMap(PersonaJson raw) {
    final inner = raw['data'];
    return inner is PersonaJson ? inner : raw;
  }

  List<PersonaJson> _unwrapList(PersonaJson raw) {
    final items = raw['data'];
    if (items is! List<Object?>) return const <PersonaJson>[];
    return items.whereType<PersonaJson>().toList(growable: false);
  }

  UkepSignProblem _mapProblem(ProblemDetails err) {
    bool restrictedNoSigner = false;
    String? draftPath;
    if (err.instance.isNotEmpty && err.instance.trimLeft().startsWith('{')) {
      try {
        final decoded = jsonDecode(err.instance);
        if (decoded is Map<String, Object?>) {
          restrictedNoSigner = decoded['restrictedNoSigner'] == true;
          final rawDraft = decoded['draftPath'];
          if (rawDraft is String && rawDraft.trim().isNotEmpty) {
            draftPath = rawDraft.trim();
          }
        }
      } on FormatException {
        // Ignore non-JSON ProblemDetails.instance strings.
      }
    }
    return UkepSignProblem(
      status: err.status,
      code: err.code,
      message: err.detail,
      supportRef: err.traceId,
      restrictedNoSigner: restrictedNoSigner,
      draftPath: draftPath,
    );
  }

  MoneyDto _parseMoney(Object? raw) {
    if (raw is PersonaJson && raw['minor'] is String && raw['currency'] is String) {
      return MoneyDto.fromJson(raw);
    }
    return MoneyDto.fromJson(const <String, Object?>{'minor': '0', 'currency': 'RUB'});
  }

  int _parseInt(Object? raw, int fallback) {
    if (raw is int) return raw;
    if (raw is String) return int.tryParse(raw) ?? fallback;
    return fallback;
  }

  String? _firstCustodyRef(Object? rawRefs) {
    if (rawRefs is List<Object?>) {
      for (final item in rawRefs) {
        if (item is String && item.trim().isNotEmpty) return item.trim();
      }
      return null;
    }
    if (rawRefs is String && rawRefs.trim().startsWith('[')) {
      try {
        final decoded = jsonDecode(rawRefs);
        if (decoded is List<Object?>) {
          for (final item in decoded) {
            if (item is String && item.trim().isNotEmpty) return item.trim();
          }
        }
      } on FormatException {
        return null;
      }
    }
    return null;
  }

  String _extractThumbprint(Object? rawInspection) {
    if (rawInspection is String && rawInspection.trim().startsWith('{')) {
      try {
        final decoded = jsonDecode(rawInspection);
        if (decoded is Map<String, Object?>) {
          for (final key in const <String>[
            'certThumbprint',
            'certThumbprintStribog',
            'cert_thumbprint_stribog',
            'cert_thumbprint',
          ]) {
            final v = decoded[key];
            if (v is String && v.trim().isNotEmpty) return v.trim();
          }
        }
      } on FormatException {
        return '';
      }
    }
    return '';
  }

  List<int> _decodeCmsBytes(String cmsBytes) {
    final trimmed = cmsBytes.trim();
    if (trimmed.isEmpty) return const <int>[];
    try {
      return base64Decode(trimmed);
    } on FormatException {
      try {
        return base64Url.decode(base64Url.normalize(trimmed));
      } on FormatException {
        return utf8.encode(trimmed);
      }
    }
  }

  UkepSigningContext _envelopeToContext(
    PersonaJson row, {
    required String orgId,
    PersonaJson? mandate,
  }) {
    final envId = ((row['id'] ?? row['envelopeId']) as String?) ?? '';
    final docId = (row['document_id'] as String?) ?? '';
    final title = (row['documentTitle'] as String?) ?? (docId.isNotEmpty ? docId : envId);
    final recipient =
        (row['counterparty_participant_id'] as String?) ??
        (row['recipient'] as String?) ??
        '';
    final edoState = (row['edo_state'] as String?) ?? '';
    final signedRef =
        (row['signedOriginalRef'] as String?) ?? _firstCustodyRef(row['custodyRefs']);
    final mandateId =
        ((mandate?['id'] ?? row['mandateId']) as String?) ?? '';
    final mandateVersion =
        ((mandate?['mchd_guid'] ?? row['mandateVersion']) as String?) ?? '';
    return UkepSigningContext(
      orgId: (row['orgId'] as String?) ?? orgId,
      orgTitle: (row['orgTitle'] as String?) ?? orgId,
      actorId: (row['actorId'] as String?) ?? '',
      signerLabel: (row['signerLabel'] as String?) ?? '',
      envelopeId: envId,
      documentTitle: title,
      documentRevision: (row['documentRevision'] as String?) ?? (edoState.isNotEmpty ? edoState : 'v1'),
      recipient: recipient,
      amount: _parseMoney(row['amount']),
      mandateId: mandateId,
      mandateVersion: mandateVersion,
      permissionVersion: (row['permissionVersion'] as String?) ?? '',
      draftPath: (row['draftPath'] as String?) ?? '/edo/envelopes/$envId',
      signedOriginalRef: signedRef,
      printedViewRef: row['printedViewRef'] as String?,
      lastConfirmedVersion: edoState.isNotEmpty ? edoState : 'v1',
      deliveryStatus: UkepSeparateDeliveryStatus.parse(row['deliveryStatus'] as String?),
      prepareDisabled: row['prepareDisabled'] == true,
    );
  }

  PersonaJson? _pickActiveMandate(List<PersonaJson> mandates) {
    for (final m in mandates) {
      if (m['status'] == 'ACTIVE') return m;
    }
    return mandates.isEmpty ? null : mandates.first;
  }

  @override
  Future<List<UkepSigningContext>> listEnvelopes({required String orgId}) async {
    try {
      final raw = await _api.loadEdoEnvelopes(clientVersion: _clientVersion);
      final rows = _unwrapList(raw);
      return rows
          .where((r) => (((r['id'] ?? r['envelopeId']) as String?) ?? '').isNotEmpty)
          .map((r) => _envelopeToContext(r, orgId: orgId))
          .toList(growable: false);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<UkepSigningContext> loadContext({
    required String orgId,
    required String envelopeId,
  }) async {
    try {
      final rawEnvs = await _api.loadEdoEnvelopes(clientVersion: _clientVersion);
      final rows = _unwrapList(rawEnvs);
      PersonaJson? match;
      for (final r in rows) {
        final id = ((r['id'] ?? r['envelopeId']) as String?) ?? '';
        if (id == envelopeId) {
          match = r;
          break;
        }
      }
      if (match == null) {
        throw UkepSignProblem(
          status: 404,
          code: 'aifina.edo.not_found',
          message: 'Конверт $envelopeId не найден в текущей организации.',
        );
      }
      PersonaJson? mandate;
      try {
        final rawMandates = await _api.loadEdoMandates(clientVersion: _clientVersion);
        mandate = _pickActiveMandate(_unwrapList(rawMandates));
      } on ProblemDetails catch (err) {
        if (err.status == 401 || err.status == 403 || err.status == 426 || err.status == 503) {
          rethrow;
        }
      }
      return _envelopeToContext(match, orgId: orgId, mandate: mandate);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<UkepPrepareResult> prepareSign({
    required String orgId,
    required String envelopeId,
    required String expectedRevision,
    required String attemptKey,
    String certThumbprint = '',
    PersonaJson? binding,
  }) async {
    try {
      // Strictly match `ukep::runtime::Request` (`deny_unknown_fields`).
      final body = <String, Object?>{
        'envelopeId': envelopeId,
        if (certThumbprint.trim().isNotEmpty) 'certThumbprint': certThumbprint.trim(),
        if (binding != null) 'binding': binding,
      };
      final raw = await _api.prepareUkepSign(
        envelopeId,
        body: body,
        idempotencyKey: attemptKey,
        clientVersion: _clientVersion,
        humanActorProof: _humanActorProofProvider?.call(),
        origin: _originProvider?.call(),
        signingDeviceKey: _signingDeviceKeyProvider?.call(),
      );
      final data = _unwrapMap(raw);
      final challenge = data['challenge'] is PersonaJson
          ? data['challenge'] as PersonaJson
          : const <String, Object?>{};
      return UkepPrepareResult(
        signingIntentJws: (data['signingIntent'] as String?) ?? '',
        challengeId: (challenge['challengeId'] as String?) ?? '',
        issuedAtEpochSeconds: _parseInt(challenge['issuedAtEpochSeconds'], 0),
        ttlSeconds: _parseInt(challenge['ttlSeconds'], 60),
        challengeJwsCompact: (challenge['jwsCompact'] as String?) ?? '',
        originalPayloadB64: (data['payloadB64'] as String?) ?? '',
        verifiedContext: data['signingContext'] is PersonaJson
            ? data['signingContext'] as PersonaJson
            : null,
      );
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<UkepReceiptRecord> submitSignature({
    required String orgId,
    required String envelopeId,
    required String certThumbprint,
    required String challengeId,
    required int issuedAtEpochSeconds,
    required String signingIntentJws,
    required String cmsBytes,
    required String attemptKey,
    int ttlSeconds = 60,
    String challengeJwsCompact = '',
    String? approvalSignature,
    int? signedAtEpochSeconds,
    PersonaJson? binding,
  }) async {
    try {
      final signedAt = signedAtEpochSeconds ?? issuedAtEpochSeconds;
      // Strictly match `ukep::runtime::Request` (`deny_unknown_fields`) and
      // `device.rs` exact signature field whitelist.
      final body = <String, Object?>{
        'envelopeId': envelopeId,
        'challenge': <String, Object?>{
          'challengeId': challengeId,
          'issuedAtEpochSeconds': issuedAtEpochSeconds,
          'ttlSeconds': ttlSeconds,
          'jwsCompact': challengeJwsCompact,
        },
        'signature': <String, Object?>{
          'cmsBytes': _decodeCmsBytes(cmsBytes),
          'certThumbprintStribog': certThumbprint,
          'signedAtEpochSeconds': signedAt,
        },
        'certThumbprint': certThumbprint,
        if (binding != null) 'binding': binding,
      };
      final raw = await _api.submitUkepSignature(
        envelopeId,
        body: body,
        idempotencyKey: attemptKey,
        clientVersion: _clientVersion,
        humanActorProof: _humanActorProofProvider?.call(),
        origin: _originProvider?.call(),
        signingDeviceKey: _signingDeviceKeyProvider?.call(),
        signingIntent: signingIntentJws,
        signingApproval: approvalSignature ?? _signingApprovalProvider?.call(),
      );
      final data = _unwrapMap(raw);
      final sigStatus = (data['status'] as String?) ?? '';
      final verified = sigStatus == 'CADES_X_LONG_TYPE1';
      return UkepReceiptRecord(
        orgId: orgId,
        envelopeId: (data['aggregateId'] as String?) ?? envelopeId,
        attemptKey: attemptKey,
        receiptId: data['receiptId'] as String?,
        signatureId: data['signatureId'] as String?,
        signatureStatus: sigStatus,
        certThumbprint: (data['certThumbprint'] as String?) ?? certThumbprint,
        mandateId: data['mandateId'] as String?,
        payloadStreebog256: data['payloadStreebog256'] as String?,
        signedOriginalRef: data['signedOriginalRef'] as String?,
        printedViewRef: data['printedViewRef'] as String?,
        deliveryStatus: UkepSeparateDeliveryStatus.parse(data['deliveryStatus'] as String?),
        verified: verified,
        effects: verified ? 1 : 0,
        idempotencyReplayed: data['idempotencyReplayed'] == true,
      );
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<UkepReceiptRecord?> readReceiptByAttemptKey({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
  }) async {
    final trimmedKey = attemptKey.trim();
    if (trimmedKey.isEmpty) return null;
    final actionResults = _actionResults;
    if (actionResults == null) return null;
    try {
      final raw = await actionResults.readActionResult(
        trimmedKey,
        commandKey: kUkepSubmitCommandKey,
        clientVersion: _clientVersion,
      );
      final data = _unwrapMap(raw);
      final respOrg = (data['orgId'] as String?)?.trim() ?? '';
      if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
        throw const UkepSignProblem(
          status: 403,
          code: 'aifina.auth.permission_denied',
          message: 'Ключ попытки относится к другой организации.',
        );
      }
      final result = data['result'];
      if (result == 'unknown_outcome' || result == 'queued') {
        return UkepReceiptRecord(
          orgId: orgId,
          envelopeId: (data['objectId'] as String?) ?? envelopeId,
          attemptKey: trimmedKey,
          signatureStatus: (data['signatureStatus'] as String?) ?? 'UNKNOWN_OUTCOME',
          certThumbprint: (data['certThumbprint'] as String?) ?? '',
          verified: false,
          effects: 0,
          idempotencyReplayed: data['idempotencyReplayed'] == true,
        );
      }
      return UkepReceiptRecord.fromActionResultJson(
        data,
        orgId: orgId,
        attemptKey: trimmedKey,
      );
    } on ProblemDetails catch (err) {
      if (err.status == 404) return null;
      throw _mapProblem(err);
    }
  }

  @override
  Future<List<UkepReceiptRecord>> listSignatures({
    required String orgId,
    required String envelopeId,
  }) async {
    try {
      final raw = await _api.loadUkepSignatures(
        envelopeId: envelopeId,
        clientVersion: _clientVersion,
      );
      final rows = _unwrapList(raw);
      return rows.map((row) {
        final level = (row['cades_level'] as String?) ?? '';
        final verified = level == 'CADES_X_LONG_TYPE1';
        return UkepReceiptRecord(
          orgId: orgId,
          envelopeId: (row['envelope_id'] as String?) ?? envelopeId,
          attemptKey: (row['challenge_id'] as String?) ?? '',
          signatureId: row['id'] as String?,
          signatureStatus: level,
          certThumbprint: _extractThumbprint(row['inspection_jcs']),
          mandateId: row['mchd_id'] as String?,
          payloadStreebog256: row['payload_streebog256'] as String?,
          signedOriginalRef: _firstCustodyRef(row['signed_original_refs_jcs']),
          verified: verified,
          effects: verified ? 1 : 0,
        );
      }).toList(growable: false);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }
}
