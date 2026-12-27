/// Immutable DTOs, exact `BigInt` Half-Even FX math, and data-source port for B35a bank history.
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/lineage.rs`
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/dispute.rs`
/// - `crates/aifina-treasury/src/statement_valuation.rs`
///
/// Strictly zero `double`/`num` for money: every monetary value uses decimal strings and `BigInt`.
library;

import '../transport/aifina_transport.dart';
import 'bank_statement_import_models.dart';

/// Exact integer rounding mode (matches `aifina_core::RoundingMode`).
enum BankRoundingMode {
  halfEven('HALF_EVEN', 'К ближайшему чётному (HALF_EVEN)'),
  halfUp('HALF_UP', 'К большему при 0.5 (HALF_UP)'),
  truncate('TRUNCATE', 'Отбрасывание остатка (TRUNCATE)');

  const BankRoundingMode(this.wire, this.label);
  final String wire;
  final String label;

  static BankRoundingMode parse(Object? raw) => switch (raw?.toString()) {
        'HALF_UP' => BankRoundingMode.halfUp,
        'TRUNCATE' => BankRoundingMode.truncate,
        _ => BankRoundingMode.halfEven,
      };
}

/// Pure `BigInt` rational conversion with explicit rounding mode (zero float).
BigInt convertRationalMinor({
  required BigInt amountMinor,
  required BigInt rateNum,
  required BigInt rateDen,
  required BankRoundingMode rounding,
}) {
  if (rateDen <= BigInt.zero) {
    throw ArgumentError('rateDen must be positive');
  }
  final product = amountMinor * rateNum;
  final isNegative = product.isNegative;
  final absProduct = isNegative ? -product : product;
  final quotient = absProduct ~/ rateDen;
  final remainder = absProduct % rateDen;
  var rounded = quotient;
  if (remainder != BigInt.zero) {
    final twiceRem = remainder * BigInt.two;
    switch (rounding) {
      case BankRoundingMode.halfEven:
        if (twiceRem > rateDen || (twiceRem == rateDen && quotient.isOdd)) {
          rounded = quotient + BigInt.one;
        }
      case BankRoundingMode.halfUp:
        if (twiceRem >= rateDen) {
          rounded = quotient + BigInt.one;
        }
      case BankRoundingMode.truncate:
        break;
    }
  }
  return isNegative ? -rounded : rounded;
}

/// Validated FX quote matching `aifina_treasury::statement_valuation::FxRateQuote`.
final class BankFxRateQuote {
  const BankFxRateQuote({
    required this.fromCurrency,
    required this.toCurrency,
    required this.rateDate,
    required this.rateNum,
    required this.rateDen,
    required this.source,
    required this.rounding,
  });

  factory BankFxRateQuote.fromJson(PersonaJson json) => BankFxRateQuote(
        fromCurrency: (json['from'] ?? 'USD').toString(),
        toCurrency: (json['to'] ?? 'RUB').toString(),
        rateDate: (json['rateDate'] ?? '').toString(),
        rateNum: json['rateNum'].toString(),
        rateDen: json['rateDen'].toString(),
        source: (json['source'] ?? '').toString(),
        rounding: BankRoundingMode.parse(json['rounding']),
      );

  final String fromCurrency;
  final String toCurrency;
  final String rateDate;
  final String rateNum;
  final String rateDen;
  final String source;
  final BankRoundingMode rounding;

  BankMoney? convert(BankMoney raw) {
    if (!raw.isValid || raw.currency != fromCurrency) return null;
    final num = BigInt.tryParse(rateNum);
    final den = BigInt.tryParse(rateDen);
    if (num == null || den == null || num <= BigInt.zero || den <= BigInt.zero) {
      return null;
    }
    final out = convertRationalMinor(
      amountMinor: raw.asBigInt,
      rateNum: num,
      rateDen: den,
      rounding: rounding,
    );
    return BankMoney(minor: out.toString(), currency: toCurrency);
  }
}

/// Immutable FX conversion basis attached to a statement movement.
final class BankFxValuation {
  const BankFxValuation({
    required this.convertedAmount,
    required this.rateDate,
    required this.source,
    required this.rateNum,
    required this.rateDen,
    required this.rounding,
  });

  final BankMoney convertedAmount;
  final String rateDate;
  final String source;
  final String rateNum;
  final String rateDen;
  final BankRoundingMode rounding;

  String get ruleSummary => '$rateNum/$rateDen · ${rounding.wire}';
}

/// One source reference attached to a permanent movement (`MovementSourceRef` in `lineage.rs`).
final class MovementSourceRef {
  const MovementSourceRef({
    required this.sourceKind,
    required this.sourceRefId,
    required this.sourceSha256,
    required this.lineIndex,
    required this.externalEntryId,
    this.sbpTrxId,
    required this.bookingDate,
    required this.isCredit,
    required this.amountMinor,
    required this.currency,
    required this.replay,
    this.providerTxIdMutable = false,
  });

  factory MovementSourceRef.fromJson(PersonaJson json) => MovementSourceRef(
        sourceKind: (json['sourceKind'] ?? 'FILE').toString(),
        sourceRefId: (json['sourceRefId'] ?? '').toString(),
        sourceSha256: (json['sourceSha256'] ?? '').toString(),
        lineIndex: (json['lineIndex'] as num?)?.toInt() ?? 0,
        externalEntryId: (json['externalEntryId'] ?? '').toString(),
        sbpTrxId: json['sbpTrxId']?.toString(),
        bookingDate: (json['bookingDate'] ?? '').toString(),
        isCredit: json['isCredit'] == true,
        amountMinor: (json['amountMinor'] ?? '0').toString(),
        currency: (json['currency'] ?? 'RUB').toString(),
        replay: json['replay'] == true,
        providerTxIdMutable: json['providerTxIdMutable'] == true,
      );

  final String sourceKind;
  final String sourceRefId;
  final String sourceSha256;
  final int lineIndex;
  final String externalEntryId;
  final String? sbpTrxId;
  final String bookingDate;
  final bool isCredit;
  final String amountMinor;
  final String currency;
  final bool replay;
  final bool providerTxIdMutable;
}

/// Append-only article revision keeping prior suggested value, author, and version.
final class BankArticleRevision {
  const BankArticleRevision({
    required this.version,
    required this.articleCode,
    required this.articleLabel,
    required this.authorId,
    required this.roleId,
    required this.recordedAt,
    required this.reason,
    this.confirmedByCore = true,
  });

  factory BankArticleRevision.fromJson(PersonaJson json) => BankArticleRevision(
        version: (json['version'] as num?)?.toInt() ?? 1,
        articleCode: (json['articleCode'] ?? '').toString(),
        articleLabel: (json['articleLabel'] ?? '').toString(),
        authorId: (json['authorId'] ?? '').toString(),
        roleId: (json['roleId'] ?? '').toString(),
        recordedAt: (json['recordedAt'] ?? '').toString(),
        reason: (json['reason'] ?? '').toString(),
        confirmedByCore: json['confirmedByCore'] != false,
      );

  final int version;
  final String articleCode;
  final String articleLabel;
  final String authorId;
  final String roleId;
  final String recordedAt;
  final String reason;
  final bool confirmedByCore;
}

/// Dispute classification matching `dispute.rs::DisputeKind`.
enum BankDisputeKind {
  ambiguousMatch('AMBIGUOUS_MATCH', 'Неоднозначное совпадение'),
  amountConflict('AMOUNT_CONFLICT', 'Конфликт суммы'),
  fieldEditConflict('FIELD_EDIT_CONFLICT', 'Конфликт правок');

  const BankDisputeKind(this.wire, this.label);
  final String wire;
  final String label;

  static BankDisputeKind parse(Object? raw) => switch (raw?.toString()) {
        'AMOUNT_CONFLICT' => BankDisputeKind.amountConflict,
        'FIELD_EDIT_CONFLICT' => BankDisputeKind.fieldEditConflict,
        _ => BankDisputeKind.ambiguousMatch,
      };
}

/// Dispute status matching `dispute.rs::DisputeStatus`.
enum BankDisputeStatus {
  open('OPEN', 'Открыт'),
  linkedExisting('LINKED_EXISTING', 'Привязан как повтор'),
  confirmedSeparate('CONFIRMED_SEPARATE', 'Подтверждён отдельно');

  const BankDisputeStatus(this.wire, this.label);
  final String wire;
  final String label;

  static BankDisputeStatus parse(Object? raw) => switch (raw?.toString()) {
        'LINKED_EXISTING' => BankDisputeStatus.linkedExisting,
        'CONFIRMED_SEPARATE' => BankDisputeStatus.confirmedSeparate,
        _ => BankDisputeStatus.open,
      };
}

/// One revision entry in a dispute (`DisputeRevision` in `dispute.rs`).
final class BankDisputeRevision {
  const BankDisputeRevision({
    required this.revision,
    required this.authorId,
    required this.roleId,
    required this.reason,
    required this.decisionKind,
    this.targetTxId,
    this.evidenceRef,
    this.proposedArticle,
    this.proposedAmount,
  });

  factory BankDisputeRevision.fromJson(PersonaJson json) {
    final decision = json['decision'] is PersonaJson
        ? json['decision'] as PersonaJson
        : const <String, Object?>{};
    final propAmt = json['proposedAmount'] is PersonaJson
        ? BankMoney.fromJson(json['proposedAmount'] as PersonaJson)
        : null;
    return BankDisputeRevision(
      revision: (json['revision'] as num?)?.toInt() ?? 1,
      authorId: (json['authorId'] ?? '').toString(),
      roleId: (json['roleId'] ?? '').toString(),
      reason: (json['reason'] ?? '').toString(),
      decisionKind: (decision['kind'] ?? 'LEAVE_PENDING').toString(),
      targetTxId: decision['targetTxId']?.toString(),
      evidenceRef: (decision['bankEvidenceRef'] ?? decision['evidenceRef'])?.toString(),
      proposedArticle: json['proposedArticle']?.toString(),
      proposedAmount: propAmt,
    );
  }

  final int revision;
  final String authorId;
  final String roleId;
  final String reason;
  final String decisionKind;
  final String? targetTxId;
  final String? evidenceRef;
  final String? proposedArticle;
  final BankMoney? proposedAmount;
}

/// Field-level difference shown on concurrent two-device edits (Z118).
final class BankFieldDiff {
  const BankFieldDiff({
    required this.fieldLabel,
    required this.confirmedValue,
    required this.localProposalValue,
    this.immutable = false,
  });

  final String fieldLabel;
  final String confirmedValue;
  final String localProposalValue;
  final bool immutable;
}

/// Saved local proposal kept separate from core-confirmed state (Z118).
final class BankLocalProposal {
  const BankLocalProposal({
    required this.txId,
    required this.baseVersion,
    required this.proposedArticle,
    required this.proposedPurpose,
    required this.proposedAmountMinor,
    required this.currency,
  });

  factory BankLocalProposal.fromJson(PersonaJson json) => BankLocalProposal(
        txId: (json['txId'] ?? '').toString(),
        baseVersion: (json['baseVersion'] as num?)?.toInt() ?? 1,
        proposedArticle: (json['proposedArticle'] ?? '').toString(),
        proposedPurpose: (json['proposedPurpose'] ?? '').toString(),
        proposedAmountMinor: (json['proposedAmountMinor'] ?? '0').toString(),
        currency: (json['currency'] ?? 'RUB').toString(),
      );

  PersonaJson toJson() => <String, Object?>{
        'txId': txId,
        'baseVersion': baseVersion,
        'proposedArticle': proposedArticle,
        'proposedPurpose': proposedPurpose,
        'proposedAmountMinor': proposedAmountMinor,
        'currency': currency,
      };

  final String txId;
  final int baseVersion;
  final String proposedArticle;
  final String proposedPurpose;
  final String proposedAmountMinor;
  final String currency;
}

/// Linked accounting draft metadata for a statement movement (`draftLink` / B30).
final class BankDraftLink {
  const BankDraftLink({
    required this.draftId,
    required this.status,
    required this.revision,
    this.journalEntryId,
    this.accountCode,
  });

  factory BankDraftLink.fromJson(PersonaJson json) => BankDraftLink(
        draftId: (json['draftId'] ?? json['id'] ?? '').toString(),
        status: (json['status'] ?? 'DRAFT').toString(),
        revision: (json['revision'] as num?)?.toInt() ?? 1,
        journalEntryId: json['journalEntryId']?.toString(),
        accountCode: json['accountCode']?.toString(),
      );

  final String draftId;
  final String status;
  final int revision;
  final String? journalEntryId;
  final String? accountCode;
}

/// One movement row in the scoped history list (`MovementLineageItem` + B35a enrichments).
final class BankHistoryMovement {
  const BankHistoryMovement({
    required this.id,
    required this.accountId,
    required this.bookingDate,
    required this.isCredit,
    required this.amount,
    required this.purpose,
    required this.counterpartyInn,
    required this.disposition,
    required this.sources,
    required this.articleRevisions,
    required this.version,
    this.attemptKey = '',
    this.pendingReason = '',
    this.journalEntryId,
    this.basisAccessDenied = false,
    this.accessRequestHint,
    this.sourcesDisabled = false,
    this.disputeId,
    this.disputeKind,
    this.disputeStatus,
    this.disputeRevisions = const <BankDisputeRevision>[],
    this.draftLink,
    this.basisKind = '',
    this.basisLabel = '',
    this.basisAvailable = true,
    this.movementStatus = 'POSTED_SETTLED',
    this.externalEntryId = '',
    this.providerTxIdMutable = false,
  });

  factory BankHistoryMovement.fromJson(PersonaJson json) {
    final amt = json['amount'] is PersonaJson
        ? BankMoney.fromJson(json['amount'] as PersonaJson)
        : BankMoney(
            minor: (json['amountMinor'] ?? '0').toString(),
            currency: (json['currency'] ?? 'RUB').toString(),
          );
    final rawSources = json['sources'] as List<Object?>? ?? const <Object?>[];
    final rawRevs = json['articleRevisions'] as List<Object?>? ?? const <Object?>[];
    final rawDispRevs = json['disputeRevisions'] as List<Object?>? ?? const <Object?>[];
    return BankHistoryMovement(
      id: (json['id'] ?? '').toString(),
      accountId: (json['accountId'] ?? '').toString(),
      bookingDate: (json['bookingDate'] ?? '').toString(),
      isCredit: json['isCredit'] == true,
      amount: amt,
      purpose: (json['purpose'] ?? '').toString(),
      counterpartyInn: (json['counterpartyInn'] ?? '').toString(),
      disposition: BankEntryDisposition.parse(json['disposition'] ?? 'NEW'),
      sources: rawSources
          .whereType<PersonaJson>()
          .map(MovementSourceRef.fromJson)
          .toList(growable: false),
      articleRevisions: rawRevs
          .whereType<PersonaJson>()
          .map(BankArticleRevision.fromJson)
          .toList(growable: false),
      version: (json['version'] as num?)?.toInt() ?? 1,
      attemptKey: (json['attemptKey'] ?? '').toString(),
      pendingReason: (json['pendingReason'] ?? '').toString(),
      journalEntryId: json['journalEntryId']?.toString(),
      basisAccessDenied: json['basisAccessDenied'] == true,
      accessRequestHint: json['accessRequestHint']?.toString(),
      sourcesDisabled: json['sourcesDisabled'] == true,
      disputeId: json['disputeId']?.toString(),
      disputeKind: json['disputeKind'] != null ? BankDisputeKind.parse(json['disputeKind']) : null,
      disputeStatus:
          json['disputeStatus'] != null ? BankDisputeStatus.parse(json['disputeStatus']) : null,
      disputeRevisions: rawDispRevs
          .whereType<PersonaJson>()
          .map(BankDisputeRevision.fromJson)
          .toList(growable: false),
      draftLink: json['draftLink'] is PersonaJson
          ? BankDraftLink.fromJson(json['draftLink'] as PersonaJson)
          : null,
      basisKind: (json['basisKind'] ?? '').toString(),
      basisLabel: (json['basisLabel'] ?? '').toString(),
      basisAvailable: json['basisAvailable'] != false,
      movementStatus: (json['movementStatus'] ?? 'POSTED_SETTLED').toString(),
      externalEntryId: (json['externalEntryId'] ?? '').toString(),
      providerTxIdMutable: json['providerTxIdMutable'] == true,
    );
  }

  final String id;
  final String accountId;
  final String bookingDate;
  final bool isCredit;
  final BankMoney amount;
  final String purpose;
  final String counterpartyInn;
  final BankEntryDisposition disposition;
  final List<MovementSourceRef> sources;
  final List<BankArticleRevision> articleRevisions;
  final int version;
  final String attemptKey;
  final String pendingReason;
  final String? journalEntryId;
  final bool basisAccessDenied;
  final String? accessRequestHint;
  final bool sourcesDisabled;
  final String? disputeId;
  final BankDisputeKind? disputeKind;
  final BankDisputeStatus? disputeStatus;
  final List<BankDisputeRevision> disputeRevisions;
  final BankDraftLink? draftLink;
  final String basisKind;
  final String basisLabel;
  final bool basisAvailable;
  final String movementStatus;
  final String externalEntryId;
  final bool providerTxIdMutable;

  BankArticleRevision? get latestArticle =>
      articleRevisions.isEmpty ? null : articleRevisions.last;

  bool get hasReplaySources => sources.any((s) => s.replay);

  BankHistoryMovement copyWith({
    int? version,
    List<BankArticleRevision>? articleRevisions,
    BankDisputeStatus? disputeStatus,
    List<BankDisputeRevision>? disputeRevisions,
    BankDraftLink? draftLink,
    bool clearDraftLink = false,
  }) =>
      BankHistoryMovement(
        id: id,
        accountId: accountId,
        bookingDate: bookingDate,
        isCredit: isCredit,
        amount: amount,
        purpose: purpose,
        counterpartyInn: counterpartyInn,
        disposition: disposition,
        sources: sources,
        articleRevisions: articleRevisions ?? this.articleRevisions,
        version: version ?? this.version,
        attemptKey: attemptKey,
        pendingReason: pendingReason,
        journalEntryId: journalEntryId,
        basisAccessDenied: basisAccessDenied,
        accessRequestHint: accessRequestHint,
        sourcesDisabled: sourcesDisabled,
        disputeId: disputeId,
        disputeKind: disputeKind,
        disputeStatus: disputeStatus ?? this.disputeStatus,
        disputeRevisions: disputeRevisions ?? this.disputeRevisions,
        draftLink: clearDraftLink ? null : (draftLink ?? this.draftLink),
        basisKind: basisKind,
        basisLabel: basisLabel,
        basisAvailable: basisAvailable,
        movementStatus: movementStatus,
        externalEntryId: externalEntryId,
        providerTxIdMutable: providerTxIdMutable,
      );
}

/// Paginated history response pinned to one snapshot version (`MovementHistoryPage`).
final class BankHistoryPage {
  const BankHistoryPage({
    required this.orgId,
    required this.accountId,
    required this.periodStart,
    required this.periodEnd,
    required this.snapshotVersion,
    required this.lastConfirmedVersion,
    required this.totalMatching,
    this.nextCursor,
    required this.hasMore,
    required this.items,
    this.unprocessed = const <BankUnprocessedItem>[],
    this.fxQuotes = const <BankFxRateQuote>[],
    this.addedCount = 0,
    this.duplicateCount = 0,
    this.pendingCount = 0,
    this.rejectedCount = 0,
    this.disputedDaysOpen = false,
    this.periodClosed = false,
  });

  final String orgId;
  final String accountId;
  final String periodStart;
  final String periodEnd;
  final int snapshotVersion;
  final int lastConfirmedVersion;
  final int totalMatching;
  final String? nextCursor;
  final bool hasMore;
  final List<BankHistoryMovement> items;
  final List<BankUnprocessedItem> unprocessed;
  final List<BankFxRateQuote> fxQuotes;
  final int addedCount;
  final int duplicateCount;
  final int pendingCount;
  final int rejectedCount;
  final bool disputedDaysOpen;
  final bool periodClosed;
}

/// Saved inspector snapshot enabling restoration by key after client restart.
final class BankHistoryRestoreState {
  const BankHistoryRestoreState({
    required this.orgId,
    required this.accountId,
    required this.bookingDate,
    required this.attemptKeySearch,
    required this.focusedTxId,
    this.pendingProposal,
    this.pendingDisputeIntentKey = '',
  });

  factory BankHistoryRestoreState.fromJson(PersonaJson json) => BankHistoryRestoreState(
        orgId: (json['orgId'] ?? '').toString(),
        accountId: (json['accountId'] ?? '').toString(),
        bookingDate: (json['bookingDate'] ?? '').toString(),
        attemptKeySearch: (json['attemptKeySearch'] ?? '').toString(),
        focusedTxId: (json['focusedTxId'] ?? '').toString(),
        pendingProposal: json['pendingProposal'] is PersonaJson
            ? BankLocalProposal.fromJson(json['pendingProposal'] as PersonaJson)
            : null,
        pendingDisputeIntentKey: (json['pendingDisputeIntentKey'] ?? '').toString(),
      );

  PersonaJson toJson() => <String, Object?>{
        'orgId': orgId,
        'accountId': accountId,
        'bookingDate': bookingDate,
        'attemptKeySearch': attemptKeySearch,
        'focusedTxId': focusedTxId,
        if (pendingProposal != null) 'pendingProposal': pendingProposal!.toJson(),
        'pendingDisputeIntentKey': pendingDisputeIntentKey,
      };

  final String orgId;
  final String accountId;
  final String bookingDate;
  final String attemptKeySearch;
  final String focusedTxId;
  final BankLocalProposal? pendingProposal;
  final String pendingDisputeIntentKey;
}

/// Port for reading scoped movement history, exceptions, FX quotes, and B26 dispute decisions.
abstract interface class BankHistoryDataSource {
  Future<BankHistoryPage> loadMovements({
    required String orgId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    String attemptKeySearch = '',
    String? cursor,
    int limit = 50,
  });

  Future<BankHistoryMovement> saveArticleRevision({
    required String orgId,
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required String intentKey,
  });

  Future<BankHistoryMovement> decideDispute({
    required String orgId,
    required String disputeId,
    required String txId,
    required int expectedRevision,
    required String decisionKind,
    String? targetTxId,
    String? bankEvidenceRef,
    required String reason,
    required String intentKey,
  });

  Future<BankHistoryMovement> rereadMovement({
    required String orgId,
    required String txId,
  });
}
