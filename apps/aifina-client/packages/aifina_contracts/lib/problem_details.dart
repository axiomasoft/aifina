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

  factory ProblemDetails.fromJson(Map<String, Object?> json) {
    final Object? rawErrors = json['fieldErrors'] ?? json['field_errors'] ?? json['violations'];
    final List<FieldViolationDto> parsedErrors = <FieldViolationDto>[];
    if (rawErrors is List<Object?>) {
      for (final Object? item in rawErrors) {
        if (item is Map<String, Object?>) {
          parsedErrors.add(FieldViolationDto.fromJson(item));
        }
      }
    }
    return ProblemDetails(
      type: _text(json['type'] ?? 'urn:aifina:problem:unknown:error'),
      code: _text(json['code'] ?? 'aifina.unknown.error'),
      status: json['status'] is int ? json['status']! as int : 500,
      title: _text(json['title'] ?? 'Error'),
      detail: _text(json['detail'] ?? ''),
      hint: json['hint'] is String ? json['hint'] as String? : null,
      retryable: json['retryable'] == true,
      instance: _text(json['instance'] ?? ''),
      traceId: _text(json['traceId'] ?? json['trace_id'] ?? json['correlationId'] ?? ''),
      fieldErrors: parsedErrors,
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
