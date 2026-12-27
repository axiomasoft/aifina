/// Live HTTP and explicit local-mode implementations of [RuleUpdateImpactDataSource] (`J27a`).
///
/// Bound strictly to real `crates/aifina-api` routes:
/// - `GET /api/v1/metadata/views/tax.preview_pack_impact?filters=...`
/// - `POST /api/v1/tax/regcontent/apply-bundle` (`Idempotency-Key`, requires `tax.regcontent.manage`)
/// - `GET /api/v1/actions/{attemptKey}/result` (reconciles lost response even when
///   `regcontent_apply_enabled == false`, `crates/aifina-api/src/routes/tax_regcontent_tests.rs`)
///
/// In offline local mode (`NativePersonaTransport`), the bridge currently does not expose
/// `tax.preview_pack_impact` / `tax.regcontent.apply_bundle`, so
/// [LocalUnsupportedRuleUpdateImpactDataSource] fails explicitly and names the supported entry
/// instead of mocking a fake approval.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io' show IOException;

import '../transport/aifina_transport.dart';
import 'rule_update_impact_controller.dart';

const String kRuleUpdatePreviewViewKey = 'tax.preview_pack_impact';
const String kRuleUpdateApplyPath = 'tax/regcontent/apply-bundle';
const String kLocalRegcontentUnsupportedCode = 'aifina.tax.local_regcontent_entry_required';
const String kLocalRegcontentUnsupportedMsg =
    'Локальный мост не предоставляет команды tax.preview_pack_impact и '
    'tax.regcontent.apply_bundle. Используйте сетевой вход (HTTP API /api/v1/tax/regcontent/apply-bundle) '
    'либо штатную процедуру установки пакета.';

Object? _unwrapData(Map<String, Object?> raw) =>
    raw.containsKey('data') ? raw['data'] : raw;

String _strField(Map<Object?, Object?> map, String key) {
  final value = map[key];
  return value is String ? value.trim() : '';
}

RuleUpdateApiException _mapError(Object error, {bool isWrite = false}) {
  if (error is RuleUpdateApiException) return error;
  if (error is TimeoutException || error is IOException) {
    return RuleUpdateApiException(
      status: 0,
      code: 'aifina.network.unavailable',
      message: 'Связь с сервером прервана.',
      unknownOutcome: isWrite,
    );
  }
  if (error is ProblemDetails) {
    final isAuth = error.status == 401 || error.status == 403;
    final unknown = isWrite &&
        !isAuth &&
        (error.retryable ||
            error.status == 0 ||
            error.status == 408 ||
            error.status == 429 ||
            error.status >= 500 ||
            error.code == 'aifina.client.invalid_response');
    return RuleUpdateApiException(
      status: error.status,
      code: error.code,
      message: error.detail.isNotEmpty ? error.detail : error.title,
      unknownOutcome: unknown,
    );
  }
  if (error is FormatException) {
    return RuleUpdateApiException(
      status: 502,
      code: 'aifina.client.invalid_response',
      message: error.message,
      unknownOutcome: isWrite,
    );
  }
  return RuleUpdateApiException(
    status: 500,
    code: 'aifina.client.error',
    message: '$error',
    unknownOutcome: isWrite,
  );
}

final class _TrackedRuleAttempt {
  const _TrackedRuleAttempt({
    required this.orgId,
    required this.attemptKey,
    required this.packCode,
    required this.semver,
    required this.contentSha256,
  });

  final String orgId;
  final String attemptKey;
  final String packCode;
  final String semver;
  final String contentSha256;
}

/// Real HTTP data source over `aifina-api` (`HttpPersonaTransport`).
final class HttpRuleUpdateImpactDataSource implements RuleUpdateImpactDataSource {
  HttpRuleUpdateImpactDataSource(
    this._api, {
    PersonaJson? previewFilters,
    PersonaJson? signedBundlePayload,
  }) : _previewFilters = previewFilters,
       _signedBundlePayload = signedBundlePayload;

  final HttpPersonaTransport _api;
  final PersonaJson? _previewFilters;
  final PersonaJson? _signedBundlePayload;
  final Map<String, _TrackedRuleAttempt> _attempts = <String, _TrackedRuleAttempt>{};

  void clearAttempts() => _attempts.clear();

  @override
  Future<PackImpactPreviewDto> previewImpact({
    required String orgId,
    required String packCode,
  }) async {
    final filters = <String, Object?>{
      if (_previewFilters != null) ..._previewFilters,
      if (packCode.trim().isNotEmpty && _previewFilters?['packCode'] == null)
        'packCode': packCode.trim(),
    };
    if (filters.isEmpty || _strField(filters, 'packCode').isEmpty) {
      throw const RuleUpdateApiException(
        status: 422,
        code: 'aifina.tax.pack_code_required',
        message: 'Не указан код пакета для предпросмотра влияния (tax.preview_pack_impact).',
      );
    }
    try {
      final raw = await _api.request(
        'metadata/views/$kRuleUpdatePreviewViewKey'
        '?filters=${Uri.encodeQueryComponent(jsonEncode(filters))}',
      );
      final data = _unwrapData(raw);
      if (data is! Map<Object?, Object?>) {
        throw const RuleUpdateApiException(
          status: 502,
          code: 'aifina.client.invalid_response',
          message: 'Ответ tax.preview_pack_impact не содержит JSON-объект.',
        );
      }
      final dto = PackImpactPreviewDto.fromJson(Map<String, Object?>.from(data));
      if (orgId.isNotEmpty && dto.orgId != orgId) {
        throw const RuleUpdateApiException(
          status: 403,
          code: 'aifina.authz.access_denied',
          message: 'Предпросмотр влияния относится к другой организации.',
        );
      }
      return dto;
    } on Object catch (e) {
      throw _mapError(e);
    }
  }

  @override
  Future<ApplyBundleReceipt> applyBundle({
    required String orgId,
    required String attemptKey,
    required String packCode,
    required String semver,
    required String contentSha256,
  }) async {
    final bundle = _signedBundlePayload;
    if (bundle == null) {
      throw const RuleUpdateApiException(
        status: 422,
        code: 'aifina.tax.signed_bundle_required',
        message: 'Для применения нужен подписанный пакет (InstallRequest / {bundle, evidence}).',
      );
    }
    _attempts[attemptKey] = _TrackedRuleAttempt(
      orgId: orgId,
      attemptKey: attemptKey,
      packCode: packCode,
      semver: semver,
      contentSha256: contentSha256,
    );
    try {
      final raw = await _api.request(
        kRuleUpdateApplyPath,
        body: bundle,
        key: attemptKey,
      );
      final receipt = ApplyBundleReceipt.fromJson(
        raw,
        attemptKey: attemptKey,
        packCode: packCode,
        semver: semver,
      );
      if (receipt.outcome == 'GoldenRefused') {
        throw const RuleUpdateApiException(
          status: 422,
          code: 'aifina.tax.atcp_golden_dry_run_failed',
          message: 'Контрольный расчёт (golden dry-run) пакета завершился отказом.',
        );
      }
      return receipt;
    } on Object catch (e) {
      throw _mapError(e, isWrite: true);
    }
  }

  @override
  Future<List<PackApplyLogItem>> loadApplyJournal({required String orgId}) async {
    final entries = <PackApplyLogItem>[];
    for (final tracked in _attempts.values) {
      if (orgId.isNotEmpty && tracked.orgId.isNotEmpty && tracked.orgId != orgId) {
        continue;
      }
      try {
        final raw = await _api.request(
          'actions/${Uri.encodeComponent(tracked.attemptKey)}/result',
        );
        final unwrapped = _unwrapData(raw);
        if (unwrapped is! Map<Object?, Object?>) continue;
        final map = Map<String, Object?>.from(unwrapped);
        final respOrg = _strField(map, 'orgId');
        if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
          throw const RuleUpdateApiException(
            status: 403,
            code: 'aifina.authz.access_denied',
            message: 'Квитанция применения относится к другой организации.',
          );
        }
        final receiptId = _strField(map, 'receiptId');
        if (receiptId.isEmpty) continue;
        entries.add(
          PackApplyLogItem.fromJson(
            map,
            fallbackAttemptKey: tracked.attemptKey,
            fallbackPackCode: tracked.packCode,
            fallbackSemver: tracked.semver,
            fallbackContentSha256: tracked.contentSha256,
          ),
        );
      } on ProblemDetails catch (e) {
        // Unrecorded attempt stays absent from journal (never falsely confirmed).
        if (e.status == 404) continue;
        throw _mapError(e);
      } on Object catch (e) {
        throw _mapError(e);
      }
    }
    return entries;
  }
}

/// Explicit local-mode guard when `NativePersonaTransport` lacks regcontent preview/apply commands.
final class LocalUnsupportedRuleUpdateImpactDataSource implements RuleUpdateImpactDataSource {
  const LocalUnsupportedRuleUpdateImpactDataSource();

  @override
  Future<PackImpactPreviewDto> previewImpact({
    required String orgId,
    required String packCode,
  }) =>
      Future<PackImpactPreviewDto>.error(
        const RuleUpdateApiException(
          status: 503,
          code: kLocalRegcontentUnsupportedCode,
          message: kLocalRegcontentUnsupportedMsg,
        ),
      );

  @override
  Future<ApplyBundleReceipt> applyBundle({
    required String orgId,
    required String attemptKey,
    required String packCode,
    required String semver,
    required String contentSha256,
  }) =>
      Future<ApplyBundleReceipt>.error(
        const RuleUpdateApiException(
          status: 503,
          code: kLocalRegcontentUnsupportedCode,
          message: kLocalRegcontentUnsupportedMsg,
        ),
      );

  @override
  Future<List<PackApplyLogItem>> loadApplyJournal({required String orgId}) =>
      Future<List<PackApplyLogItem>>.error(
        const RuleUpdateApiException(
          status: 503,
          code: kLocalRegcontentUnsupportedCode,
          message: kLocalRegcontentUnsupportedMsg,
        ),
      );
}
