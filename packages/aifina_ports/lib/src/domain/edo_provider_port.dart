import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// EDO operator box identifier (e.g. Diadoc boxId or SBIS org box).
extension type const EdoBoxId(String value) {}

/// Universal Message (УС) codes per DualReceiptUntilCutoff policy (cutoff 2027-01-11).
enum UniversalMessageCode {
  /// УС 1999: Technological receipt confirmation.
  us1999,

  /// УС 2007: MCHD 003 hold / rejection upon verified cryptographic violation.
  us2007MchdHold,

  /// УС 2999: Clarification request.
  us2999Clarify,

  /// УС 3999: Rejection.
  us3999Reject,
}

/// Counterparty routing and roaming preflight result.
@immutable
final class CounterpartyRoutingInfo {
  /// Creates counterparty routing info.
  const CounterpartyRoutingInfo({
    required this.counterpartyParticipantId,
    required this.operatorCode,
    required this.isRoaming,
    required this.roamingRequiresSingleDocumentPerEnvelope,
  });

  /// Participant identifier (`2BM-...`, `2BE-...`).
  final String counterpartyParticipantId;

  /// EDO operator code (`diadoc`, `sbis`, `taxcom`, etc.).
  final String operatorCode;

  /// True if counterparty is on a different EDO operator.
  final bool isRoaming;

  /// Roaming law: 1 legal УПД/УКД == 1 transport envelope.
  final bool roamingRequiresSingleDocumentPerEnvelope;
}

/// Lossless sync cursor for Diadoc V8 (`afterIndexKey`) or SBIS 4-tuple.
@immutable
final class EdoSyncCursor {
  /// Creates an EDO sync cursor.
  const EdoSyncCursor({
    required this.cursorToken,
    this.overlapWindowSeconds = 60,
  });

  /// Opaque operator cursor token.
  final String cursorToken;

  /// Overlap window in seconds for lossless polling (default 60s).
  final int overlapWindowSeconds;
}

/// Single event from an EDO operator event feed.
@immutable
final class EdoEventItem {
  /// Creates an EDO event item.
  const EdoEventItem({
    required this.eventId,
    required this.messageId,
    required this.entityId,
    required this.eventType,
    required this.occurredAtEpochSeconds,
    required this.payloadJcs,
  });

  /// Operator event identifier.
  final String eventId;

  /// Operator message identifier.
  final String messageId;

  /// Document/entity identifier within the message.
  final String entityId;

  /// Normalized event type.
  final String eventType;

  /// Event timestamp in Unix epoch seconds.
  final int occurredAtEpochSeconds;

  /// Canonical JSON metadata.
  final String payloadJcs;
}

/// Batch of EDO events with next cursor.
@immutable
final class EdoEventBatch {
  /// Creates an EDO event batch.
  const EdoEventBatch({
    required this.events,
    required this.nextCursor,
    required this.hasMore,
  });

  /// Pulled events.
  final List<EdoEventItem> events;

  /// Cursor to persist after Vaulter replication succeeds.
  final EdoSyncCursor nextCursor;

  /// Whether more events are immediately available.
  final bool hasMore;
}

/// Outbound formalized EDO package (seller/buyer title + optional detached signature).
@immutable
final class OutboundEdoPackage {
  /// Creates an outbound EDO package.
  const OutboundEdoPackage({
    required this.senderBoxId,
    required this.counterpartyParticipantId,
    required this.documentFormatCode,
    required this.xmlBytes,
    this.detachedSignatureBytes,
  });

  /// Sender EDO box identifier.
  final EdoBoxId senderBoxId;

  /// Recipient participant identifier.
  final String counterpartyParticipantId;

  /// Formalized format code (e.g. `upd_5_03`, `ukd_5_02`).
  final String documentFormatCode;

  /// Formalized XML bytes.
  final Uint8List xmlBytes;

  /// Optional detached CAdES-BES/X signature bytes.
  final Uint8List? detachedSignatureBytes;
}

/// Reference to an existing EDO envelope for technological responses.
@immutable
final class EdoEnvelopeRef {
  /// Creates an EDO envelope reference.
  const EdoEnvelopeRef({
    required this.boxId,
    required this.messageId,
    required this.entityId,
  });

  /// EDO box identifier.
  final EdoBoxId boxId;

  /// Operator message identifier.
  final String messageId;

  /// Operator entity identifier.
  final String entityId;
}

/// Receipt returned after dispatching an EDO envelope or universal message.
@immutable
final class EdoDispatchReceipt {
  /// Creates an EDO dispatch receipt.
  const EdoDispatchReceipt({
    required this.messageId,
    required this.entityId,
    required this.dispatchedAtEpochSeconds,
    required this.dualReceiptPolicyApplied,
  });

  /// Assigned operator message identifier.
  final String messageId;

  /// Assigned operator entity identifier.
  final String entityId;

  /// Dispatch timestamp in Unix epoch seconds.
  final int dispatchedAtEpochSeconds;

  /// Whether DualReceiptUntilCutoff (pre-2027-01-11) applied.
  final bool dualReceiptPolicyApplied;
}

/// Multi-operator EDO & GIS EPD port (ADR-034).
abstract interface class EdoProviderPort {
  /// Preflights counterparty routing and roaming (`1 УПД/УКД == 1 envelope`).
  Future<Result<CounterpartyRoutingInfo>> checkCounterpartyRouting({
    required OrgId orgId,
    required EdoBoxId senderBoxId,
    required String counterpartyParticipantId,
  });

  /// Losslessly pulls new events using operator cursor (`V8` / SBIS 4-tuple).
  Future<Result<EdoEventBatch>> pullNewEvents({
    required OrgId orgId,
    required EdoBoxId boxId,
    required EdoSyncCursor cursor,
    int limit = 100,
  });

  /// Sends an outbound formalized seller/buyer title with idempotent ULID.
  Future<Result<EdoDispatchReceipt>> sendFormalizedEnvelope({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required OutboundEdoPackage package,
  });

  /// Sends a technological Universal Message (`us1999`, `us2007MchdHold`, `us2999Clarify`, `us3999Reject`).
  Future<Result<EdoDispatchReceipt>> sendUniversalMessage({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required EdoEnvelopeRef targetEnvelope,
    required UniversalMessageCode code,
    required String? reasonText,
  });
}
