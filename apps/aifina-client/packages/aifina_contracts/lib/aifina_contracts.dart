/// Pure Dart wire contracts for Thin Flutter Native client (`0%` business logic, `0` `double` for money).
library;

final RegExp _canonicalMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _iso4217Re = RegExp(r'^[A-Z]{3}$');

const Set<String> _iso4217ZeroDecimalCurrencies = <String>{
  'BIF',
  'CLP',
  'DJF',
  'GNF',
  'ISK',
  'JPY',
  'KMF',
  'KRW',
  'PYG',
  'RWF',
  'UGX',
  'UYI',
  'VND',
  'VUV',
  'XAF',
  'XOF',
  'XPF',
};

const Set<String> _iso4217ThreeDecimalCurrencies = <String>{
  'BHD',
  'IQD',
  'JOD',
  'KWD',
  'LYD',
  'OMR',
  'TND',
};

const Set<String> _iso4217FourDecimalCurrencies = <String>{
  'CLF',
  'UYW',
};

/// Returns the ISO 4217 minor-unit decimal exponent for a 3-letter currency code (`0`, `2`, `3`, or `4`).
int iso4217MinorDigits(String currency) {
  if (_iso4217ZeroDecimalCurrencies.contains(currency)) return 0;
  if (_iso4217ThreeDecimalCurrencies.contains(currency)) return 3;
  if (_iso4217FourDecimalCurrencies.contains(currency)) return 4;
  return 2;
}

/// Immutable ISO 4217 monetary DTO with zero `double` usage.
///
/// Canonical wire format: `{"minor":"1250050","currency":"RUB"}`.
final class MoneyDto {
  const MoneyDto._({
    required this.minorString,
    required this.minorInt64,
    required this.currency,
  });

  /// Canonical decimal ASCII string representation of signed `i64` minor units.
  final String minorString;

  /// Exact signed 64-bit integer representation on Native Dart VM (Desktop/Mobile ONLY).
  final int minorInt64;

  /// 3-character uppercase ASCII ISO 4217 currency code.
  final String currency;

  /// Parses a canonical JSON wire object rejecting JSON numbers, floats, leading zeros, and overflow.
  factory MoneyDto.fromJson(Map<String, Object?> json) {
    final Object? rawMinor = json['minor'];
    final Object? rawCurrency = json['currency'];
    if (rawMinor is! String || !_canonicalMinorRe.hasMatch(rawMinor)) {
      throw const FormatException(
        'aifina.core.invalid_money_minor: JSON string i64 required (no number/float)',
      );
    }
    if (rawCurrency is! String || !_iso4217Re.hasMatch(rawCurrency)) {
      throw const FormatException(
        'aifina.core.invalid_iso4217_currency: 3 uppercase ASCII letters required',
      );
    }
    final int parsed = int.parse(rawMinor);
    if (parsed.toString() != rawMinor) {
      throw const FormatException('aifina.core.money_i64_roundtrip_mismatch');
    }
    return MoneyDto._(
      minorString: rawMinor,
      minorInt64: parsed,
      currency: rawCurrency,
    );
  }

  /// Serializes to canonical wire JSON (`{"minor":"...","currency":"..."}`).
  Map<String, String> toJson() => <String, String>{
        'minor': minorString,
        'currency': currency,
      };

  /// Formats ISO 4217 money using the currency's exact minor-unit exponent (`0`/`2`/`3`/`4`)
  /// strictly via integer/string arithmetic (0 `double`).
  String formatDisplay({String thousandsSep = '\u00A0', String decSep = ','}) {
    final bool negative = minorInt64 < 0;
    final String digits = negative ? minorString.substring(1) : minorString;
    final int scale = iso4217MinorDigits(currency);
    final StringBuffer out = StringBuffer(negative ? '−' : '');

    if (scale == 0) {
      for (int i = 0; i < digits.length; i++) {
        final int remaining = digits.length - i;
        if (i > 0 && remaining % 3 == 0) {
          out.write(thousandsSep);
        }
        out.write(digits[i]);
      }
      out
        ..write(' ')
        ..write(currency);
      return out.toString();
    }

    final String padded = digits.padLeft(scale + 1, '0');
    final String frac = padded.substring(padded.length - scale);
    final String whole = padded.substring(0, padded.length - scale);
    for (int i = 0; i < whole.length; i++) {
      final int remaining = whole.length - i;
      if (i > 0 && remaining % 3 == 0) {
        out.write(thousandsSep);
      }
      out.write(whole[i]);
    }
    out
      ..write(decSep)
      ..write(frac)
      ..write(' ')
      ..write(currency);
    return out.toString();
  }

  @override
  bool operator ==(Object other) =>
      other is MoneyDto &&
      other.minorString == minorString &&
      other.currency == currency;

  @override
  int get hashCode => Object.hash(minorString, currency);

  @override
  String toString() => 'MoneyDto($minorString $currency)';
}

/// Field-level violation matching RFC 6901 JSON Pointer.
final class FieldViolationDto {
  const FieldViolationDto({
    required this.fieldPointer,
    required this.code,
    required this.message,
  });

  final String fieldPointer;
  final String code;
  final String message;

  factory FieldViolationDto.fromJson(Map<String, Object?> json) {
    return FieldViolationDto(
      fieldPointer: (json['fieldPointer'] ?? json['field_pointer'] ?? '') as String,
      code: (json['code'] ?? '') as String,
      message: (json['message'] ?? '') as String,
    );
  }

  Map<String, Object?> toJson() => <String, Object?>{
        'fieldPointer': fieldPointer,
        'code': code,
        'message': message,
      };
}

/// Canonical RFC 9457 Problem Details envelope shared identically by FRB Native and HTTP/WS transports.
final class ProblemDetails implements Exception {
  const ProblemDetails({
    required this.type,
    required this.code,
    required this.status,
    required this.title,
    required this.detail,
    this.hint,
    this.instance = '',
    this.traceId = '',
    this.fieldErrors = const <FieldViolationDto>[],
  });

  final String type;
  final String code;
  final int status;
  final String title;
  final String detail;
  final String? hint;
  final String instance;
  final String traceId;
  final List<FieldViolationDto> fieldErrors;

  factory ProblemDetails.fromJson(Map<String, Object?> json) {
    final Object? rawErrors = json['fieldErrors'] ?? json['field_errors'];
    final List<FieldViolationDto> parsedErrors = <FieldViolationDto>[];
    if (rawErrors is List<Object?>) {
      for (final Object? item in rawErrors) {
        if (item is Map<String, Object?>) {
          parsedErrors.add(FieldViolationDto.fromJson(item));
        }
      }
    }
    return ProblemDetails(
      type: (json['type'] ?? 'urn:aifina:problem:unknown:error') as String,
      code: (json['code'] ?? 'aifina.unknown.error') as String,
      status: (json['status'] as num?)?.toInt() ?? 500,
      title: (json['title'] ?? 'Error') as String,
      detail: (json['detail'] ?? '') as String,
      hint: json['hint'] as String?,
      instance: (json['instance'] ?? '') as String,
      traceId: (json['traceId'] ?? json['trace_id'] ?? '') as String,
      fieldErrors: parsedErrors,
    );
  }

  Map<String, Object?> toJson() => <String, Object?>{
        'type': type,
        'code': code,
        'status': status,
        'title': title,
        'detail': detail,
        if (hint != null) 'hint': hint,
        'instance': instance,
        'traceId': traceId,
        'fieldErrors': fieldErrors.map((e) => e.toJson()).toList(),
      };

  @override
  bool operator ==(Object other) =>
      other is ProblemDetails &&
      other.type == type &&
      other.code == code &&
      other.status == status &&
      other.title == title &&
      other.detail == detail &&
      other.hint == hint;

  @override
  int get hashCode => Object.hash(type, code, status, title, detail, hint);

  @override
  String toString() => 'ProblemDetails([$status] $code: $detail)';
}

/// Hardware-backed cryptographic actor proof (`0` boolean `local_auth` shortcuts).
final class HumanActorProofDto {
  const HumanActorProofDto({
    required this.challengeId,
    required this.keyId,
    required this.algorithm,
    required this.digestHex,
    required this.signatureB64,
    required this.attestationLevel,
  });

  final String challengeId;
  final String keyId;
  final String algorithm;
  final String digestHex;
  final String signatureB64;
  final String attestationLevel;

  Map<String, Object?> toJson() => <String, Object?>{
        'challengeId': challengeId,
        'keyId': keyId,
        'algorithm': algorithm,
        'digestHex': digestHex,
        'signatureB64': signatureB64,
        'attestationLevel': attestationLevel,
      };
}

/// Mutating command envelope sent across `AifinaTransport`.
final class CommandEnvelope {
  const CommandEnvelope({
    required this.cmdId,
    required this.idempotencyKey,
    required this.orgId,
    required this.commandType,
    required this.payloadJcs,
    this.expectedVersion,
    this.actorProof,
  });

  final String cmdId;
  final String idempotencyKey;
  final String orgId;
  final String commandType;
  final String payloadJcs;
  final int? expectedVersion;
  final HumanActorProofDto? actorProof;

  Map<String, Object?> toJson() => <String, Object?>{
        'cmdId': cmdId,
        'idempotencyKey': idempotencyKey,
        'orgId': orgId,
        'commandType': commandType,
        'payloadJcs': payloadJcs,
        if (expectedVersion != null) 'expectedVersion': expectedVersion,
        if (actorProof != null) 'actorProof': actorProof!.toJson(),
      };
}

/// Deterministic command receipt returned by `AifinaTransport.dispatchCommand`.
final class CommandReceipt {
  const CommandReceipt({
    required this.cmdReceiptId,
    required this.aggregateId,
    required this.newVersion,
    required this.idempotencyReplayed,
    required this.committedAtUtcMs,
  });

  final String cmdReceiptId;
  final String aggregateId;
  final int newVersion;
  final bool idempotencyReplayed;
  final int committedAtUtcMs;

  factory CommandReceipt.fromJson(Map<String, Object?> json) {
    return CommandReceipt(
      cmdReceiptId: (json['cmdReceiptId'] ?? json['cmd_receipt_id'] ?? '') as String,
      aggregateId: (json['aggregateId'] ?? json['aggregate_id'] ?? '') as String,
      newVersion: ((json['newVersion'] ?? json['new_version']) as num?)?.toInt() ?? 0,
      idempotencyReplayed:
          (json['idempotencyReplayed'] ?? json['idempotency_replayed'] ?? false) as bool,
      committedAtUtcMs:
          ((json['committedAtUtcMs'] ?? json['committed_at_utc_ms']) as num?)?.toInt() ?? 0,
    );
  }
}

/// Read-side query descriptor.
final class QueryRequest {
  const QueryRequest({
    required this.viewKey,
    this.filters = const <String, Object?>{},
    this.cursor,
    this.limit = 100,
  });

  final String viewKey;
  final Map<String, Object?> filters;
  final String? cursor;
  final int limit;
}

/// Metadata accompanying zero-copy binary PDF/A payloads.
final class BinaryDocumentMeta {
  const BinaryDocumentMeta({
    required this.mimeType,
    required this.pdfStandard,
    required this.sha256Hex,
    required this.pageCount,
  });

  final String mimeType;
  final String pdfStandard;
  final String sha256Hex;
  final int pageCount;
}

/// Deterministic WAL shutdown/suspend diagnostic report.
final class ShutdownReport {
  const ShutdownReport({
    required this.walBusy,
    required this.walLogFrames,
    required this.walCheckpointedFrames,
    required this.openSqliteConnections,
    required this.drainedCleanly,
  });

  final int walBusy;
  final int walLogFrames;
  final int walCheckpointedFrames;
  final int openSqliteConnections;
  final bool drainedCleanly;

  factory ShutdownReport.fromJson(Map<String, Object?> json) {
    return ShutdownReport(
      walBusy: ((json['walBusy'] ?? json['wal_busy']) as num?)?.toInt() ?? 0,
      walLogFrames: ((json['walLogFrames'] ?? json['wal_log_frames']) as num?)?.toInt() ?? 0,
      walCheckpointedFrames:
          ((json['walCheckpointedFrames'] ?? json['wal_checkpointed_frames']) as num?)?.toInt() ??
              0,
      openSqliteConnections:
          ((json['openSqliteConnections'] ?? json['open_sqlite_connections']) as num?)?.toInt() ??
              0,
      drainedCleanly: (json['drainedCleanly'] ?? json['drained_cleanly'] ?? false) as bool,
    );
  }
}

/// Push intent event delivered by `AifinaTransport.watchIntents`.
final class IntentEvent {
  const IntentEvent({
    required this.kind,
    required this.payload,
  });

  final String kind;
  final Map<String, Object?> payload;
}

/// Declarative Managed Forms 2.0 UI schema document.
final class UiSchemaV2 {
  const UiSchemaV2({
    required this.schemaVersion,
    required this.schemaId,
    required this.revisionId,
    required this.title,
    required this.entityRef,
    required this.rawJson,
  });

  final String schemaVersion;
  final String schemaId;
  final String revisionId;
  final String title;
  final String entityRef;
  final Map<String, Object?> rawJson;

  factory UiSchemaV2.fromValidatedJson(Map<String, Object?> json) {
    ClientCatalogGuard.assertValidTree(json);
    return UiSchemaV2(
      schemaVersion: json['schemaVersion'] as String,
      schemaId: (json['schemaId'] ?? '') as String,
      revisionId: (json['revisionId'] ?? '') as String,
      title: (json['title'] ?? '') as String,
      entityRef: (json['entityRef'] ?? '') as String,
      rawJson: json,
    );
  }
}

/// Normative 12-component / 31-edge `CatalogGuard` component catalog (`specs/v2/08 §2.1`).
enum AfComponentKind {
  afPage('AfPage'),
  afSection('AfSection'),
  afTabs('AfTabs'),
  afCard('AfCard'),
  afForm('AfForm'),
  afField('AfField'),
  afDataGrid('AfDataGrid'),
  afToolbar('AfToolbar'),
  afFilterBar('AfFilterBar'),
  afReportSkd('AfReportSkd'),
  afKpi('AfKpi'),
  afWebViewSlot('AfWebViewSlot');

  const AfComponentKind(this.wireName);

  final String wireName;

  static AfComponentKind? tryParse(String? raw) {
    for (final AfComponentKind kind in values) {
      if (kind.wireName == raw) return kind;
    }
    return null;
  }
}

/// Client-side fail-closed `CatalogGuard` enforcing the exact 31 allowed parent-child edges
/// and AXF v1 container nesting budget (`maxContainerDepth <= 2`).
final class ClientCatalogGuard {
  const ClientCatalogGuard._();

  static const Map<AfComponentKind, Set<AfComponentKind>> allowedChildren =
      <AfComponentKind, Set<AfComponentKind>>{
    AfComponentKind.afPage: <AfComponentKind>{
      AfComponentKind.afToolbar,
      AfComponentKind.afFilterBar,
      AfComponentKind.afSection,
      AfComponentKind.afTabs,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afKpi,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afSection: <AfComponentKind>{
      AfComponentKind.afToolbar,
      AfComponentKind.afFilterBar,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afKpi,
      AfComponentKind.afField,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afTabs: <AfComponentKind>{
      AfComponentKind.afSection,
      AfComponentKind.afCard,
      AfComponentKind.afForm,
      AfComponentKind.afDataGrid,
      AfComponentKind.afReportSkd,
      AfComponentKind.afWebViewSlot,
    },
    AfComponentKind.afCard: <AfComponentKind>{
      AfComponentKind.afForm,
      AfComponentKind.afField,
      AfComponentKind.afKpi,
      AfComponentKind.afToolbar,
    },
    AfComponentKind.afForm: <AfComponentKind>{
      AfComponentKind.afField,
      AfComponentKind.afDataGrid,
    },
    AfComponentKind.afField: <AfComponentKind>{},
    AfComponentKind.afDataGrid: <AfComponentKind>{},
    AfComponentKind.afToolbar: <AfComponentKind>{},
    AfComponentKind.afFilterBar: <AfComponentKind>{},
    AfComponentKind.afReportSkd: <AfComponentKind>{},
    AfComponentKind.afKpi: <AfComponentKind>{},
    AfComponentKind.afWebViewSlot: <AfComponentKind>{},
  };

  /// Validates `schemaJson` against `aifina.ui/v2`, root `AfPage`, 31-edge matrix, unique IDs,
  /// and AXF v1 container depth `<= 2`.
  static void assertValidTree(Map<String, Object?> schemaJson) {
    if (schemaJson['schemaVersion'] != 'aifina.ui/v2') {
      throw const FormatException('UNSUPPORTED_UI_SCHEMA_VERSION');
    }
    final Object? root = schemaJson['root'];
    if (root is! Map<String, Object?> || root['component'] != 'AfPage') {
      throw const FormatException('UNALLOWED_PARENT: root must be AfPage');
    }
    _walk(root, AfComponentKind.afPage, 0, <String>{});
  }

  static void _walk(
    Map<String, Object?> node,
    AfComponentKind kind,
    int containerDepth,
    Set<String> seenIds,
  ) {
    final String? id = node['id'] as String?;
    if (id == null || id.isEmpty || !seenIds.add(id)) {
      throw FormatException('DUPLICATE_OR_MISSING_NODE_ID: $id');
    }
    final Object? rawChildren = node['children'];
    if (rawChildren == null) return;
    if (rawChildren is! List<Object?>) {
      throw FormatException('INVALID_CHILDREN_ARRAY: $id');
    }
    final Set<AfComponentKind> allowed = allowedChildren[kind]!;
    for (final Object? child in rawChildren) {
      if (child is! Map<String, Object?>) {
        throw FormatException('INVALID_CHILD_NODE: $id');
      }
      final AfComponentKind? childKind =
          AfComponentKind.tryParse(child['component'] as String?);
      if (childKind == null || !allowed.contains(childKind)) {
        throw FormatException(
          'UNALLOWED_CHILD / UNALLOWED_PARENT: ${kind.wireName} -> ${child['component']}',
        );
      }
      final bool isContainer = childKind == AfComponentKind.afSection ||
          childKind == AfComponentKind.afTabs ||
          childKind == AfComponentKind.afCard;
      final int nextDepth = isContainer ? containerDepth + 1 : containerDepth;
      if (nextDepth > 2) {
        throw FormatException('AXF_MAX_CONTAINER_DEPTH_EXCEEDED: ${child['id']}');
      }
      _walk(child, childKind, nextDepth, seenIds);
    }
  }
}
