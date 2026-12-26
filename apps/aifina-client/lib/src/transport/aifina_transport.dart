/// Unified transport contract (`FrbNativeTransport` for Offline Desktop/Mobile +
/// `HttpWsTransport` for Cloud/On-Prem) for Thin Flutter Native client (`0%` business logic,
/// `0%` direct SQLite/PG, `0%` Flutter Web).
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_bridge/aifina_bridge.dart';
import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:ulid/ulid.dart';

export 'package:aifina_bridge/aifina_bridge.dart'
    show
        AifinaRustLib,
        ExternalLibrary,
        FrbNativeRustBridgeInvoker,
        InitializedNativeCoreResult,
        KeystoreUnlockCredential,
        MasterPasswordUnlockCredential,
        NativeRustBridgeInvoker,
        OsVaultUnlockCredential,
        RecoveryMnemonicUnlockCredential,
        RustPanicContainedException,
        initAifinaRustLib,
        isAifinaRustLibInitialized;
export 'package:aifina_contracts/aifina_contracts.dart';

part 'persona_transport.dart';
part '../ai_chat/chat_transport.dart';

/// Canonical key order for grid DTOs (strings, bounded integers, maps and null).
String _formJson(Map<String,Object?> request) {
  Object? order(Object? value) {
    if(value is List<Object?>) return value.map(order).toList();
    if(value is! Map<String,Object?>) return value;
    return {for(final key in value.keys.toList()..sort()) key:order(value[key])};
  }
  return jsonEncode(order(request));
}

abstract interface class ConfirmationTransport {
  Future<Map<String,Object?>> confirmation(Map<String,Object?> rpc);
}
abstract interface class ManagedFormTransport {
  Future<Map<String,Object?>> formRequest(bool edit, Map<String,Object?> input);
}

/// N13 primary-document read port shared by offline FRB and cloud HTTP transports.
abstract interface class PrimaryDocTransport {
  Future<Map<String, Object?>> readPrimaryDoc(String docId);
}

const String _primaryCreateCmd = 'docs.create_primary';
const String _primaryPostCmd = 'docs.post_primary';
const String _redStornoCmd = 'ledger.red_storno';
const String _primaryReadView = 'docs.primary';
const String _handoffFormatV1 = 'aifina.primary_handoff/v1';
final RegExp _scaled11Re = RegExp(r'^(?:0|-?[1-9][0-9]{0,28})$');

ProblemDetails _primaryInvalid(String detail, {String code = 'aifina.validation.invalid_payload'}) =>
    ProblemDetails(
      type: 'urn:aifina:problem:client:primary_doc',
      code: code,
      status: 422,
      title: 'Invalid primary document',
      detail: detail,
    );

ProblemDetails _primaryConflict(String code, String detail) => ProblemDetails(
      type: 'urn:aifina:problem:client:primary_doc_conflict',
      code: code,
      status: 409,
      title: 'Primary document reconciliation required',
      detail: detail,
    );

MoneyDto _parseStrictMoney(Object? raw, String fieldPath) {
  if (raw is! Map<String, Object?>) {
    throw _primaryInvalid('$fieldPath must be a Money object');
  }
  try {
    return MoneyDto.fromJson(raw);
  } on FormatException catch (e) {
    throw _primaryInvalid('$fieldPath: ${e.message}');
  }
}

String _parseStrictScaled11(Object? raw, String fieldPath) {
  if (raw is! String || !_scaled11Re.hasMatch(raw)) {
    throw _primaryInvalid('$fieldPath must be a canonical decimal string (no number/float)');
  }
  return raw;
}

({MoneyDto net, MoneyDto vat, MoneyDto gross}) _parseAmounts(
  Object? raw,
  String fieldPath,
  String? expectedCurrency,
) {
  if (raw is! Map<String, Object?>) {
    throw _primaryInvalid('$fieldPath must be an object with net, vat, gross');
  }
  final net = _parseStrictMoney(raw['net'], '$fieldPath.net');
  final vat = _parseStrictMoney(raw['vat'], '$fieldPath.vat');
  final gross = _parseStrictMoney(raw['gross'], '$fieldPath.gross');
  final currency = expectedCurrency ?? gross.currency;
  if (net.currency != currency || vat.currency != currency || gross.currency != currency) {
    throw _primaryInvalid(
      '$fieldPath currency mismatch: expected $currency',
      code: 'aifina.validation.money_scale_invalid',
    );
  }
  if (BigInt.parse(net.minorString) + BigInt.parse(vat.minorString) !=
      BigInt.parse(gross.minorString)) {
    throw _primaryInvalid(
      '$fieldPath net + vat != gross',
      code: 'aifina.validation.money_scale_invalid',
    );
  }
  return (net: net, vat: vat, gross: gross);
}

/// Frozen snapshot of one primary-document line captured at the send boundary.
final class PrimaryDocLineSnapshot {
  const PrimaryDocLineSnapshot({
    required this.lineId,
    required this.qtyScaled11,
    required this.priceScaled11,
    required this.acceptedQtyScaled11,
    required this.vatRateNum,
    required this.vatRateDen,
    required this.rounding,
    required this.net,
    required this.vat,
    required this.gross,
  });

  final String lineId;
  final String qtyScaled11;
  final String priceScaled11;
  final String? acceptedQtyScaled11;
  final int vatRateNum;
  final int vatRateDen;
  final String rounding;
  final MoneyDto net;
  final MoneyDto vat;
  final MoneyDto gross;

  Map<String, Object?> toJson() => <String, Object?>{
        'id': lineId,
        'qty_scaled_11': qtyScaled11,
        'price_scaled_11': priceScaled11,
        'accepted_qty_scaled_11': acceptedQtyScaled11,
        'vat_rate': <String, Object?>{'num': vatRateNum, 'den': vatRateDen},
        'rounding': rounding,
        'totals': <String, Object?>{
          'net': net.toJson(),
          'vat': vat.toJson(),
          'gross': gross.toJson(),
        },
      };

  factory PrimaryDocLineSnapshot.fromJson(Map<String, Object?> json, String currency) {
    final id = json['id'];
    if (id is! String || id.trim().isEmpty) {
      throw _primaryInvalid('line.id must be a non-empty string');
    }
    final qty = _parseStrictScaled11(json['qty_scaled_11'], 'lines[$id].qty_scaled_11');
    final price = _parseStrictScaled11(json['price_scaled_11'], 'lines[$id].price_scaled_11');
    final rawAccepted = json['accepted_qty_scaled_11'];
    final accepted = rawAccepted == null
        ? null
        : _parseStrictScaled11(rawAccepted, 'lines[$id].accepted_qty_scaled_11');
    final rawRate = json['vat_rate'];
    if (rawRate is! Map<String, Object?> ||
        rawRate['num'] is! int ||
        rawRate['den'] is! int ||
        (rawRate['den'] as int) <= 0) {
      throw _primaryInvalid('lines[$id].vat_rate requires integer num and den > 0');
    }
    final rounding = json['rounding'];
    if (rounding is! String || rounding.trim().isEmpty) {
      throw _primaryInvalid('lines[$id].rounding must be explicitly specified');
    }
    final totals = _parseAmounts(json['totals'], 'lines[$id].totals', currency);
    return PrimaryDocLineSnapshot(
      lineId: id,
      qtyScaled11: qty,
      priceScaled11: price,
      acceptedQtyScaled11: accepted,
      vatRateNum: rawRate['num'] as int,
      vatRateDen: rawRate['den'] as int,
      rounding: rounding,
      net: totals.net,
      vat: totals.vat,
      gross: totals.gross,
    );
  }
}

/// Immutable N13 primary-document snapshot frozen before crossing the transport boundary.
final class PrimaryDocSnapshot {
  const PrimaryDocSnapshot({
    required this.orgId,
    required this.documentId,
    required this.directionId,
    required this.currency,
    required this.minorExponent,
    required this.expectedRevision,
    required this.net,
    required this.vat,
    required this.gross,
    required this.lines,
    required this.canonicalPayloadJcs,
  });

  final String orgId;
  final String documentId;
  final String directionId;
  final String currency;
  final int minorExponent;
  final int expectedRevision;
  final MoneyDto net;
  final MoneyDto vat;
  final MoneyDto gross;
  final Map<String, PrimaryDocLineSnapshot> lines;
  final String canonicalPayloadJcs;

  /// Parses and validates a `docs.create_primary` envelope payload strictly (0 `double`, no `EUR` fallback).
  factory PrimaryDocSnapshot.fromCreateEnvelope(CommandEnvelope envelope) {
    final Object? decoded;
    try {
      decoded = jsonDecode(envelope.payloadJcs);
    } on FormatException catch (e) {
      throw _primaryInvalid('payloadJcs is not valid JSON: ${e.message}');
    }
    if (decoded is! Map<String, Object?>) {
      throw _primaryInvalid('docs.create_primary payload must be a JSON object');
    }
    final directionId = decoded['directionId'];
    if (directionId is! String || directionId.trim().isEmpty) {
      throw _primaryInvalid('directionId must be a non-empty string');
    }
    final rawDoc = decoded['document'];
    if (rawDoc is! Map<String, Object?>) {
      throw _primaryInvalid('document object is required');
    }
    final expectedRev = envelope.expectedVersion ?? 0;
    if (expectedRev < 0) {
      throw _primaryInvalid('expectedVersion must be >= 0');
    }
    return PrimaryDocSnapshot._fromDocumentMap(
      orgId: envelope.orgId,
      directionId: directionId,
      expectedRevision: expectedRev,
      document: rawDoc,
      canonicalPayloadJcs: _formJson(decoded),
    );
  }

  factory PrimaryDocSnapshot._fromDocumentMap({
    required String orgId,
    required String directionId,
    required int expectedRevision,
    required Map<String, Object?> document,
    required String canonicalPayloadJcs,
  }) {
    final rawHeader = document['header'];
    if (rawHeader is! Map<String, Object?>) {
      throw _primaryInvalid('document.header object is required');
    }
    final docId = rawHeader['id'];
    if (docId is! String || docId.trim().isEmpty) {
      throw _primaryInvalid('document.header.id must be a non-empty string');
    }
    final headerTotals = _parseAmounts(rawHeader['totals'], 'document.header.totals', null);
    final currency = headerTotals.gross.currency;
    final rawExponent = rawHeader['minor_exponent'];
    if (rawExponent is! int || rawExponent < 0 || rawExponent > 4) {
      throw _primaryInvalid(
        'document.header.minor_exponent must be integer 0..4',
        code: 'aifina.validation.money_scale_invalid',
      );
    }
    final expectedExponent = iso4217MinorDigits(currency);
    if (rawExponent != expectedExponent) {
      throw _primaryInvalid(
        'minor_exponent $rawExponent does not match $currency scale $expectedExponent',
        code: 'aifina.validation.money_scale_invalid',
      );
    }
    final rawLines = document['lines'];
    if (rawLines is! List<Object?> || rawLines.isEmpty) {
      throw _primaryInvalid('document.lines must be a non-empty list');
    }
    final lines = <String, PrimaryDocLineSnapshot>{};
    var sumNet = BigInt.zero;
    var sumVat = BigInt.zero;
    var sumGross = BigInt.zero;
    for (final rawLine in rawLines) {
      if (rawLine is! Map<String, Object?>) {
        throw _primaryInvalid('each entry in document.lines must be an object');
      }
      final snap = PrimaryDocLineSnapshot.fromJson(rawLine, currency);
      if (lines.containsKey(snap.lineId)) {
        throw _primaryInvalid('duplicate line id: ${snap.lineId}');
      }
      lines[snap.lineId] = snap;
      sumNet += BigInt.parse(snap.net.minorString);
      sumVat += BigInt.parse(snap.vat.minorString);
      sumGross += BigInt.parse(snap.gross.minorString);
    }
    if (sumNet != BigInt.parse(headerTotals.net.minorString) ||
        sumVat != BigInt.parse(headerTotals.vat.minorString) ||
        sumGross != BigInt.parse(headerTotals.gross.minorString)) {
      throw _primaryInvalid(
        'header totals do not equal sum of line totals',
        code: 'aifina.validation.money_scale_invalid',
      );
    }
    return PrimaryDocSnapshot(
      orgId: orgId,
      documentId: docId,
      directionId: directionId,
      currency: currency,
      minorExponent: rawExponent,
      expectedRevision: expectedRevision,
      net: headerTotals.net,
      vat: headerTotals.vat,
      gross: headerTotals.gross,
      lines: Map<String, PrimaryDocLineSnapshot>.unmodifiable(lines),
      canonicalPayloadJcs: canonicalPayloadJcs,
    );
  }

  /// Compares a frozen snapshot against an N13 `docs.primary` read-back payload.
  /// Returns an empty list on exact equality or explicit mismatch descriptions otherwise.
  List<String> compareWithReadBack(Map<String, Object?> rawDoc) {
    final diffs = <String>[];
    final doc = _unwrapPrimaryDoc(rawDoc);
    final rawHeader = doc['header'];
    if (rawHeader is! Map<String, Object?>) {
      return <String>['missing header in read-back'];
    }
    if (rawHeader['id'] != documentId) {
      diffs.add('documentId mismatch: expected $documentId, got ${rawHeader['id']}');
    }
    final readExp = rawHeader['minor_exponent'];
    if (readExp != minorExponent) {
      diffs.add('minor_exponent mismatch: expected $minorExponent, got $readExp');
    }
    try {
      final totals = _parseAmounts(rawHeader['totals'], 'read.header.totals', currency);
      if (totals.net != net) diffs.add('header.net mismatch: expected $net, got ${totals.net}');
      if (totals.vat != vat) diffs.add('header.vat mismatch: expected $vat, got ${totals.vat}');
      if (totals.gross != gross) {
        diffs.add('header.gross mismatch: expected $gross, got ${totals.gross}');
      }
    } on ProblemDetails catch (p) {
      diffs.add('header totals invalid: ${p.detail}');
    }

    final rawLines = doc['lines'];
    if (rawLines is! List<Object?>) {
      diffs.add('missing lines array in read-back');
      return diffs;
    }
    final seen = <String>{};
    for (final rawLine in rawLines) {
      if (rawLine is! Map<String, Object?>) {
        diffs.add('non-object line in read-back');
        continue;
      }
      final PrimaryDocLineSnapshot readLine;
      try {
        readLine = PrimaryDocLineSnapshot.fromJson(rawLine, currency);
      } on ProblemDetails catch (p) {
        diffs.add('line invalid in read-back: ${p.detail}');
        continue;
      }
      if (!seen.add(readLine.lineId)) {
        diffs.add('duplicate line id in read-back: ${readLine.lineId}');
        continue;
      }
      final expected = lines[readLine.lineId];
      if (expected == null) {
        diffs.add('unexpected line in read-back: ${readLine.lineId}');
        continue;
      }
      if (readLine.qtyScaled11 != expected.qtyScaled11) {
        diffs.add('line ${readLine.lineId} qty_scaled_11 mismatch');
      }
      if (readLine.priceScaled11 != expected.priceScaled11) {
        diffs.add('line ${readLine.lineId} price_scaled_11 mismatch');
      }
      if (readLine.acceptedQtyScaled11 != expected.acceptedQtyScaled11) {
        diffs.add('line ${readLine.lineId} accepted_qty_scaled_11 mismatch');
      }
      if (readLine.vatRateNum != expected.vatRateNum ||
          readLine.vatRateDen != expected.vatRateDen) {
        diffs.add('line ${readLine.lineId} vat_rate mismatch');
      }
      if (readLine.rounding != expected.rounding) {
        diffs.add('line ${readLine.lineId} rounding mismatch');
      }
      if (readLine.net != expected.net ||
          readLine.vat != expected.vat ||
          readLine.gross != expected.gross) {
        diffs.add('line ${readLine.lineId} totals mismatch');
      }
    }
    for (final id in lines.keys) {
      if (!seen.contains(id)) {
        diffs.add('missing line in read-back: $id');
      }
    }
    return diffs;
  }

  Map<String, Object?> toJson() => <String, Object?>{
        'orgId': orgId,
        'documentId': documentId,
        'directionId': directionId,
        'currency': currency,
        'minorExponent': minorExponent,
        'expectedRevision': expectedRevision,
        'totals': <String, Object?>{
          'net': net.toJson(),
          'vat': vat.toJson(),
          'gross': gross.toJson(),
        },
        'lines': <Object?>[for (final l in lines.values) l.toJson()],
        'canonicalPayloadJcs': canonicalPayloadJcs,
      };

  factory PrimaryDocSnapshot.fromJson(Map<String, Object?> json) {
    final currency = json['currency'] as String;
    final rawTotals = json['totals'];
    final totals = _parseAmounts(rawTotals, 'snapshot.totals', currency);
    final rawLines = json['lines'] as List<Object?>;
    final lines = <String, PrimaryDocLineSnapshot>{};
    for (final raw in rawLines) {
      final line = PrimaryDocLineSnapshot.fromJson(raw! as Map<String, Object?>, currency);
      lines[line.lineId] = line;
    }
    return PrimaryDocSnapshot(
      orgId: json['orgId']! as String,
      documentId: json['documentId']! as String,
      directionId: json['directionId']! as String,
      currency: currency,
      minorExponent: json['minorExponent']! as int,
      expectedRevision: json['expectedRevision']! as int,
      net: totals.net,
      vat: totals.vat,
      gross: totals.gross,
      lines: Map<String, PrimaryDocLineSnapshot>.unmodifiable(lines),
      canonicalPayloadJcs: json['canonicalPayloadJcs']! as String,
    );
  }
}

({String docId, Map<String, Object?> body})? _validatePrimaryPostPayload(CommandEnvelope envelope) {
  final Object? decoded;
  try {
    decoded = jsonDecode(envelope.payloadJcs);
  } on FormatException catch (e) {
    throw _primaryInvalid('payloadJcs is not valid JSON: ${e.message}');
  }
  if (decoded is! Map<String, Object?>) {
    throw _primaryInvalid('docs.post_primary payload must be a JSON object');
  }
  // Preserve backward compatibility for generic form-action router envelopes
  // (`{ actionId, schemaId, filters, confirmed }`) that carry no primary-doc fields.
  final hasPrimaryPostShape = decoded.containsKey('docId') ||
      decoded.containsKey('expectedDraftRevision') ||
      decoded.containsKey('resources');
  if (!hasPrimaryPostShape && decoded.containsKey('actionId') && decoded.containsKey('schemaId')) {
    return null;
  }
  final docId = decoded['docId'];
  if (docId is! String || docId.trim().isEmpty) {
    throw _primaryInvalid('docs.post_primary requires non-empty docId');
  }
  final rev = decoded['expectedDraftRevision'];
  if (rev is! int || rev < 1) {
    throw _primaryInvalid('docs.post_primary requires integer expectedDraftRevision >= 1');
  }
  final resources = decoded['resources'];
  if (resources is! Map<String, Object?> || resources.isEmpty) {
    throw _primaryInvalid('docs.post_primary requires non-empty resources keyed by line id');
  }
  final httpBody = <String, Object?>{
    'expectedDraftRevision': rev,
    'resources': resources,
  };
  return (docId: docId, body: httpBody);
}

Map<String, Object?> _unwrapPrimaryDoc(Map<String, Object?> body) {
  final data = body['data'];
  if (data is Map<String, Object?> && data.containsKey('header')) {
    return data;
  }
  return body;
}

({String entryId, String bodyJson}) _validateRedStornoPayload(CommandEnvelope envelope) {
  final Object? decoded;
  try {
    decoded = jsonDecode(envelope.payloadJcs);
  } on FormatException {
    throw _primaryInvalid('ledger.red_storno payloadJcs must be valid JSON');
  }
  if (decoded is! Map<String, Object?>) {
    throw _primaryInvalid('ledger.red_storno payload must be a JSON object');
  }
  final entryId = decoded['entryId'];
  if (entryId is! String || entryId.trim().isEmpty) {
    throw _primaryInvalid('ledger.red_storno requires non-empty entryId');
  }
  return (entryId: entryId.trim(), bodyJson: _formJson(decoded));
}

/// Parses both legacy flat `CommandReceipt` JSON and N13 `SuccessEnvelope { data, meta }`.
CommandReceipt _parseCommandReceipt(Map<String, Object?> body) {
  final data = body['data'];
  final meta = body['meta'];
  if (data is Map<String, Object?> && meta is Map<String, Object?>) {
    final cmdReceiptId = (meta['cmdReceiptId'] ?? meta['cmd_receipt_id'] ?? '') as String;
    final aggregateId = (data['aggregateId'] ??
            data['aggregate_id'] ??
            data['docId'] ??
            data['doc_id'] ??
            data['stornoEntryId'] ??
            data['entryId'] ??
            '') as String;
    final rawVer = data['newVersion'] ?? data['new_version'];
    final rawTs = data['committedAtUtcMs'] ?? data['committed_at_utc_ms'];
    return CommandReceipt(
      cmdReceiptId: cmdReceiptId,
      aggregateId: aggregateId,
      newVersion: rawVer is num ? rawVer.toInt() : 0,
      idempotencyReplayed:
          (meta['idempotencyReplayed'] ?? meta['idempotency_replayed'] ?? false) as bool,
      committedAtUtcMs: rawTs is num ? rawTs.toInt() : 0,
    );
  }
  return CommandReceipt.fromJson(body);
}

void _verifyReceiptMatchesDoc(CommandReceipt receipt, String expectedDocId) {
  if (receipt.aggregateId.isNotEmpty && receipt.aggregateId != expectedDocId) {
    throw _primaryConflict(
      'aifina.client.primary_doc_mismatch',
      'receipt aggregateId ${receipt.aggregateId} does not match $expectedDocId',
    );
  }
}

/// Lifecycle state for an outgoing N13 primary-document submission kept outside widgets.
enum PrimaryDocHandoffStatus {
  pendingUnknown,
  confirmed,
  mismatchHalted,
  definitivelyRejected,
}

/// Serializable record linking an outgoing primary-document command with its frozen snapshot.
final class PrimaryDocPendingRecord {
  const PrimaryDocPendingRecord({
    required this.orgId,
    required this.documentId,
    required this.cmdId,
    required this.idempotencyKey,
    required this.status,
    required this.snapshot,
    required this.originClientVersion,
    this.reconciledByClientVersion,
    this.cmdReceiptId,
    this.confirmedVersion,
    this.idempotencyReplayed = false,
    this.mismatches = const <String>[],
    this.lastErrorCode,
  });

  final String orgId;
  final String documentId;
  final String cmdId;
  final String idempotencyKey;
  final PrimaryDocHandoffStatus status;
  final PrimaryDocSnapshot snapshot;
  final String originClientVersion;
  final String? reconciledByClientVersion;
  final String? cmdReceiptId;
  final int? confirmedVersion;
  final bool idempotencyReplayed;
  final List<String> mismatches;
  final String? lastErrorCode;

  PrimaryDocPendingRecord copyWith({
    PrimaryDocHandoffStatus? status,
    String? reconciledByClientVersion,
    String? cmdReceiptId,
    int? confirmedVersion,
    bool? idempotencyReplayed,
    List<String>? mismatches,
    String? lastErrorCode,
  }) =>
      PrimaryDocPendingRecord(
        orgId: orgId,
        documentId: documentId,
        cmdId: cmdId,
        idempotencyKey: idempotencyKey,
        status: status ?? this.status,
        snapshot: snapshot,
        originClientVersion: originClientVersion,
        reconciledByClientVersion: reconciledByClientVersion ?? this.reconciledByClientVersion,
        cmdReceiptId: cmdReceiptId ?? this.cmdReceiptId,
        confirmedVersion: confirmedVersion ?? this.confirmedVersion,
        idempotencyReplayed: idempotencyReplayed ?? this.idempotencyReplayed,
        mismatches: mismatches ?? this.mismatches,
        lastErrorCode: lastErrorCode ?? this.lastErrorCode,
      );

  Map<String, Object?> toJson() => <String, Object?>{
        'orgId': orgId,
        'documentId': documentId,
        'cmdId': cmdId,
        'idempotencyKey': idempotencyKey,
        'status': status.name,
        'snapshot': snapshot.toJson(),
        'originClientVersion': originClientVersion,
        if (reconciledByClientVersion != null)
          'reconciledByClientVersion': reconciledByClientVersion,
        if (cmdReceiptId != null) 'cmdReceiptId': cmdReceiptId,
        if (confirmedVersion != null) 'confirmedVersion': confirmedVersion,
        'idempotencyReplayed': idempotencyReplayed,
        'mismatches': mismatches,
        if (lastErrorCode != null) 'lastErrorCode': lastErrorCode,
      };

  factory PrimaryDocPendingRecord.fromJson(Map<String, Object?> json) =>
      PrimaryDocPendingRecord(
        orgId: json['orgId']! as String,
        documentId: json['documentId']! as String,
        cmdId: json['cmdId']! as String,
        idempotencyKey: json['idempotencyKey']! as String,
        status: PrimaryDocHandoffStatus.values.byName(json['status']! as String),
        snapshot: PrimaryDocSnapshot.fromJson(json['snapshot']! as Map<String, Object?>),
        originClientVersion: json['originClientVersion']! as String,
        reconciledByClientVersion: json['reconciledByClientVersion'] as String?,
        cmdReceiptId: json['cmdReceiptId'] as String?,
        confirmedVersion: json['confirmedVersion'] as int?,
        idempotencyReplayed: (json['idempotencyReplayed'] as bool?) ?? false,
        mismatches: ((json['mismatches'] as List<Object?>?) ?? const <Object?>[]).cast<String>(),
        lastErrorCode: json['lastErrorCode'] as String?,
      );
}

/// Transport-layer coordinator enforcing single-submission semantics, N13 read-back
/// reconciliation, write halt on mismatch, and cross-version pending recovery.
final class PrimaryDocHandoffGuard {
  PrimaryDocHandoffGuard({String clientVersion = '1.0.0'}) : _clientVersion = clientVersion;

  final String _clientVersion;
  final Map<String, PrimaryDocPendingRecord> _records = <String, PrimaryDocPendingRecord>{};
  final Set<String> _haltedOrgs = <String>{};

  static String _scopeKey(String orgId, String docId) => '$orgId\u0000$docId';

  bool writesHaltedForOrg(String orgId) => _haltedOrgs.contains(orgId);

  bool isHaltedFor(String orgId, String docId) =>
      _haltedOrgs.contains(orgId) ||
      _records[_scopeKey(orgId, docId)]?.status == PrimaryDocHandoffStatus.mismatchHalted;

  PrimaryDocPendingRecord? recordFor(String orgId, String docId) =>
      _records[_scopeKey(orgId, docId)];

  bool hasPending(String orgId, String docId) =>
      _records[_scopeKey(orgId, docId)]?.status == PrimaryDocHandoffStatus.pendingUnknown;

  String exportJson() => jsonEncode(<String, Object?>{
        'formatVersion': _handoffFormatV1,
        'haltedOrgs': _haltedOrgs.toList()..sort(),
        'records': <Object?>[for (final r in _records.values) r.toJson()],
      });

  factory PrimaryDocHandoffGuard.fromJson(String raw, {required String clientVersion}) {
    final Object? decoded = jsonDecode(raw);
    if (decoded is! Map<String, Object?> || decoded['formatVersion'] != _handoffFormatV1) {
      throw const FormatException('aifina.client.incompatible_handoff_format');
    }
    final guard = PrimaryDocHandoffGuard(clientVersion: clientVersion);
    final rawHalted = (decoded['haltedOrgs'] as List<Object?>?) ?? const <Object?>[];
    for (final org in rawHalted) {
      if (org is String && org.isNotEmpty) guard._haltedOrgs.add(org);
    }
    final rawRecords = (decoded['records'] as List<Object?>?) ?? const <Object?>[];
    for (final item in rawRecords) {
      final rec = PrimaryDocPendingRecord.fromJson(item! as Map<String, Object?>);
      guard._records[_scopeKey(rec.orgId, rec.documentId)] = rec;
    }
    return guard;
  }

  /// Freezes snapshot, dispatches `docs.create_primary` once, and reconciles against N13 read-back.
  Future<PrimaryDocPendingRecord> submitAndVerify({
    required AifinaTransport transport,
    required CommandEnvelope envelope,
  }) async {
    if (envelope.commandType != _primaryCreateCmd) {
      throw _primaryInvalid('submitAndVerify requires commandType $_primaryCreateCmd');
    }
    if (envelope.orgId.trim().isEmpty ||
        envelope.cmdId.trim().isEmpty ||
        envelope.idempotencyKey.trim().isEmpty) {
      throw _primaryInvalid('orgId, cmdId, and idempotencyKey are required');
    }
    final snapshot = PrimaryDocSnapshot.fromCreateEnvelope(envelope);
    final key = _scopeKey(snapshot.orgId, snapshot.documentId);
    if (isHaltedFor(snapshot.orgId, snapshot.documentId)) {
      throw _primaryConflict(
        'aifina.client.primary_doc_write_halted',
        'New writes halted after primary document mismatch; reconcile before retrying.',
      );
    }
    final existing = _records[key];
    if (existing != null && existing.status == PrimaryDocHandoffStatus.pendingUnknown) {
      throw _primaryConflict(
        'aifina.client.primary_doc_pending_outcome',
        'Previous submission for ${snapshot.documentId} has unknown outcome; reconcile before resending.',
      );
    }
    if (existing != null &&
        existing.status == PrimaryDocHandoffStatus.definitivelyRejected &&
        existing.idempotencyKey == envelope.idempotencyKey &&
        existing.snapshot.canonicalPayloadJcs != snapshot.canonicalPayloadJcs) {
      throw _primaryConflict(
        'aifina.idempotency.payload_mismatch',
        'Corrected submission after definitive rejection must use a new idempotencyKey.',
      );
    }

    var record = PrimaryDocPendingRecord(
      orgId: snapshot.orgId,
      documentId: snapshot.documentId,
      cmdId: envelope.cmdId,
      idempotencyKey: envelope.idempotencyKey,
      status: PrimaryDocHandoffStatus.pendingUnknown,
      snapshot: snapshot,
      originClientVersion: _clientVersion,
    );
    _records[key] = record;

    final CommandReceipt receipt;
    try {
      receipt = await transport.dispatchCommand(envelope);
    } on ProblemDetails catch (err) {
      if (err.code == 'aifina.client.primary_doc_mismatch') {
        _haltedOrgs.add(snapshot.orgId);
        record = record.copyWith(
          status: PrimaryDocHandoffStatus.mismatchHalted,
          mismatches: <String>[err.detail],
          lastErrorCode: err.code,
        );
        _records[key] = record;
        rethrow;
      }
      final definitive = (err.status == 400 || err.status == 422) && !err.retryable;
      record = record.copyWith(
        status: definitive
            ? PrimaryDocHandoffStatus.definitivelyRejected
            : PrimaryDocHandoffStatus.pendingUnknown,
        lastErrorCode: err.code,
      );
      _records[key] = record;
      rethrow;
    }

    if (receipt.cmdReceiptId.isEmpty ||
        (receipt.aggregateId.isNotEmpty && receipt.aggregateId != snapshot.documentId)) {
      _haltedOrgs.add(snapshot.orgId);
      record = record.copyWith(
        status: PrimaryDocHandoffStatus.mismatchHalted,
        cmdReceiptId: receipt.cmdReceiptId.isEmpty ? null : receipt.cmdReceiptId,
        mismatches: <String>[
          if (receipt.cmdReceiptId.isEmpty) 'missing cmdReceiptId in receipt',
          if (receipt.aggregateId.isNotEmpty && receipt.aggregateId != snapshot.documentId)
            'receipt aggregateId ${receipt.aggregateId} != ${snapshot.documentId}',
        ],
      );
      _records[key] = record;
      return record;
    }

    record = record.copyWith(
      cmdReceiptId: receipt.cmdReceiptId,
      confirmedVersion: receipt.newVersion > 0 ? receipt.newVersion : null,
      idempotencyReplayed: receipt.idempotencyReplayed,
    );
    _records[key] = record;

    if (transport case final PrimaryDocTransport reader) {
      return reconcile(
        transport: reader,
        orgId: snapshot.orgId,
        docId: snapshot.documentId,
      );
    }
    return record;
  }

  /// Read-only reconciliation (never sends a second mutating command).
  Future<PrimaryDocPendingRecord> reconcile({
    required PrimaryDocTransport transport,
    required String orgId,
    required String docId,
  }) async {
    final key = _scopeKey(orgId, docId);
    final current = _records[key];
    if (current == null) {
      throw _primaryInvalid('no pending primary document record for $docId in $orgId');
    }
    final Map<String, Object?> readBack;
    try {
      readBack = await transport.readPrimaryDoc(docId);
    } on ProblemDetails catch (err) {
      _records[key] = current.copyWith(lastErrorCode: err.code);
      rethrow;
    }
    final diffs = current.snapshot.compareWithReadBack(readBack);
    if (diffs.isNotEmpty) {
      _haltedOrgs.add(orgId);
      final halted = current.copyWith(
        status: PrimaryDocHandoffStatus.mismatchHalted,
        reconciledByClientVersion: _clientVersion,
        mismatches: diffs,
      );
      _records[key] = halted;
      return halted;
    }
    final confirmed = current.copyWith(
      status: PrimaryDocHandoffStatus.confirmed,
      reconciledByClientVersion: _clientVersion,
      mismatches: const <String>[],
    );
    _records[key] = confirmed;
    return confirmed;
  }
}

/// Unified transport abstraction eliminating `if (isOffline)` branches from UI widgets.
abstract interface class AifinaTransport {
  /// Dispatches an idempotent mutating command envelope.
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope);

  /// Fetches and validates a Managed Forms 2.0 `UiSchemaV2` document via `ClientCatalogGuard`.
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId);

  /// Renders a PDF/A binary artifact (CST+DCO zero-copy `Uint8List` offline; HTTP 200/206 cloud).
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  });

  /// Loads raw attachment bytes by vault URI or attachment ID.
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx});

  /// Watches push intent events (`StreamSink` offline; ticketed WebSocket in Cloud/On-Prem).
  Stream<IntentEvent> watchIntents();

  /// Mobile backgrounding (`0xdead10cc` guard): flushes WAL and closes all SQLite FDs.
  Future<ShutdownReport?> suspendStorage();

  /// Mobile foreground resume: reopens encrypted SQLite after `suspendStorage`.
  Future<void> resumeStorage();

  /// Desktop window close / TUF slot swap: deterministic WAL `TRUNCATE` + Tokio drain.
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500});

  /// Releases transport resources deterministically.
  Future<void> dispose();
}

/// Offline Native Desktop & Mobile transport backed by `flutter_rust_bridge =2.13.0`.
final class FrbNativeTransport implements AifinaTransport, ManagedFormTransport, ConfirmationTransport, PrimaryDocTransport {
  FrbNativeTransport(this._invoker);

  final NativeRustBridgeInvoker _invoker;

  Future<T> _invoke<T>(Future<T> Function() call) async {
    try {
      return await call();
    } on RustPanicContainedException catch (err) {
      throw err.toProblemDetails();
    }
  }

  @override
  Future<Map<String, Object?>> confirmation(Map<String, Object?> rpc) =>
      _invoke(() => (_invoker as FrbNativeRustBridgeInvoker).readMigration('/mcp/v1', _formJson(rpc)));

  @override
  Future<Map<String, Object?>> formRequest(bool edit, Map<String, Object?> input) =>
      _invoke(() => (_invoker as FrbNativeRustBridgeInvoker).formRequest(edit, _formJson(input)));

  @override
  Future<Map<String, Object?>> readPrimaryDoc(String docId) async =>
      _unwrapPrimaryDoc(
        await _invoke(
          () => (_invoker as FrbNativeRustBridgeInvoker).readMigration(
            _primaryReadView,
            _formJson(<String, Object?>{'id': docId}),
          ),
        ),
      );

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async {
    String? expectedDocId;
    if (envelope.commandType == _primaryCreateCmd) {
      expectedDocId = PrimaryDocSnapshot.fromCreateEnvelope(envelope).documentId;
    } else if (envelope.commandType == _primaryPostCmd) {
      expectedDocId = _validatePrimaryPostPayload(envelope)?.docId;
    }
    final receipt = _parseCommandReceipt(
      await _invoke(() => _invoker.dispatchCommand(envelope.toJson())),
    );
    if (expectedDocId != null) {
      _verifyReceiptMatchesDoc(receipt, expectedDocId);
    }
    return receipt;
  }

  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async =>
      UiSchemaV2.fromValidatedJson(await _invoke(() => _invoker.fetchUiSchemaV2(schemaId)));

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) => _invoke(() => _invoker.renderDocumentPdfA(
        templateId: templateId, documentId: documentId, standard: standard,
      ));

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) =>
      _invoke(() => _invoker.loadAttachmentBytes(attachmentId, maxWidthPx: maxWidthPx));

  @override
  Stream<IntentEvent> watchIntents() => _invoker.subscribeIntents();

  @override
  Future<ShutdownReport?> suspendStorage() async {
    final Map<String, Object?> raw = await _invoke(_invoker.suspendStorage);
    return ShutdownReport.fromJson(raw);
  }

  @override
  Future<void> resumeStorage() => _invoke(_invoker.resumeStorage);

  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async {
    final Map<String, Object?> raw = await _invoke(() => _invoker.shutdownGraceful(timeoutMs));
    return ShutdownReport.fromJson(raw);
  }

  @override
  Future<void> dispose() async {
    await shutdownGraceful();
  }
}

/// Low-level HTTP executor injectable for deterministic unit testing of `HttpWsTransport`.
typedef HttpJsonExecutor = Future<({int statusCode, Map<String, Object?> body})> Function({
  required String method,
  required Uri uri,
  required Map<String, String> headers,
  String? bodyJson,
});

/// Cloud & On-Prem HTTPS + WebSocket transport communicating with `crates/aifina-api`.
final class HttpWsTransport implements AifinaTransport, ManagedFormTransport, ConfirmationTransport, PrimaryDocTransport {
  HttpWsTransport({
    required Uri baseUri,
    String apiVersion = '2026-10-01',
    HttpJsonExecutor? httpExecutor,
    Stream<IntentEvent>? intentStream,
  })  : _baseUri = _requireSecureBase(baseUri),
        _apiVersion = apiVersion,
        _httpExecutor = httpExecutor,
        _intentStream = intentStream;

  final Uri _baseUri;
  final String _apiVersion;
  final HttpJsonExecutor? _httpExecutor;
  final Stream<IntentEvent>? _intentStream;
  final HttpClient _client = HttpClient()
    ..connectionTimeout = const Duration(seconds: 15);

  /// Every request carries the bearer token, so a cleartext base is refused unless it is loopback
  /// (local development server).
  static Uri _requireSecureBase(Uri baseUri) {
    final bool loopback = baseUri.host == 'localhost' ||
        baseUri.host == '127.0.0.1' ||
        baseUri.host == '::1';
    if (baseUri.scheme == 'https' || (baseUri.scheme == 'http' && loopback)) {
      return baseUri;
    }
    throw ArgumentError.value(
      baseUri.scheme,
      'baseUri.scheme',
      'must be https (http is accepted for loopback hosts only)',
    );
  }

  Future<({int statusCode, Map<String, Object?> body})> _sendJson({
    required String method,
    required String path,
    Map<String, String> extraHeaders = const <String, String>{},
    String? bodyJson,
  }) async {
    final Uri uri = _baseUri.resolve(path);
    final Map<String, String> headers = <String, String>{
      HttpHeaders.acceptHeader: 'application/json',
      'AiFina-Version': _apiVersion,
      if (bodyJson != null) HttpHeaders.contentTypeHeader: 'application/json; charset=utf-8',
      if (Platform.environment['AIFINA_BEARER_TOKEN'] case final String token) HttpHeaders.authorizationHeader:'Bearer $token',
      ...extraHeaders,
    };

    if (_httpExecutor != null) {
      final result = await _httpExecutor(
        method: method,
        uri: uri,
        headers: headers,
        bodyJson: bodyJson,
      );
      return _checked(result.statusCode, result.body);
    }

    final HttpClientRequest req = await _client.openUrl(method, uri);
    headers.forEach(req.headers.set);
    if (bodyJson != null) {
      req.write(bodyJson);
    }
    final HttpClientResponse res;
    final String text;
    try {
      res = await req.close().timeout(const Duration(seconds: 60));
      text = await utf8.decodeStream(res).timeout(const Duration(seconds: 60));
    } on TimeoutException {
      // `Future.timeout` only stops waiting; abort so the socket is not held open by a stalled peer.
      req.abort();
      rethrow;
    }
    final Object? decoded;
    try {
      decoded = text.isEmpty ? <String, Object?>{} : jsonDecode(text);
    } on FormatException {
      // A proxy/gateway error page is not JSON. Surface the status only: the raw FormatException
      // message quotes the response body, and the caller would otherwise lose the HTTP status.
      throw ProblemDetails(
        type: 'urn:aifina:problem:client:invalid-response',
        code: 'aifina.client.invalid_response',
        status: res.statusCode,
        title: 'Invalid server response',
        detail: 'HTTP ${res.statusCode}: response body was not valid JSON',
      );
    }
    final Map<String, Object?> map =
        decoded is Map<String, Object?> ? decoded : <String, Object?>{};
    return _checked(res.statusCode, map);
  }

  ({int statusCode, Map<String, Object?> body}) _checked(int statusCode, Map<String, Object?> body) {
    if (statusCode >= 200 && statusCode < 300) return (statusCode: statusCode, body: body);
    throw ProblemDetails.fromJson(<String, Object?>{
      ...body,
      'status': statusCode,
    });
  }

  @override
  Future<Map<String,Object?>> confirmation(Map<String,Object?> rpc) async {
    final reply=await _sendJson(method:'POST',path:'/mcp/v1',extraHeaders:{'MCP-Protocol-Version':'2026-07-28','MCP-Method':'tools/call','MCP-Name':'aifina_edo_post_primary_doc'},bodyJson:_formJson(rpc));
    return reply.body;
  }
  @override
  Future<Map<String,Object?>> formRequest(bool edit,Map<String,Object?> input) async {
    final reply=await _sendJson(method:'POST',path:edit?'/api/v1/ui/form-preview':'/api/v1/analytics/grid-window', bodyJson:_formJson(input));
    return reply.body;
  }

  @override
  Future<Map<String, Object?>> readPrimaryDoc(String docId) async {
    final reply = await _sendJson(
      method: 'GET',
      path: '/api/v1/docs/primary/${Uri.encodeComponent(docId)}',
    );
    return _unwrapPrimaryDoc(reply.body);
  }

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) async {
    final String path;
    final String bodyJson;
    String? expectedDocId;
    if (envelope.commandType == _primaryCreateCmd) {
      final snapshot = PrimaryDocSnapshot.fromCreateEnvelope(envelope);
      expectedDocId = snapshot.documentId;
      path = '/api/v1/docs/primary';
      bodyJson = snapshot.canonicalPayloadJcs;
    } else if (envelope.commandType == _primaryPostCmd) {
      final validated = _validatePrimaryPostPayload(envelope);
      if (validated != null) {
        expectedDocId = validated.docId;
        path = '/api/v1/docs/primary/${Uri.encodeComponent(validated.docId)}/post';
        bodyJson = _formJson(validated.body);
      } else {
        path = '/api/v1/commands/${Uri.encodeComponent(envelope.commandType)}';
        bodyJson = jsonEncode(envelope.toJson());
      }
    } else if (envelope.commandType == _redStornoCmd) {
      final validated = _validateRedStornoPayload(envelope);
      path = '/api/v1/ledger/entries/${Uri.encodeComponent(validated.entryId)}/red-storno';
      bodyJson = validated.bodyJson;
    } else {
      path = '/api/v1/commands/${Uri.encodeComponent(envelope.commandType)}';
      bodyJson = jsonEncode(envelope.toJson());
    }
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'POST',
      path: path,
      extraHeaders: <String, String>{
        'Idempotency-Key': envelope.idempotencyKey,
      },
      bodyJson: bodyJson,
    );
    final receipt = _parseCommandReceipt(res.body);
    if (expectedDocId != null) {
      _verifyReceiptMatchesDoc(receipt, expectedDocId);
    }
    return receipt;
  }

  @override
  Future<UiSchemaV2> fetchUiSchemaV2(String schemaId) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'GET',
      path: '/api/v1/ui/screens/${Uri.encodeComponent(schemaId)}',
    );
    return UiSchemaV2.fromValidatedJson(res.body);
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'POST',
      path: '/api/v1/render/pdf-a',
      bodyJson: jsonEncode(<String, String>{
        'templateId': templateId,
        'documentId': documentId,
        'standard': standard,
      }),
    );
    final String b64 = (res.body['pdfBase64'] ?? '') as String;
    final Uint8List bytes = Uint8List.fromList(base64Decode(b64));
    return (
      meta: BinaryDocumentMeta(
        mimeType: (res.body['mimeType'] ?? 'application/pdf') as String,
        pdfStandard: (res.body['pdfStandard'] ?? standard) as String,
        sha256Hex: (res.body['sha256Hex'] ?? '') as String,
        pageCount: (res.body['pageCount'] as num?)?.toInt() ?? 1,
      ),
      bytes: bytes,
    );
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async {
    final ({int statusCode, Map<String, Object?> body}) res = await _sendJson(
      method: 'GET',
      path: '/api/v1/attachments/${Uri.encodeComponent(attachmentId)}',
    );
    final String b64 = (res.body['bytesBase64'] ?? '') as String;
    return Uint8List.fromList(base64Decode(b64));
  }

  @override
  Stream<IntentEvent> watchIntents() =>
      _intentStream ?? const Stream<IntentEvent>.empty();

  @override
  Future<ShutdownReport?> suspendStorage() async => null;

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500}) async => null;

  @override
  Future<void> dispose() async {
    _client.close(force: true);
  }
}
