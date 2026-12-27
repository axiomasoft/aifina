/// Wire DTOs and monotonic operator state guard for «Электронные документы → Сопоставить»
/// and exchange history (B64a).
///
/// Mirrors the live backend contracts in:
/// - `crates/aifina-api/src/routes/edo.rs`
/// - `crates/aifina-store-sqlite/src/engines/edo_history.rs` (`state_rank`, `resolve_next_state`)
///
/// Zero `double`/`num` for money; separate artifact actions for scan, EDO original, and printed view.
library;

enum EdoHistoryTab { titlesAndEvents, queueAndReceipts }

enum EdoArtifactKind { scan, edoOriginal, printedView }

enum EdoViewStatus {
  idle,
  loading,
  empty,
  ready,
  pendingQueueCheck,
  gatewayUnavailable,
  conflict,
  forbidden,
  error,
}

/// Monotonic lifecycle rank mirroring `edo_history.rs::state_rank` (Z154).
int? edoOperatorStateRank(String state) {
  switch (state) {
    case 'IN_RECEIVED_RAW':
    case 'QUEUED':
      return 0;
    case 'OPERATOR_ACCEPTED':
    case 'DELIVERED':
    case 'DELIVERY_CONFIRMED':
    case 'OUT_DELIVERED':
      return 1;
    case 'QUARANTINED_BY_OPERATOR':
    case 'IN_HOLD_MCHD_2007':
    case 'DISCREPANCY':
    case 'CLARIFY_REQUESTED':
    case 'US2999':
      return 2;
    case 'FINAL_REJECTED':
    case 'REJECTED':
    case 'ANNULLED':
    case 'CANCELLED':
      return 3;
    default:
      return null;
  }
}

/// Mirrors `edo_history.rs::resolve_next_state`: late replays never downgrade terminal states.
String resolveNextMonotonicEdoState(String previous, String incoming) {
  if (previous.isEmpty || previous == incoming) return incoming;
  final prevRank = edoOperatorStateRank(previous);
  final incRank = edoOperatorStateRank(incoming);
  if (prevRank == null || incRank == null) return previous;
  return incRank > prevRank ? incoming : previous;
}

String edoStateLabelRu(String state) => switch (state) {
  'IN_RECEIVED_RAW' => 'Получен от оператора',
  'QUEUED' || 'PENDING' => 'В очереди отправки',
  'DONE' => 'Передано в транспорт (ожидает квитанцию)',
  'OPERATOR_ACCEPTED' => 'Принят оператором',
  'DELIVERED' || 'DELIVERY_CONFIRMED' || 'OUT_DELIVERED' => 'Доставка подтверждена',
  'DISCREPANCY' || 'CLARIFY_REQUESTED' || 'US2999' => 'Расхождение / уточнение',
  'QUARANTINED_BY_OPERATOR' || 'IN_HOLD_MCHD_2007' => 'Удержание (МЧД)',
  'FINAL_REJECTED' || 'REJECTED' => 'Окончательный отказ',
  'ANNULLED' || 'CANCELLED' => 'Аннулирован',
  _ => state,
};

final class EdoEventEntry {
  const EdoEventEntry({
    required this.eventId,
    required this.envelopeId,
    required this.documentId,
    required this.eventKind,
    required this.state,
    required this.occurredAt,
    this.reason = '',
    this.deliveryKey = '',
  });

  final String eventId;
  final String envelopeId;
  final String documentId;
  final String eventKind;
  final String state;
  final String occurredAt;
  final String reason;
  final String deliveryKey;
}

final class EdoDeliveryRecord {
  const EdoDeliveryRecord({
    required this.deliveryKey,
    required this.envelopeId,
    required this.operatorState,
    required this.queued,
    required this.effects,
    this.attemptKey = '',
    this.lastExchangeAt = '',
    this.reason = '',
  });

  final String deliveryKey;
  final String envelopeId;
  final String operatorState;
  final bool queued;
  final int effects;
  final String attemptKey;
  final String lastExchangeAt;
  final String reason;
}

final class EdoExchangeEnvelope {
  const EdoExchangeEnvelope({
    required this.envelopeId,
    required this.documentId,
    required this.documentDate,
    required this.operatorCode,
    required this.boxId,
    required this.recipient,
    required this.titleSeller,
    required this.titleBuyer,
    required this.operatorState,
    required this.lastSyncAt,
    this.scanRef = '',
    this.originalRef = '',
    this.printedViewRef = '',
    this.confirmedGroupCount = 1,
    this.ledgerEffects = 0,
    this.lastAttemptKey = '',
    this.lastConfirmedVersion = 'v1',
    this.rejectionReason = '',
    this.events = const <EdoEventEntry>[],
    this.receiptChain = const <String>[],
  });

  final String envelopeId;
  final String documentId;
  final String documentDate;
  final String operatorCode;
  final String boxId;
  final String recipient;
  final String titleSeller;
  final String titleBuyer;
  final String operatorState;
  final String lastSyncAt;
  final String scanRef;
  final String originalRef;
  final String printedViewRef;
  final int confirmedGroupCount;
  final int ledgerEffects;
  final String lastAttemptKey;
  final String lastConfirmedVersion;
  final String rejectionReason;
  final List<EdoEventEntry> events;
  final List<String> receiptChain;

  bool get isRejectedOrDiscrepant =>
      operatorState == 'FINAL_REJECTED' ||
      operatorState == 'REJECTED' ||
      operatorState == 'DISCREPANCY' ||
      operatorState == 'ANNULLED';

  EdoExchangeEnvelope copyWith({
    String? operatorState,
    String? lastSyncAt,
    String? rejectionReason,
    List<EdoEventEntry>? events,
    List<String>? receiptChain,
  }) => EdoExchangeEnvelope(
    envelopeId: envelopeId,
    documentId: documentId,
    documentDate: documentDate,
    operatorCode: operatorCode,
    boxId: boxId,
    recipient: recipient,
    titleSeller: titleSeller,
    titleBuyer: titleBuyer,
    operatorState: operatorState ?? this.operatorState,
    lastSyncAt: lastSyncAt ?? this.lastSyncAt,
    scanRef: scanRef,
    originalRef: originalRef,
    printedViewRef: printedViewRef,
    confirmedGroupCount: confirmedGroupCount,
    ledgerEffects: ledgerEffects,
    lastAttemptKey: lastAttemptKey,
    lastConfirmedVersion: lastConfirmedVersion,
    rejectionReason: rejectionReason ?? this.rejectionReason,
    events: events ?? this.events,
    receiptChain: receiptChain ?? this.receiptChain,
  );
}

final class EdoHistoryProblem implements Exception {
  const EdoHistoryProblem({
    required this.status,
    required this.code,
    required this.message,
    this.lastExchangeAt = '',
    this.reason = '',
  });

  final int status;
  final String code;
  final String message;
  final String lastExchangeAt;
  final String reason;

  @override
  String toString() => 'EdoHistoryProblem($status, $code): $message';
}

final class EdoPendingDelivery {
  const EdoPendingDelivery({
    required this.deliveryKey,
    required this.envelopeId,
    required this.attemptKey,
    required this.lastConfirmedVersion,
    required this.startedAtMs,
  });

  final String deliveryKey;
  final String envelopeId;
  final String attemptKey;
  final String lastConfirmedVersion;
  final int startedAtMs;
}

abstract interface class EdoHistoryDataSource {
  Future<List<EdoExchangeEnvelope>> listHistory({
    required String orgId,
    String? documentId,
  });
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId});
  Future<EdoDeliveryRecord?> getDeliveryByKey({
    required String orgId,
    required String deliveryKey,
  });
  Future<String> checkMailboxConnection({required String orgId});
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  });
}
