part of 'aifina_contracts.dart';

String _text(Object? value) => value is String ? value : '';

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
      fieldPointer: _text(json['fieldPointer'] ?? json['field_pointer'] ?? json['field'] ?? ''),
      code: _text(json['code'] ?? ''),
      message: _text(json['message'] ?? ''),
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
    this.retryable = false,
    this.instance = '',
    this.traceId = '',
    this.fieldErrors = const <FieldViolationDto>[],
    this.rawBody = const <String, Object?>{},
  });

  final String type;
  final String code;
  final int status;
  final String title;
  final String detail;
  final String? hint;
  final bool retryable;
  final String instance;
  final String traceId;
  final List<FieldViolationDto> fieldErrors;
  /// Original parsed response envelope (e.g. T07 `PasteRejection` fields) preserved
  /// across transport exceptions without altering `toJson()` wire serialization.
  final Map<String, Object?> rawBody;

  factory ProblemDetails.fromJson(Map<String, Object?> json) {
    final Object? nestedProblem = json['problem'];
    final Map<String, Object?> base =
        nestedProblem is Map<String, Object?> ? nestedProblem : json;
    final Object? rawErrors =
        base['fieldErrors'] ?? base['field_errors'] ?? base['violations'];
    final List<FieldViolationDto> parsedErrors = <FieldViolationDto>[];
    if (rawErrors is List<Object?>) {
      for (final Object? item in rawErrors) {
        if (item is Map<String, Object?>) {
          parsedErrors.add(FieldViolationDto.fromJson(item));
        }
      }
    }
    final int status = json['status'] is int
        ? json['status']! as int
        : base['status'] is int
            ? base['status']! as int
            : 500;
    return ProblemDetails(
      type: _text(base['type'] ?? 'urn:aifina:problem:unknown:error'),
      code: _text(base['code'] ?? 'aifina.unknown.error'),
      status: status,
      title: _text(base['title'] ?? 'Error'),
      detail: _text(base['detail'] ?? ''),
      hint: base['hint'] is String ? base['hint'] as String? : null,
      retryable: base['retryable'] == true,
      instance: _text(base['instance'] ?? ''),
      traceId: _text(
        base['traceId'] ?? base['trace_id'] ?? base['correlationId'] ?? '',
      ),
      fieldErrors: parsedErrors,
      rawBody: Map<String, Object?>.unmodifiable(json),
    );
  }

  Map<String, Object?> toJson() => <String, Object?>{
        'type': type,
        'code': code,
        'status': status,
        'retryable': retryable,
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
      other.hint == hint &&
      other.retryable == retryable;

  @override
  int get hashCode => Object.hash(type, code, status, title, detail, hint, retryable);

  @override
  String toString() => 'ProblemDetails([$status] $code)';
}
