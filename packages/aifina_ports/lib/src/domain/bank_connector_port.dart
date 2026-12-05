import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

import 'package:aifina_ports/src/domain/human_actor_proof.dart';

/// Bank connection identifier.
extension type const BankConnectionId(Ulid value) {}

/// Settlement status of a bank statement transaction.
enum BankStatementEntryStatus {
  /// Intraday unconfirmed hold.
  pendingHold,

  /// Settled / posted operational day entry.
  postedSettled,
}

/// Single bank statement line for 5-level `StatementDedup` (L0..L4).
@immutable
final class RawBankStatementEntry {
  /// Creates a raw bank statement entry.
  const RawBankStatementEntry({
    required this.externalEntryId,
    required this.status,
    required this.bookingDate,
    required this.amountRub,
    required this.isCredit,
    required this.counterpartyName,
    required this.counterpartyInn,
    required this.purpose,
    required this.occurrenceSeq,
  });

  /// Bank-assigned entry/document ID.
  final String externalEntryId;

  /// Intraday hold vs posted settled.
  final BankStatementEntryStatus status;

  /// Booking date.
  final BusinessDate bookingDate;

  /// Unsigned magnitude in minor units (RUB).
  final Money amountRub;

  /// True for incoming credit, false for outgoing debit.
  final bool isCredit;

  /// Counterparty name.
  final String counterpartyName;

  /// Counterparty INN.
  final String counterpartyInn;

  /// Payment purpose text.
  final String purpose;

  /// Per-page deterministic occurrence sequence.
  final int occurrenceSeq;
}

/// Batch of raw bank statement entries.
@immutable
final class RawBankStatementBatch {
  /// Creates a raw bank statement batch.
  const RawBankStatementBatch({
    required this.account20,
    required this.period,
    required this.entries,
  });

  /// 20-digit bank account number.
  final String account20;

  /// Statement period.
  final DateRange period;

  /// Statement entries.
  final List<RawBankStatementEntry> entries;
}

/// Single acquiring or SBP slip for two-stage account 57.03 reconciliation.
@immutable
final class AcquiringSlip {
  /// Creates an acquiring slip.
  const AcquiringSlip({
    required this.slipId,
    required this.grossAmountRub,
    required this.feeAmountRub,
    required this.vatRateNano,
    required this.isSbp,
  });

  /// Slip identifier.
  final String slipId;

  /// Gross transaction amount.
  final Money grossAmountRub;

  /// Acquiring commission fee.
  final Money feeAmountRub;

  /// VAT rate scaled by `10^9` (e.g. `220_000_000` for 22%, `0` for SBP).
  final int vatRateNano;

  /// True for SBP (exempt under art. 149 NK RF).
  final bool isSbp;
}

/// Registry of acquiring slips for a settlement date.
@immutable
final class AcquiringSlipRegistry {
  /// Creates an acquiring slip registry.
  const AcquiringSlipRegistry({
    required this.settlementDate,
    required this.slips,
  });

  /// Settlement date.
  final BusinessDate settlementDate;

  /// Slips in this settlement registry.
  final List<AcquiringSlip> slips;
}

/// Validated 58n payment order draft (never signed or auto-executed).
@immutable
final class ValidatedPaymentOrder58n {
  /// Creates a validated 58n payment order draft.
  const ValidatedPaymentOrder58n({
    required this.orderId,
    required this.documentNumber,
    required this.documentDate,
    required this.payerAccount20,
    required this.payeeAccount20,
    required this.payeeBik9,
    required this.payeeInn,
    required this.payeeName,
    required this.amountRub,
    required this.vatCode,
    required this.purpose,
    required this.priority58n,
  });

  /// Internal order ULID.
  final Ulid orderId;

  /// Payment order number.
  final String documentNumber;

  /// Payment order date.
  final BusinessDate documentDate;

  /// Payer 20-digit account.
  final String payerAccount20;

  /// Payee 20-digit account.
  final String payeeAccount20;

  /// Payee 9-digit BIK.
  final String payeeBik9;

  /// Payee INN.
  final String payeeInn;

  /// Payee name.
  final String payeeName;

  /// Exact payment amount.
  final Money amountRub;

  /// VAT code/rate marker.
  final String vatCode;

  /// Payment purpose.
  final String purpose;

  /// Payment priority (`1`..`5` per Civil Code art. 855).
  final int priority58n;
}

/// Receipt returned after uploading an unsigned payment order draft (`for-sign`).
@immutable
final class BankDraftUploadReceipt {
  /// Creates a bank draft upload receipt.
  const BankDraftUploadReceipt({
    required this.bankDraftId,
    required this.bankStatus,
    required this.uploadedAtEpochSeconds,
  });

  /// Bank-side draft identifier.
  final String bankDraftId;

  /// Strictly `for-sign` or `CREATED`.
  final String bankStatus;

  /// Upload timestamp in Unix epoch seconds.
  final int uploadedAtEpochSeconds;
}

/// Dynamic SBP QR ticket registered with NSPK.
@immutable
final class SbpDynamicQrTicket {
  /// Creates an SBP dynamic QR ticket.
  const SbpDynamicQrTicket({
    required this.qrId,
    required this.payloadUrl,
    required this.exactAmountRub,
    required this.expiresAtEpochSeconds,
  });

  /// NSPK QR identifier.
  final String qrId;

  /// QR payload URL (`https://qr.nspk.ru/...`).
  final String payloadUrl;

  /// Exact amount in RUB minor units.
  final Money exactAmountRub;

  /// Expiration timestamp in Unix epoch seconds.
  final int expiresAtEpochSeconds;
}

/// Bank connector port for Top-6 RF banks OpenAPI + CBR FAPI (ADR-038, ADR-040).
///
/// Enforces Money Execution Ban: zero auto-debit or signing methods exist.
abstract interface class BankConnectorPort {
  /// Fetches intraday (`PENDING_HOLD`) and settled (`POSTED_SETTLED`) statement lines.
  Future<Result<RawBankStatementBatch>> fetchStatement({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required String account20,
    required DateRange period,
  });

  /// Fetches acquiring and SBP slip registry for 57.03 reconciliation.
  Future<Result<AcquiringSlipRegistry>> fetchAcquiringRegistry({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required BusinessDate settlementDate,
  });

  /// Uploads an unsigned payment order draft strictly in `for-sign` / `CREATED` status.
  /// Requires `HumanActorProof` (`ai_forbidden = true`).
  Future<Result<BankDraftUploadReceipt>> pushPaymentOrderDraft({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required HumanActorProof humanProof,
    required ValidatedPaymentOrder58n order,
  });

  /// Registers a dynamic B2B / B2C SBP QR code in NSPK.
  Future<Result<SbpDynamicQrTicket>> createSbpDynamicQr({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required Money exactAmountRub,
    required String paymentPurpose,
    required Duration ttl,
  });
}
