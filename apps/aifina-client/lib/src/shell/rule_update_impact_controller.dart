/// Stateful controller for «Обновления правил → Влияние» (`J27a`: Z169, Z170).
///
/// Mirrors the real backend contract:
/// - `GET /api/v1/metadata/views/tax.preview_pack_impact` (`PackImpactPreview`)
/// - `POST /api/v1/tax/regcontent/apply-bundle` (requires `tax.regcontent.manage`)
///
/// Keeps `pendingAttemptKey` / `unknownOutcome` outside destroyed view widgets so
/// resize, panel close, and role switches never drop an unresolved installation attempt.
library;

import 'package:flutter/foundation.dart';

/// Half-open `[validFrom, validTo)` slice matching `DateRange` in `pack_impact.rs`.
class RuleDateRange {
  const RuleDateRange({required this.validFrom, this.validTo});

  final String validFrom;
  final String? validTo;

  String get display => '[${validFrom}, ${validTo ?? '∞'})';

  factory RuleDateRange.fromJson(Map<String, Object?> json) => RuleDateRange(
    validFrom: (json['validFrom'] as String?) ?? '',
    validTo: json['validTo'] as String?,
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
  });

  final String ruleKey;
  final String existingSource;
  final String incomingSource;
  final String recordedAtDate;
  final RuleDateRange? retainedBefore;
  final RuleDateRange replaced;
  final RuleDateRange? retainedAfter;

  factory RuleIntervalImpactItem.fromJson(Map<String, Object?> json) {
    final before = json['retainedBefore'];
    final replaced = json['replaced'];
    final after = json['retainedAfter'];
    return RuleIntervalImpactItem(
      ruleKey: (json['ruleKey'] as String?) ?? '',
      existingSource: (json['existingSource'] as String?) ?? 'r1',
      incomingSource: (json['incomingSource'] as String?) ?? 'r2',
      recordedAtDate: (json['recordedAtDate'] as String?) ?? '',
      retainedBefore: before is Map<String, Object?> ? RuleDateRange.fromJson(before) : null,
      replaced: replaced is Map<String, Object?>
          ? RuleDateRange.fromJson(replaced)
          : const RuleDateRange(validFrom: ''),
      retainedAfter: after is Map<String, Object?> ? RuleDateRange.fromJson(after) : null,
    );
  }
}

/// Reference to a scoped document snapshot potentially affected by the update.
class AffectedDocumentItem {
  const AffectedDocumentItem({
    required this.snapshotId,
    required this.reportingPeriod,
    required this.status,
  });

  final String snapshotId;
  final String reportingPeriod;
  final String status;

  bool get isLocked => status == 'FILED_LOCKED';

  factory AffectedDocumentItem.fromJson(Map<String, Object?> json) => AffectedDocumentItem(
    snapshotId: (json['snapshotId'] as String?) ?? '',
    reportingPeriod: (json['reportingPeriod'] as String?) ?? '',
    status: (json['status'] as String?) ?? '',
  );
}

/// Read-only preview returned by `tax.preview_pack_impact`.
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
    this.entitlementDetail = '',
    this.applicabilityDetail = '',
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
  final bool extendsLicense;
  final bool confirmsFiling;
  final List<RuleIntervalImpactItem> ruleImpacts;
  final List<AffectedDocumentItem> affectedDocuments;
  final String reconciliationKey;
  final String entitlementDetail;
  final String applicabilityDetail;

  bool get isApplicable =>
      applicabilityStatus == 'APPLICABLE' || applicabilityStatus == 'ALREADY_INSTALLED_NOOP';

  bool get isEntitled => entitlementStatus == 'ENTITLED';

  String get applicabilityReason => switch (applicabilityStatus) {
    'APPLICABLE' => 'Пакет применим к текущей базе и области.',
    'ALREADY_INSTALLED_NOOP' => 'Эта версия уже установлена (повторная установка не требуется).',
    'SCOPE_MISMATCH' => 'Пакет относится к другой области (несовпадение юрисдикции).',
    'PARENT_MISSING' => 'Отсутствует обязательный родительский базовый пакет.',
    'PARENT_KIND_INVALID' => 'Родительский пакет не является базовым федеральным пакетом.',
    'PARENT_INCOMPATIBLE' => 'Версия родительского пакета несовместима с надстройкой.',
    'OVERLAY_COMPONENT_FORBIDDEN' => 'Надстройке запрещено нести исполняемый WASM-модуль.',
    'DIGEST_CONFLICT' => 'Содержимое пакета конфликтует с ранее установленной версией.',
    'ROLLBACK_DETECTED' => 'Обнаружен откат на более старую версию пакета.',
    'MIN_CORE_ABI_UNSUPPORTED' => 'Требуется более новая версия ядра.',
    _ => applicabilityDetail.isNotEmpty ? applicabilityDetail : 'Применимость не подтверждена.',
  };

  String get entitlementReason => switch (entitlementStatus) {
    'ENTITLED' => 'Канал обновлений активен.',
    'EXPIRED' => 'Срок канала обновлений истёк — старый снимок доступен для чтения.',
    'MISSING_SUBSCRIPTION' => 'Подписка на канал обновлений отсутствует.',
    'CHANNEL_NOT_ALLOWED' => 'Текущая подписка не разрешает выбранный канал обновлений.',
    _ => entitlementDetail.isNotEmpty ? entitlementDetail : 'Доступность канала не подтверждена.',
  };
}

/// Entry from the package apply journal (`tax_pack_apply_log`).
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

/// Result returned when applying a signed bundle succeeds.
class ApplyBundleReceipt {
  const ApplyBundleReceipt({
    required this.attemptKey,
    required this.installId,
    required this.packCode,
    required this.semver,
  });

  final String attemptKey;
  final String installId;
  final String packCode;
  final String semver;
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
