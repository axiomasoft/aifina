/// Stateful controller for «Обновления правил → Влияние» (`J27a`: Z169, Z170).
///
/// Mirrors the real backend contracts verified in live Rust code:
/// - `GET /api/v1/metadata/views/tax.preview_pack_impact` (`PackImpactPreview` in
///   `crates/aifina-tax/src/domain/pack_impact.rs`)
/// - `POST /api/v1/tax/regcontent/apply-bundle` (requires `tax.regcontent.manage`,
///   `InstallReceipt` in `crates/aifina-tax/src/ports/contracts.rs`)
/// - `GET /api/v1/actions/{attemptKey}/result` (reconciles lost response even when
///   `regcontent_apply_enabled == false`, `crates/aifina-api/src/routes/action_results.rs`)
///
/// Keeps `pendingAttemptKey` / `unknownOutcome` outside destroyed view widgets so
/// resize, panel close, and role switches never drop an unresolved installation attempt.
library;

import 'package:flutter/foundation.dart';

RuleUpdateApiException _invalidJson(String detail) => RuleUpdateApiException(
  status: 502,
  code: 'aifina.client.invalid_response',
  message: detail,
);

String _reqStr(Map<String, Object?> json, String key, String ctx) {
  final value = json[key];
  if (value is! String || value.trim().isEmpty) {
    throw _invalidJson('Поле "$key" обязательно в ответе $ctx.');
  }
  return value.trim();
}

String _optStr(Map<String, Object?> json, String key) {
  final value = json[key];
  return value is String ? value.trim() : '';
}

bool _optBool(Map<String, Object?> json, String key, {bool fallback = false}) {
  final value = json[key];
  return value is bool ? value : fallback;
}

int? _optInt(Map<String, Object?> json, String key) {
  final value = json[key];
  if (value is int) return value;
  if (value is String) return int.tryParse(value.trim());
  return null;
}

String _epochMsToIsoDate(int? epochMs) {
  if (epochMs == null || epochMs <= 0) return '';
  final dt = DateTime.fromMillisecondsSinceEpoch(epochMs, isUtc: true);
  final m = dt.month.toString().padLeft(2, '0');
  final d = dt.day.toString().padLeft(2, '0');
  return '${dt.year}-$m-$d';
}

/// Half-open `[validFrom, validTo)` slice matching `DateRange` in `pack_impact.rs`.
class RuleDateRange {
  const RuleDateRange({required this.validFrom, this.validTo});

  final String validFrom;
  final String? validTo;

  String get display => '[$validFrom, ${validTo ?? '∞'})';

  factory RuleDateRange.fromJson(Map<String, Object?> json) {
    final from = _reqStr(json, 'validFrom', 'DateRange');
    final rawTo = json['validTo'];
    return RuleDateRange(
      validFrom: from,
      validTo: rawTo is String && rawTo.trim().isNotEmpty ? rawTo.trim() : null,
    );
  }
}

/// Active parent pack summary matching `ParentPackSnapshot` in `pack_impact.rs`.
class ParentPackSummary {
  const ParentPackSummary({
    required this.installId,
    required this.packCode,
    required this.packKind,
    required this.semver,
    required this.contentSha256,
    required this.jurisdiction,
  });

  final String installId;
  final String packCode;
  final String packKind;
  final String semver;
  final String contentSha256;
  final String jurisdiction;

  factory ParentPackSummary.fromJson(Map<String, Object?> json) => ParentPackSummary(
    installId: _optStr(json, 'installId'),
    packCode: _reqStr(json, 'packCode', 'ParentPackSnapshot'),
    packKind: _optStr(json, 'packKind'),
    semver: _optStr(json, 'semver'),
    contentSha256: _optStr(json, 'contentSha256'),
    jurisdiction: _optStr(json, 'jurisdiction'),
  );
}

/// Overlapping rule interval split matching `RuleIntervalImpact` in `pack_impact.rs`.
class RuleIntervalImpactItem {
  const RuleIntervalImpactItem({
    required this.ruleKey,
    required this.existingSource,
    required this.incomingSource,
    required this.recordedAtDate,
    this.retainedBefore,
    required this.replaced,
    this.retainedAfter,
    this.existingRuleId = '',
  });

  final String ruleKey;
  final String existingSource;
  final String incomingSource;
  final String recordedAtDate;
  final RuleDateRange? retainedBefore;
  final RuleDateRange replaced;
  final RuleDateRange? retainedAfter;
  final String existingRuleId;

  /// Parses either the nested wire contract (`existingInterval`, `incomingInterval`, `split`)
  /// emitted by Rust `RuleIntervalImpact` or an already-flattened preview entry.
  factory RuleIntervalImpactItem.fromJson(
    Map<String, Object?> json, {
    String fallbackIncomingSource = '',
    String fallbackRecordedAtDate = '',
  }) {
    final ruleKey = _reqStr(json, 'ruleKey', 'RuleIntervalImpact');
    final existingRuleId = _optStr(json, 'existingRuleId');
    final rawSplit = json['split'];
    final splitMap = rawSplit is Map<Object?, Object?>
        ? Map<String, Object?>.from(rawSplit)
        : json;

    final rawBefore = splitMap['retainedBefore'];
    final rawReplaced = splitMap['replaced'];
    final rawAfter = splitMap['retainedAfter'];
    if (rawReplaced is! Map<Object?, Object?>) {
      throw _invalidJson('Поле "split.replaced" обязательно в RuleIntervalImpact.');
    }

    final existingSource = _optStr(json, 'existingSource').isNotEmpty
        ? _optStr(json, 'existingSource')
        : (existingRuleId.isNotEmpty ? existingRuleId : 'действующее правило');
    final incomingSource = _optStr(json, 'incomingSource').isNotEmpty
        ? _optStr(json, 'incomingSource')
        : (fallbackIncomingSource.isNotEmpty ? fallbackIncomingSource : 'кандидат');
    final recordedAtDate = _optStr(json, 'recordedAtDate').isNotEmpty
        ? _optStr(json, 'recordedAtDate')
        : fallbackRecordedAtDate;

    return RuleIntervalImpactItem(
      ruleKey: ruleKey,
      existingRuleId: existingRuleId,
      existingSource: existingSource,
      incomingSource: incomingSource,
      recordedAtDate: recordedAtDate,
      retainedBefore: rawBefore is Map<Object?, Object?>
          ? RuleDateRange.fromJson(Map<String, Object?>.from(rawBefore))
          : null,
      replaced: RuleDateRange.fromJson(Map<String, Object?>.from(rawReplaced)),
      retainedAfter: rawAfter is Map<Object?, Object?>
          ? RuleDateRange.fromJson(Map<String, Object?>.from(rawAfter))
          : null,
    );
  }
}

/// Reference to a scoped document snapshot matching `AffectedDocumentRef` in `pack_impact.rs`.
class AffectedDocumentItem {
  const AffectedDocumentItem({
    required this.snapshotId,
    required this.reportingPeriod,
    required this.status,
    this.filedLocked = false,
    this.filingUnitId = '',
    this.formCode = '',
    this.packSha256 = '',
    this.ruleSnapshotHash = '',
    this.knowledgeCutoffAtMs,
  });

  final String snapshotId;
  final String reportingPeriod;
  final String status;
  final bool filedLocked;
  final String filingUnitId;
  final String formCode;
  final String packSha256;
  final String ruleSnapshotHash;
  final int? knowledgeCutoffAtMs;

  bool get isLocked => filedLocked || status == 'FILED_LOCKED';

  factory AffectedDocumentItem.fromJson(Map<String, Object?> json) {
    final status = _reqStr(json, 'status', 'AffectedDocumentRef');
    return AffectedDocumentItem(
      snapshotId: _reqStr(json, 'snapshotId', 'AffectedDocumentRef'),
      reportingPeriod: _reqStr(json, 'reportingPeriod', 'AffectedDocumentRef'),
      status: status,
      filedLocked: _optBool(json, 'filedLocked', fallback: status == 'FILED_LOCKED'),
      filingUnitId: _optStr(json, 'filingUnitId'),
      formCode: _optStr(json, 'formCode'),
      packSha256: _optStr(json, 'packSha256'),
      ruleSnapshotHash: _optStr(json, 'ruleSnapshotHash'),
      knowledgeCutoffAtMs: _optInt(json, 'knowledgeCutoffAtMs'),
    );
  }
}

/// Read-only preview returned by `tax.preview_pack_impact` (`PackImpactPreview`).
class PackImpactPreviewDto {
  const PackImpactPreviewDto({
    required this.orgId,
    required this.packCode,
    required this.incomingSemver,
    required this.incomingSha256,
    required this.jurisdiction,
    required this.channel,
    required this.applicabilityStatus,
    required this.entitlementStatus,
    required this.canInstallNew,
    required this.extendsLicense,
    required this.confirmsFiling,
    required this.ruleImpacts,
    required this.affectedDocuments,
    required this.reconciliationKey,
    this.mutatesData = false,
    this.parentChangedSinceExpected = false,
    this.parent,
    this.entitlementDetail = '',
    this.applicabilityDetail = '',
    this.updatesUntilMs,
    this.recordedAtDate = '',
  });

  final String orgId;
  final String packCode;
  final String incomingSemver;
  final String incomingSha256;
  final String jurisdiction;
  final String channel;
  final String applicabilityStatus;
  final String entitlementStatus;
  final bool canInstallNew;
  final bool mutatesData;
  final bool extendsLicense;
  final bool confirmsFiling;
  final bool parentChangedSinceExpected;
  final ParentPackSummary? parent;
  final List<RuleIntervalImpactItem> ruleImpacts;
  final List<AffectedDocumentItem> affectedDocuments;
  final String reconciliationKey;
  final String entitlementDetail;
  final String applicabilityDetail;
  final int? updatesUntilMs;
  final String recordedAtDate;

  bool get isApplicable =>
      applicabilityStatus == 'APPLICABLE' || applicabilityStatus == 'ALREADY_INSTALLED_NOOP';

  bool get isEntitled => entitlementStatus == 'ENTITLED';

  String get applicabilityReason => switch (applicabilityStatus) {
    'APPLICABLE' => 'Пакет применим к текущей базе и области.',
    'ALREADY_INSTALLED_NOOP' => 'Эта версия уже установлена (повторная установка не требуется).',
    'SCOPE_MISMATCH' => applicabilityDetail.isNotEmpty
        ? 'Пакет относится к другой области: $applicabilityDetail.'
        : 'Пакет относится к другой области (несовпадение юрисдикции).',
    'PARENT_MISSING' => applicabilityDetail.isNotEmpty
        ? 'Отсутствует обязательный родительский базовый пакет ($applicabilityDetail).'
        : 'Отсутствует обязательный родительский базовый пакет.',
    'PARENT_KIND_INVALID' => applicabilityDetail.isNotEmpty
        ? 'Родительский пакет не является базовым федеральным пакетом ($applicabilityDetail).'
        : 'Родительский пакет не является базовым федеральным пакетом.',
    'PARENT_INCOMPATIBLE' => applicabilityDetail.isNotEmpty
        ? 'Версия родительского пакета несовместима с надстройкой ($applicabilityDetail).'
        : 'Версия родительского пакета несовместима с надстройкой.',
    'SLOT_UNAUTHORIZED' => applicabilityDetail.isNotEmpty
        ? 'Надстройка использует неразрешённые слоты: $applicabilityDetail.'
        : 'Надстройка использует неразрешённые слоты.',
    'OVERLAY_COMPONENT_FORBIDDEN' => 'Надстройке запрещено нести исполняемый WASM-модуль.',
    'DIGEST_CONFLICT' => 'Содержимое пакета конфликтует с ранее установленной версией.',
    'ROLLBACK_DETECTED' => applicabilityDetail.isNotEmpty
        ? 'Обнаружен откат на более старую версию пакета ($applicabilityDetail).'
        : 'Обнаружен откат на более старую версию пакета.',
    'MIN_CORE_ABI_UNSUPPORTED' => applicabilityDetail.isNotEmpty
        ? 'Требуется более новая версия ядра ($applicabilityDetail).'
        : 'Требуется более новая версия ядра.',
    'INVALID_PACK_KIND' => 'Недопустимый тип пакета.',
    _ => applicabilityDetail.isNotEmpty ? applicabilityDetail : 'Применимость не подтверждена.',
  };

  String get entitlementReason => switch (entitlementStatus) {
    'ENTITLED' => updatesUntilMs != null
        ? 'Канал обновлений активен до ${_epochMsToIsoDate(updatesUntilMs)}.'
        : 'Канал обновлений активен.',
    'EXPIRED' => updatesUntilMs != null
        ? 'Срок канала обновлений истёк (${_epochMsToIsoDate(updatesUntilMs)}) — старый снимок доступен для чтения.'
        : 'Срок канала обновлений истёк — старый снимок доступен для чтения.',
    'MISSING_SUBSCRIPTION' => 'Подписка на канал обновлений отсутствует.',
    'CHANNEL_NOT_ALLOWED' => entitlementDetail.isNotEmpty
        ? 'Текущая подписка не разрешает выбранный канал обновлений ($entitlementDetail).'
        : 'Текущая подписка не разрешает выбранный канал обновлений.',
    _ => entitlementDetail.isNotEmpty ? entitlementDetail : 'Доступность канала не подтверждена.',
  };

  /// Parses the live Rust `PackImpactPreview` JSON (`#[serde(rename_all = "camelCase")]`).
  factory PackImpactPreviewDto.fromJson(Map<String, Object?> json) {
    final orgId = _reqStr(json, 'orgId', 'PackImpactPreview');
    final packCode = _reqStr(json, 'packCode', 'PackImpactPreview');
    final incomingSemver = _reqStr(json, 'incomingSemver', 'PackImpactPreview');
    final incomingSha256 = _reqStr(json, 'incomingSha256', 'PackImpactPreview');
    final jurisdiction = _optStr(json, 'jurisdiction');
    final channel = _optStr(json, 'channel');

    final rawApp = json['applicability'];
    if (rawApp is! Map<Object?, Object?>) {
      throw _invalidJson('Поле "applicability" обязательно в PackImpactPreview.');
    }
    final appMap = Map<String, Object?>.from(rawApp);
    final appStatus = _reqStr(appMap, 'status', 'ApplicabilityVerdict');
    final appDetail = switch (appStatus) {
      'SCOPE_MISMATCH' => _pairDetail(
        _optStr(appMap, 'expected_jurisdiction'),
        _optStr(appMap, 'actual_jurisdiction'),
        '≠',
      ),
      'PARENT_MISSING' => _optStr(appMap, 'parent_pack_id'),
      'PARENT_KIND_INVALID' => _optStr(appMap, 'actual_kind'),
      'PARENT_INCOMPATIBLE' => _pairDetail(
        _optStr(appMap, 'parent_version'),
        _optStr(appMap, 'requirement'),
        'vs',
      ),
      'MIN_CORE_ABI_UNSUPPORTED' => _pairDetail(
        _optStr(appMap, 'required'),
        _optStr(appMap, 'current'),
        'current',
      ),
      'ROLLBACK_DETECTED' => _pairDetail(
        _optStr(appMap, 'current_version'),
        _optStr(appMap, 'incoming_version'),
        '→',
      ),
      'SLOT_UNAUTHORIZED' =>
        appMap['slots'] is List ? (appMap['slots'] as List).join(', ') : '',
      _ => _optStr(appMap, 'detail'),
    };

    final rawEnt = json['updateEntitlement'];
    if (rawEnt is! Map<Object?, Object?>) {
      throw _invalidJson('Поле "updateEntitlement" обязательно в PackImpactPreview.');
    }
    final entMap = Map<String, Object?>.from(rawEnt);
    final entStatus = _reqStr(entMap, 'status', 'UpdateEntitlement');
    final updatesUntilMs = _optInt(entMap, 'updates_until_ms');
    final entDetail = switch (entStatus) {
      'CHANNEL_NOT_ALLOWED' => _optStr(entMap, 'channel'),
      _ => _optStr(entMap, 'detail'),
    };

    final rawParent = json['parent'];
    final parent = rawParent is Map<Object?, Object?>
        ? ParentPackSummary.fromJson(Map<String, Object?>.from(rawParent))
        : null;

    final rawImpacts = json['ruleImpacts'];
    if (rawImpacts is! List<Object?>) {
      throw _invalidJson('Поле "ruleImpacts" должно быть списком в PackImpactPreview.');
    }
    final rawDocs = json['affectedDocuments'];
    if (rawDocs is! List<Object?>) {
      throw _invalidJson('Поле "affectedDocuments" должно быть списком в PackImpactPreview.');
    }

    final docs = <AffectedDocumentItem>[
      for (final item in rawDocs)
        if (item is Map<Object?, Object?>)
          AffectedDocumentItem.fromJson(Map<String, Object?>.from(item))
        else
          throw _invalidJson('Элемент "affectedDocuments" должен быть JSON-объектом.'),
    ];

    var recordedAtDate = _optStr(json, 'recordedAtDate');
    if (recordedAtDate.isEmpty) {
      int? maxCutoff;
      for (final doc in docs) {
        final c = doc.knowledgeCutoffAtMs;
        if (c != null && (maxCutoff == null || c > maxCutoff)) maxCutoff = c;
      }
      recordedAtDate = _epochMsToIsoDate(maxCutoff);
    }
    final incomingLabel = '$packCode $incomingSemver';

    return PackImpactPreviewDto(
      orgId: orgId,
      packCode: packCode,
      incomingSemver: incomingSemver,
      incomingSha256: incomingSha256,
      jurisdiction: jurisdiction,
      channel: channel,
      applicabilityStatus: appStatus,
      entitlementStatus: entStatus,
      canInstallNew: _optBool(json, 'canInstallNew'),
      mutatesData: _optBool(json, 'mutatesData'),
      extendsLicense: _optBool(json, 'extendsLicense'),
      confirmsFiling: _optBool(json, 'confirmsFiling'),
      parentChangedSinceExpected: _optBool(json, 'parentChangedSinceExpected'),
      parent: parent,
      reconciliationKey: _optStr(json, 'reconciliationKey'),
      applicabilityDetail: appDetail,
      entitlementDetail: entDetail,
      updatesUntilMs: updatesUntilMs,
      recordedAtDate: recordedAtDate,
      ruleImpacts: [
        for (final item in rawImpacts)
          if (item is Map<Object?, Object?>)
            RuleIntervalImpactItem.fromJson(
              Map<String, Object?>.from(item),
              fallbackIncomingSource: incomingLabel,
              fallbackRecordedAtDate: recordedAtDate,
            )
          else
            throw _invalidJson('Элемент "ruleImpacts" должен быть JSON-объектом.'),
      ],
      affectedDocuments: docs,
    );
  }
}

String _pairDetail(String a, String b, String sep) {
  if (a.isEmpty && b.isEmpty) return '';
  if (b.isEmpty) return a;
  if (a.isEmpty) return b;
  return '$a $sep $b';
}

/// Entry from the package apply journal (`tax_pack_apply_log`) or reconciled command result.
class PackApplyLogItem {
  const PackApplyLogItem({
    required this.entryId,
    required this.packCode,
    required this.semver,
    required this.contentSha256,
    required this.goldenPassed,
    required this.recordedAtDate,
    this.attemptKey = '',
  });

  final String entryId;
  final String packCode;
  final String semver;
  final String contentSha256;
  final bool goldenPassed;
  final String recordedAtDate;
  final String attemptKey;

  /// Parses either a `tax_pack_apply_log` row (`id`/`entryId`, `pack_code`/`packCode`,
  /// `semver`, `content_sha256`/`contentSha256`, `golden_passed`/`goldenPassed`,
  /// `recorded_at_ms`/`recordedAtDate`) or a `GET /api/v1/actions/{key}/result` envelope
  /// (`receiptId`, `effects`, `idempotencyReplayed`).
  factory PackApplyLogItem.fromJson(
    Map<String, Object?> json, {
    String fallbackAttemptKey = '',
    String fallbackPackCode = '',
    String fallbackSemver = '',
    String fallbackContentSha256 = '',
  }) {
    final rawEntryId = _optStr(json, 'entryId').isNotEmpty
        ? _optStr(json, 'entryId')
        : (_optStr(json, 'id').isNotEmpty
            ? _optStr(json, 'id')
            : _optStr(json, 'receiptId'));
    if (rawEntryId.isEmpty) {
      throw _invalidJson('Запись журнала должна содержать id, entryId или receiptId.');
    }
    final packCode = _optStr(json, 'packCode').isNotEmpty
        ? _optStr(json, 'packCode')
        : (_optStr(json, 'pack_code').isNotEmpty
            ? _optStr(json, 'pack_code')
            : fallbackPackCode);
    final semver = _optStr(json, 'semver').isNotEmpty
        ? _optStr(json, 'semver')
        : fallbackSemver;
    final sha = _optStr(json, 'contentSha256').isNotEmpty
        ? _optStr(json, 'contentSha256')
        : (_optStr(json, 'content_sha256').isNotEmpty
            ? _optStr(json, 'content_sha256')
            : fallbackContentSha256);
    final goldenPassed = json.containsKey('goldenPassed')
        ? json['goldenPassed'] == true
        : (json.containsKey('golden_passed')
            ? (json['golden_passed'] == true || json['golden_passed'] == 1)
            : (_optInt(json, 'effects') ?? 0) > 0);
    final date = _optStr(json, 'recordedAtDate').isNotEmpty
        ? _optStr(json, 'recordedAtDate')
        : _epochMsToIsoDate(
            _optInt(json, 'recordedAtMs') ?? _optInt(json, 'recorded_at_ms'),
          );
    final attemptKey = _optStr(json, 'attemptKey').isNotEmpty
        ? _optStr(json, 'attemptKey')
        : (_optStr(json, 'idempotencyKey').isNotEmpty
            ? _optStr(json, 'idempotencyKey')
            : fallbackAttemptKey);
    return PackApplyLogItem(
      entryId: rawEntryId,
      packCode: packCode,
      semver: semver,
      contentSha256: sha,
      goldenPassed: goldenPassed,
      recordedAtDate: date,
      attemptKey: attemptKey,
    );
  }
}

/// Exception carrying an explicit HTTP status and safe problem code.
class RuleUpdateApiException implements Exception {
  const RuleUpdateApiException({
    required this.status,
    required this.code,
    required this.message,
    this.unknownOutcome = false,
  });

  final int status;
  final String code;
  final String message;
  final bool unknownOutcome;
}

/// Result returned when applying a signed bundle succeeds (`InstallReceipt`).
class ApplyBundleReceipt {
  const ApplyBundleReceipt({
    required this.attemptKey,
    required this.installId,
    required this.packCode,
    required this.semver,
    this.outcome = 'Installed',
    this.idempotencyReplayed = false,
  });

  final String attemptKey;
  final String installId;
  final String packCode;
  final String semver;
  final String outcome;
  final bool idempotencyReplayed;

  /// Parses the envelope returned by `POST /api/v1/tax/regcontent/apply-bundle`.
  factory ApplyBundleReceipt.fromJson(
    Map<String, Object?> json, {
    required String attemptKey,
    required String packCode,
    required String semver,
  }) {
    final rawData = json['data'];
    final data = rawData is Map<Object?, Object?>
        ? Map<String, Object?>.from(rawData)
        : json;
    final rawMeta = json['meta'];
    final meta = rawMeta is Map<Object?, Object?>
        ? Map<String, Object?>.from(rawMeta)
        : const <String, Object?>{};
    final installId = _optStr(data, 'aggregateId').isNotEmpty
        ? _optStr(data, 'aggregateId')
        : (_optStr(data, 'installId').isNotEmpty
            ? _optStr(data, 'installId')
            : _optStr(meta, 'cmdReceiptId'));
    if (installId.isEmpty) {
      throw _invalidJson('Ответ apply-bundle не содержит aggregateId или cmdReceiptId.');
    }
    return ApplyBundleReceipt(
      attemptKey: attemptKey,
      installId: installId,
      packCode: packCode,
      semver: semver,
      outcome: _optStr(data, 'outcome').isNotEmpty ? _optStr(data, 'outcome') : 'Installed',
      idempotencyReplayed: meta['idempotencyReplayed'] == true,
    );
  }
}

/// Data source backed by `tax.preview_pack_impact` and `tax.regcontent.apply_bundle`.
abstract interface class RuleUpdateImpactDataSource {
  Future<PackImpactPreviewDto> previewImpact({
    required String orgId,
    required String packCode,
  });

  Future<ApplyBundleReceipt> applyBundle({
    required String orgId,
    required String attemptKey,
    required String packCode,
    required String semver,
    required String contentSha256,
  });

  Future<List<PackApplyLogItem>> loadApplyJournal({required String orgId});
}

/// Pending / unknown outcome preserved outside the widget tree.
class PendingRuleInstall {
  const PendingRuleInstall({
    required this.attemptKey,
    required this.orgId,
    required this.packCode,
    required this.semver,
    required this.contentSha256,
    required this.unknownOutcome,
    required this.reason,
  });

  final String attemptKey;
  final String orgId;
  final String packCode;
  final String semver;
  final String contentSha256;
  final bool unknownOutcome;
  final String reason;
}

/// Thin state controller separating preview (`tax.register.read`) from apply (`tax.regcontent.manage`).
class RuleUpdateImpactController extends ChangeNotifier {
  String _orgId = '';
  String _role = '';
  bool _canManageRegcontent = false;
  bool _showJournal = false;
  bool _busy = false;
  String _errorCode = '';
  String _errorMessage = '';
  String _originReturnId = '';
  PackImpactPreviewDto? _preview;
  List<PackApplyLogItem> _journal = const [];
  PendingRuleInstall? _pending;
  ApplyBundleReceipt? _lastReceipt;

  String get orgId => _orgId;
  String get role => _role;
  bool get canManageRegcontent => _canManageRegcontent;
  bool get showJournal => _showJournal;
  bool get busy => _busy;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get originReturnId => _originReturnId;
  PackImpactPreviewDto? get preview => _preview;
  List<PackApplyLogItem> get journal => _journal;
  PendingRuleInstall? get pendingInstall => _pending;
  ApplyBundleReceipt? get lastReceipt => _lastReceipt;

  /// Human-readable reason explaining why the Install button is disabled, or empty when allowed.
  String get installBlockedReason {
    final p = _preview;
    if (!_canManageRegcontent) {
      return 'Нет права tax.regcontent.manage: установку выполняет администратор организации.';
    }
    if (_pending != null) {
      return 'Ожидается сверка попытки ${_pending!.attemptKey} через журнал применения.';
    }
    if (p == null) return 'Сначала загрузите предпросмотр влияния.';
    if (!p.isApplicable) return p.applicabilityReason;
    if (!p.isEntitled) return p.entitlementReason;
    if (!p.canInstallNew) return 'Установка новой версии недоступна.';
    return '';
  }

  bool get canPressInstall => installBlockedReason.isEmpty && !_busy;

  /// Switches organization/role scope, clearing any data belonging to the previous organization.
  void setScope({
    required String orgId,
    required String role,
    required bool canManageRegcontent,
    String originReturnId = '',
  }) {
    final orgChanged = _orgId.isNotEmpty && _orgId != orgId;
    _orgId = orgId;
    _role = role;
    _canManageRegcontent = canManageRegcontent;
    if (originReturnId.isNotEmpty) {
      _originReturnId = originReturnId;
    }
    if (orgChanged) {
      _preview = null;
      _journal = const [];
      _pending = null;
      _lastReceipt = null;
      _errorCode = '';
      _errorMessage = '';
      _showJournal = false;
    }
    notifyListeners();
  }

  /// Clears all org-scoped data immediately upon revocation or org mismatch.
  void clearOnRevocation({String code = 'aifina.authz.access_denied', String message = ''}) {
    _preview = null;
    _journal = const [];
    _pending = null;
    _lastReceipt = null;
    _showJournal = false;
    _busy = false;
    _canManageRegcontent = false;
    _errorCode = message.isNotEmpty ? code : '';
    _errorMessage = message;
    notifyListeners();
  }

  void openJournalView() {
    _showJournal = true;
    notifyListeners();
  }

  void closeJournalView() {
    _showJournal = false;
    notifyListeners();
  }

  Future<void> loadPreview(RuleUpdateImpactDataSource source, String packCode) async {
    final requestOrg = _orgId;
    _busy = true;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();
    try {
      final result = await source.previewImpact(orgId: requestOrg, packCode: packCode);
      // Drop late response if org changed while request was in flight.
      if (_orgId != requestOrg || result.orgId != requestOrg) {
        return;
      }
      _preview = result;
    } on RuleUpdateApiException catch (e) {
      if (_orgId != requestOrg) return;
      _errorCode = e.code;
      _errorMessage = e.message;
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  Future<void> loadJournal(RuleUpdateImpactDataSource source) async {
    final requestOrg = _orgId;
    _busy = true;
    notifyListeners();
    try {
      final rows = await source.loadApplyJournal(orgId: requestOrg);
      if (_orgId != requestOrg) return;
      _journal = rows;
      final pending = _pending;
      if (pending != null) {
        final matched = rows.any(
          (r) =>
              r.attemptKey == pending.attemptKey ||
              (r.packCode == pending.packCode &&
                  r.semver == pending.semver &&
                  r.contentSha256 == pending.contentSha256 &&
                  r.goldenPassed),
        );
        if (matched) {
          _lastReceipt = ApplyBundleReceipt(
            attemptKey: pending.attemptKey,
            installId: 'verified_in_journal',
            packCode: pending.packCode,
            semver: pending.semver,
          );
          _pending = null;
          _errorCode = '';
          _errorMessage = '';
        }
      }
    } on RuleUpdateApiException catch (e) {
      if (_orgId != requestOrg) return;
      _errorCode = e.code;
      _errorMessage = e.message;
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  Future<void> applySelected(
    RuleUpdateImpactDataSource source, {
    required String attemptKey,
  }) async {
    final p = _preview;
    if (p == null) return;
    if (!_canManageRegcontent) {
      _errorCode = 'aifina.authz.access_denied';
      _errorMessage = installBlockedReason;
      notifyListeners();
      return;
    }
    if (!canPressInstall) return;

    final requestOrg = _orgId;
    _busy = true;
    _errorCode = '';
    _errorMessage = '';
    _pending = PendingRuleInstall(
      attemptKey: attemptKey,
      orgId: requestOrg,
      packCode: p.packCode,
      semver: p.incomingSemver,
      contentSha256: p.incomingSha256,
      unknownOutcome: false,
      reason: 'Установка отправлена, ожидаем квитанцию.',
    );
    notifyListeners();
    try {
      final receipt = await source.applyBundle(
        orgId: requestOrg,
        attemptKey: attemptKey,
        packCode: p.packCode,
        semver: p.incomingSemver,
        contentSha256: p.incomingSha256,
      );
      if (_orgId != requestOrg) return;
      _lastReceipt = receipt;
      _pending = null;
    } on RuleUpdateApiException catch (e) {
      if (_orgId != requestOrg) return;
      _errorCode = e.code;
      _errorMessage = e.message;
      if (e.unknownOutcome || e.status == 503 || e.status == 0) {
        _pending = PendingRuleInstall(
          attemptKey: attemptKey,
          orgId: requestOrg,
          packCode: p.packCode,
          semver: p.incomingSemver,
          contentSha256: p.incomingSha256,
          unknownOutcome: true,
          reason: 'Связь прервана — откройте журнал применения для сверки по ключу $attemptKey.',
        );
      } else {
        _pending = null;
      }
    } finally {
      _busy = false;
      notifyListeners();
    }
  }
}
