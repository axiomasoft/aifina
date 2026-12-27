/// Pure immutable models for B56a bulk statement decision review, acceptance,
/// and posting queue handoff.
///
/// Mirrors the live Rust backend contracts in:
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/selection_review.rs`
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/selection_accept.rs`
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/posting_queue.rs`
///
/// Zero `double`/`num` for money: all amounts use canonical decimal strings via `BigInt`.
library;

import 'bank_statement_import_models.dart' show BankMoney;

typedef BulkJson = Map<String, Object?>;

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

BigInt _parseMinor(Object? raw) {
  if (raw is String && RegExp(r'^-?\d+$').hasMatch(raw.trim())) {
    return BigInt.parse(raw.trim());
  }
  return BigInt.zero;
}

String _readString(Object? raw) => raw == null ? '' : raw.toString();

String? _readNullableString(Object? raw) {
  if (raw == null) return null;
  final s = raw.toString();
  return s.isEmpty ? null : s;
}

/// Exact per-currency counts and minor-unit totals (`CurrencyBucketTotals`).
final class CurrencyBucketTotals {
  const CurrencyBucketTotals({
    required this.currency,
    required this.count,
    required this.outflowMinor,
    required this.inflowMinor,
  });

  final String currency;
  final int count;
  final String outflowMinor;
  final String inflowMinor;

  BigInt get outflowBigInt => _parseMinor(outflowMinor);
  BigInt get inflowBigInt => _parseMinor(inflowMinor);

  factory CurrencyBucketTotals.fromJson(BulkJson json) => CurrencyBucketTotals(
        currency: _readString(json['currency']),
        count: _readInt(json['count']),
        outflowMinor: _readString(json['outflowMinor'] ?? '0'),
        inflowMinor: _readString(json['inflowMinor'] ?? '0'),
      );

  BulkJson toJson() => <String, Object?>{
        'currency': currency,
        'count': count,
        'outflowMinor': outflowMinor,
        'inflowMinor': inflowMinor,
      };
}

Map<String, CurrencyBucketTotals> parseCurrencyBuckets(Object? raw) {
  if (raw is! Map<Object?, Object?>) return const <String, CurrencyBucketTotals>{};
  final out = <String, CurrencyBucketTotals>{};
  for (final e in raw.entries) {
    final v = e.value;
    if (v is Map<Object?, Object?>) {
      out[e.key.toString()] = CurrencyBucketTotals.fromJson(
        v.map((k, val) => MapEntry(k.toString(), val)),
      );
    }
  }
  return out;
}

/// Caller-supplied proposal mirroring `RowProposalInput`.
final class BulkRowProposal {
  const BulkRowProposal({
    required this.txId,
    required this.rowVersion,
    this.proposedArticle,
    this.suggestionKey,
    this.ambiguous = false,
    this.exclusionReason,
    this.currencyCode,
  });

  final String txId;
  final int rowVersion;
  final String? proposedArticle;
  final String? suggestionKey;
  final bool ambiguous;
  final String? exclusionReason;
  final String? currencyCode;

  BulkRowProposal copyWith({
    int? rowVersion,
    String? proposedArticle,
    String? suggestionKey,
    bool? ambiguous,
    String? exclusionReason,
    String? currencyCode,
  }) =>
      BulkRowProposal(
        txId: txId,
        rowVersion: rowVersion ?? this.rowVersion,
        proposedArticle: proposedArticle ?? this.proposedArticle,
        suggestionKey: suggestionKey ?? this.suggestionKey,
        ambiguous: ambiguous ?? this.ambiguous,
        exclusionReason: exclusionReason ?? this.exclusionReason,
        currencyCode: currencyCode ?? this.currencyCode,
      );

  BulkJson toJson() => <String, Object?>{
        'txId': txId,
        'rowVersion': rowVersion,
        if (proposedArticle != null) 'proposedArticle': proposedArticle,
        if (suggestionKey != null) 'suggestionKey': suggestionKey,
        'ambiguous': ambiguous,
        if (exclusionReason != null) 'exclusionReason': exclusionReason,
        if (currencyCode != null) 'currencyCode': currencyCode,
      };
}

/// Unambiguous candidate captured in a snapshot (`SnapshotCandidate`).
final class SnapshotCandidate {
  const SnapshotCandidate({
    required this.txId,
    required this.bookingDate,
    required this.rowVersion,
    required this.suggestionKey,
    required this.proposedArticle,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
    required this.econFpSha256,
  });

  final String txId;
  final String bookingDate;
  final int rowVersion;
  final String suggestionKey;
  final String proposedArticle;
  final String amountMinor;
  final String currency;
  final bool isCredit;
  final String econFpSha256;

  BigInt get amountBigInt => _parseMinor(amountMinor);
  BankMoney get money => BankMoney(minor: amountMinor, currency: currency);

  factory SnapshotCandidate.fromJson(BulkJson json) => SnapshotCandidate(
        txId: _readString(json['txId']),
        bookingDate: _readString(json['bookingDate']),
        rowVersion: _readInt(json['rowVersion'], fallback: 1),
        suggestionKey: _readString(json['suggestionKey']),
        proposedArticle: _readString(json['proposedArticle']),
        amountMinor: _readString(json['amountMinor'] ?? '0'),
        currency: _readString(json['currency']),
        isCredit: json['isCredit'] == true,
        econFpSha256: _readString(json['econFpSha256']),
      );
}

/// Row excluded from bulk selection review with explicit reason (`SnapshotExclusion`).
final class SnapshotExclusion {
  const SnapshotExclusion({
    required this.txId,
    required this.bookingDate,
    required this.rowVersion,
    required this.reason,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
  });

  final String txId;
  final String bookingDate;
  final int rowVersion;
  final String reason;
  final String amountMinor;
  final String currency;
  final bool isCredit;

  BigInt get amountBigInt => _parseMinor(amountMinor);

  factory SnapshotExclusion.fromJson(BulkJson json) => SnapshotExclusion(
        txId: _readString(json['txId']),
        bookingDate: _readString(json['bookingDate']),
        rowVersion: _readInt(json['rowVersion'], fallback: 1),
        reason: _readString(json['reason']),
        amountMinor: _readString(json['amountMinor'] ?? '0'),
        currency: _readString(json['currency']),
        isCredit: json['isCredit'] == true,
      );
}

/// Immutable selection review snapshot (`SelectionReviewSnapshot`).
final class SelectionReviewSnapshot {
  const SelectionReviewSnapshot({
    required this.version,
    required this.reviewId,
    required this.intentKey,
    required this.snapshotDigest,
    required this.orgId,
    required this.connectionId,
    required this.accountId,
    required this.periodStart,
    required this.periodEnd,
    required this.criterion,
    required this.actorId,
    required this.roleId,
    required this.policyEpoch,
    required this.createdAtMs,
    required this.candidates,
    required this.exclusions,
    required this.candidatesByCurrency,
    required this.exclusionsByCurrency,
    required this.totalByCurrency,
    required this.replayed,
  });

  final int version;
  final String reviewId;
  final String intentKey;
  final String snapshotDigest;
  final String orgId;
  final String connectionId;
  final String accountId;
  final String periodStart;
  final String periodEnd;
  final String criterion;
  final String actorId;
  final String roleId;
  final int policyEpoch;
  final int createdAtMs;
  final List<SnapshotCandidate> candidates;
  final List<SnapshotExclusion> exclusions;
  final Map<String, CurrencyBucketTotals> candidatesByCurrency;
  final Map<String, CurrencyBucketTotals> exclusionsByCurrency;
  final Map<String, CurrencyBucketTotals> totalByCurrency;
  final bool replayed;

  factory SelectionReviewSnapshot.fromJson(BulkJson json) {
    final period = json['period'] is Map<Object?, Object?>
        ? (json['period'] as Map<Object?, Object?>).map((k, v) => MapEntry(k.toString(), v))
        : const <String, Object?>{};
    final rawCands = json['candidates'] as List<Object?>? ?? const <Object?>[];
    final rawExcls = json['exclusions'] as List<Object?>? ?? const <Object?>[];
    return SelectionReviewSnapshot(
      version: _readInt(json['version'], fallback: 1),
      reviewId: _readString(json['reviewId']),
      intentKey: _readString(json['intentKey']),
      snapshotDigest: _readString(json['snapshotDigest']),
      orgId: _readString(json['orgId']),
      connectionId: _readString(json['connectionId']),
      accountId: _readString(json['accountId']),
      periodStart: _readString(period['start'] ?? json['periodStart']),
      periodEnd: _readString(period['end'] ?? json['periodEnd']),
      criterion: _readString(json['criterion']),
      actorId: _readString(json['actorId']),
      roleId: _readString(json['roleId']),
      policyEpoch: _readInt(json['policyEpoch']),
      createdAtMs: _readInt(json['createdAtMs']),
      candidates: rawCands
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotCandidate.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      exclusions: rawExcls
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotExclusion.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      candidatesByCurrency: parseCurrencyBuckets(json['candidatesByCurrency']),
      exclusionsByCurrency: parseCurrencyBuckets(json['exclusionsByCurrency']),
      totalByCurrency: parseCurrencyBuckets(json['totalByCurrency']),
      replayed: json['replayed'] == true,
    );
  }
}

/// Candidate row that changed or vanished after snapshot creation (`DriftedCandidate`).
final class DriftedCandidate {
  const DriftedCandidate({
    required this.txId,
    required this.reason,
    required this.snapshotRowVersion,
    required this.currentRowVersion,
    required this.snapshotArticle,
    required this.currentArticle,
    required this.snapshotSuggestionKey,
    required this.currentSuggestionKey,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
  });

  final String txId;
  final String reason;
  final int snapshotRowVersion;
  final int? currentRowVersion;
  final String snapshotArticle;
  final String? currentArticle;
  final String snapshotSuggestionKey;
  final String? currentSuggestionKey;
  final String amountMinor;
  final String currency;
  final bool isCredit;

  factory DriftedCandidate.fromJson(BulkJson json) => DriftedCandidate(
        txId: _readString(json['txId']),
        reason: _readString(json['reason']),
        snapshotRowVersion: _readInt(json['snapshotRowVersion'], fallback: 1),
        currentRowVersion: _readNullableInt(json['currentRowVersion']),
        snapshotArticle: _readString(json['snapshotArticle']),
        currentArticle: _readNullableString(json['currentArticle']),
        snapshotSuggestionKey: _readString(json['snapshotSuggestionKey']),
        currentSuggestionKey: _readNullableString(json['currentSuggestionKey']),
        amountMinor: _readString(json['amountMinor'] ?? '0'),
        currency: _readString(json['currency']),
        isCredit: json['isCredit'] == true,
      );
}

/// Result of comparing saved review snapshot against live rows (`ReviewComparisonReport`).
final class ReviewComparisonReport {
  const ReviewComparisonReport({
    required this.reviewId,
    required this.snapshotDigest,
    required this.snapshotDigestMatches,
    required this.orderChangedOnly,
    required this.autoExpanded,
    required this.unchanged,
    required this.drifted,
    required this.originalExclusions,
    required this.newUnreviewedTxIds,
    required this.unchangedByCurrency,
    required this.driftedByCurrency,
    required this.exclusionsByCurrency,
  });

  final String reviewId;
  final String snapshotDigest;
  final bool snapshotDigestMatches;
  final bool orderChangedOnly;
  final bool autoExpanded;
  final List<SnapshotCandidate> unchanged;
  final List<DriftedCandidate> drifted;
  final List<SnapshotExclusion> originalExclusions;
  final List<String> newUnreviewedTxIds;
  final Map<String, CurrencyBucketTotals> unchangedByCurrency;
  final Map<String, CurrencyBucketTotals> driftedByCurrency;
  final Map<String, CurrencyBucketTotals> exclusionsByCurrency;

  factory ReviewComparisonReport.fromJson(BulkJson json) {
    final rawUnch = json['unchanged'] as List<Object?>? ?? const <Object?>[];
    final rawDrift = json['drifted'] as List<Object?>? ?? const <Object?>[];
    final rawExcl = json['originalExclusions'] as List<Object?>? ?? const <Object?>[];
    final rawNew = json['newUnreviewedTxIds'] as List<Object?>? ?? const <Object?>[];
    return ReviewComparisonReport(
      reviewId: _readString(json['reviewId']),
      snapshotDigest: _readString(json['snapshotDigest']),
      snapshotDigestMatches: json['snapshotDigestMatches'] == true,
      orderChangedOnly: json['orderChangedOnly'] == true,
      autoExpanded: json['autoExpanded'] == true,
      unchanged: rawUnch
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotCandidate.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      drifted: rawDrift
          .whereType<Map<Object?, Object?>>()
          .map((m) => DriftedCandidate.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      originalExclusions: rawExcl
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotExclusion.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      newUnreviewedTxIds: rawNew.map((e) => e.toString()).toList(growable: false),
      unchangedByCurrency: parseCurrencyBuckets(json['unchangedByCurrency']),
      driftedByCurrency: parseCurrencyBuckets(json['driftedByCurrency']),
      exclusionsByCurrency: parseCurrencyBuckets(json['exclusionsByCurrency']),
    );
  }
}

/// Durable per-row outcome in `SelectionAcceptRecord` (`snake_case`).
enum SelectionRowOutcome {
  accepted('accepted', 'Принято'),
  stale('stale', 'Ждёт нового просмотра'),
  rejectedPermissionRevoked('rejected_permission_revoked', 'Остановлено: права отозваны'),
  notStarted('not_started', 'Не начато');

  const SelectionRowOutcome(this.wire, this.label);
  final String wire;
  final String label;

  static SelectionRowOutcome parse(Object? raw) {
    final s = _readString(raw);
    for (final v in values) {
      if (v.wire == s) return v;
    }
    return SelectionRowOutcome.notStarted;
  }
}

/// One row decision inside `SelectionAcceptRecord`.
final class SelectionItemDecision {
  const SelectionItemDecision({
    required this.itemResultKey,
    required this.txId,
    required this.outcome,
    this.reason,
    required this.snapshotRowVersion,
    this.currentRowVersion,
    required this.snapshotArticle,
    this.currentArticle,
    required this.suggestionKey,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
  });

  final String itemResultKey;
  final String txId;
  final SelectionRowOutcome outcome;
  final String? reason;
  final int snapshotRowVersion;
  final int? currentRowVersion;
  final String snapshotArticle;
  final String? currentArticle;
  final String suggestionKey;
  final String amountMinor;
  final String currency;
  final bool isCredit;

  factory SelectionItemDecision.fromJson(BulkJson json) => SelectionItemDecision(
        itemResultKey: _readString(json['itemResultKey']),
        txId: _readString(json['txId']),
        outcome: SelectionRowOutcome.parse(json['outcome']),
        reason: _readNullableString(json['reason']),
        snapshotRowVersion: _readInt(json['snapshotRowVersion'], fallback: 1),
        currentRowVersion: _readNullableInt(json['currentRowVersion']),
        snapshotArticle: _readString(json['snapshotArticle']),
        currentArticle: _readNullableString(json['currentArticle']),
        suggestionKey: _readString(json['suggestionKey']),
        amountMinor: _readString(json['amountMinor'] ?? '0'),
        currency: _readString(json['currency']),
        isCredit: json['isCredit'] == true,
      );
}

/// Durable batch decision record (`SelectionAcceptRecord`).
final class SelectionAcceptRecord {
  const SelectionAcceptRecord({
    required this.version,
    required this.orgId,
    required this.connectionId,
    required this.reviewId,
    required this.snapshotDigest,
    required this.intentKey,
    required this.actorId,
    required this.roleId,
    required this.policyEpoch,
    required this.lastConfirmedVersion,
    required this.decidedAtMs,
    this.stoppedReason,
    required this.items,
    required this.acceptedCount,
    required this.staleCount,
    required this.notStartedCount,
    required this.acceptedByCurrency,
    required this.staleByCurrency,
    required this.notStartedByCurrency,
    required this.originalExclusions,
    required this.exclusionsByCurrency,
    required this.replayed,
  });

  final int version;
  final String orgId;
  final String connectionId;
  final String reviewId;
  final String snapshotDigest;
  final String intentKey;
  final String actorId;
  final String roleId;
  final int policyEpoch;
  final int lastConfirmedVersion;
  final int decidedAtMs;
  final String? stoppedReason;
  final List<SelectionItemDecision> items;
  final int acceptedCount;
  final int staleCount;
  final int notStartedCount;
  final Map<String, CurrencyBucketTotals> acceptedByCurrency;
  final Map<String, CurrencyBucketTotals> staleByCurrency;
  final Map<String, CurrencyBucketTotals> notStartedByCurrency;
  final List<SnapshotExclusion> originalExclusions;
  final Map<String, CurrencyBucketTotals> exclusionsByCurrency;
  final bool replayed;

  factory SelectionAcceptRecord.fromJson(BulkJson json) {
    final rawItems = json['items'] as List<Object?>? ?? const <Object?>[];
    final rawExcl = json['originalExclusions'] as List<Object?>? ?? const <Object?>[];
    return SelectionAcceptRecord(
      version: _readInt(json['version'], fallback: 1),
      orgId: _readString(json['orgId']),
      connectionId: _readString(json['connectionId']),
      reviewId: _readString(json['reviewId']),
      snapshotDigest: _readString(json['snapshotDigest']),
      intentKey: _readString(json['intentKey']),
      actorId: _readString(json['actorId']),
      roleId: _readString(json['roleId']),
      policyEpoch: _readInt(json['policyEpoch']),
      lastConfirmedVersion: _readInt(json['lastConfirmedVersion']),
      decidedAtMs: _readInt(json['decidedAtMs']),
      stoppedReason: _readNullableString(json['stoppedReason']),
      items: rawItems
          .whereType<Map<Object?, Object?>>()
          .map((m) => SelectionItemDecision.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      acceptedCount: _readInt(json['acceptedCount']),
      staleCount: _readInt(json['staleCount']),
      notStartedCount: _readInt(json['notStartedCount']),
      acceptedByCurrency: parseCurrencyBuckets(json['acceptedByCurrency']),
      staleByCurrency: parseCurrencyBuckets(json['staleByCurrency']),
      notStartedByCurrency: parseCurrencyBuckets(json['notStartedByCurrency']),
      originalExclusions: rawExcl
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotExclusion.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      exclusionsByCurrency: parseCurrencyBuckets(json['exclusionsByCurrency']),
      replayed: json['replayed'] == true,
    );
  }
}

/// Queue link status mirroring `QueueItemStatus` (`snake_case`).
enum PostingQueueItemStatus {
  linked('linked', 'Черновик в очереди'),
  notStarted('not_started', 'Ожидает передачи');

  const PostingQueueItemStatus(this.wire, this.label);
  final String wire;
  final String label;

  static PostingQueueItemStatus parse(Object? raw) =>
      _readString(raw) == 'linked' ? linked : notStarted;
}

/// One queued draft link (`PostingQueueItem`).
final class PostingQueueItem {
  const PostingQueueItem({
    required this.itemLinkKey,
    required this.txId,
    required this.sourceAcceptIntentKey,
    required this.sourceReviewId,
    required this.status,
    this.reason,
    this.draftId,
    this.documentRevision,
    this.documentStatus,
    this.journalEntryId,
    required this.acceptedArticle,
    this.draftAccountCode,
    required this.amountMinor,
    required this.currency,
    required this.isCredit,
  });

  final String itemLinkKey;
  final String txId;
  final String sourceAcceptIntentKey;
  final String sourceReviewId;
  final PostingQueueItemStatus status;
  final String? reason;
  final String? draftId;
  final int? documentRevision;
  final String? documentStatus;
  final String? journalEntryId;
  final String acceptedArticle;
  final String? draftAccountCode;
  final String amountMinor;
  final String currency;
  final bool isCredit;

  factory PostingQueueItem.fromJson(BulkJson json) => PostingQueueItem(
        itemLinkKey: _readString(json['itemLinkKey']),
        txId: _readString(json['txId']),
        sourceAcceptIntentKey: _readString(json['sourceAcceptIntentKey']),
        sourceReviewId: _readString(json['sourceReviewId']),
        status: PostingQueueItemStatus.parse(json['status']),
        reason: _readNullableString(json['reason']),
        draftId: _readNullableString(json['draftId']),
        documentRevision: _readNullableInt(json['documentRevision']),
        documentStatus: _readNullableString(json['documentStatus']),
        journalEntryId: _readNullableString(json['journalEntryId']),
        acceptedArticle: _readString(json['acceptedArticle']),
        draftAccountCode: _readNullableString(json['draftAccountCode']),
        amountMinor: _readString(json['amountMinor'] ?? '0'),
        currency: _readString(json['currency']),
        isCredit: json['isCredit'] == true,
      );
}

/// Durable posting queue record (`PostingQueueRecord`).
final class PostingQueueRecord {
  const PostingQueueRecord({
    required this.version,
    required this.orgId,
    required this.connectionId,
    required this.intentKey,
    required this.acceptIntentKeys,
    required this.actorId,
    required this.roleId,
    required this.policyEpoch,
    required this.lastConfirmedVersion,
    required this.queuedAtMs,
    this.stoppedReason,
    required this.items,
    required this.linkedCount,
    required this.openCount,
    required this.linkedByCurrency,
    required this.openByCurrency,
    required this.openExclusions,
    required this.exclusionsByCurrency,
    required this.journalGroupsCreated,
    required this.replayed,
  });

  final int version;
  final String orgId;
  final String connectionId;
  final String intentKey;
  final List<String> acceptIntentKeys;
  final String actorId;
  final String roleId;
  final int policyEpoch;
  final int lastConfirmedVersion;
  final int queuedAtMs;
  final String? stoppedReason;
  final List<PostingQueueItem> items;
  final int linkedCount;
  final int openCount;
  final Map<String, CurrencyBucketTotals> linkedByCurrency;
  final Map<String, CurrencyBucketTotals> openByCurrency;
  final List<SnapshotExclusion> openExclusions;
  final Map<String, CurrencyBucketTotals> exclusionsByCurrency;
  final int journalGroupsCreated;
  final bool replayed;

  factory PostingQueueRecord.fromJson(BulkJson json) {
    final rawKeys = json['acceptIntentKeys'] as List<Object?>? ?? const <Object?>[];
    final rawItems = json['items'] as List<Object?>? ?? const <Object?>[];
    final rawExcl = json['openExclusions'] as List<Object?>? ?? const <Object?>[];
    return PostingQueueRecord(
      version: _readInt(json['version'], fallback: 1),
      orgId: _readString(json['orgId']),
      connectionId: _readString(json['connectionId']),
      intentKey: _readString(json['intentKey']),
      acceptIntentKeys: rawKeys.map((e) => e.toString()).toList(growable: false),
      actorId: _readString(json['actorId']),
      roleId: _readString(json['roleId']),
      policyEpoch: _readInt(json['policyEpoch']),
      lastConfirmedVersion: _readInt(json['lastConfirmedVersion']),
      queuedAtMs: _readInt(json['queuedAtMs']),
      stoppedReason: _readNullableString(json['stoppedReason']),
      items: rawItems
          .whereType<Map<Object?, Object?>>()
          .map((m) => PostingQueueItem.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      linkedCount: _readInt(json['linkedCount']),
      openCount: _readInt(json['openCount']),
      linkedByCurrency: parseCurrencyBuckets(json['linkedByCurrency']),
      openByCurrency: parseCurrencyBuckets(json['openByCurrency']),
      openExclusions: rawExcl
          .whereType<Map<Object?, Object?>>()
          .map((m) => SnapshotExclusion.fromJson(m.map((k, v) => MapEntry(k.toString(), v))))
          .toList(growable: false),
      exclusionsByCurrency: parseCurrencyBuckets(json['exclusionsByCurrency']),
      journalGroupsCreated: _readInt(json['journalGroupsCreated']),
      replayed: json['replayed'] == true,
    );
  }
}

/// Key-only persisted recovery snapshot (zero PII or client account numbers).
final class BulkDecisionRestoreState {
  const BulkDecisionRestoreState({
    required this.orgId,
    required this.reviewId,
    required this.acceptIntentKey,
    required this.queueIntentKey,
    required this.focusedTxId,
    required this.lastConfirmedVersion,
  });

  final String orgId;
  final String reviewId;
  final String acceptIntentKey;
  final String queueIntentKey;
  final String focusedTxId;
  final int lastConfirmedVersion;

  BulkJson toJson() => <String, Object?>{
        'orgId': orgId,
        'reviewId': reviewId,
        'acceptIntentKey': acceptIntentKey,
        'queueIntentKey': queueIntentKey,
        'focusedTxId': focusedTxId,
        'lastConfirmedVersion': lastConfirmedVersion,
      };

  factory BulkDecisionRestoreState.fromJson(BulkJson json) => BulkDecisionRestoreState(
        orgId: _readString(json['orgId']),
        reviewId: _readString(json['reviewId']),
        acceptIntentKey: _readString(json['acceptIntentKey']),
        queueIntentKey: _readString(json['queueIntentKey']),
        focusedTxId: _readString(json['focusedTxId']),
        lastConfirmedVersion: _readInt(json['lastConfirmedVersion']),
      );
}
