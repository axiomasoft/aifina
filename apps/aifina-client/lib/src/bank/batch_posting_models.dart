/// Pure immutable models for B57a confirmed batch posting outcome and recovery.
///
/// Mirrors the live Rust backend contracts in:
/// - `crates/aifina-docs/src/storage/posting_batch.rs` (`BatchRowOutcome`, `kind` + `snake_case`)
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/posting_batch.rs` (`PostingBatchRecord`)
///
/// Zero `double`/`num` for money: all amounts use decimal strings via `BigInt`.
library;

import 'dart:convert';

import 'package:crypto/crypto.dart' show sha256;

import 'bulk_decision_models.dart'
    show
        CurrencyBucketTotals,
        PostingQueueItemStatus,
        PostingQueueRecord,
        SnapshotExclusion,
        parseCurrencyBuckets;

typedef BatchJson = Map<String, Object?>;

/// Contract version matching `POSTING_BATCH_VERSION` in Rust `posting_batch.rs`.
const int kPostingBatchVersion = 1;

/// Computes the canonical SHA-256 digest matching Rust `compute_queue_batch_digest`:
/// `jcs_sha256_hex(&(1, org_id, queue_intent_key.trim(), sorted[(tx_id, draft_id, expected_revision, account_code.trim(), attempt_key.trim())]))`.
String computeQueueBatchDigest({
  required String orgId,
  required String queueIntentKey,
  required List<ConfirmedQueueItem> items,
}) {
  final canonical = items
      .map(
        (i) => <Object>[
          i.txId,
          i.draftId,
          i.expectedRevision,
          i.accountCode.trim(),
          i.attemptKey.trim(),
        ],
      )
      .toList(growable: false);
  canonical.sort((a, b) {
    for (var idx = 0; idx < 5; idx++) {
      final av = a[idx];
      final bv = b[idx];
      final cmp = av is int && bv is int
          ? av.compareTo(bv)
          : av.toString().compareTo(bv.toString());
      if (cmp != 0) return cmp;
    }
    return 0;
  });
  final payload = jsonEncode(<Object>[
    kPostingBatchVersion,
    orgId,
    queueIntentKey.trim(),
    canonical,
  ]);
  return sha256.convert(utf8.encode(payload)).toString();
}

/// Maps linked drafts from a [PostingQueueRecord] into confirmable [ConfirmedQueueItem]s.
List<ConfirmedQueueItem> confirmedItemsFromQueue(PostingQueueRecord queue) => queue.items
    .where(
      (i) =>
          i.status == PostingQueueItemStatus.linked &&
          i.draftId != null &&
          i.draftId!.trim().isNotEmpty,
    )
    .map((i) {
      final rev = i.documentRevision ?? 1;
      final accountCode = (i.draftAccountCode ?? '').trim();
      return ConfirmedQueueItem(
        txId: i.txId,
        draftId: i.draftId!.trim(),
        expectedRevision: rev,
        accountCode: accountCode,
        attemptKey: 'post_${i.txId}_v$rev',
      );
    })
    .toList(growable: false);

int _readInt(Object? raw, {int fallback = 0}) {
  if (raw is int) return raw;
  if (raw is num) return raw.toInt();
  if (raw is String) return int.tryParse(raw.trim()) ?? fallback;
  return fallback;
}

int? _readNullableInt(Object? raw) {
  if (raw == null) return null;
  if (raw is int) return raw;
  if (raw is num) return raw.toInt();
  if (raw is String) return int.tryParse(raw.trim());
  return null;
}

String _readString(Object? raw) => raw == null ? '' : raw.toString();

String? _readNullableString(Object? raw) {
  if (raw == null) return null;
  final s = raw.toString();
  return s.isEmpty ? null : s;
}

/// Discriminator mirroring `BatchRowOutcome` (`#[serde(tag = "kind", rename_all = "snake_case")]`).
enum BatchRowOutcomeKind {
  posted('posted', 'Проведено'),
  periodClosed('period_closed', 'Отказ: период закрыт'),
  versionDrift('version_drift', 'Отказ: версия изменилась'),
  stoppedRevoked('stopped_revoked', 'Остановлено: права отозваны'),
  open('open', 'Ожидает проведения'),
  failed('failed', 'Отказ проведения');

  const BatchRowOutcomeKind(this.wire, this.label);
  final String wire;
  final String label;

  static BatchRowOutcomeKind parse(Object? raw) {
    final s = _readString(raw);
    for (final v in values) {
      if (v.wire == s) return v;
    }
    return open;
  }
}

/// Durable per-row outcome in `PostingBatchRecord`.
final class BatchRowOutcome {
  const BatchRowOutcome({
    required this.kind,
    this.postingGroupId,
    this.journalEntryId,
    this.sealedEntryCount,
    this.postedRevision,
    this.period,
    this.code,
    this.detail,
    this.expectedRevision,
    this.actualRevision,
    this.reason,
  });

  final BatchRowOutcomeKind kind;
  final String? postingGroupId;
  final String? journalEntryId;
  final int? sealedEntryCount;
  final int? postedRevision;
  final String? period;
  final String? code;
  final String? detail;
  final int? expectedRevision;
  final int? actualRevision;
  final String? reason;

  bool get isPosted => kind == BatchRowOutcomeKind.posted;
  bool get isRefused =>
      kind == BatchRowOutcomeKind.periodClosed ||
      kind == BatchRowOutcomeKind.versionDrift ||
      kind == BatchRowOutcomeKind.stoppedRevoked ||
      kind == BatchRowOutcomeKind.failed;
  bool get isUnaccepted => !isPosted;

  String describe() => switch (kind) {
        BatchRowOutcomeKind.posted =>
          'Проведено (группа: ${postingGroupId ?? "—"}, запись: ${journalEntryId ?? "—"}, v${postedRevision ?? "?"})',
        BatchRowOutcomeKind.periodClosed =>
          'Период закрыт (${period ?? "?"}): ${detail ?? code ?? ""}',
        BatchRowOutcomeKind.versionDrift =>
          'Версия изменилась: ожидалась v${expectedRevision ?? "?"}, текущая v${actualRevision ?? "нет"}',
        BatchRowOutcomeKind.stoppedRevoked => 'Остановлено: ${code ?? "permission_revoked"}',
        BatchRowOutcomeKind.failed => 'Отказ (${code ?? "error"}): ${detail ?? ""}',
        BatchRowOutcomeKind.open =>
          reason != null ? 'Открыта ($reason)' : 'Ожидает проведения',
      };

  factory BatchRowOutcome.fromJson(BatchJson json) {
    final kind = BatchRowOutcomeKind.parse(json['kind']);
    return BatchRowOutcome(
      kind: kind,
      postingGroupId: _readNullableString(json['posting_group_id'] ?? json['postingGroupId']),
      journalEntryId: _readNullableString(json['journal_entry_id'] ?? json['journalEntryId']),
      sealedEntryCount: _readNullableInt(json['sealed_entry_count'] ?? json['sealedEntryCount']),
      postedRevision: _readNullableInt(json['posted_revision'] ?? json['postedRevision']),
      period: _readNullableString(json['period']),
      code: _readNullableString(json['code']),
      detail: _readNullableString(json['detail']),
      expectedRevision: _readNullableInt(json['expected_revision'] ?? json['expectedRevision']),
      actualRevision: _readNullableInt(json['actual_revision'] ?? json['actualRevision']),
      reason: _readNullableString(json['reason']),
    );
  }
}

/// One exact document revision confirmed for batch posting (`ConfirmedQueueItem`).
final class ConfirmedQueueItem {
  const ConfirmedQueueItem({
    required this.txId,
    required this.draftId,
    required this.expectedRevision,
    required this.accountCode,
    required this.attemptKey,
  });

  final String txId;
  final String draftId;
  final int expectedRevision;
  final String accountCode;
  final String attemptKey;

  BatchJson toJson() => <String, Object?>{
        'txId': txId,
        'draftId': draftId,
        'expectedRevision': expectedRevision,
        'accountCode': accountCode,
        'attemptKey': attemptKey,
      };
}

/// One row inside `PostingBatchRecord`.
final class PostingBatchRow {
  const PostingBatchRow({
    required this.txId,
    required this.draftId,
    required this.expectedRevision,
    required this.accountCode,
    required this.attemptKey,
    required this.postingDate,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
    required this.outcome,
  });

  final String txId;
  final String draftId;
  final int expectedRevision;
  final String accountCode;
  final String attemptKey;
  final String postingDate;
  final String amountMinor;
  final String currency;
  final bool isCredit;
  final BatchRowOutcome outcome;

  ConfirmedQueueItem toConfirmedItem() => ConfirmedQueueItem(
        txId: txId,
        draftId: draftId,
        expectedRevision: expectedRevision,
        accountCode: accountCode,
        attemptKey: attemptKey,
      );

  factory PostingBatchRow.fromJson(BatchJson json) {
    final rawOutcome = json['outcome'];
    final outcomeMap = rawOutcome is Map<Object?, Object?>
        ? rawOutcome.map((k, v) => MapEntry(k.toString(), v))
        : const <String, Object?>{'kind': 'open'};
    return PostingBatchRow(
      txId: _readString(json['txId']),
      draftId: _readString(json['draftId']),
      expectedRevision: _readInt(json['expectedRevision'], fallback: 1),
      accountCode: _readString(json['accountCode']),
      attemptKey: _readString(json['attemptKey']),
      postingDate: _readString(json['postingDate']),
      amountMinor: _readString(json['amountMinor'] ?? '0'),
      currency: _readString(json['currency']),
      isCredit: json['isCredit'] == true,
      outcome: BatchRowOutcome.fromJson(outcomeMap),
    );
  }
}

/// Durable confirmed batch posting record (`PostingBatchRecord`).
final class PostingBatchRecord {
  const PostingBatchRecord({
    required this.version,
    required this.orgId,
    required this.connectionId,
    required this.intentKey,
    required this.queueIntentKey,
    this.priorBatchIntentKey,
    required this.confirmedDigest,
    required this.actorId,
    required this.roleId,
    required this.policyEpoch,
    required this.lastConfirmedVersion,
    required this.postedAtMs,
    this.stoppedReason,
    required this.rows,
    required this.postedGroupCount,
    required this.refusedCount,
    required this.openCount,
    required this.postedByCurrency,
    required this.paymentOrdersCreated,
    required this.replayed,
    this.exceptionItems = const <SnapshotExclusion>[],
  });

  final int version;
  final String orgId;
  final String connectionId;
  final String intentKey;
  final String queueIntentKey;
  final String? priorBatchIntentKey;
  final String confirmedDigest;
  final String actorId;
  final String roleId;
  final int policyEpoch;
  final int lastConfirmedVersion;
  final int postedAtMs;
  final String? stoppedReason;
  final List<PostingBatchRow> rows;
  final int postedGroupCount;
  final int refusedCount;
  final int openCount;
  final Map<String, CurrencyBucketTotals> postedByCurrency;
  final int paymentOrdersCreated;
  final bool replayed;
  final List<SnapshotExclusion> exceptionItems;

  String? get lastRefusalReason {
    for (final r in rows.reversed) {
      if (r.outcome.isRefused) return r.outcome.describe();
    }
    return stoppedReason;
  }

  factory PostingBatchRecord.fromJson(BatchJson json) {
    final rawRows = json['rows'] as List<Object?>? ?? const <Object?>[];
    final rawExcl = json['exceptionItems'] as List<Object?>? ?? const <Object?>[];
    return PostingBatchRecord(
      version: _readInt(json['version'], fallback: 1),
      orgId: _readString(json['orgId']),
      connectionId: _readString(json['connectionId']),
      intentKey: _readString(json['intentKey']),
      queueIntentKey: _readString(json['queueIntentKey']),
      priorBatchIntentKey: _readNullableString(json['priorBatchIntentKey']),
      confirmedDigest: _readString(json['confirmedDigest']),
      actorId: _readString(json['actorId']),
      roleId: _readString(json['roleId']),
      policyEpoch: _readInt(json['policyEpoch']),
      lastConfirmedVersion: _readInt(json['lastConfirmedVersion']),
      postedAtMs: _readInt(json['postedAtMs']),
      stoppedReason: _readNullableString(json['stoppedReason']),
      rows: rawRows
          .whereType<Map<Object?, Object?>>()
          .map((m) => PostingBatchRow.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      postedGroupCount: _readInt(json['postedGroupCount']),
      refusedCount: _readInt(json['refusedCount']),
      openCount: _readInt(json['openCount']),
      postedByCurrency: parseCurrencyBuckets(json['postedByCurrency']),
      paymentOrdersCreated: _readInt(json['paymentOrdersCreated']),
      replayed: json['replayed'] == true,
      exceptionItems: rawExcl
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotExclusion.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
    );
  }
}

/// Filter for «Ожидают подтверждения» and post-disconnect recovery.
enum BatchRowFilter {
  all('all', 'Все'),
  posted('posted', 'Проведённые'),
  unaccepted('unaccepted', 'Непринятые'),
  refused('refused', 'Отказы'),
  open('open', 'Открытые');

  const BatchRowFilter(this.wire, this.label);
  final String wire;
  final String label;
}
