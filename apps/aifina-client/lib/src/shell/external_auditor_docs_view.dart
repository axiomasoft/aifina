/// Read-only primary basis document inspection view for `external_auditor`.
///
/// Mirrors `L62a` (`Z228`, `aifina.external_auditor.primary_docs` + `inspect`).
/// - Live HTTP inspection backed by `GET /api/v1/docs/primary/{docId}`
///   (`crates/aifina-api/src/routes/primary_docs.rs`).
/// - Strips sensitive payroll/salary fields, attachments, and edit/post actions.
/// - Strict expiry boundary `nowUtcMs >= T` (even while `permissionsVersion` is still `p7`):
///   closes document title, preview, and copy in history immediately.
/// - Re-entry after `p9` re-validates the document against the source.
/// - Zero edits, zero attachment downloads, zero cross-org leakage, zero `lastDraft`.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kAuditorDocsScreenId = 'aifina.external_auditor.primary_docs';
const String kAuditorDocsInspectActionId = 'inspect';
const String kAuditorDocsUnconfiguredMsg =
    'Источник документов задания не подключён. Действие «Просмотреть основание» закрыто до подтверждения источника.';
const String kAuditorDocsForbiddenMsg =
    'Доступ к документу закрыт или срок назначения истёк (требуются doc.primary.read и допуск к полям задания).';
const String kAuditorDocsAttachmentRefusedMsg =
    'Запрошенное вложение закрыто для внешнего аудитора.';
const String kAuditorDocsReadOnlyNote =
    'Режим внешнего аудитора: документ открыт только для чтения без полей зарплаты, вложений и правки.';
const String kAuditorDocsEmptyReadonlyMsg =
    'В задании нет доступных документов. Шаг «Проверить границы задания» закрыт без права doc.primary.read.';
const String kAuditorDocsListGapNote =
    'Отдельный REST-маршрут списка документов задания аудитора отсутствует; прямое чтение выполняется через GET /api/v1/docs/primary/{docId}.';

const Set<String> _kBlockedFieldKeys = <String>{
  'salary',
  'payroll',
  'wage',
  'compensation',
  'zarplata',
  'зарплата',
  'оклад',
  'attachments',
  'attachment',
  'attachmentid',
  'blobref',
  'вложение',
};

bool isBlockedAuditorDocField(String rawKey) {
  final lower = rawKey.trim().toLowerCase();
  return _kBlockedFieldKeys.any((blocked) => lower.contains(blocked));
}

Map<String, String> sanitizeAuditorDocFields(Map<String, String> fields) => <String, String>{
  for (final entry in fields.entries)
    if (!isBlockedAuditorDocField(entry.key)) entry.key: entry.value,
};

enum AuditorDocsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  expired,
  error,
}

final class AuditorDocSummary {
  const AuditorDocSummary({
    required this.docId,
    required this.title,
    required this.version,
    required this.orgId,
    required this.period,
    this.docNumber = '',
    this.previewText = '',
    this.hasRestrictedAttachment = false,
    this.allowedFields = const <String, String>{},
  });

  final String docId;
  final String title;
  final String version;
  final String orgId;
  final String period;
  final String docNumber;
  final String previewText;
  final bool hasRestrictedAttachment;
  final Map<String, String> allowedFields;
}

final class AuditorDocsListResponse {
  const AuditorDocsListResponse({
    required this.orgId,
    required this.period,
    required this.permissionsVersion,
    required this.canReadPrimaryDocs,
    required this.complete,
    required this.items,
    this.expiresAtUtcMs,
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final String permissionsVersion;
  final int? expiresAtUtcMs;
  final bool canReadPrimaryDocs;
  final bool complete;
  final String? nextCursor;
  final List<AuditorDocSummary> items;
}

final class AuditorDocInspectResponse {
  const AuditorDocInspectResponse({
    required this.orgId,
    required this.permissionsVersion,
    required this.canReadPrimaryDocs,
    required this.document,
    this.expiresAtUtcMs,
    this.historyCopyLabel = '',
  });

  final String orgId;
  final String permissionsVersion;
  final int? expiresAtUtcMs;
  final bool canReadPrimaryDocs;
  final AuditorDocSummary document;
  final String historyCopyLabel;
}

/// Strictly read-only data source for `external_auditor` primary documents.
/// Intentionally exposes zero edit, post, or attachment download mutators.
abstract interface class ExternalAuditorDocsDataSource {
  Future<AuditorDocsListResponse> listBasisDocs({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  });

  Future<AuditorDocInspectResponse> inspectBasisDoc({
    required String orgId,
    required String docId,
    required String version,
  });
}

/// Live HTTP implementation backed by `GET /api/v1/docs/primary/{docId}`.
final class HttpExternalAuditorDocsDataSource implements ExternalAuditorDocsDataSource {
  const HttpExternalAuditorDocsDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<AuditorDocsListResponse> listBasisDocs({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  }) async => AuditorDocsListResponse(
    orgId: orgId,
    period: period,
    permissionsVersion: '',
    canReadPrimaryDocs: false,
    complete: true,
    items: const <AuditorDocSummary>[],
  );

  @override
  Future<AuditorDocInspectResponse> inspectBasisDoc({
    required String orgId,
    required String docId,
    required String version,
  }) async {
    final body = await _api.request('docs/primary/${Uri.encodeComponent(docId)}');
    final respOrg = (body['orgId'] as String?) ?? orgId;
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:org_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kAuditorDocsForbiddenMsg,
        retryable: false,
      );
    }
    final sanitized = <String, String>{};
    for (final entry in body.entries) {
      if (isBlockedAuditorDocField(entry.key)) continue;
      final val = entry.value;
      if (val is String || val is int || val is bool) {
        sanitized[entry.key] = '$val';
      }
    }
    final number = (body['number'] as String?) ?? '';
    final doc = AuditorDocSummary(
      docId: (body['id'] as String?) ?? docId,
      title: number.isNotEmpty ? 'Документ №$number' : docId,
      version: (body['version'] as String?) ?? version,
      orgId: respOrg,
      period: (body['economicDate'] as String?) ?? '',
      docNumber: number,
      previewText: (body['docType'] as String?) ?? '',
      hasRestrictedAttachment: body.containsKey('attachments') || body.containsKey('blobRef'),
      allowedFields: sanitized,
    );
    return AuditorDocInspectResponse(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadPrimaryDocs: true,
      document: doc,
    );
  }
}

final class ExternalAuditorDocsController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePeriod = '';
  String _activePermissionsVersion = '';
  int? _expiresAtUtcMs;
  AuditorDocsStatus _status = AuditorDocsStatus.idle;
  bool _canReadPrimaryDocs = false;
  bool _complete = false;
  String? _nextCursor;
  List<AuditorDocSummary> _items = <AuditorDocSummary>[];
  AuditorDocSummary? _inspected;
  String _historyCopyLabel = '';
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  AuditorDocsStatus get status => _status;
  bool get canReadPrimaryDocs => _canReadPrimaryDocs;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<AuditorDocSummary> get items => List<AuditorDocSummary>.unmodifiable(_items);
  AuditorDocSummary? get inspected => _inspected;
  String get historyCopyLabel => _historyCopyLabel;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  bool isExpiredAt(int nowUtcMs) {
    final exp = _expiresAtUtcMs;
    return exp != null && nowUtcMs >= exp;
  }

  void _wipe() {
    _status = AuditorDocsStatus.idle;
    _canReadPrimaryDocs = false;
    _complete = false;
    _nextCursor = null;
    _items = <AuditorDocSummary>[];
    _inspected = null;
    _historyCopyLabel = '';
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
    int? expiresAtUtcMs,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeOrgId = orgId;
    _activePeriod = period;
    _activePermissionsVersion = permissionsVersion;
    _expiresAtUtcMs = expiresAtUtcMs;
    _wipe();
  }

  void clearOnExpiryOrRevocation({
    bool expired = false,
    String message = kAuditorDocsForbiddenMsg,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = expired ? AuditorDocsStatus.expired : AuditorDocsStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = AuditorDocsStatus.unconfigured;
    _errorMessage = kAuditorDocsUnconfiguredMsg;
  }

  void enforceExpiry(int nowUtcMs) {
    if (isExpiredAt(nowUtcMs) &&
        _status != AuditorDocsStatus.expired &&
        (_items.isNotEmpty || _inspected != null || _historyCopyLabel.isNotEmpty)) {
      clearOnExpiryOrRevocation(expired: true);
    }
  }

  void requestClosedAttachment() {
    _notice = kAuditorDocsAttachmentRefusedMsg;
  }

  Future<void> load(
    ExternalAuditorDocsDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    required int nowUtcMs,
    required int Function() clockNowUtcMs,
    required VoidCallback onChanged,
    int? expiresAtUtcMs,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (expiresAtUtcMs != null) {
      _expiresAtUtcMs = expiresAtUtcMs;
    }
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
      onChanged();
      return;
    }
    if (!loadMore && (_activeOrgId != orgId || _activePeriod != period)) {
      _contextEpoch++;
      _wipe();
      _activeOrgId = orgId;
      _activePeriod = period;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? AuditorDocsStatus.loadingMore : AuditorDocsStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listBasisDocs(orgId: orgId, period: period, cursor: cursor);
      if (resp.expiresAtUtcMs != null) _expiresAtUtcMs = resp.expiresAtUtcMs;
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeOrgId != orgId ||
          _activePeriod != period) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnExpiryOrRevocation(message: 'Ответ относится к другой компании и отклонён.');
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      _canReadPrimaryDocs = resp.canReadPrimaryDocs;
      if (!_canReadPrimaryDocs) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      final byId = <String, AuditorDocSummary>{
        if (loadMore)
          for (final existing in _items) existing.docId: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId) continue;
        byId[item.docId] = AuditorDocSummary(
          docId: item.docId,
          title: item.title,
          version: item.version,
          orgId: item.orgId,
          period: item.period,
          docNumber: item.docNumber,
          previewText: item.previewText,
          hasRestrictedAttachment: item.hasRestrictedAttachment,
          allowedFields: sanitizeAuditorDocFields(item.allowedFields),
        );
      }
      _items = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _items.isEmpty && _complete ? AuditorDocsStatus.empty : AuditorDocsStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) return;
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnExpiryOrRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = AuditorDocsStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить документы задания.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }

  Future<void> inspect(
    ExternalAuditorDocsDataSource? source, {
    required String orgId,
    required String docId,
    required String version,
    required String permissionsVersion,
    required int nowUtcMs,
    required int Function() clockNowUtcMs,
    required VoidCallback onChanged,
    int? expiresAtUtcMs,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (expiresAtUtcMs != null) _expiresAtUtcMs = expiresAtUtcMs;
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
      onChanged();
      return;
    }
    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _activePermissionsVersion = permissionsVersion;
    _notice = '';
    onChanged();

    try {
      final res = await source.inspectBasisDoc(orgId: orgId, docId: docId, version: version);
      if (res.expiresAtUtcMs != null) _expiresAtUtcMs = res.expiresAtUtcMs;
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) return;
      if (res.orgId != orgId || !res.canReadPrimaryDocs || res.document.orgId != orgId) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      if (res.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          res.permissionsVersion != _activePermissionsVersion) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      _inspected = AuditorDocSummary(
        docId: res.document.docId,
        title: res.document.title,
        version: res.document.version,
        orgId: res.document.orgId,
        period: res.document.period,
        docNumber: res.document.docNumber,
        previewText: res.document.previewText,
        hasRestrictedAttachment: res.document.hasRestrictedAttachment,
        allowedFields: sanitizeAuditorDocFields(res.document.allowedFields),
      );
      _historyCopyLabel = res.historyCopyLabel;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) return;
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnExpiryOrRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось открыть основание.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class ExternalAuditorDocsView extends StatelessWidget {
  const ExternalAuditorDocsView({
    super.key,
    required this.controller,
    required this.nowUtcMs,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onInspect,
    required this.onRequestAttachment,
    required this.onCheckBoundaries,
    required this.onOpenOsvSection,
    required this.onOpenHelp,
  });

  final ExternalAuditorDocsController controller;
  final int nowUtcMs;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<AuditorDocSummary> onInspect;
  final VoidCallback onRequestAttachment;
  final VoidCallback onCheckBoundaries;
  final VoidCallback onOpenOsvSection;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final expired = controller.isExpiredAt(nowUtcMs) ||
        controller.status == AuditorDocsStatus.expired;
    final status = expired ? AuditorDocsStatus.expired : controller.status;
    final inspected = expired ? null : controller.inspected;
    return AfCard(
      key: const ValueKey('auditor_docs_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Документы задания',
            key: ValueKey('auditor_docs_heading'),
            softWrap: true,
          ),
          const Text(
            kAuditorDocsReadOnlyNote,
            key: ValueKey('auditor_docs_scope_note'),
            softWrap: true,
          ),
          if (!expired)
            Text(
              'Допуск: doc.primary.read — ${controller.canReadPrimaryDocs ? 'да' : 'нет'}',
              key: const ValueKey('auditor_docs_abilities'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('auditor_docs_reload_btn'),
                onPressed: expired ? null : onReload,
                child: const Text('Обновить документы'),
              ),
              AfButton(
                key: const ValueKey('auditor_go_osv_btn'),
                onPressed: onOpenOsvSection,
                child: const Text('Вернуться к «ОСВ»'),
              ),
              AfButton(
                key: const ValueKey('auditor_docs_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == AuditorDocsStatus.unconfigured)
            AfCard(
              key: const ValueKey('auditor_docs_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == AuditorDocsStatus.loading || status == AuditorDocsStatus.loadingMore)
            const Text(
              'Загрузка документов задания…',
              key: ValueKey('auditor_docs_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty && !expired)
            AfCard(
              key: const ValueKey('auditor_docs_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == AuditorDocsStatus.expired ||
              status == AuditorDocsStatus.forbidden ||
              status == AuditorDocsStatus.error)
            AfCard(
              key: const ValueKey('auditor_docs_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(expired ? kAuditorDocsForbiddenMsg : controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == AuditorDocsStatus.empty)
            AfCard(
              key: const ValueKey('auditor_docs_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadPrimaryDocs
                        ? 'В периоде нет документов задания.'
                        : kAuditorDocsEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('auditor_docs_boundaries_btn'),
                    onPressed: controller.canReadPrimaryDocs && !expired ? onCheckBoundaries : null,
                    child: const Text('Проверить границы задания'),
                  ),
                ],
              ),
            ),
          if (!expired && controller.items.isNotEmpty)
            Column(
              key: const ValueKey('auditor_docs_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('auditor_doc_row_${item.docId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.title} · версия ${item.version} · ${item.period}', softWrap: true),
                        AfButton(
                          key: ValueKey('auditor_doc_inspect_${item.docId}'),
                          focusNode: rowFocusFor(item.docId),
                          onPressed: controller.canReadPrimaryDocs ? () => onInspect(item) : null,
                          child: const Text('Просмотреть основание'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (!expired &&
              controller.nextCursor != null &&
              status != AuditorDocsStatus.loading &&
              status != AuditorDocsStatus.loadingMore &&
              status != AuditorDocsStatus.forbidden)
            AfButton(
              key: const ValueKey('auditor_docs_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (inspected != null)
            AfCard(
              key: ValueKey('auditor_doc_detail_${inspected.docId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Основание · ${inspected.title} · версия ${inspected.version}',
                    key: const ValueKey('auditor_doc_detail_title'),
                    softWrap: true,
                  ),
                  if (inspected.previewText.isNotEmpty)
                    Text(
                      'Предпросмотр · ${inspected.previewText}',
                      key: const ValueKey('auditor_doc_detail_preview'),
                      softWrap: true,
                    ),
                  for (final entry in inspected.allowedFields.entries)
                    Text('${entry.key}: ${entry.value}', softWrap: true),
                  if (controller.historyCopyLabel.isNotEmpty)
                    Text(
                      'Копия в истории · ${controller.historyCopyLabel}',
                      key: const ValueKey('auditor_doc_history_copy'),
                      softWrap: true,
                    ),
                  if (inspected.hasRestrictedAttachment)
                    AfButton(
                      key: const ValueKey('auditor_doc_request_attachment_btn'),
                      onPressed: onRequestAttachment,
                      child: const Text('Запросить закрытое вложение'),
                    ),
                  const Text('Только чтение: правка и проведение недоступны.', softWrap: true),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
