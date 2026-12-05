import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

import 'package:aifina_ports/src/domain/human_actor_proof.dart';

/// Supported RF statutory tax/reporting agencies.
enum TaxAgency {
  /// Federal Tax Service (ФНС).
  fns,

  /// Social Fund of Russia (СФР).
  sfr,

  /// Federal State Statistics Service (Росстат).
  rosstat,
}

/// MCHD attachment accompanying a TKS submission.
@immutable
final class MchdAttachment {
  /// Creates an MCHD attachment.
  const MchdAttachment({
    required this.mchdGuid,
    required this.formatVersion,
    required this.xmlBytes,
    required this.signatureBytes,
  });

  /// MCHD UUID/GUID.
  final String mchdGuid;

  /// Format version (`FNS_5_03`, `EMCHD_1_003`, `SFR_2_0`).
  final String formatVersion;

  /// Raw MCHD XML bytes.
  final Uint8List xmlBytes;

  /// Detached signature bytes.
  final Uint8List signatureBytes;
}

/// Prepared TKS v7.3 transport container and digest for client-side QES signing.
@immutable
final class PreparedTksSubmission {
  /// Creates a prepared TKS submission.
  const PreparedTksSubmission({
    required this.submissionId,
    required this.transportContainerBytes,
    required this.digestToSignBytes,
    required this.digestAlgorithmOid,
  });

  /// Submission identifier.
  final Ulid submissionId;

  /// Transport container bytes (TKS v7.3).
  final Uint8List transportContainerBytes;

  /// Exact payload/digest bytes to be signed by the client's QES key.
  final Uint8List digestToSignBytes;

  /// GOST R 34.11-2012 digest OID.
  final String digestAlgorithmOid;
}

/// Receipt from operator after submitting a signed TKS container.
@immutable
final class TksPdoReceipt {
  /// Creates a TKS PDO receipt.
  const TksPdoReceipt({
    required this.submissionId,
    required this.operatorName,
    required this.docflowId,
    required this.acceptedAtEpochSeconds,
  });

  /// Submission identifier.
  final Ulid submissionId;

  /// Operator name (`Astral.Platform` or `Kontur.Extern`).
  final String operatorName;

  /// Assigned TKS docflow identifier.
  final String docflowId;

  /// Timestamp in Unix epoch seconds.
  final int acceptedAtEpochSeconds;
}

/// State of `tks_docflow` state machine.
enum TksDocflowState {
  /// Queued locally.
  queued,

  /// Sent to TKS operator.
  sent,

  /// Delivered by operator.
  deliveredOperator,

  /// Received by FNS/SFR.
  receivedFns,

  /// Accepted.
  accepted,

  /// Rejected.
  rejected,

  /// Clarification requested.
  clarificationRequested,
}

/// Single docflow or incoming demand update.
@immutable
final class TksDocflowItem {
  /// Creates a TKS docflow item.
  const TksDocflowItem({
    required this.docflowId,
    required this.state,
    required this.isDemandKnd1165050,
    required this.responseDeadlineBusinessDays,
    required this.art76BlockRisk,
    required this.updatedAtEpochSeconds,
  });

  /// Docflow identifier.
  final String docflowId;

  /// Current docflow state.
  final TksDocflowState state;

  /// True for incoming demand КНД 1165050.
  final bool isDemandKnd1165050;

  /// Statutory deadline in business days (6, 5, or 10).
  final int responseDeadlineBusinessDays;

  /// True when 6-business-day receipt timer triggers `ART76_BLOCK_RISK`.
  final bool art76BlockRisk;

  /// Update timestamp in Unix epoch seconds.
  final int updatedAtEpochSeconds;
}

/// Delta returned by `pollDocflowAndDemands`.
@immutable
final class TksDocflowDelta {
  /// Creates a TKS docflow delta.
  const TksDocflowDelta({
    required this.items,
    required this.nextCursorToken,
  });

  /// Updated docflow and demand items.
  final List<TksDocflowItem> items;

  /// Next cursor token.
  final String nextCursorToken;
}

/// Response XML from ENS ION reconciliation (КНД 1166101 -> 1160082 / 1120502).
@immutable
final class EnsIonResponseXml {
  /// Creates an ENS ION response.
  const EnsIonResponseXml({
    required this.asOfDate,
    required this.balanceCertificate1160082Xml,
    required this.paymentAllocation1120502Xml,
  });

  /// Reconciliation date.
  final BusinessDate asOfDate;

  /// XML Справка о сальдо ЕНС (КНД 1160082).
  final Uint8List balanceCertificate1160082Xml;

  /// XML Справка о принадлежности ЕНП (КНД 1120502).
  final Uint8List paymentAllocation1120502Xml;
}

/// Port for TKS reporting submission and ENS reconciliation (ADR-031, ADR-032).
abstract interface class TaxSubmissionPort {
  /// Prepares TKS v7.3 transport container and digest for client-side QES.
  Future<Result<PreparedTksSubmission>> prepareTransportContainer({
    required OrgId orgId,
    required TaxAgency agency,
    required String formKnd,
    required Uint8List validatedXmlWin1251,
    required MchdAttachment? mchd,
  });

  /// Submits a client-signed container (`ai_forbidden = true`, requires `HumanActorProof`).
  Future<Result<TksPdoReceipt>> submitSignedContainer({
    required OrgId orgId,
    required Ulid submissionId,
    required HumanActorProof humanProof,
    required Uint8List clientDetachedCadesBes,
  });

  /// Polls `tks_docflow` state machine and incoming КНД 1165050 demands.
  Future<Result<TksDocflowDelta>> pollDocflowAndDemands({
    required OrgId orgId,
    required String cursorToken,
  });

  /// Requests ENS ION reconciliation (КНД 1166101 v5.07).
  Future<Result<EnsIonResponseXml>> requestEnsIonReconciliation({
    required OrgId orgId,
    required BusinessDate asOfDate,
    required Uint8List signedIonRequestXml,
  });
}
