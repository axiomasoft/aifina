/// Pure helpers for chief accountant queue state, error classification,
/// attention-line lookup, and safe resource merging (zero business logic).
library;

import 'dart:async';
import 'dart:convert' show jsonDecode, jsonEncode, utf8;
import 'dart:io' show IOException;

import 'package:crypto/crypto.dart' show sha256;

import '../transport/aifina_transport.dart';

final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');
final RegExp _kCmdReceiptRe = RegExp(r'^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$');

enum QueueErrorKind { none, auth, network, delayed, server, other }

enum QueueState {
  error('error'),
  loading('loading'),
  filteredEmpty('filtered-empty'),
  pendingAttempt('pending-attempt'),
  unconfirmed('unconfirmed'),
  zeroTurnover('zero-turnover'),
  empty('empty'),
  populated('populated');

  const QueueState(this.wireValue);
  final String wireValue;
}

final class AttentionLine {
  const AttentionLine({
    required this.lineNo,
    required this.lineId,
    required this.reason,
  });

  final int lineNo;
  final String lineId;
  final String reason;
}

final class QueueRouteState {
  const QueueRouteState({
    required this.docId,
    required this.filter,
  });

  final String docId;
  final String filter;

  @override
  bool operator ==(Object other) =>
      other is QueueRouteState && other.docId == docId && other.filter == filter;

  @override
  int get hashCode => Object.hash(docId, filter);
}

final class UnsavedReceiptDraft {
  const UnsavedReceiptDraft({
    this.number = '',
    this.date = '',
    this.counterparty = '',
    this.partyId = '',
    this.sumText = '',
    this.note = '',
  });

  final String number;
  final String date;
  final String counterparty;
  final String partyId;
  final String sumText;
  final String note;

  bool get hasContent =>
      number.trim().isNotEmpty ||
      date.trim().isNotEmpty ||
      counterparty.trim().isNotEmpty ||
      partyId.trim().isNotEmpty ||
      sumText.trim().isNotEmpty ||
      note.trim().isNotEmpty;

  UnsavedReceiptDraft copyWith({
    String? number,
    String? date,
    String? counterparty,
    String? partyId,
    String? sumText,
    String? note,
  }) => UnsavedReceiptDraft(
    number: number ?? this.number,
    date: date ?? this.date,
    counterparty: counterparty ?? this.counterparty,
    partyId: partyId ?? this.partyId,
    sumText: sumText ?? this.sumText,
    note: note ?? this.note,
  );
}

String safeQueueCode(Object failure) {
  if (failure is ProblemDetails && _kSafeCodeRe.hasMatch(failure.code)) {
    return failure.code;
  }
  return '';
}

String safeQueueRef(String raw) {
  final trimmed = raw.trim();
  return _kSafeRefRe.hasMatch(trimmed) ? trimmed : '';
}

String safeQueueSupportRef(Object failure) {
  if (failure is ProblemDetails) return safeQueueRef(failure.traceId);
  return '';
}

bool isQueueAuthFailure(Object failure) {
  if (failure is! ProblemDetails) return false;
  return failure.status == 401 ||
      failure.status == 403 ||
      failure.code.startsWith('aifina.auth.') ||
      failure.code.startsWith('axioma.auth.');
}

bool isQueueTransientFailure(Object failure) {
  final kind = classifyQueueError(failure);
  return kind == QueueErrorKind.network ||
      kind == QueueErrorKind.delayed ||
      kind == QueueErrorKind.server;
}

QueueErrorKind classifyQueueError(Object failure) {
  if (isQueueAuthFailure(failure)) return QueueErrorKind.auth;
  if (failure is TimeoutException) return QueueErrorKind.delayed;
  if (failure is IOException) return QueueErrorKind.network;
  if (failure is ProblemDetails) {
    final code = failure.code.toLowerCase();
    if (failure.status == 408 ||
        failure.status == 504 ||
        code.contains('timeout') ||
        code.contains('delay')) {
      return QueueErrorKind.delayed;
    }
    if (failure.status == 0 || code.contains('network') || code.contains('offline')) {
      return QueueErrorKind.network;
    }
    if (failure.retryable ||
        failure.status == 429 ||
        failure.status >= 500 ||
        code.contains('unavailable')) {
      return QueueErrorKind.server;
    }
  }
  return QueueErrorKind.other;
}

String describeQueueError(Object failure) {
  final kind = classifyQueueError(failure);
  final code = safeQueueCode(failure);
  final ref = safeQueueSupportRef(failure);
  final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
  if (failure is ProblemDetails) {
    if (failure.status == 403) {
      final label = code.isNotEmpty ? code : 'HTTP 403';
      return 'Недостаточно прав для чтения очереди ($label)$refSuffix. Запросите доступ без смены роли.';
    }
    if (failure.status == 401) {
      final label = code.isNotEmpty ? code : 'HTTP 401';
      return 'Сессия не подтверждена ($label)$refSuffix. Выполните вход заново.';
    }
    if (kind == QueueErrorKind.delayed) {
      final label = code.isNotEmpty ? code : 'HTTP ${failure.status}';
      return 'Задержка обмена: сервер не ответил вовремя ($label)$refSuffix. Повторите чтение очереди.';
    }
    if (kind == QueueErrorKind.network) {
      final label = code.isNotEmpty ? code : 'network';
      return 'Нет связи с сервером ($label)$refSuffix. Не удалось загрузить очередь — повторите чтение.';
    }
    if (kind == QueueErrorKind.server) {
      final label = code.isNotEmpty ? code : 'HTTP ${failure.status}';
      return 'Не удалось загрузить очередь ($label)$refSuffix. Повторите попытку.';
    }
    final label = code.isNotEmpty ? code : 'HTTP ${failure.status}';
    return 'Ошибка чтения очереди ($label)$refSuffix.';
  }
  if (kind == QueueErrorKind.delayed) {
    return 'Задержка обмена: ответ не получен вовремя. Повторите чтение очереди.';
  }
  if (kind == QueueErrorKind.network) {
    return 'Нет связи с сервером. Не удалось загрузить очередь — повторите чтение.';
  }
  return 'Не удалось загрузить очередь. Повторите попытку.';
}

int lineNumberOf(PersonaJson line, int index) {
  final raw = line['lineNo'];
  if (raw is int && raw > 0) return raw;
  return index + 1;
}

List<PersonaJson> draftLinesOf(PersonaJson draft) {
  final raw = draft['lines'];
  if (raw is List<Object?>) return raw.whereType<PersonaJson>().toList(growable: false);
  return const <PersonaJson>[];
}

AttentionLine? getDraftAttentionLine(PersonaJson draft) {
  final lines = draftLinesOf(draft);
  final draftReason = draft['attentionReason'] is String
      ? (draft['attentionReason'] as String).trim()
      : '';
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i];
    final issue = line['issueReason'];
    if (issue is String && issue.trim().isNotEmpty) {
      return AttentionLine(
        lineNo: lineNumberOf(line, i),
        lineId: (line['id'] as String?) ?? '',
        reason: issue.trim(),
      );
    }
  }
  final lineId = draft['attentionLineId'];
  if (lineId is String && lineId.isNotEmpty) {
    for (var i = 0; i < lines.length; i++) {
      if (lines[i]['id'] == lineId) {
        return AttentionLine(
          lineNo: lineNumberOf(lines[i], i),
          lineId: lineId,
          reason: draftReason.isNotEmpty ? draftReason : 'Требует проверки',
        );
      }
    }
  }
  final rawIdx = draft['attentionLineIndex'];
  if (rawIdx is int && rawIdx > 0) {
    String matchedId = '';
    for (var i = 0; i < lines.length; i++) {
      if (lineNumberOf(lines[i], i) == rawIdx) {
        matchedId = (lines[i]['id'] as String?) ?? '';
        break;
      }
    }
    return AttentionLine(
      lineNo: rawIdx,
      lineId: matchedId,
      reason: draftReason.isNotEmpty ? draftReason : 'Требует проверки',
    );
  }
  return null;
}

bool hasDraftAttention(PersonaJson draft) {
  if (draft['needsAttention'] == true) return true;
  final reason = draft['attentionReason'];
  if (reason is String && reason.trim().isNotEmpty) return true;
  return getDraftAttentionLine(draft) != null;
}

String draftDisplayLabel(PersonaJson draft) {
  final rawNum = draft['number'];
  final num = rawNum is String && rawNum.trim().isNotEmpty
      ? rawNum.trim()
      : ((draft['id'] as String?) ?? '');
  final rawKind = draft['docKind'];
  if (rawKind is String && rawKind.trim().isNotEmpty) {
    return '${rawKind.trim()} $num';
  }
  return num;
}

String formatAttentionSummary(PersonaJson draft) {
  final line = getDraftAttentionLine(draft);
  if (line != null) return 'Строка ${line.lineNo}: ${line.reason}';
  final reason = draft['attentionReason'];
  if (reason is String && reason.trim().isNotEmpty) return reason.trim();
  return draft['needsAttention'] == true ? 'Требует внимания' : '';
}

int? parseOptionalCount(Object? raw) => raw is int && raw >= 0 ? raw : null;

bool canCreateReceipt({
  required bool? pageCanCreate,
  bool hasPostingToolbar = false,
}) => pageCanCreate == true;

bool isQueueEmptyConfirmed({
  required bool hasDraftsArray,
  required int? queueCount,
  required bool? queueEmptyConfirmedFlag,
  bool? queueComplete,
  bool queueNeedsRefresh = false,
  required int visibleQueueCount,
  required int attemptsCount,
  required bool hasError,
  required bool loading,
  required bool hasFilter,
}) {
  if (hasError ||
      loading ||
      hasFilter ||
      queueNeedsRefresh ||
      visibleQueueCount > 0 ||
      attemptsCount > 0) {
    return false;
  }
  if (queueEmptyConfirmedFlag == false || queueComplete == false) return false;
  if (!hasDraftsArray) return false;
  if (queueCount != null && queueCount > 0) return false;
  return queueEmptyConfirmedFlag == true || queueComplete == true;
}

QueueState resolveQueueState({
  required bool hasError,
  required bool loading,
  required bool hasFilter,
  required int visibleQueueCount,
  required int blockingAttemptsCount,
  required bool emptyConfirmed,
  bool? turnoverZero,
  required int filteredRowsCount,
}) {
  if (hasError) return QueueState.error;
  if (loading) return QueueState.loading;
  if (hasFilter && filteredRowsCount == 0) return QueueState.filteredEmpty;
  if (visibleQueueCount > 0) return QueueState.populated;
  if (blockingAttemptsCount > 0) return QueueState.pendingAttempt;
  if (emptyConfirmed) {
    return turnoverZero == true ? QueueState.zeroTurnover : QueueState.empty;
  }
  return QueueState.unconfirmed;
}

String formatQueueCompleteness(
  QueueState state, {
  bool? queueComplete,
  bool? queueEmptyConfirmedFlag,
  int? queueCount,
  required int loadedCount,
}) {
  return switch (state) {
    QueueState.error => 'Не подтверждена (ошибка чтения)',
    QueueState.loading => 'Загрузка',
    QueueState.filteredEmpty => 'Отфильтровано (совпадений нет)',
    QueueState.pendingAttempt => 'Ожидается сверка операции',
    QueueState.unconfirmed => 'Не подтверждена (неполный срез)',
    QueueState.zeroTurnover => 'Полная (нулевой оборот)',
    QueueState.empty => 'Полная (документов нет)',
    QueueState.populated => queueComplete == false
        ? 'Частичный срез'
        : queueComplete == true
        ? 'Полный список'
        : (queueCount != null && loadedCount >= queueCount)
        ? 'Полный список'
        : queueEmptyConfirmedFlag == true
        ? 'Подтверждена'
        : 'Текущая страница',
  };
}

PersonaJson mergeDraftResources(PersonaJson server, PersonaJson? local) {
  if (local == null) return server;
  if (local['id'] != server['id'] ||
      local['orgId'] != server['orgId'] ||
      local['revision'] != server['revision']) {
    return server;
  }
  final localRes = local['resources'];
  if (localRes is! PersonaJson) return server;
  final serverRes = server['resources'];
  final lineIds = draftLinesOf(server).map((l) => l['id']).whereType<String>().toSet();
  final preserved = <String, Object?>{
    if (serverRes is PersonaJson) ...serverRes,
  };
  for (final entry in localRes.entries) {
    if (lineIds.contains(entry.key)) preserved[entry.key] = entry.value;
  }
  return {...server, 'resources': preserved};
}

/// Preserves local line resource edits on matching line IDs across server revisions
/// during seat-lease recovery (matching Web `apps/aifina-web/src/workbench/queueHelpers.ts`).
PersonaJson mergeDraftResourcesAcrossRevision(PersonaJson server, PersonaJson? local) {
  if (local == null) return server;
  if (local['id'] != server['id'] || local['orgId'] != server['orgId']) {
    return server;
  }
  final localRes = local['resources'];
  if (localRes is! PersonaJson) return server;
  final serverRes = server['resources'];
  final lineIds = draftLinesOf(server).map((l) => l['id']).whereType<String>().toSet();
  final preserved = <String, Object?>{
    if (serverRes is PersonaJson) ...serverRes,
  };
  for (final entry in localRes.entries) {
    if (lineIds.contains(entry.key)) preserved[entry.key] = entry.value;
  }
  return {...server, 'resources': preserved};
}

bool matchesExpectedOrg(PersonaJson source, String? expectedOrgId) {
  final expected = expectedOrgId ?? '';
  if (expected.isEmpty) return true;
  final actual = source['orgId'];
  if (actual is String && actual.isNotEmpty && actual != expected) return false;
  for (final listKey in const ['drafts', 'items']) {
    final list = source[listKey];
    if (list is List<Object?>) {
      for (final item in list) {
        if (item is PersonaJson) {
          final itemOrg = item['orgId'];
          if (itemOrg is String && itemOrg.isNotEmpty && itemOrg != expected) return false;
        }
      }
    }
  }
  return true;
}

bool isValidQueuePostReceipt(PersonaJson ack, String expectedDocId) {
  if (ack['aggregateId'] != expectedDocId) return false;
  final receipt = ack['cmdReceiptId'];
  return receipt is String && _kCmdReceiptRe.hasMatch(receipt);
}

enum JournalLookupOutcome {
  found,
  missing,
  forbidden,
  foreignReceipt,
  orgMismatch,
  failed,
}

final class JournalLinkEntry {
  const JournalLinkEntry({
    required this.entryId,
    this.bookCode = '',
    this.postingGroupId = '',
    this.label = '',
  });

  final String entryId;
  final String bookCode;
  final String postingGroupId;
  final String label;
}

final class JournalLookupResult {
  const JournalLookupResult({
    required this.outcome,
    this.entries = const <JournalLinkEntry>[],
    this.postingGroupId = '',
    this.cmdReceiptId = '',
    this.supportRef = '',
    this.errorCode = '',
    this.message = '',
  });

  final JournalLookupOutcome outcome;
  final List<JournalLinkEntry> entries;
  final String postingGroupId;
  final String cmdReceiptId;
  final String supportRef;
  final String errorCode;
  final String message;

  List<String> get books {
    final seen = <String>{};
    final out = <String>[];
    for (final entry in entries) {
      if (entry.bookCode.isNotEmpty && seen.add(entry.bookCode)) {
        out.add(entry.bookCode);
      }
    }
    return out;
  }

  JournalLinkEntry? entryForBook(String bookCode) {
    if (bookCode.isNotEmpty) {
      for (final entry in entries) {
        if (entry.bookCode == bookCode) return entry;
      }
    }
    return entries.isEmpty ? null : entries.first;
  }
}

JournalLookupResult classifyJournalReadError(Object failure) {
  final kind = classifyQueueError(failure);
  final code = safeQueueCode(failure);
  final ref = safeQueueSupportRef(failure);
  if (kind == QueueErrorKind.auth) {
    return JournalLookupResult(
      outcome: JournalLookupOutcome.forbidden,
      errorCode: code,
      supportRef: ref,
      message: failure is ProblemDetails && failure.status == 401
          ? 'Сессия не подтверждена для чтения журнала. Выполните вход и повторите чтение без нового проведения.'
          : 'Доступ к чтению журнала запрещён. Запросите доступ без нового проведения.',
    );
  }
  if (failure is ProblemDetails && failure.status == 404) {
    return JournalLookupResult(
      outcome: JournalLookupOutcome.missing,
      errorCode: code,
      supportRef: ref,
      message: 'Запись в журнале не найдена. Статус команды сохранён — повторите только чтение.',
    );
  }
  final detail = switch (kind) {
    QueueErrorKind.delayed => 'Задержка ответа при чтении журнала. Статус команды сохранён — повторите только чтение.',
    QueueErrorKind.network => 'Нет связи при чтении журнала. Статус команды сохранён — повторите только чтение.',
    QueueErrorKind.server => 'Сервер временно недоступен при чтении журнала. Статус команды сохранён — повторите только чтение.',
    _ => 'Не удалось прочитать журнал. Статус команды сохранён — повторите только чтение.',
  };
  return JournalLookupResult(
    outcome: JournalLookupOutcome.failed,
    errorCode: code,
    supportRef: ref,
    message: detail,
  );
}

JournalLookupResult parseJournalLookupResponse(
  PersonaJson response, {
  required String expectedOrgId,
  required String attemptKey,
  String expectedCmdReceiptId = '',
}) {
  if (!matchesExpectedOrg(response, expectedOrgId)) {
    return const JournalLookupResult(
      outcome: JournalLookupOutcome.orgMismatch,
      message: 'Ответ журнала принадлежит другой компании — переход заблокирован.',
    );
  }
  final rawReceipt = response['cmdReceiptId'];
  final rawIdemp = response['idempotencyKey'];
  final hasReceipt = rawReceipt != null && (rawReceipt is! String || rawReceipt.trim().isNotEmpty);
  final hasIdemp = rawIdemp != null && (rawIdemp is! String || rawIdemp.trim().isNotEmpty);
  var verifiedReceiptId = '';
  if (hasReceipt || hasIdemp) {
    final normalizedAttemptCmd =
        attemptKey.startsWith('post-') && _kCmdReceiptRe.hasMatch(attemptKey.substring(5))
            ? attemptKey.substring(5)
            : '';
    final idempOk = !hasIdemp ||
        (rawIdemp is String && attemptKey.isNotEmpty && rawIdemp == attemptKey);
    final idempMatched = hasIdemp && idempOk;
    final receiptOk = !hasReceipt ||
        (rawReceipt is String &&
            ((expectedCmdReceiptId.isNotEmpty && rawReceipt == expectedCmdReceiptId) ||
                (expectedCmdReceiptId.isEmpty &&
                    ((idempMatched && _kCmdReceiptRe.hasMatch(rawReceipt)) ||
                        (attemptKey.isNotEmpty && rawReceipt == attemptKey) ||
                        (normalizedAttemptCmd.isNotEmpty &&
                            rawReceipt == normalizedAttemptCmd)))));
    final atLeastOneMatched = (hasReceipt && receiptOk) || idempMatched;
    if (!receiptOk || !idempOk || !atLeastOneMatched) {
      return const JournalLookupResult(
        outcome: JournalLookupOutcome.foreignReceipt,
        message: 'Получена квитанция другой операции — переход к группе заблокирован.',
      );
    }
    if (rawReceipt is String) verifiedReceiptId = safeQueueRef(rawReceipt);
  }
  if (response['forbidden'] == true || response['accessDenied'] == true) {
    final rawCode = response['errorCode'];
    final rawRef = response['supportRef'];
    return JournalLookupResult(
      outcome: JournalLookupOutcome.forbidden,
      errorCode: rawCode is String && _kSafeCodeRe.hasMatch(rawCode) ? rawCode : '',
      supportRef: rawRef is String ? safeQueueRef(rawRef) : '',
      message: 'Доступ к чтению журнала запрещён. Запросите доступ без нового проведения.',
    );
  }
  final topGroup = response['postingGroupId'] is String
      ? safeQueueRef(response['postingGroupId'] as String)
      : '';
  final entries = <JournalLinkEntry>[];
  final rawEntries = response['entries'];
  if (rawEntries is List<Object?>) {
    for (final item in rawEntries) {
      if (item is! PersonaJson) continue;
      final itemOrg = item['orgId'];
      if (expectedOrgId.isNotEmpty && itemOrg is String && itemOrg.isNotEmpty && itemOrg != expectedOrgId) {
        return const JournalLookupResult(
          outcome: JournalLookupOutcome.orgMismatch,
          message: 'Одна из записей журнала принадлежит другой компании — переход заблокирован.',
        );
      }
      final rawId = item['entryId'] ?? item['journalEntryId'] ?? item['id'];
      final entryId = rawId is String ? safeQueueRef(rawId) : '';
      if (entryId.isEmpty) continue;
      final rawBook = item['bookCode'] ?? item['book'];
      final bookCode = rawBook is String ? safeQueueRef(rawBook) : '';
      final rawGroup = item['postingGroupId'];
      final groupId = rawGroup is String && safeQueueRef(rawGroup).isNotEmpty
          ? safeQueueRef(rawGroup)
          : topGroup;
      final rawLabel = item['label'];
      final label = rawLabel is String ? rawLabel.trim() : '';
      entries.add(
        JournalLinkEntry(
          entryId: entryId,
          bookCode: bookCode,
          postingGroupId: groupId,
          label: label,
        ),
      );
    }
  }
  if (entries.isEmpty) {
    final rawJournal = response['journalEntryId'];
    final journalId = rawJournal is String ? safeQueueRef(rawJournal) : '';
    final rawBook = response['bookCode'];
    final bookCode = rawBook is String ? safeQueueRef(rawBook) : '';
    if (journalId.isNotEmpty) {
      entries.add(
        JournalLinkEntry(
          entryId: journalId,
          bookCode: bookCode,
          postingGroupId: topGroup,
        ),
      );
    }
  }
  if (entries.isEmpty) {
    return JournalLookupResult(
      outcome: JournalLookupOutcome.missing,
      postingGroupId: topGroup,
      cmdReceiptId: verifiedReceiptId,
      message: 'Запись в журнале не найдена — повтор отправки не выполнялся.',
    );
  }
  final resolvedGroup = topGroup.isNotEmpty ? topGroup : entries.first.postingGroupId;
  return JournalLookupResult(
    outcome: JournalLookupOutcome.found,
    entries: entries,
    postingGroupId: resolvedGroup,
    cmdReceiptId: verifiedReceiptId,
  );
}

String? matchJournalReconcileRef(
  PersonaJson response, {
  required String attemptKey,
}) {
  final parsed = parseJournalLookupResponse(
    response,
    expectedOrgId: '',
    attemptKey: attemptKey,
  );
  if (parsed.outcome == JournalLookupOutcome.found) {
    return parsed.entries.first.entryId;
  }
  if (parsed.outcome == JournalLookupOutcome.missing && parsed.cmdReceiptId.isNotEmpty) {
    return parsed.cmdReceiptId;
  }
  return null;
}

String draftAttemptKey(PersonaJson draft) {
  final rawIdemp = draft['idempotencyKey'];
  if (rawIdemp is String && rawIdemp.trim().isNotEmpty) return rawIdemp.trim();
  final rawCmd = draft['cmdId'];
  if (rawCmd is String && rawCmd.trim().isNotEmpty) return rawCmd.trim();
  return (draft['id'] as String?) ?? '';
}

List<PersonaJson> extractQueueDrafts(PersonaJson payload) {
  final raw = payload['drafts'];
  if (raw is List<Object?>) return raw.whereType<PersonaJson>().toList(growable: false);
  return const <PersonaJson>[];
}

PersonaJson cloneWorkbenchJson(PersonaJson value) =>
    jsonDecode(jsonEncode(value)) as PersonaJson;

String _canonicalJcsValue(Object? value) {
  if (value is Map) {
    final keys = value.keys.map((k) => k.toString()).toList()..sort();
    final buf = StringBuffer('{');
    for (var i = 0; i < keys.length; i++) {
      if (i > 0) buf.write(',');
      buf
        ..write(jsonEncode(keys[i]))
        ..write(':')
        ..write(_canonicalJcsValue(value[keys[i]]));
    }
    buf.write('}');
    return buf.toString();
  }
  if (value is List) {
    final buf = StringBuffer('[');
    for (var i = 0; i < value.length; i++) {
      if (i > 0) buf.write(',');
      buf.write(_canonicalJcsValue(value[i]));
    }
    buf.write(']');
    return buf.toString();
  }
  return jsonEncode(value);
}

/// Canonical `urn:sha256:...` binding matching Rust `PostBinding::new`
/// (`crates/aifina-docs/src/workbench.rs:193`):
/// `jcs_sha256_hex(&("docs.post_primary", org, key, body_jcs))`.
String postAttemptRequestInstance({
  required String orgId,
  required String idempotencyKey,
  required String docId,
  required Object? expectedDraftRevision,
  required Object? resources,
}) {
  final bodyJcs = _canonicalJcsValue(<String, Object?>{
    'docId': docId,
    'expectedDraftRevision': expectedDraftRevision,
    'resources': resources ?? const <String, Object?>{},
  });
  final tupleJcs = _canonicalJcsValue(<Object?>[
    'docs.post_primary',
    orgId,
    idempotencyKey,
    bodyJcs,
  ]);
  return 'urn:sha256:${sha256.convert(utf8.encode(tupleJcs))}';
}

enum PostAttemptStatus { pending, uncertain, posted }

final class PostAttempt {
  const PostAttempt({
    required this.status,
    required this.attemptKey,
    this.cmdReceiptId = '',
    this.journalEntryId = '',
    this.postingGroupId = '',
    this.journalEntries = const <JournalLinkEntry>[],
    this.selectedBook = '',
    this.journalOutcome,
    this.journalLoading = false,
    this.groupOpened = false,
    this.supportRef = '',
    this.errorCode = '',
    this.note = '',
    this.reconciling = false,
    this.snapshot,
    this.allowSameKeyRetry = false,
  });

  final PostAttemptStatus status;
  final String attemptKey;
  final String cmdReceiptId;
  final String journalEntryId;
  final String postingGroupId;
  final List<JournalLinkEntry> journalEntries;
  final String selectedBook;
  final JournalLookupOutcome? journalOutcome;
  final bool journalLoading;
  final bool groupOpened;
  final String supportRef;
  final String errorCode;
  final String note;
  final bool reconciling;
  final PersonaJson? snapshot;
  final bool allowSameKeyRetry;

  List<String> get books {
    final seen = <String>{};
    final out = <String>[];
    for (final entry in journalEntries) {
      if (entry.bookCode.isNotEmpty && seen.add(entry.bookCode)) {
        out.add(entry.bookCode);
      }
    }
    return out;
  }

  JournalLinkEntry? get selectedEntry {
    if (selectedBook.isNotEmpty) {
      for (final entry in journalEntries) {
        if (entry.bookCode == selectedBook) return entry;
      }
    }
    if (journalEntryId.isNotEmpty) {
      for (final entry in journalEntries) {
        if (entry.entryId == journalEntryId) return entry;
      }
    }
    return journalEntries.isEmpty ? null : journalEntries.first;
  }

  PostAttempt copyWith({
    PostAttemptStatus? status,
    String? cmdReceiptId,
    String? journalEntryId,
    String? postingGroupId,
    List<JournalLinkEntry>? journalEntries,
    String? selectedBook,
    JournalLookupOutcome? journalOutcome,
    bool clearJournalOutcome = false,
    bool? journalLoading,
    bool? groupOpened,
    String? supportRef,
    String? errorCode,
    String? note,
    bool? reconciling,
    PersonaJson? snapshot,
    bool clearSnapshot = false,
    bool? allowSameKeyRetry,
  }) => PostAttempt(
    status: status ?? this.status,
    attemptKey: attemptKey,
    cmdReceiptId: cmdReceiptId ?? this.cmdReceiptId,
    journalEntryId: journalEntryId ?? this.journalEntryId,
    postingGroupId: postingGroupId ?? this.postingGroupId,
    journalEntries: journalEntries ?? this.journalEntries,
    selectedBook: selectedBook ?? this.selectedBook,
    journalOutcome: clearJournalOutcome ? null : (journalOutcome ?? this.journalOutcome),
    journalLoading: journalLoading ?? this.journalLoading,
    groupOpened: groupOpened ?? this.groupOpened,
    supportRef: supportRef ?? this.supportRef,
    errorCode: errorCode ?? this.errorCode,
    note: note ?? this.note,
    reconciling: reconciling ?? this.reconciling,
    snapshot: clearSnapshot ? null : (snapshot ?? this.snapshot),
    allowSameKeyRetry: allowSameKeyRetry ?? this.allowSameKeyRetry,
  );
}

/// Holds chief workbench sent/posted/retired/rejected-draft/attempt/unsaved state
/// outside the disposable [DetailSplitDocWorkbench] widget across close, resize,
/// and voluntary role switches.

/// Holds chief workbench sent/posted/retired/rejected-draft and seat recovery
/// state outside the disposable [DetailSplitDocWorkbench] widget across close,
/// resize, and recreate.
final class ChiefWorkbenchSessionState {
  int epoch = 0;
  int admissionEpoch = 0;
  final Set<String> sentIds = <String>{};
  final Set<String> postedIds = <String>{};
  final Map<String, String> statuses = <String, String>{};
  final Map<String, PostAttempt> attempts = <String, PostAttempt>{};
  final Map<String, Set<String>> retiredKeysByDoc = <String, Set<String>>{};
  final Set<String> needsFreshAttempt = <String>{};
  final Map<String, PersonaJson> rejectedDraftsByDoc = <String, PersonaJson>{};
  final Map<String, Map<String, String>> lineErrorsByDoc = <String, Map<String, String>>{};
  UnsavedReceiptDraft unsavedDraft = const UnsavedReceiptDraft();
  bool unsavedOpen = false;
  String filter = '';
  String? searchedFilter;
  List<PersonaJson> results = <PersonaJson>[];
  String selectedId = '';
  String highlightedId = '';
  bool inDetailView = false;
  final List<QueueRouteState> historyBack = <QueueRouteState>[];
  final List<QueueRouteState> historyForward = <QueueRouteState>[];
  bool Function()? handleSystemBack;
  void Function(bool)? onBackAvailabilityChanged;
  void Function(String lineId, int lineNo)? focusLine;

  bool get hasUnsavedDraft => unsavedDraft.hasContent;

  void clearUnsavedDraft() {
    unsavedDraft = const UnsavedReceiptDraft();
    unsavedOpen = false;
  }

  void clearNavigation() {
    filter = '';
    searchedFilter = null;
    results = <PersonaJson>[];
    selectedId = '';
    highlightedId = '';
    inDetailView = false;
    historyBack.clear();
    historyForward.clear();
  }

  final Map<String, PersonaJson> savedDraftEditsByDoc = <String, PersonaJson>{};
  final Map<String, PersonaJson> pendingAttemptsByDoc = <String, PersonaJson>{};
  SeatLeaseManager? seatManager;
  String seatScopeOrgId = '';
  SeatSnapshot seatSnapshot = const SeatSnapshot.idle();
  bool seatRecoveryLock = false;
  bool seatNeedsConfirm = false;
  final Set<String> staleBlockedDocIds = <String>{};
  String seatNotice = '';
  bool seatBusy = false;

  void resetSeatState({bool release = false}) {
    final SeatLeaseManager? manager = seatManager;
    seatManager = null;
    seatScopeOrgId = '';
    seatSnapshot = const SeatSnapshot.idle();
    seatRecoveryLock = false;
    seatNeedsConfirm = false;
    staleBlockedDocIds.clear();
    seatNotice = '';
    seatBusy = false;
    if (manager != null) {
      if (release) {
        unawaited(manager.release().whenComplete(manager.dispose));
      } else {
        manager.invalidate();
        manager.dispose();
      }
    }
  }

  void revokeAdmission() {
    admissionEpoch++;
    rejectedDraftsByDoc.clear();
    lineErrorsByDoc.clear();
    attempts.updateAll(
      (_, attempt) => attempt.copyWith(clearSnapshot: true, allowSameKeyRetry: false),
    );
    clearNavigation();
    savedDraftEditsByDoc.clear();
    resetSeatState(release: true);
  }

  void clear() {
    epoch++;
    admissionEpoch++;
    sentIds.clear();
    postedIds.clear();
    statuses.clear();
    attempts.clear();
    retiredKeysByDoc.clear();
    needsFreshAttempt.clear();
    rejectedDraftsByDoc.clear();
    lineErrorsByDoc.clear();
    clearNavigation();
    clearUnsavedDraft();
    savedDraftEditsByDoc.clear();
    pendingAttemptsByDoc.clear();
    resetSeatState(release: true);
  }
}
