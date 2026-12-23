/// Pure helpers for chief accountant queue state, error classification,
/// attention-line lookup, and safe resource merging (zero business logic).
library;

import 'dart:async';
import 'dart:io' show IOException;

import '../transport/aifina_transport.dart';

final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');
final RegExp _kCmdReceiptRe = RegExp(r'^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$');

enum QueueErrorKind { none, auth, transient, other }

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
    this.sumText = '',
    this.note = '',
  });

  final String number;
  final String date;
  final String counterparty;
  final String sumText;
  final String note;

  bool get hasContent =>
      number.trim().isNotEmpty ||
      date.trim().isNotEmpty ||
      counterparty.trim().isNotEmpty ||
      sumText.trim().isNotEmpty ||
      note.trim().isNotEmpty;

  UnsavedReceiptDraft copyWith({
    String? number,
    String? date,
    String? counterparty,
    String? sumText,
    String? note,
  }) => UnsavedReceiptDraft(
    number: number ?? this.number,
    date: date ?? this.date,
    counterparty: counterparty ?? this.counterparty,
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
  if (failure is TimeoutException || failure is IOException) return true;
  if (failure is ProblemDetails) {
    if (isQueueAuthFailure(failure)) return false;
    return failure.retryable ||
        failure.status == 0 ||
        failure.status == 408 ||
        failure.status == 429 ||
        failure.status >= 500 ||
        failure.code.contains('network') ||
        failure.code.contains('timeout') ||
        failure.code.contains('unavailable');
  }
  return false;
}

QueueErrorKind classifyQueueError(Object failure) {
  if (isQueueAuthFailure(failure)) return QueueErrorKind.auth;
  if (isQueueTransientFailure(failure)) return QueueErrorKind.transient;
  return QueueErrorKind.other;
}

String describeQueueError(Object failure) {
  final code = safeQueueCode(failure);
  final ref = safeQueueSupportRef(failure);
  final refSuffix = ref.isNotEmpty ? ' · Код обращения · $ref' : '';
  if (failure is ProblemDetails) {
    if (failure.status == 403) {
      final label = code.isNotEmpty ? code : 'HTTP 403';
      return 'Недостаточно прав для чтения очереди ($label)$refSuffix.';
    }
    if (failure.status == 401) {
      final label = code.isNotEmpty ? code : 'HTTP 401';
      return 'Сессия не подтверждена ($label)$refSuffix.';
    }
    if (isQueueTransientFailure(failure)) {
      final label = code.isNotEmpty ? code : 'HTTP ${failure.status}';
      return 'Не удалось загрузить очередь ($label)$refSuffix. Повторите попытку.';
    }
    final label = code.isNotEmpty ? code : 'HTTP ${failure.status}';
    return 'Ошибка чтения очереди ($label)$refSuffix.';
  }
  if (isQueueTransientFailure(failure)) {
    return 'Нет связи с сервером. Не удалось загрузить очередь — повторите попытку.';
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

bool isQueueEmptyConfirmed({
  required bool hasDraftsArray,
  required int? queueCount,
  required bool? queueEmptyConfirmedFlag,
  required int visibleQueueCount,
  required int attemptsCount,
  required bool hasError,
  required bool loading,
  required bool hasFilter,
}) {
  if (hasError || loading || hasFilter || visibleQueueCount > 0 || attemptsCount > 0) {
    return false;
  }
  if (queueEmptyConfirmedFlag == false) return false;
  if (!hasDraftsArray) return false;
  if (queueCount != null && queueCount > 0) return false;
  return true;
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

bool matchesExpectedOrg(PersonaJson source, String? expectedOrgId) {
  final expected = expectedOrgId ?? '';
  if (expected.isEmpty) return true;
  final actual = source['orgId'];
  if (actual is String && actual.isNotEmpty && actual != expected) return false;
  final drafts = source['drafts'];
  if (drafts is List<Object?>) {
    for (final item in drafts) {
      if (item is PersonaJson) {
        final draftOrg = item['orgId'];
        if (draftOrg is String && draftOrg.isNotEmpty && draftOrg != expected) return false;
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

String? matchJournalReconcileRef(
  PersonaJson response, {
  required String attemptKey,
}) {
  final rawJournal = response['journalEntryId'];
  final rawReceipt = response['cmdReceiptId'];
  final rawIdemp = response['idempotencyKey'];
  final keyMatches = attemptKey.isNotEmpty &&
      (rawReceipt == attemptKey || rawIdemp == attemptKey);
  if (keyMatches && rawJournal is String && safeQueueRef(rawJournal).isNotEmpty) {
    return safeQueueRef(rawJournal);
  }
  if (keyMatches && rawReceipt is String && safeQueueRef(rawReceipt).isNotEmpty) {
    return safeQueueRef(rawReceipt);
  }
  if (rawJournal is String && safeQueueRef(rawJournal).isNotEmpty &&
      rawReceipt == null && rawIdemp == null) {
    return safeQueueRef(rawJournal);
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
