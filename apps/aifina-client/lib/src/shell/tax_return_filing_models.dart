/// Wire DTOs, validation helpers, and ports for statutory tax return signing
/// (`J29a`) and future submission/history steps (`J29c`, `J30a`).
///
/// Mirrors the live Rust contracts in:
/// - `crates/aifina-store-sqlite/src/engines/tks/submission_orchestrator.rs` (`ru.tks.prepare`)
/// - `crates/aifina-store-sqlite/src/engines/tks/authority.rs`
/// - `crates/aifina-store-sqlite/src/engines/tks/approval.rs` (`tax.declaration.sign_submit`)
///
/// Zero `double`/`num` for money, zero auto-selection of the first certificate,
/// zero fake/simulated signer fallback in production.
library;

import 'dart:math' show Random;

import '../docs/ukep_signing_models.dart'
    show UkepCompatibilityDecision, evaluateUkepClientCompatibility;
import '../transport/aifina_transport.dart';
import 'tax_return_export_controller.dart';

export '../docs/ukep_signing_models.dart'
    show UkepCompatibilityDecision, UkepCompatibilityMode, evaluateUkepClientCompatibility;

const String kTaxReturnPrepareViewKey = 'ru.tks.prepare';
const String kTaxReturnSignSubmitAbility = 'tax.declaration.sign_submit';

const String kTaxFilingMsgNoSigner =
    'Штатное средство подписи не подключено. Подпись не выполнена; вернитесь к этой же форме на поддерживаемой установке.';
const String kTaxFilingMsgSelectCert =
    'Выберите сертификат явно. Автоматический выбор первого сертификата запрещён.';
const String kTaxFilingMsgTestCertDenied =
    'Тестовый сертификат не допускается для подписания декларации.';
const String kTaxFilingMsgBadAuthority =
    'Код налогового органа (получателя) должен состоять ровно из 4 цифр.';
const String kTaxFilingMsgIncompleteParts =
    'Набор частей периода неполон. Подготовка подписи удержана до проведения недостающих частей.';
const String kTaxFilingMsgKsRefusal =
    'Обнаружена критическая ошибка контрольных соотношений формы. Подпись недоступна.';
const String kTaxFilingMsgBindingMismatch =
    'Файл отчёта или его хэш не совпадают с выбранной версией. Подмена заблокирована до подписи.';
const String kTaxFilingMsgHistoricalLocked =
    'Исторический снимок (FILED_LOCKED) доступен только для чтения. Повторная подпись запрещена.';
const String kTaxFilingMsgAssistantForbidden =
    'Помощник не может подписывать или отправлять декларацию. Требуется личное подтверждение подписанта.';
const String kTaxFilingMsgMandateRevoked =
    'Доверенность или подтверждение подписанта просрочены либо отозваны. Очередь не изменена.';
const String kTaxFilingMsgConsentReset =
    'Состав, версия, сумма или адресат изменились. Подпись сброшена; подтвердите согласие заново.';
const String kTaxFilingMsgForbidden =
    'Доступ к подписанию декларации отозван. Подтверждение и файл скрыты, задания на отправку не созданы.';
const String kTaxFilingMsgOldClient =
    'Старая версия клиента работает только на чтение истории. Подготовка и подпись новых версий заблокированы.';
const String kTaxFilingMsgOrgMismatch =
    'Получены данные другой организации. Подписание заблокировано.';
const String kTaxFilingMsgPrepareUnconfigured =
    'Источник подготовки деклараций (ru.tks.prepare) не подключён. Подпись недоступна.';
const String kTaxFilingMsgSignedNoQueue =
    'Подпись получена штатным средством. Декларация НЕ поставлена в очередь; передача НЕ подтверждена.';
const String kTaxFilingMsgQueuedOnly =
    'Принято в очередь (QUEUED). Внешняя передача и приём оператором НЕ подтверждены.';
const String kTaxFilingMsgUnknownOutcome =
    'Ответ сервера не получен. Не повторяйте отправку из этого окна — выполните сверку по ключу Q2.';
const String kTaxFilingMsgSubmitDisabled =
    'Постановка новых отправок временно закрыта (503). Сверка по ключу Q2 остаётся доступной.';
const String kTaxFilingMsgMissingHumanProof =
    'Требуется действующее подтверждение подписанта (HumanActorProof). Очередь не изменена.';
const String kTaxFilingMsgBadTaxId =
    'Идентификаторы returnId и submissionId должны быть валидными TaxId (tax_ + 26 символов Crockford Base32).';

final RegExp kTaxIdRe = RegExp(r'^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$');
final RegExp kSha256HexRe = RegExp(r'^[0-9a-f]{64}$');
final RegExp kAuthorityCodeRe = RegExp(r'^[0-9]{4}$');
const String _kCrockford = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

bool isValidTaxId(String raw) => kTaxIdRe.hasMatch(raw.trim());

/// Generates a monotonic-safe Crockford Base32 ULID with the `tax_` prefix
/// matching `crates/aifina-core::TaxId` (`^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).
String generateTaxId({int? nowEpochMs, Random? random}) {
  final ts = nowEpochMs ?? DateTime.now().millisecondsSinceEpoch;
  final rng = random ?? Random.secure();
  final chars = List<String>.filled(26, '0');
  var time = ts;
  for (var i = 9; i >= 0; i--) {
    chars[i] = _kCrockford[time & 0x1f];
    time = time >> 5;
  }
  for (var i = 10; i < 26; i++) {
    chars[i] = _kCrockford[rng.nextInt(32)];
  }
  return 'tax_${chars.join()}';
}

enum TaxFilingQueueState {
  notQueued('NOT_QUEUED', 'Не поставлено в очередь'),
  queued('QUEUED', 'В очереди (передача не подтверждена)');

  const TaxFilingQueueState(this.wire, this.labelRu);
  final String wire;
  final String labelRu;
}

enum TaxFilingStatus {
  idle,
  loading,
  ready,
  noSigner,
  signing,
  signedNotQueued,
  incompleteParts,
  ksRefusal,
  bindingMismatch,
  historicalLocked,
  mandateRevoked,
  assistantForbidden,
  forbidden,
  incompatibleClient,
  unavailable,
  error,
}

final class TaxReturnCertificate {
  const TaxReturnCertificate({
    required this.thumbprint,
    required this.subjectLabel,
    required this.issuerLabel,
    required this.validUntil,
    this.revoked = false,
    this.isTestActor = false,
  });

  final String thumbprint;
  final String subjectLabel;
  final String issuerLabel;
  final String validUntil;
  final bool revoked;
  final bool isTestActor;
}

final class TaxReturnMchdAttachment {
  const TaxReturnMchdAttachment({
    required this.formatVersion,
    required this.mchdGuid,
    required this.xmlB64,
    required this.signatureB64,
  });

  final String formatVersion;
  final String mchdGuid;
  final String xmlB64;
  final String signatureB64;

  Map<String, Object?> toJson() => <String, Object?>{
    'formatVersion': formatVersion,
    'mchdGuid': mchdGuid,
    'xmlB64': xmlB64,
    'signatureB64': signatureB64,
  };
}

final class TaxReturnMandate {
  const TaxReturnMandate({
    required this.mchdGuid,
    required this.formatVersion,
    required this.validUntilEpochMs,
    required this.revoked,
    required this.holderLabel,
    this.xmlB64 = '',
    this.signatureB64 = '',
  });

  final String mchdGuid;
  final String formatVersion;
  final int validUntilEpochMs;
  final bool revoked;
  final String holderLabel;
  final String xmlB64;
  final String signatureB64;

  bool isValidAt(int nowMs) => !revoked && validUntilEpochMs > nowMs;

  TaxReturnMchdAttachment? toAttachment() {
    if (xmlB64.isEmpty || signatureB64.isEmpty) return null;
    return TaxReturnMchdAttachment(
      formatVersion: formatVersion,
      mchdGuid: mchdGuid,
      xmlB64: xmlB64,
      signatureB64: signatureB64,
    );
  }
}

/// Verified preparation context loaded from `ru.tks.prepare`.
final class TaxReturnPrepareContext {
  const TaxReturnPrepareContext({
    required this.aggregateId,
    required this.status,
    required this.contentSha256,
    required this.formKnd,
    required this.formVersion,
    required this.xmlB64,
    required this.digestToSign,
    this.authorityCode = '',
    this.amount,
    this.periodLabel = '',
    this.mandate,
    this.confirmationExpiresAtMs,
    this.missingParts = const <String>[],
    this.controlIssues = const <TaxReturnControlIssue>[],
  });

  final String aggregateId;
  final TaxReturnStatus status;
  final String contentSha256;
  final String formKnd;
  final String formVersion;
  final String xmlB64;
  final String digestToSign;
  final String authorityCode;
  final TaxReturnMoney? amount;
  final String periodLabel;
  final TaxReturnMandate? mandate;
  final int? confirmationExpiresAtMs;
  final List<String> missingParts;
  final List<TaxReturnControlIssue> controlIssues;

  bool get hasCriticalRefusal =>
      controlIssues.any((issue) => issue.kind == TaxErrorKindCompat.criticalRefusal);

  bool get hasIncompleteParts =>
      missingParts.isNotEmpty ||
      controlIssues.any((issue) => issue.kind == TaxErrorKindCompat.incompleteInputs);

  factory TaxReturnPrepareContext.fromWire(Map<String, Object?> raw) {
    final aggId = '${raw['aggregateId'] ?? ''}'.trim();
    final statusRaw = '${raw['status'] ?? ''}'.trim();
    final status = TaxReturnStatus.parse(statusRaw);
    final sha = '${raw['contentSha256'] ?? ''}'.trim();
    final xml = '${raw['xmlB64'] ?? ''}'.trim();
    final digest = '${raw['digestToSign'] ?? ''}'.trim();
    if (aggId.isEmpty || status == null || !kSha256HexRe.hasMatch(sha) || xml.isEmpty) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_prepare',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Invalid prepare payload',
        detail: 'ru.tks.prepare response is missing required snapshot fields',
      );
    }
    if (status == TaxReturnStatus.filedLocked) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:tax:historical_locked',
        code: 'aifina.tax.historical_locked',
        status: 409,
        title: 'Historical snapshot',
        detail: kTaxFilingMsgHistoricalLocked,
      );
    }
    if (!kSha256HexRe.hasMatch(digest)) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_prepare',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Missing digestToSign',
        detail: 'ru.tks.prepare response did not contain a valid digestToSign',
      );
    }
    TaxReturnMoney? amount;
    final rawAmt = raw['taxAmount'] ?? raw['amount'];
    if (rawAmt is Map<Object?, Object?>) {
      final m = '${rawAmt['minor'] ?? ''}'.trim();
      final c = '${rawAmt['currency'] ?? 'RUB'}'.trim();
      final candidate = TaxReturnMoney(minor: m, currency: c);
      if (candidate.isValid) amount = candidate;
    }
    final rawMissing = raw['missingParts'];
    final missingParts = rawMissing is List
        ? rawMissing.whereType<String>().where((s) => s.trim().isNotEmpty).toList(growable: false)
        : const <String>[];
    final rawIssues = raw['controlIssues'];
    final issues = <TaxReturnControlIssue>[];
    if (rawIssues is List) {
      for (final entry in rawIssues) {
        if (entry is! Map<Object?, Object?>) continue;
        final kindRaw = '${entry['kind'] ?? ''}'.trim();
        final kind = switch (kindRaw) {
          'incompleteInputs' || 'incomplete_parts' => TaxReturnErrorKind.incompleteInputs,
          'criticalRefusal' || 'critical' => TaxReturnErrorKind.criticalRefusal,
          'bindingMismatch' => TaxReturnErrorKind.bindingMismatch,
          _ => TaxReturnErrorKind.other,
        };
        issues.add(
          TaxReturnControlIssue(
            code: '${entry['code'] ?? 'ks_check'}',
            kind: kind,
            section: '${entry['section'] ?? ''}',
            message: '${entry['message'] ?? entry['detail'] ?? ''}',
          ),
        );
      }
    }
    final rawExpiry = raw['confirmationExpiresAtMs'];
    return TaxReturnPrepareContext(
      aggregateId: aggId,
      status: status,
      contentSha256: sha,
      formKnd: '${raw['formKnd'] ?? ''}'.trim(),
      formVersion: '${raw['formVersion'] ?? ''}'.trim(),
      xmlB64: xml,
      digestToSign: digest,
      authorityCode: '${raw['authorityCode'] ?? ''}'.trim(),
      amount: amount,
      periodLabel: '${raw['periodLabel'] ?? raw['reportingPeriod'] ?? ''}'.trim(),
      confirmationExpiresAtMs: rawExpiry is int ? rawExpiry : null,
      missingParts: missingParts,
      controlIssues: issues,
    );
  }
}

typedef TaxErrorKindCompat = TaxReturnErrorKind;

final class TaxReturnSignedPayload {
  const TaxReturnSignedPayload({
    required this.returnId,
    required this.contentSha256,
    required this.digestToSign,
    required this.authorityCode,
    required this.certThumbprint,
    required this.certLabel,
    required this.signatureB64,
    required this.signedAtMs,
    this.mchdGuid = '',
    this.mchd,
  });

  final String returnId;
  final String contentSha256;
  final String digestToSign;
  final String authorityCode;
  final String certThumbprint;
  final String certLabel;
  final String signatureB64;
  final int signedAtMs;
  final String mchdGuid;
  final TaxReturnMchdAttachment? mchd;
}

/// Hardware/local signing provider port. Production uses [UnavailableTaxReturnSignerPort]
/// until a certified native provider (CryptoPro / ViPNet / PKCS#11) is wired.
abstract interface class TaxReturnSignerPort {
  bool get available;
  String get providerLabel;

  Future<List<TaxReturnCertificate>> listCertificates({required String orgId});

  Future<String> signDigest({
    required String orgId,
    required String returnId,
    required String contentSha256,
    required String digestToSign,
    required String certThumbprint,
  });
}

/// Safe default when no certified signing provider is installed on this host.
final class UnavailableTaxReturnSignerPort implements TaxReturnSignerPort {
  const UnavailableTaxReturnSignerPort();

  @override
  bool get available => false;

  @override
  String get providerLabel => 'Штатное средство подписи не подключено';

  @override
  Future<List<TaxReturnCertificate>> listCertificates({required String orgId}) async {
    throw const ProblemDetails(
      type: 'urn:aifina:problem:crypto:provider_unavailable',
      code: 'aifina.crypto.provider_unavailable',
      status: 503,
      title: 'Signing provider unavailable',
      detail: kTaxFilingMsgNoSigner,
    );
  }

  @override
  Future<String> signDigest({
    required String orgId,
    required String returnId,
    required String contentSha256,
    required String digestToSign,
    required String certThumbprint,
  }) async {
    throw const ProblemDetails(
      type: 'urn:aifina:problem:crypto:provider_unavailable',
      code: 'aifina.crypto.provider_unavailable',
      status: 503,
      title: 'Signing provider unavailable',
      detail: kTaxFilingMsgNoSigner,
    );
  }
}

final class TaxReturnSubmitResult {
  const TaxReturnSubmitResult({
    required this.aggregateId,
    required this.attemptKey,
    required this.returnId,
    required this.artifactSha256,
    required this.status,
    required this.deliveryConfirmed,
    required this.operatorVerified,
    required this.cmdReceiptId,
    required this.idempotencyReplayed,
  });

  final String aggregateId;
  final String attemptKey;
  final String returnId;
  final String artifactSha256;
  final String status;
  final bool deliveryConfirmed;
  final bool operatorVerified;
  final String cmdReceiptId;
  final bool idempotencyReplayed;
}

enum TaxReceiptLookupResult {
  queued,
  unknownOutcome,
  rejectedNoEffect,
  accepted,
  notFound;

  static TaxReceiptLookupResult parse(String raw) => switch (raw.trim()) {
    'queued' => queued,
    'accepted' => accepted,
    'rejected_no_effect' => rejectedNoEffect,
    'not_found' => notFound,
    _ => unknownOutcome,
  };
}

final class TaxReturnReceiptLookup {
  const TaxReturnReceiptLookup({
    required this.result,
    required this.attemptKey,
    required this.submissionId,
    required this.returnId,
    required this.deliveryConfirmed,
    required this.operatorVerified,
    required this.retryAllowed,
    required this.cancelAllowed,
    required this.receiptId,
    required this.effects,
    required this.code,
  });

  final TaxReceiptLookupResult result;
  final String attemptKey;
  final String submissionId;
  final String returnId;
  final bool deliveryConfirmed;
  final bool operatorVerified;
  final bool retryAllowed;
  final bool cancelAllowed;
  final String receiptId;
  final int effects;
  final String code;
}

final class TaxReturnPendingSubmission {
  const TaxReturnPendingSubmission({
    required this.attemptKey,
    required this.submissionId,
    required this.returnId,
    required this.contentSha256,
    required this.authorityCode,
    required this.reasonCode,
    required this.message,
  });

  final String attemptKey;
  final String submissionId;
  final String returnId;
  final String contentSha256;
  final String authorityCode;
  final String reasonCode;
  final String message;
}

/// Backend data source for declaration preparation (`ru.tks.prepare`).
abstract interface class TaxReturnFilingDataSource {
  Future<TaxReturnPrepareContext> prepareForSigning({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    String authorityCode = '',
  });
}

/// Backend data source for signed submission (`POST /api/v1/tax/returns/{returnId}/submit`)
/// and read-only `Q2` receipt lookup (`GET /api/v1/actions/{attemptKey}/result`) (`J29c`).
abstract interface class TaxReturnSubmitDataSource {
  Future<TaxReturnSubmitResult> submitSignedReturn({
    required String orgId,
    required String returnId,
    required String submissionId,
    required String attemptKey,
    required String authorityCode,
    required String signatureB64,
    required String humanProofToken,
    TaxReturnMchdAttachment? mchd,
  });

  Future<TaxReturnReceiptLookup> lookupReceiptByKey({
    required String orgId,
    required String attemptKey,
  });
}

bool isTaxAuthFailure(Object error) {
  if (error is! ProblemDetails) return false;
  return error.status == 401 ||
      error.status == 403 ||
      error.code.startsWith('aifina.auth.') ||
      error.code.startsWith('aifina.authz.');
}

bool isTaxUnavailableFailure(Object error) {
  if (error is! ProblemDetails) return false;
  return error.retryable || error.status == 0 || error.status == 408 || error.status == 503;
}

String safeTaxErrorCode(Object error) =>
    error is ProblemDetails ? error.code : 'aifina.client.error';
String safeTaxErrorDetail(Object error) =>
    error is ProblemDetails ? error.detail : '$error';
String safeTaxTraceId(Object error) => error is ProblemDetails ? error.traceId : '';
TaxReturnFailureDecision classifyTaxProblem(Object error) {
  if (error is ProblemDetails) {
    if (error.code == 'aifina.tax.ks_critical_refusal' || error.status == 422) {
      return TaxReturnFailureDecision.ksRefusal;
    }
    if (error.code == 'aifina.tax.incomplete_parts' ||
        error.code == 'aifina.tax.incomplete_period') {
      return TaxReturnFailureDecision.incompleteParts;
    }
    if (error.code == 'aifina.tax.return_binding_mismatch') {
      return TaxReturnFailureDecision.bindingMismatch;
    }
    if (error.code == 'aifina.tax.historical_locked') {
      return TaxReturnFailureDecision.historicalLocked;
    }
    if (error.code == 'aifina.crypto.provider_unavailable') {
      return TaxReturnFailureDecision.noSigner;
    }
    if (isTaxAuthFailure(error)) {
      return TaxReturnFailureDecision.forbidden;
    }
    if (isTaxUnavailableFailure(error)) {
      return TaxReturnFailureDecision.unavailable;
    }
  }
  return TaxReturnFailureDecision.other;
}

enum TaxReturnFailureDecision {
  ksRefusal,
  incompleteParts,
  bindingMismatch,
  historicalLocked,
  noSigner,
  forbidden,
  unavailable,
  other,
}

UkepCompatibilityDecision taxFilingCompatibility(String clientVersion) =>
    evaluateUkepClientCompatibility(clientVersion);
