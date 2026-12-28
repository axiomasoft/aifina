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
import 'package:crypto/crypto.dart';

import 'seat_lease.dart';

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
export 'seat_lease.dart';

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
const String _handoffFormatV2 = 'aifina.primary_handoff/v2';
final RegExp _scaled11Re = RegExp(r'^(?:0|-?[1-9][0-9]{0,28})$');

String _jcsSha256Hex(Object? value) =>
    sha256.convert(utf8.encode(jsonEncode(value))).toString();

String _computeRequestDigest({
  required String commandType,
  required String orgId,
  required String idempotencyKey,
  required String bodyJcs,
}) =>
    _jcsSha256Hex(<String>[commandType, orgId, idempotencyKey, bodyJcs]);

String _computeActionIntentDigest(String bodyJcs) =>
    'sha256:${sha256.convert(utf8.encode(bodyJcs))}';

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

ProblemDetails _primaryForbidden(String code, String detail) => ProblemDetails(
      type: 'urn:aifina:problem:client:primary_doc_forbidden',
      code: code,
      status: 403,
      title: 'Primary document access denied',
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
    this.traces = const <Map<String, String>>[],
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
  final List<Map<String, String>> traces;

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
        'traces': <Object?>[
          for (final t in traces) <String, Object?>{'id': t['id']!, 'code': t['code']!},
        ],
      };

  factory PrimaryDocLineSnapshot.fromJson(Map<String, Object?> json, String currency) {
    final id = json['id'];
    if (id is! String || id.trim().isEmpty) {
      throw _primaryInvalid('line.id must be a non-empty string');
    }
    final qty = _parseStrictScaled11(json['qty_scaled_11'], 'lines[$id].qty_scaled_11');
    final price = _parseStrictScaled11(json['price_scaled_11'], 'lines[$id].price_scaled_11');
    // Match `crates/aifina-docs/src/scaled_qty_price.rs:129`: unit price and VAT rate
    // numerator cannot be negative; signed corrections use negative `qty_scaled_11`.
    if (BigInt.parse(price).isNegative) {
      throw _primaryInvalid('invalid line identity, price or rate: price_scaled_11 must be >= 0');
    }
    final rawAccepted = json['accepted_qty_scaled_11'];
    final accepted = rawAccepted == null
        ? null
        : _parseStrictScaled11(rawAccepted, 'lines[$id].accepted_qty_scaled_11');
    final rawRate = json['vat_rate'];
    if (rawRate is! Map<String, Object?> ||
        rawRate['num'] is! int ||
        rawRate['den'] is! int ||
        (rawRate['num'] as int) < 0 ||
        (rawRate['den'] as int) <= 0) {
      throw _primaryInvalid('lines[$id].vat_rate requires integer num >= 0 and den > 0');
    }
    final rounding = json['rounding'];
    if (rounding is! String || rounding.trim().isEmpty) {
      throw _primaryInvalid('lines[$id].rounding must be explicitly specified');
    }
    final totals = _parseAmounts(json['totals'], 'lines[$id].totals', currency);
    final traces = <Map<String, String>>[];
    final rawTraces = json['traces'];
    if (rawTraces != null) {
      if (rawTraces is! List<Object?>) {
        throw _primaryInvalid('lines[$id].traces must be a list');
      }
      final seenTraces = <String>{};
      for (final rawTrace in rawTraces) {
        if (rawTrace is! Map<String, Object?>) {
          throw _primaryInvalid('lines[$id].traces entries must be objects');
        }
        final traceId = rawTrace['id'];
        final code = rawTrace['code'];
        if (traceId is! String ||
            traceId.trim().isEmpty ||
            code is! String ||
            code.trim().isEmpty ||
            !seenTraces.add(traceId)) {
          throw _primaryInvalid('invalid or duplicate marking evidence in lines[$id]');
        }
        traces.add(<String, String>{'id': traceId, 'code': code});
      }
    }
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
      traces: List<Map<String, String>>.unmodifiable(traces),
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
    this.kind = 'UPD_503',
    this.economicDate = '',
    this.docSignedOn = '',
    this.edoReceivedOn,
    this.acceptedOn,
    this.buyerAcceptCode,
    this.advanceInvoices = const <Map<String, String>>[],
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
  final String kind;
  final String economicDate;
  final String docSignedOn;
  final String? edoReceivedOn;
  final String? acceptedOn;
  final String? buyerAcceptCode;
  final List<Map<String, String>> advanceInvoices;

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

  static List<Map<String, String>> _parseAdvanceInvoices(Object? raw) {
    if (raw == null) return const <Map<String, String>>[];
    if (raw is! List<Object?>) {
      throw _primaryInvalid('document.advance_invoices must be a list');
    }
    final out = <Map<String, String>>[];
    for (final item in raw) {
      if (item is! Map<String, Object?>) {
        throw _primaryInvalid('advance_invoices entry must be an object');
      }
      final id = item['id'];
      final advId = item['advance_invoice_id'];
      final num = item['invoice_number'];
      final date = item['invoice_date'];
      if (id is! String ||
          id.trim().isEmpty ||
          advId is! String ||
          advId.trim().isEmpty ||
          num is! String ||
          num.trim().isEmpty ||
          date is! String ||
          date.trim().isEmpty) {
        throw _primaryInvalid('invalid advance invoice reference');
      }
      out.add(<String, String>{
        'id': id,
        'advance_invoice_id': advId,
        'invoice_number': num,
        'invoice_date': date,
      });
    }
    return List<Map<String, String>>.unmodifiable(out);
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
    final kind = rawHeader['kind'];
    if (kind is! String || kind.trim().isEmpty) {
      throw _primaryInvalid('document.header.kind must be a non-empty string');
    }
    final economicDate = rawHeader['economic_date'];
    final docSignedOn = rawHeader['doc_signed_on'];
    if (economicDate is! String ||
        economicDate.trim().isEmpty ||
        docSignedOn is! String ||
        docSignedOn.trim().isEmpty) {
      throw _primaryInvalid('document.header.economic_date and doc_signed_on are required');
    }
    final edoReceivedOn = rawHeader['edo_received_on'];
    final acceptedOn = rawHeader['accepted_on'];
    final buyerAcceptCode = rawHeader['buyer_accept_code'];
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
    final traceIds = <String>{};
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
      for (final trace in snap.traces) {
        if (!traceIds.add(trace['id']!)) {
          throw _primaryInvalid('duplicate marking evidence id: ${trace['id']}');
        }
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
    final advances = _parseAdvanceInvoices(document['advance_invoices']);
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
      kind: kind,
      economicDate: economicDate,
      docSignedOn: docSignedOn,
      edoReceivedOn: edoReceivedOn is String ? edoReceivedOn : null,
      acceptedOn: acceptedOn is String ? acceptedOn : null,
      buyerAcceptCode: buyerAcceptCode is String ? buyerAcceptCode : null,
      advanceInvoices: advances,
    );
  }

  /// Compares a frozen snapshot against an N13 `docs.primary` read-back payload.
  /// Returns an empty list on exact equality or explicit mismatch descriptions otherwise.
  List<String> compareWithReadBack(Map<String, Object?> rawDoc) {
    final diffs = <String>[];
    final envelopeOrg = rawDoc['orgId'] ?? rawDoc['org_id'];
    if (envelopeOrg is String && envelopeOrg.isNotEmpty && envelopeOrg != orgId) {
      diffs.add('orgId mismatch: expected $orgId, got $envelopeOrg');
    }
    final doc = _unwrapPrimaryDoc(rawDoc);
    final docOrg = doc['orgId'] ?? doc['org_id'];
    if (docOrg is String && docOrg.isNotEmpty && docOrg != orgId) {
      diffs.add('orgId mismatch: expected $orgId, got $docOrg');
    }
    final rawHeader = doc['header'];
    if (rawHeader is! Map<String, Object?>) {
      return <String>['missing header in read-back'];
    }
    if (rawHeader['id'] != documentId) {
      diffs.add('documentId mismatch: expected $documentId, got ${rawHeader['id']}');
    }
    if (kind.isNotEmpty && rawHeader['kind'] != kind) {
      diffs.add('header.kind mismatch: expected $kind, got ${rawHeader['kind']}');
    }
    if (economicDate.isNotEmpty && rawHeader['economic_date'] != economicDate) {
      diffs.add('header.economic_date mismatch: expected $economicDate, got ${rawHeader['economic_date']}');
    }
    if (docSignedOn.isNotEmpty && rawHeader['doc_signed_on'] != docSignedOn) {
      diffs.add('header.doc_signed_on mismatch: expected $docSignedOn, got ${rawHeader['doc_signed_on']}');
    }
    if (rawHeader['edo_received_on'] != edoReceivedOn) {
      diffs.add('header.edo_received_on mismatch: expected $edoReceivedOn, got ${rawHeader['edo_received_on']}');
    }
    if (rawHeader['accepted_on'] != acceptedOn) {
      diffs.add('header.accepted_on mismatch: expected $acceptedOn, got ${rawHeader['accepted_on']}');
    }
    if (rawHeader['buyer_accept_code'] != buyerAcceptCode) {
      diffs.add('header.buyer_accept_code mismatch: expected $buyerAcceptCode, got ${rawHeader['buyer_accept_code']}');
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
      if (jsonEncode(readLine.traces) != jsonEncode(expected.traces)) {
        diffs.add('line ${readLine.lineId} traces mismatch');
      }
    }
    for (final id in lines.keys) {
      if (!seen.contains(id)) {
        diffs.add('missing line in read-back: $id');
      }
    }
    try {
      final readAdvances = _parseAdvanceInvoices(doc['advance_invoices']);
      if (jsonEncode(readAdvances) != jsonEncode(advanceInvoices)) {
        diffs.add('advance_invoices mismatch');
      }
    } on ProblemDetails catch (p) {
      diffs.add('advance_invoices invalid: ${p.detail}');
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
        'kind': kind,
        'economicDate': economicDate,
        'docSignedOn': docSignedOn,
        'edoReceivedOn': edoReceivedOn,
        'acceptedOn': acceptedOn,
        'buyerAcceptCode': buyerAcceptCode,
        'totals': <String, Object?>{
          'net': net.toJson(),
          'vat': vat.toJson(),
          'gross': gross.toJson(),
        },
        'lines': <Object?>[for (final l in lines.values) l.toJson()],
        'advanceInvoices': <Object?>[for (final a in advanceInvoices) a],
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
    final rawAdv = json['advanceInvoices'];
    final advances = rawAdv == null
        ? const <Map<String, String>>[]
        : _parseAdvanceInvoices(rawAdv);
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
      kind: (json['kind'] as String?) ?? 'UPD_503',
      economicDate: (json['economicDate'] as String?) ?? '',
      docSignedOn: (json['docSignedOn'] as String?) ?? '',
      edoReceivedOn: json['edoReceivedOn'] as String?,
      acceptedOn: json['acceptedOn'] as String?,
      buyerAcceptCode: json['buyerAcceptCode'] as String?,
      advanceInvoices: advances,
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
  if (resources is! Map<String, Object?>) {
    throw _primaryInvalid('docs.post_primary requires resources map keyed by line id');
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

/// Parsed receipt binding preserving N13 `CreateBinding`/`PostBinding` metadata.
final class PrimaryDocReceiptBinding {
  const PrimaryDocReceiptBinding({
    required this.aggregateId,
    this.orgId,
    this.revision,
    this.requestDigest,
    this.hasExplicitVersion = false,
    this.newVersion,
  });

  final String aggregateId;
  final String? orgId;
  final int? revision;
  final String? requestDigest;
  final bool hasExplicitVersion;
  final int? newVersion;

  bool get hasBindingFields =>
      (orgId != null && orgId!.isNotEmpty) ||
      revision != null ||
      (requestDigest != null && requestDigest!.isNotEmpty);
}

({CommandReceipt receipt, PrimaryDocReceiptBinding binding}) _parseCommandReceiptWithBinding(
  Map<String, Object?> body,
) {
  final data = body['data'];
  final meta = body['meta'];
  final Map<String, Object?> payload;
  final String cmdReceiptId;
  final bool idempotencyReplayed;
  if (data is Map<String, Object?> && meta is Map<String, Object?>) {
    payload = data;
    cmdReceiptId = (meta['cmdReceiptId'] ?? meta['cmd_receipt_id'] ?? '') as String;
    idempotencyReplayed =
        (meta['idempotencyReplayed'] ?? meta['idempotency_replayed'] ?? false) as bool;
  } else {
    payload = body;
    cmdReceiptId = (body['cmdReceiptId'] ?? body['cmd_receipt_id'] ?? '') as String;
    idempotencyReplayed =
        (body['idempotencyReplayed'] ?? body['idempotency_replayed'] ?? false) as bool;
  }

  final aggregateId = (payload['aggregateId'] ??
          payload['aggregate_id'] ??
          payload['docId'] ??
          payload['doc_id'] ??
          payload['stornoEntryId'] ??
          payload['entryId'] ??
          '') as String;
  final rawOrgId = payload['orgId'] ?? payload['org_id'];
  final orgId = rawOrgId is String && rawOrgId.isNotEmpty ? rawOrgId : null;
  final rawRevision = payload['revision'];
  final revision = rawRevision is int ? rawRevision : null;
  final rawDigest = payload['requestDigest'] ?? payload['request_digest'];
  final requestDigest = rawDigest is String && rawDigest.isNotEmpty ? rawDigest : null;
  final rawVer = payload['newVersion'] ?? payload['new_version'];
  final explicitNewVersion = rawVer is int ? rawVer : (rawVer is num ? rawVer.toInt() : null);
  final effectiveVersion = revision ?? explicitNewVersion ?? 0;
  final hasExplicitVersion = revision != null || (explicitNewVersion != null && explicitNewVersion > 0);
  final rawTs = payload['committedAtUtcMs'] ?? payload['committed_at_utc_ms'];
  final receipt = CommandReceipt(
    cmdReceiptId: cmdReceiptId,
    aggregateId: aggregateId,
    newVersion: effectiveVersion,
    idempotencyReplayed: idempotencyReplayed,
    committedAtUtcMs: rawTs is num ? rawTs.toInt() : 0,
  );
  final binding = PrimaryDocReceiptBinding(
    aggregateId: aggregateId,
    orgId: orgId,
    revision: revision,
    requestDigest: requestDigest,
    hasExplicitVersion: hasExplicitVersion,
    newVersion: explicitNewVersion,
  );
  return (receipt: receipt, binding: binding);
}

/// Evaluates whether a command receipt matches the sent command and whether it
/// carries sufficient proof to confirm the attempt.
({List<String> mismatches, bool verifiedProof}) _verifyReceiptBinding({
  required String commandType,
  required String expectedOrgId,
  required String expectedDocId,
  required int expectedRevision,
  required String expectedRequestDigest,
  required CommandReceipt receipt,
  required PrimaryDocReceiptBinding binding,
  int? envelopeExpectedVersion,
}) {
  final mismatches = <String>[];
  if (receipt.cmdReceiptId.isEmpty) {
    mismatches.add('missing cmdReceiptId in receipt');
  }
  if (receipt.aggregateId.isEmpty) {
    mismatches.add('missing aggregateId in receipt');
  } else if (receipt.aggregateId != expectedDocId) {
    mismatches.add('receipt aggregateId ${receipt.aggregateId} != $expectedDocId');
  }
  if (binding.orgId != null && binding.orgId != expectedOrgId) {
    mismatches.add('receipt orgId ${binding.orgId} != $expectedOrgId');
  }
  if (binding.requestDigest != null && binding.requestDigest != expectedRequestDigest) {
    mismatches.add('receipt requestDigest mismatch');
  }

  bool cryptoBound = false;
  bool versionBound = false;

  if (commandType == _primaryPostCmd) {
    if (binding.revision != null) {
      if (binding.revision != expectedRevision) {
        mismatches.add('receipt revision ${binding.revision} != $expectedRevision');
      } else {
        versionBound = true;
      }
    } else if (binding.newVersion != null && binding.newVersion! > 0) {
      final wanted = (envelopeExpectedVersion != null && envelopeExpectedVersion > 0)
          ? envelopeExpectedVersion
          : expectedRevision;
      if (binding.newVersion != wanted) {
        mismatches.add('receipt newVersion ${binding.newVersion} != $wanted');
      } else {
        versionBound = true;
      }
    }
    cryptoBound = binding.orgId == expectedOrgId &&
        binding.requestDigest == expectedRequestDigest &&
        binding.revision == expectedRevision &&
        receipt.aggregateId == expectedDocId;
  } else {
    // `docs.create_primary`
    if (binding.revision != null) {
      final wanted = expectedRevision > 0 ? expectedRevision : 1;
      if (binding.revision != wanted) {
        mismatches.add('receipt revision ${binding.revision} != $wanted');
      } else {
        versionBound = true;
      }
    } else if (binding.newVersion != null && binding.newVersion! > 0) {
      if (expectedRevision > 0 && binding.newVersion != expectedRevision) {
        mismatches.add('receipt newVersion ${binding.newVersion} != $expectedRevision');
      } else {
        versionBound = true;
      }
    }
    cryptoBound = binding.orgId == expectedOrgId &&
        binding.requestDigest == expectedRequestDigest &&
        receipt.aggregateId == expectedDocId;
  }

  if (mismatches.isNotEmpty) {
    return (mismatches: mismatches, verifiedProof: false);
  }
  return (mismatches: const <String>[], verifiedProof: cryptoBound || versionBound);
}

/// Authenticated execution context isolating persisted pending attempts (mirrors Rust `IntentScope`).
final class PrimaryDocHandoffScope {
  const PrimaryDocHandoffScope({
    required this.profile,
    required this.databaseId,
    required this.orgId,
    required this.actorId,
  });

  final String profile;
  final String databaseId;
  final String orgId;
  final String actorId;

  bool get isValid =>
      profile.trim().isNotEmpty &&
      databaseId.trim().isNotEmpty &&
      orgId.trim().isNotEmpty &&
      actorId.trim().isNotEmpty;

  String get storageKey => '$profile\u0000$databaseId\u0000$orgId\u0000$actorId';

  Map<String, Object?> toJson() => <String, Object?>{
        'profile': profile,
        'databaseId': databaseId,
        'orgId': orgId,
        'actorId': actorId,
      };

  factory PrimaryDocHandoffScope.fromJson(Map<String, Object?> json) =>
      PrimaryDocHandoffScope(
        profile: json['profile']! as String,
        databaseId: json['databaseId']! as String,
        orgId: json['orgId']! as String,
        actorId: json['actorId']! as String,
      );

  @override
  bool operator ==(Object other) =>
      other is PrimaryDocHandoffScope &&
      other.profile == profile &&
      other.databaseId == databaseId &&
      other.orgId == orgId &&
      other.actorId == actorId;

  @override
  int get hashCode => Object.hash(profile, databaseId, orgId, actorId);
}

/// Persistence port keeping pending primary-document attempts outside widgets and restarts.
abstract interface class PrimaryDocHandoffStore {
  String? read();
  void write(String raw);
}

/// In-memory persistence store suitable for isolated tests.
final class InMemoryPrimaryDocHandoffStore implements PrimaryDocHandoffStore {
  InMemoryPrimaryDocHandoffStore([this._raw]);
  String? _raw;

  @override
  String? read() => _raw;

  @override
  void write(String raw) {
    _raw = raw;
  }
}

/// Atomic file-backed persistence store surviving client restarts and version swaps.
final class FilePrimaryDocHandoffStore implements PrimaryDocHandoffStore {
  FilePrimaryDocHandoffStore(this.file);
  final File file;

  @override
  String? read() {
    if (!file.existsSync()) return null;
    return file.readAsStringSync();
  }

  @override
  void write(String raw) {
    file.parent.createSync(recursive: true);
    final tmp = File('${file.path}.tmp.${pid}');
    tmp.writeAsStringSync(raw, flush: true);
    tmp.renameSync(file.path);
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
    required this.originClientVersion,
    this.commandType = _primaryCreateCmd,
    this.snapshot,
    this.postBodyJcs,
    this.expectedRevision = 0,
    this.expectedRequestDigest,
    this.attemptSeq = 0,
    this.scope,
    this.reconciledByClientVersion,
    this.cmdReceiptId,
    this.confirmedVersion,
    this.verifiedBinding = false,
    this.requiresReconciliation = false,
    this.bindingOrgId,
    this.bindingRevision,
    this.bindingRequestDigest,
    this.idempotencyReplayed = false,
    this.mismatches = const <String>[],
    this.lastErrorCode,
  });

  final String orgId;
  final String documentId;
  final String cmdId;
  final String idempotencyKey;
  final String commandType;
  final PrimaryDocHandoffStatus status;
  final PrimaryDocSnapshot? snapshot;
  final String? postBodyJcs;
  final int expectedRevision;
  final String? expectedRequestDigest;
  final int attemptSeq;
  final PrimaryDocHandoffScope? scope;
  final String originClientVersion;
  final String? reconciledByClientVersion;
  final String? cmdReceiptId;
  final int? confirmedVersion;
  final bool verifiedBinding;
  final bool requiresReconciliation;
  final String? bindingOrgId;
  final int? bindingRevision;
  final String? bindingRequestDigest;
  final bool idempotencyReplayed;
  final List<String> mismatches;
  final String? lastErrorCode;

  String get canonicalBodyJcs =>
      commandType == _primaryCreateCmd ? (snapshot?.canonicalPayloadJcs ?? '') : (postBodyJcs ?? '');

  PrimaryDocPendingRecord copyWith({
    PrimaryDocHandoffStatus? status,
    String? reconciledByClientVersion,
    String? cmdReceiptId,
    int? confirmedVersion,
    bool? verifiedBinding,
    bool? requiresReconciliation,
    String? bindingOrgId,
    int? bindingRevision,
    String? bindingRequestDigest,
    bool? idempotencyReplayed,
    List<String>? mismatches,
    String? lastErrorCode,
  }) =>
      PrimaryDocPendingRecord(
        orgId: orgId,
        documentId: documentId,
        cmdId: cmdId,
        idempotencyKey: idempotencyKey,
        commandType: commandType,
        status: status ?? this.status,
        snapshot: snapshot,
        postBodyJcs: postBodyJcs,
        expectedRevision: expectedRevision,
        expectedRequestDigest: expectedRequestDigest,
        attemptSeq: attemptSeq,
        scope: scope,
        originClientVersion: originClientVersion,
        reconciledByClientVersion: reconciledByClientVersion ?? this.reconciledByClientVersion,
        cmdReceiptId: cmdReceiptId ?? this.cmdReceiptId,
        confirmedVersion: confirmedVersion ?? this.confirmedVersion,
        verifiedBinding: verifiedBinding ?? this.verifiedBinding,
        requiresReconciliation: requiresReconciliation ?? this.requiresReconciliation,
        bindingOrgId: bindingOrgId ?? this.bindingOrgId,
        bindingRevision: bindingRevision ?? this.bindingRevision,
        bindingRequestDigest: bindingRequestDigest ?? this.bindingRequestDigest,
        idempotencyReplayed: idempotencyReplayed ?? this.idempotencyReplayed,
        mismatches: mismatches ?? this.mismatches,
        lastErrorCode: lastErrorCode ?? this.lastErrorCode,
      );

  Map<String, Object?> toJson() => <String, Object?>{
        'orgId': orgId,
        'documentId': documentId,
        'cmdId': cmdId,
        'idempotencyKey': idempotencyKey,
        'commandType': commandType,
        'status': status.name,
        if (snapshot != null) 'snapshot': snapshot!.toJson(),
        if (postBodyJcs != null) 'postBodyJcs': postBodyJcs,
        'expectedRevision': expectedRevision,
        if (expectedRequestDigest != null) 'expectedRequestDigest': expectedRequestDigest,
        'attemptSeq': attemptSeq,
        if (scope != null) 'scope': scope!.toJson(),
        'originClientVersion': originClientVersion,
        if (reconciledByClientVersion != null)
          'reconciledByClientVersion': reconciledByClientVersion,
        if (cmdReceiptId != null) 'cmdReceiptId': cmdReceiptId,
        if (confirmedVersion != null) 'confirmedVersion': confirmedVersion,
        'verifiedBinding': verifiedBinding,
        'requiresReconciliation': requiresReconciliation,
        if (bindingOrgId != null) 'bindingOrgId': bindingOrgId,
        if (bindingRevision != null) 'bindingRevision': bindingRevision,
        if (bindingRequestDigest != null) 'bindingRequestDigest': bindingRequestDigest,
        'idempotencyReplayed': idempotencyReplayed,
        'mismatches': mismatches,
        if (lastErrorCode != null) 'lastErrorCode': lastErrorCode,
      };

  factory PrimaryDocPendingRecord.fromJson(Map<String, Object?> json, {bool legacyV1 = false}) {
    final rawSnap = json['snapshot'];
    final snap = rawSnap is Map<String, Object?> ? PrimaryDocSnapshot.fromJson(rawSnap) : null;
    final rawScope = json['scope'];
    final status = PrimaryDocHandoffStatus.values.byName(json['status']! as String);
    final cmdType = (json['commandType'] as String?) ?? _primaryCreateCmd;
    final orgId = json['orgId']! as String;
    final idemKey = json['idempotencyKey']! as String;
    final postBody = json['postBodyJcs'] as String?;
    final bodyJcs = cmdType == _primaryCreateCmd ? (snap?.canonicalPayloadJcs ?? '') : (postBody ?? '');
    final computedDigest = (bodyJcs.isNotEmpty)
        ? _computeRequestDigest(
            commandType: cmdType,
            orgId: orgId,
            idempotencyKey: idemKey,
            bodyJcs: bodyJcs,
          )
        : null;
    final storedVerified = (json['verifiedBinding'] as bool?) ?? false;
    final verified = legacyV1 ? false : storedVerified;
    final reqRec = legacyV1
        ? (status == PrimaryDocHandoffStatus.pendingUnknown || !verified)
        : ((json['requiresReconciliation'] as bool?) ?? false);
    return PrimaryDocPendingRecord(
      orgId: orgId,
      documentId: json['documentId']! as String,
      cmdId: json['cmdId']! as String,
      idempotencyKey: idemKey,
      commandType: cmdType,
      status: status,
      snapshot: snap,
      postBodyJcs: postBody,
      expectedRevision: (json['expectedRevision'] as int?) ?? snap?.expectedRevision ?? 0,
      expectedRequestDigest: (json['expectedRequestDigest'] as String?) ?? computedDigest,
      attemptSeq: (json['attemptSeq'] as int?) ?? 0,
      scope: rawScope is Map<String, Object?> ? PrimaryDocHandoffScope.fromJson(rawScope) : null,
      originClientVersion: json['originClientVersion']! as String,
      reconciledByClientVersion: json['reconciledByClientVersion'] as String?,
      cmdReceiptId: json['cmdReceiptId'] as String?,
      confirmedVersion: json['confirmedVersion'] as int?,
      verifiedBinding: verified,
      requiresReconciliation: reqRec,
      bindingOrgId: json['bindingOrgId'] as String?,
      bindingRevision: json['bindingRevision'] as int?,
      bindingRequestDigest: json['bindingRequestDigest'] as String?,
      idempotencyReplayed: (json['idempotencyReplayed'] as bool?) ?? false,
      mismatches: ((json['mismatches'] as List<Object?>?) ?? const <Object?>[]).cast<String>(),
      lastErrorCode: json['lastErrorCode'] as String?,
    );
  }
}

/// Transport-layer coordinator enforcing single-submission semantics, N13 binding & read-back
/// reconciliation, org-scoped write halt on mismatch, and cross-version pending recovery.
final class PrimaryDocHandoffGuard {
  PrimaryDocHandoffGuard({
    String clientVersion = '1.0.0',
    PrimaryDocHandoffScope? scope,
    PrimaryDocHandoffStore? store,
  })  : _clientVersion = clientVersion,
        _scope = scope,
        _store = store {
    if (store != null) {
      final raw = store.read();
      if (raw != null && raw.isNotEmpty) {
        _loadIntoSelf(raw);
      }
    }
  }

  final String _clientVersion;
  PrimaryDocHandoffScope? _scope;
  final PrimaryDocHandoffStore? _store;
  final Map<String, PrimaryDocPendingRecord> _records = <String, PrimaryDocPendingRecord>{};
  final Set<String> _haltedScopes = <String>{};
  final Map<String, String> _retiredKeys = <String, String>{};
  int _nextAttemptSeq = 0;
  int _contextEpoch = 0;

  PrimaryDocHandoffScope? get activeScope => _scope;
  String get clientVersion => _clientVersion;

  static String _contextPrefix(PrimaryDocHandoffScope? scope, String orgId) =>
      scope != null ? scope.storageKey : orgId;

  static String _scopeKey(PrimaryDocHandoffScope? scope, String orgId, String docId) =>
      '${_contextPrefix(scope, orgId)}\u0000$docId';

  static String _retiredKey(PrimaryDocHandoffScope? scope, String orgId, String idemKey) =>
      '${_contextPrefix(scope, orgId)}\u0000$idemKey';

  void _persist() {
    final store = _store;
    if (store != null) {
      store.write(exportJson());
    }
  }

  void _checkActiveScope(String orgId) {
    final scope = _scope;
    if (scope != null && scope.orgId != orgId) {
      throw _primaryForbidden(
        'aifina.auth.org_mismatch',
        'Command orgId $orgId does not match active scope orgId ${scope.orgId}',
      );
    }
  }

  /// Switches the active `(profile, databaseId, orgId, actorId)` context and invalidates
  /// any in-flight async reconciliations from the previous context.
  void setScope(PrimaryDocHandoffScope newScope) {
    if (!newScope.isValid) {
      throw _primaryInvalid('handoff scope fields must be non-empty');
    }
    if (_scope == newScope) return;
    _scope = newScope;
    _contextEpoch++;
  }

  bool writesHaltedForOrg(String orgId, {PrimaryDocHandoffScope? scope}) =>
      _haltedScopes.contains(_contextPrefix(scope ?? _scope, orgId));

  bool isHaltedFor(String orgId, String docId, {PrimaryDocHandoffScope? scope}) {
    final effScope = scope ?? _scope;
    return _haltedScopes.contains(_contextPrefix(effScope, orgId)) ||
        _records[_scopeKey(effScope, orgId, docId)]?.status ==
            PrimaryDocHandoffStatus.mismatchHalted;
  }

  PrimaryDocPendingRecord? recordFor(String orgId, String docId, {PrimaryDocHandoffScope? scope}) =>
      _records[_scopeKey(scope ?? _scope, orgId, docId)];

  bool hasPending(String orgId, String docId, {PrimaryDocHandoffScope? scope}) =>
      _records[_scopeKey(scope ?? _scope, orgId, docId)]?.status ==
      PrimaryDocHandoffStatus.pendingUnknown;

  String exportJson() => jsonEncode(<String, Object?>{
        'formatVersion': _handoffFormatV2,
        'nextAttemptSeq': _nextAttemptSeq,
        'haltedOrgs': _haltedScopes.toList()..sort(),
        'retiredKeys': _retiredKeys,
        'records': <Object?>[for (final r in _records.values) r.toJson()],
      });

  void _loadIntoSelf(String raw) {
    final Object? decoded = jsonDecode(raw);
    if (decoded is! Map<String, Object?>) {
      throw const FormatException('aifina.client.incompatible_handoff_format');
    }
    final format = decoded['formatVersion'];
    final legacyV1 = format == _handoffFormatV1;
    if (!legacyV1 && format != _handoffFormatV2) {
      throw const FormatException('aifina.client.incompatible_handoff_format');
    }
    final rawSeq = decoded['nextAttemptSeq'];
    if (rawSeq is int && rawSeq > _nextAttemptSeq) {
      _nextAttemptSeq = rawSeq;
    }
    final rawHalted = (decoded['haltedOrgs'] as List<Object?>?) ?? const <Object?>[];
    for (final org in rawHalted) {
      if (org is String && org.isNotEmpty) _haltedScopes.add(org);
    }
    final rawRetired = decoded['retiredKeys'];
    if (rawRetired is Map<String, Object?>) {
      for (final entry in rawRetired.entries) {
        if (entry.value is String) {
          _retiredKeys[entry.key] = entry.value! as String;
        }
      }
    }
    final rawRecords = (decoded['records'] as List<Object?>?) ?? const <Object?>[];
    for (final item in rawRecords) {
      final rec = PrimaryDocPendingRecord.fromJson(
        item! as Map<String, Object?>,
        legacyV1: legacyV1,
      );
      if (rec.attemptSeq > _nextAttemptSeq) {
        _nextAttemptSeq = rec.attemptSeq;
      }
      _records[_scopeKey(rec.scope, rec.orgId, rec.documentId)] = rec;
    }
  }

  factory PrimaryDocHandoffGuard.fromJson(
    String raw, {
    required String clientVersion,
    PrimaryDocHandoffScope? scope,
    PrimaryDocHandoffStore? store,
  }) {
    final guard = PrimaryDocHandoffGuard(clientVersion: clientVersion, scope: scope);
    guard._loadIntoSelf(raw);
    if (store != null) {
      store.write(guard.exportJson());
      return PrimaryDocHandoffGuard(
        clientVersion: clientVersion,
        scope: scope,
        store: store,
      );
    }
    return guard;
  }

  void _syncInto(PrimaryDocHandoffGuard? other, PrimaryDocPendingRecord record, {bool halt = false}) {
    if (other == null || identical(other, this)) return;
    final key = _scopeKey(record.scope, record.orgId, record.documentId);
    other._records[key] = record;
    if (record.attemptSeq > other._nextAttemptSeq) {
      other._nextAttemptSeq = record.attemptSeq;
    }
    if (halt) {
      other._haltedScopes.add(_contextPrefix(record.scope, record.orgId));
    }
    other._persist();
  }

  void _checkWriteAllowed({
    required String orgId,
    required String docId,
    required String idempotencyKey,
    required String requestDigest,
  }) {
    _checkActiveScope(orgId);
    final effScope = _scope;
    final key = _scopeKey(effScope, orgId, docId);
    if (isHaltedFor(orgId, docId, scope: effScope)) {
      throw _primaryConflict(
        'aifina.client.primary_doc_write_halted',
        'New writes halted after primary document mismatch; reconcile before retrying.',
      );
    }
    final existing = _records[key];
    if (existing != null && existing.status == PrimaryDocHandoffStatus.pendingUnknown) {
      throw _primaryConflict(
        'aifina.client.primary_doc_pending_outcome',
        'Previous submission for $docId has unknown outcome; reconcile before resending.',
      );
    }
    final retired = _retiredKeys[_retiredKey(effScope, orgId, idempotencyKey)];
    if (retired != null && retired != requestDigest) {
      throw _primaryConflict(
        'aifina.idempotency.payload_mismatch',
        'Corrected submission after definitive rejection must use a new idempotencyKey.',
      );
    }
    if (existing != null &&
        existing.status == PrimaryDocHandoffStatus.definitivelyRejected &&
        existing.idempotencyKey == idempotencyKey &&
        existing.expectedRequestDigest != requestDigest) {
      throw _primaryConflict(
        'aifina.idempotency.payload_mismatch',
        'Corrected submission after definitive rejection must use a new idempotencyKey.',
      );
    }
  }

  PrimaryDocPendingRecord _beginAttempt({
    required CommandEnvelope envelope,
    required String docId,
    required String commandType,
    required int expectedRevision,
    required String expectedRequestDigest,
    PrimaryDocSnapshot? snapshot,
    String? postBodyJcs,
    PrimaryDocHandoffGuard? mirrorGuard,
  }) {
    _checkWriteAllowed(
      orgId: envelope.orgId,
      docId: docId,
      idempotencyKey: envelope.idempotencyKey,
      requestDigest: expectedRequestDigest,
    );
    if (mirrorGuard != null && !identical(mirrorGuard, this)) {
      mirrorGuard._checkWriteAllowed(
        orgId: envelope.orgId,
        docId: docId,
        idempotencyKey: envelope.idempotencyKey,
        requestDigest: expectedRequestDigest,
      );
    }
    final seq = ++_nextAttemptSeq;
    final record = PrimaryDocPendingRecord(
      orgId: envelope.orgId,
      documentId: docId,
      cmdId: envelope.cmdId,
      idempotencyKey: envelope.idempotencyKey,
      commandType: commandType,
      status: PrimaryDocHandoffStatus.pendingUnknown,
      snapshot: snapshot,
      postBodyJcs: postBodyJcs,
      expectedRevision: expectedRevision,
      expectedRequestDigest: expectedRequestDigest,
      attemptSeq: seq,
      scope: _scope,
      originClientVersion: _clientVersion,
    );
    _records[_scopeKey(_scope, envelope.orgId, docId)] = record;
    _persist();
    _syncInto(mirrorGuard, record);
    return record;
  }

  PrimaryDocPendingRecord _recordDispatchError({
    required PrimaryDocPendingRecord record,
    required ProblemDetails err,
    PrimaryDocHandoffGuard? mirrorGuard,
  }) {
    final key = _scopeKey(record.scope, record.orgId, record.documentId);
    if (err.code == 'aifina.client.primary_doc_mismatch') {
      _haltedScopes.add(_contextPrefix(record.scope, record.orgId));
      final updated = record.copyWith(
        status: PrimaryDocHandoffStatus.mismatchHalted,
        mismatches: <String>[err.detail],
        lastErrorCode: err.code,
      );
      _records[key] = updated;
      _persist();
      _syncInto(mirrorGuard, updated, halt: true);
      return updated;
    }
    final definitive = (err.status == 400 || err.status == 422) && !err.retryable;
    if (definitive && record.expectedRequestDigest != null) {
      _retiredKeys[_retiredKey(record.scope, record.orgId, record.idempotencyKey)] =
          record.expectedRequestDigest!;
    }
    final updated = record.copyWith(
      status: definitive
          ? PrimaryDocHandoffStatus.definitivelyRejected
          : PrimaryDocHandoffStatus.pendingUnknown,
      lastErrorCode: err.code,
    );
    _records[key] = updated;
    _persist();
    _syncInto(mirrorGuard, updated);
    return updated;
  }

  PrimaryDocPendingRecord _recordReceiptOutcome({
    required PrimaryDocPendingRecord record,
    required CommandReceipt receipt,
    required PrimaryDocReceiptBinding binding,
    int? envelopeExpectedVersion,
    PrimaryDocHandoffGuard? mirrorGuard,
  }) {
    final key = _scopeKey(record.scope, record.orgId, record.documentId);
    final check = _verifyReceiptBinding(
      commandType: record.commandType,
      expectedOrgId: record.orgId,
      expectedDocId: record.documentId,
      expectedRevision: record.expectedRevision,
      expectedRequestDigest: record.expectedRequestDigest ?? '',
      receipt: receipt,
      binding: binding,
      envelopeExpectedVersion: envelopeExpectedVersion,
    );
    if (check.mismatches.isNotEmpty) {
      _haltedScopes.add(_contextPrefix(record.scope, record.orgId));
      final halted = record.copyWith(
        status: PrimaryDocHandoffStatus.mismatchHalted,
        cmdReceiptId: receipt.cmdReceiptId.isEmpty ? null : receipt.cmdReceiptId,
        bindingOrgId: binding.orgId,
        bindingRevision: binding.revision,
        bindingRequestDigest: binding.requestDigest,
        mismatches: check.mismatches,
        lastErrorCode: 'aifina.client.primary_doc_mismatch',
      );
      _records[key] = halted;
      _persist();
      _syncInto(mirrorGuard, halted, halt: true);
      return halted;
    }

    final int? confirmedVersion = binding.revision ??
        ((binding.newVersion != null && binding.newVersion! > 0) ? binding.newVersion : null);
    final bool isPost = record.commandType == _primaryPostCmd;
    final PrimaryDocPendingRecord updated = record.copyWith(
      status: (isPost && check.verifiedProof)
          ? PrimaryDocHandoffStatus.confirmed
          : PrimaryDocHandoffStatus.pendingUnknown,
      cmdReceiptId: receipt.cmdReceiptId,
      confirmedVersion: confirmedVersion,
      verifiedBinding: check.verifiedProof,
      bindingOrgId: binding.orgId,
      bindingRevision: binding.revision,
      bindingRequestDigest: binding.requestDigest,
      idempotencyReplayed: receipt.idempotencyReplayed,
      lastErrorCode: check.verifiedProof ? null : 'aifina.client.primary_doc_binding_incomplete',
    );
    _records[key] = updated;
    _persist();
    _syncInto(mirrorGuard, updated);
    return updated;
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
    final expectedDigest = _computeRequestDigest(
      commandType: _primaryCreateCmd,
      orgId: snapshot.orgId,
      idempotencyKey: envelope.idempotencyKey,
      bodyJcs: snapshot.canonicalPayloadJcs,
    );
    final _GuardedPrimaryTransport? guarded =
        transport is _GuardedPrimaryTransport ? transport as _GuardedPrimaryTransport : null;
    final PrimaryDocHandoffGuard? mirror = guarded?.handoffGuard;

    final record = _beginAttempt(
      envelope: envelope,
      docId: snapshot.documentId,
      commandType: _primaryCreateCmd,
      expectedRevision: snapshot.expectedRevision,
      expectedRequestDigest: expectedDigest,
      snapshot: snapshot,
      mirrorGuard: mirror,
    );

    final CommandReceipt receipt;
    final PrimaryDocReceiptBinding binding;
    try {
      final result = guarded != null
          ? await guarded._sendCommandWithBinding(envelope, snapshot: snapshot)
          : (
              receipt: await transport.dispatchCommand(envelope),
              binding: PrimaryDocReceiptBinding(
                aggregateId: snapshot.documentId,
              ),
            );
      receipt = result.receipt;
      binding = result.binding;
    } on ProblemDetails catch (err) {
      _recordDispatchError(record: record, err: err, mirrorGuard: mirror);
      rethrow;
    }

    final postReceiptRecord = _recordReceiptOutcome(
      record: record,
      receipt: receipt,
      binding: binding,
      envelopeExpectedVersion: envelope.expectedVersion,
      mirrorGuard: mirror,
    );
    if (postReceiptRecord.status == PrimaryDocHandoffStatus.mismatchHalted) {
      return postReceiptRecord;
    }

    if (transport case final PrimaryDocTransport reader) {
      return reconcile(
        transport: reader,
        orgId: snapshot.orgId,
        docId: snapshot.documentId,
        mirrorGuard: mirror,
      );
    }
    return postReceiptRecord;
  }

  /// Validates an external B38 `GET /api/v1/actions/{attemptKey}/result` response against
  /// the pending record before allowing reconciliation to mark the attempt confirmed.
  bool _applyVerifiedActionResult(
    PrimaryDocPendingRecord record,
    Map<String, Object?> actionResult,
  ) {
    final org = actionResult['orgId'];
    final attemptKey = actionResult['attemptKey'];
    final objectId = actionResult['objectId'];
    final receiptId = actionResult['receiptId'];
    final result = actionResult['result'];
    final effects = actionResult['effects'];
    final intentDigest = actionResult['intentDigest'];

    if (org != record.orgId ||
        attemptKey != record.idempotencyKey ||
        objectId != record.documentId ||
        receiptId is! String ||
        receiptId.isEmpty ||
        effects != 1) {
      return false;
    }
    if (result == 'unknown_outcome' || result == 'queued' || result == 'rejected_no_effect') {
      return false;
    }
    if (intentDigest is String && intentDigest.isNotEmpty) {
      final expectedIntent = _computeActionIntentDigest(record.canonicalBodyJcs);
      if (intentDigest != expectedIntent) {
        return false;
      }
    }
    return true;
  }

  /// Read-only reconciliation (never sends a second mutating command).
  ///
  /// Guards against stale async completions (late success and late failure) and never
  /// confirms a definitively rejected or unproven attempt from a bare GET alone.
  Future<PrimaryDocPendingRecord> reconcile({
    required PrimaryDocTransport transport,
    required String orgId,
    required String docId,
    Map<String, Object?>? actionResultProof,
    PrimaryDocHandoffGuard? mirrorGuard,
  }) async {
    _checkActiveScope(orgId);
    final effScope = _scope;
    final key = _scopeKey(effScope, orgId, docId);
    final current = _records[key];
    if (current == null) {
      throw _primaryInvalid('no pending primary document record for $docId in $orgId');
    }
    if (current.status == PrimaryDocHandoffStatus.definitivelyRejected) {
      throw _primaryConflict(
        'aifina.client.primary_doc_rejected',
        'Definitively rejected attempt cannot be confirmed by read-back; submit with a new idempotencyKey.',
      );
    }

    final capturedEpoch = _contextEpoch;
    final capturedSeq = current.attemptSeq;
    final capturedCmdId = current.cmdId;
    final capturedIdemKey = current.idempotencyKey;
    final capturedRevision = current.expectedRevision;

    bool isCurrentAttempt() {
      if (_contextEpoch != capturedEpoch) return false;
      final latest = _records[key];
      return latest != null &&
          latest.attemptSeq == capturedSeq &&
          latest.cmdId == capturedCmdId &&
          latest.idempotencyKey == capturedIdemKey &&
          latest.expectedRevision == capturedRevision &&
          latest.status != PrimaryDocHandoffStatus.definitivelyRejected;
    }

    final Map<String, Object?> readBack;
    try {
      readBack = await transport.readPrimaryDoc(docId);
    } on ProblemDetails catch (err) {
      if (isCurrentAttempt()) {
        final latest = _records[key]!;
        final updated = latest.copyWith(lastErrorCode: err.code);
        _records[key] = updated;
        _persist();
        _syncInto(mirrorGuard, updated);
      }
      rethrow;
    }

    // Fence stale async completion: never overwrite a newer attempt or switched context.
    if (!isCurrentAttempt()) {
      return _records[key] ?? current;
    }
    final latest = _records[key]!;
    final snapshot = latest.snapshot;
    if (snapshot != null) {
      final diffs = snapshot.compareWithReadBack(readBack);
      if (diffs.isNotEmpty) {
        _haltedScopes.add(_contextPrefix(latest.scope, orgId));
        final halted = latest.copyWith(
          status: PrimaryDocHandoffStatus.mismatchHalted,
          reconciledByClientVersion: _clientVersion,
          mismatches: diffs,
          lastErrorCode: 'aifina.client.primary_doc_mismatch',
        );
        _records[key] = halted;
        _persist();
        _syncInto(mirrorGuard, halted, halt: true);
        return halted;
      }
    }

    // Check whether proof is sufficient to mark confirmed.
    var verified = latest.verifiedBinding &&
        latest.cmdReceiptId != null &&
        latest.cmdReceiptId!.isNotEmpty;
    var receiptId = latest.cmdReceiptId;
    if (!verified && actionResultProof != null) {
      if (_applyVerifiedActionResult(latest, actionResultProof)) {
        verified = true;
        receiptId = actionResultProof['receiptId']! as String;
      } else {
        final halted = latest.copyWith(
          status: PrimaryDocHandoffStatus.mismatchHalted,
          reconciledByClientVersion: _clientVersion,
          mismatches: const <String>['actionResult proof does not match pending attempt'],
          lastErrorCode: 'aifina.client.primary_doc_mismatch',
        );
        _haltedScopes.add(_contextPrefix(latest.scope, orgId));
        _records[key] = halted;
        _persist();
        _syncInto(mirrorGuard, halted, halt: true);
        return halted;
      }
    }

    if (!verified) {
      // Bare GET matching document content alone cannot confirm an unknown or
      // binding-incomplete command. Keep pendingUnknown so retries stay blocked.
      final unproven = latest.copyWith(
        status: latest.status == PrimaryDocHandoffStatus.mismatchHalted
            ? PrimaryDocHandoffStatus.mismatchHalted
            : PrimaryDocHandoffStatus.pendingUnknown,
        reconciledByClientVersion: _clientVersion,
        lastErrorCode: (receiptId == null || receiptId.isEmpty)
            ? 'aifina.client.primary_doc_unproven_outcome'
            : 'aifina.client.primary_doc_binding_incomplete',
      );
      _records[key] = unproven;
      _persist();
      _syncInto(mirrorGuard, unproven);
      return unproven;
    }

    if (latest.status == PrimaryDocHandoffStatus.mismatchHalted) {
      // Never silently clear a halt status via read-back.
      return latest;
    }

    final confirmed = latest.copyWith(
      status: PrimaryDocHandoffStatus.confirmed,
      cmdReceiptId: receiptId,
      verifiedBinding: true,
      requiresReconciliation: false,
      reconciledByClientVersion: _clientVersion,
      mismatches: const <String>[],
      lastErrorCode: null,
    );
    _records[key] = confirmed;
    _persist();
    _syncInto(mirrorGuard, confirmed);
    return confirmed;
  }
}

/// Library-private hook ensuring `PrimaryDocHandoffGuard` and transport share one write boundary.
abstract interface class _GuardedPrimaryTransport {
  PrimaryDocHandoffGuard get handoffGuard;

  Future<({CommandReceipt receipt, PrimaryDocReceiptBinding binding})> _sendCommandWithBinding(
    CommandEnvelope envelope, {
    PrimaryDocSnapshot? snapshot,
  });
}

Future<CommandReceipt> _dispatchGuarded(
  _GuardedPrimaryTransport transport,
  CommandEnvelope envelope,
) async {
  final guard = transport.handoffGuard;
  if (envelope.orgId.isNotEmpty) {
    guard._checkActiveScope(envelope.orgId);
  }
  if (envelope.commandType == _primaryCreateCmd) {
    final snapshot = PrimaryDocSnapshot.fromCreateEnvelope(envelope);
    final expectedDigest = _computeRequestDigest(
      commandType: _primaryCreateCmd,
      orgId: snapshot.orgId,
      idempotencyKey: envelope.idempotencyKey,
      bodyJcs: snapshot.canonicalPayloadJcs,
    );
    final record = guard._beginAttempt(
      envelope: envelope,
      docId: snapshot.documentId,
      commandType: _primaryCreateCmd,
      expectedRevision: snapshot.expectedRevision,
      expectedRequestDigest: expectedDigest,
      snapshot: snapshot,
    );
    final ({CommandReceipt receipt, PrimaryDocReceiptBinding binding}) res;
    try {
      res = await transport._sendCommandWithBinding(envelope, snapshot: snapshot);
    } on ProblemDetails catch (err) {
      guard._recordDispatchError(record: record, err: err);
      rethrow;
    }
    final updated = guard._recordReceiptOutcome(
      record: record,
      receipt: res.receipt,
      binding: res.binding,
      envelopeExpectedVersion: envelope.expectedVersion,
    );
    if (updated.status == PrimaryDocHandoffStatus.mismatchHalted) {
      throw _primaryConflict(
        'aifina.client.primary_doc_mismatch',
        updated.mismatches.join('; '),
      );
    }
    return res.receipt;
  }

  if (envelope.commandType == _primaryPostCmd) {
    final validated = _validatePrimaryPostPayload(envelope);
    if (validated == null) {
      // Legacy form-action router envelope (`{ actionId, schemaId, ... }`).
      if (guard.writesHaltedForOrg(envelope.orgId)) {
        throw _primaryConflict(
          'aifina.client.primary_doc_write_halted',
          'New writes halted after primary document mismatch; reconcile before retrying.',
        );
      }
      final res = await transport._sendCommandWithBinding(envelope);
      return res.receipt;
    }
    final expectedRev = validated.body['expectedDraftRevision']! as int;
    // Match `primary_docs.rs:106` (`admit` inserts `docId` into body before `PostBinding::new`).
    final postBodyJcs = _formJson(<String, Object?>{
      'docId': validated.docId,
      ...validated.body,
    });
    final expectedDigest = _computeRequestDigest(
      commandType: _primaryPostCmd,
      orgId: envelope.orgId,
      idempotencyKey: envelope.idempotencyKey,
      bodyJcs: postBodyJcs,
    );
    final record = guard._beginAttempt(
      envelope: envelope,
      docId: validated.docId,
      commandType: _primaryPostCmd,
      expectedRevision: expectedRev,
      expectedRequestDigest: expectedDigest,
      postBodyJcs: postBodyJcs,
    );
    final ({CommandReceipt receipt, PrimaryDocReceiptBinding binding}) res;
    try {
      res = await transport._sendCommandWithBinding(envelope);
    } on ProblemDetails catch (err) {
      guard._recordDispatchError(record: record, err: err);
      rethrow;
    }
    final updated = guard._recordReceiptOutcome(
      record: record,
      receipt: res.receipt,
      binding: res.binding,
      envelopeExpectedVersion: envelope.expectedVersion,
    );
    if (updated.status == PrimaryDocHandoffStatus.mismatchHalted) {
      throw _primaryConflict(
        'aifina.client.primary_doc_mismatch',
        updated.mismatches.join('; '),
      );
    }
    return res.receipt;
  }

  final res = await transport._sendCommandWithBinding(envelope);
  return res.receipt;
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
final class FrbNativeTransport
    implements
        AifinaTransport,
        ManagedFormTransport,
        ConfirmationTransport,
        PrimaryDocTransport,
        _GuardedPrimaryTransport {
  FrbNativeTransport(
    this._invoker, {
    PrimaryDocHandoffGuard? handoffGuard,
    PrimaryDocHandoffScope? scope,
  }) : handoffGuard = handoffGuard ?? PrimaryDocHandoffGuard(scope: scope);

  final NativeRustBridgeInvoker _invoker;

  @override
  final PrimaryDocHandoffGuard handoffGuard;

  PrimaryDocHandoffScope? get activeScope => handoffGuard.activeScope;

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
  Future<({CommandReceipt receipt, PrimaryDocReceiptBinding binding})> _sendCommandWithBinding(
    CommandEnvelope envelope, {
    PrimaryDocSnapshot? snapshot,
  }) async {
    final raw = await _invoke(() => _invoker.dispatchCommand(envelope.toJson()));
    return _parseCommandReceiptWithBinding(raw);
  }

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) =>
      _dispatchGuarded(this, envelope);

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
final class HttpWsTransport
    implements
        AifinaTransport,
        ManagedFormTransport,
        ConfirmationTransport,
        PrimaryDocTransport,
        _GuardedPrimaryTransport {
  HttpWsTransport({
    required Uri baseUri,
    String apiVersion = '2026-10-01',
    HttpJsonExecutor? httpExecutor,
    Stream<IntentEvent>? intentStream,
    PrimaryDocHandoffGuard? handoffGuard,
    PrimaryDocHandoffScope? scope,
  })  : _baseUri = _requireSecureBase(baseUri),
        _apiVersion = apiVersion,
        _httpExecutor = httpExecutor,
        _intentStream = intentStream,
        handoffGuard = handoffGuard ?? PrimaryDocHandoffGuard(scope: scope);

  final Uri _baseUri;
  final String _apiVersion;
  final HttpJsonExecutor? _httpExecutor;
  final Stream<IntentEvent>? _intentStream;

  @override
  final PrimaryDocHandoffGuard handoffGuard;

  PrimaryDocHandoffScope? get activeScope => handoffGuard.activeScope;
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

  Future<({int statusCode, Map<String, Object?> body})> _sendJsonUnchecked({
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
      return _httpExecutor(
        method: method,
        uri: uri,
        headers: headers,
        bodyJson: bodyJson,
      );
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
    final Map<String, Object?> map = decoded is Map<String, Object?>
        ? decoded
        : decoded is List<Object?>
        ? <String, Object?>{'items': decoded}
        : <String, Object?>{};
    return (statusCode: res.statusCode, body: map);
  }

  Future<({int statusCode, Map<String, Object?> body})> _sendJson({
    required String method,
    required String path,
    Map<String, String> extraHeaders = const <String, String>{},
    String? bodyJson,
  }) async {
    final result = await _sendJsonUnchecked(
      method: method,
      path: path,
      extraHeaders: extraHeaders,
      bodyJson: bodyJson,
    );
    return _checked(result.statusCode, result.body);
  }

  /// Sends an authenticated HTTP request returning the raw decoded JSON (`Map` or `List`).
  Future<({int statusCode, Object? body})> _sendJsonAny({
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
      if (Platform.environment['AIFINA_BEARER_TOKEN'] case final String token)
        HttpHeaders.authorizationHeader: 'Bearer $token',
      ...extraHeaders,
    };
    if (_httpExecutor != null) {
      return _httpExecutor(method: method, uri: uri, headers: headers, bodyJson: bodyJson);
    }
    final HttpClientRequest req = await _client.openUrl(method, uri);
    headers.forEach(req.headers.set);
    if (bodyJson != null) req.write(bodyJson);
    final HttpClientResponse res;
    final String text;
    try {
      res = await req.close().timeout(const Duration(seconds: 60));
      text = await utf8.decodeStream(res).timeout(const Duration(seconds: 60));
    } on TimeoutException {
      req.abort();
      rethrow;
    }
    if (text.trim().isEmpty) return (statusCode: res.statusCode, body: <String, Object?>{});
    final Object? decoded = jsonDecode(text);
    return (statusCode: res.statusCode, body: decoded);
  }

  /// Sends an authenticated HTTP request expecting raw binary bytes (e.g., PDF/XLSX export).
  /// On non-2xx responses parses JSON `ProblemDetails` and throws without returning partial bytes.
  Future<({int statusCode, String contentType, List<int> bytes})> _sendBinary({
    required String method,
    required String path,
    Map<String, String> extraHeaders = const <String, String>{},
    String? bodyJson,
    String accept = 'application/octet-stream, application/pdf, application/zip, application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  }) async {
    final res = await _sendBinaryWithHeaders(
      method: method,
      path: path,
      extraHeaders: extraHeaders,
      bodyJson: bodyJson,
      accept: accept,
    );
    return (statusCode: res.statusCode, contentType: res.contentType, bytes: res.bytes);
  }

  /// Sends an authenticated HTTP request expecting raw binary bytes and exposes lowercase headers.
  Future<({int statusCode, String contentType, List<int> bytes, Map<String, String> headers})>
      _sendBinaryWithHeaders({
    required String method,
    required String path,
    Map<String, String> extraHeaders = const <String, String>{},
    String? bodyJson,
    String accept = 'application/octet-stream, application/pdf, application/zip, application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  }) async {
    final Uri uri = _baseUri.resolve(path);
    final Map<String, String> headers = <String, String>{
      HttpHeaders.acceptHeader: accept,
      'AiFina-Version': _apiVersion,
      if (bodyJson != null) HttpHeaders.contentTypeHeader: 'application/json; charset=utf-8',
      if (Platform.environment['AIFINA_BEARER_TOKEN'] case final String token)
        HttpHeaders.authorizationHeader: 'Bearer $token',
      ...extraHeaders,
    };

    final HttpClientRequest req = await _client.openUrl(method, uri);
    headers.forEach(req.headers.set);
    if (bodyJson != null) {
      req.write(bodyJson);
    }
    final HttpClientResponse res;
    final List<int> rawBytes;
    try {
      res = await req.close().timeout(const Duration(seconds: 60));
      final builder = BytesBuilder(copy: false);
      await for (final chunk in res.timeout(const Duration(seconds: 60))) {
        builder.add(chunk);
      }
      rawBytes = builder.takeBytes();
    } on TimeoutException {
      req.abort();
      rethrow;
    }
    if (res.statusCode >= 200 && res.statusCode < 300) {
      final ct = res.headers.contentType?.mimeType ?? '';
      final respHeaders = <String, String>{};
      res.headers.forEach((name, values) {
        if (values.isNotEmpty) respHeaders[name.toLowerCase()] = values.join(', ');
      });
      return (
        statusCode: res.statusCode,
        contentType: ct,
        bytes: rawBytes,
        headers: respHeaders,
      );
    }
    Map<String, Object?> errMap = <String, Object?>{};
    try {
      final text = utf8.decode(rawBytes);
      final decoded = text.isEmpty ? <String, Object?>{} : jsonDecode(text);
      if (decoded is Map<String, Object?>) errMap = decoded;
    } on FormatException {
      // Preserve HTTP status even if gateway/proxy returned a non-JSON error body.
    }
    throw ProblemDetails.fromJson(<String, Object?>{
      ...errMap,
      'status': res.statusCode,
    });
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
  Future<({CommandReceipt receipt, PrimaryDocReceiptBinding binding})> _sendCommandWithBinding(
    CommandEnvelope envelope, {
    PrimaryDocSnapshot? snapshot,
  }) async {
    final String path;
    final String bodyJson;
    if (envelope.commandType == _primaryCreateCmd) {
      final snap = snapshot ?? PrimaryDocSnapshot.fromCreateEnvelope(envelope);
      path = '/api/v1/docs/primary';
      bodyJson = snap.canonicalPayloadJcs;
    } else if (envelope.commandType == _primaryPostCmd) {
      final validated = _validatePrimaryPostPayload(envelope);
      if (validated != null) {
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
    return _parseCommandReceiptWithBinding(res.body);
  }

  @override
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope) =>
      _dispatchGuarded(this, envelope);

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
