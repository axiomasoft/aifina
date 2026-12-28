/// Thin UI banner for network seat lease status, recovery, and single confirmation.
///
/// Never displays `leaseToken`, slot keys, or other users' session secrets.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/seat_lease.dart';

/// Formats a user-facing Russian status message matching Web `DetailSplitDocWorkbench.tsx`.
String formatSeatBannerMessage(SeatSnapshot snap) {
  final String code = snap.errorCode.isNotEmpty ? ' (${snap.errorCode})' : '';
  final String expiry = snap.earliestExpirySecs != null
      ? ' Освобождение ожидается около ${formatSeatExpiry(snap.earliestExpirySecs)}.'
      : '';
  switch (snap.status) {
    case SeatLeaseStatus.exhausted:
      final String count = snap.occupiedCount > 0 ? ' (занято: ${snap.occupiedCount})' : '';
      return 'Все рабочие места заняты$count$code.$expiry '
          'Отправка остановлена, локальный черновик сохранён.';
    case SeatLeaseStatus.contested:
      return 'Слишком частые попытки перехвата места$code. '
          'Повторите позже. Чтение остаётся доступным.';
    case SeatLeaseStatus.revoked:
      if (snap.errorCode == 'SEAT_LEASE_EXPIRED') {
        return 'Срок аренды рабочего места истёк$code. '
            'Отправка остановлена, локальный черновик сохранён.';
      }
      return 'Аренда рабочего места отозвана или истекла$code. '
          'Отправка остановлена, локальный черновик сохранён.';
    case SeatLeaseStatus.error:
      if (snap.acquireUnknown) {
        final String activeInfo = snap.activeCheckedBeforeRetry
            ? ' Активные места сверены (занято: ${snap.occupiedCount}).'
            : ' Перед повтором будут проверены активные места.';
        return 'Исход выдачи рабочего места неизвестен$code.$activeInfo$expiry '
            'Отправка остановлена, локальный черновик сохранён.';
      }
      if (snap.expiresAtSecs != null) {
        return 'Не удалось продлить аренду рабочего места$code. '
            'Текущий срок до ${formatSeatExpiry(snap.expiresAtSecs)}. '
            'Отправка остановлена до продления, локальный черновик сохранён.';
      }
      return 'Не удалось подтвердить аренду рабочего места$code. '
          'Отправка остановлена, локальный черновик сохранён.';
    case SeatLeaseStatus.acquiring:
      return 'Проверяем и запрашиваем рабочее место...';
    case SeatLeaseStatus.idle:
    case SeatLeaseStatus.active:
      return '';
  }
}

/// Renders seat lease errors, recovery action, and explicit one-time confirmation control.
class SeatLeaseBanner extends StatelessWidget {
  const SeatLeaseBanner({
    super.key,
    required this.snapshot,
    required this.busy,
    required this.recoveryLock,
    required this.needsConfirm,
    required this.canConfirmPost,
    required this.notice,
    required this.onRecover,
    required this.onConfirmPost,
  });

  final SeatSnapshot snapshot;
  final bool busy;
  final bool recoveryLock;
  final bool needsConfirm;
  final bool canConfirmPost;
  final String notice;
  final VoidCallback onRecover;
  final VoidCallback onConfirmPost;

  @override
  Widget build(BuildContext context) {
    final bool blocked = isSeatBlockedStatus(snapshot.status);
    final String statusText = formatSeatBannerMessage(snapshot);
    final bool showRecover = blocked || recoveryLock;
    final bool showConfirm = needsConfirm && !blocked && !recoveryLock && canConfirmPost;
    final String requestRef = snapshot.requestId.trim();
    return AfCard(
      key: const ValueKey('seat_lease_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          if (statusText.isNotEmpty) Text(statusText, softWrap: true),
          if (notice.isNotEmpty) Text(notice, softWrap: true),
          if (requestRef.isNotEmpty) Text('Код обращения · $requestRef', softWrap: true),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (showRecover)
                AfButton(
                  key: const ValueKey('seat_recover_btn'),
                  onPressed: busy ? null : onRecover,
                  child: const Text('Проверить снова и восстановить место'),
                ),
              if (showConfirm)
                AfButton(
                  key: const ValueKey('seat_confirm_post_btn'),
                  onPressed: busy ? null : onConfirmPost,
                  child: const Text('Подтвердить проведение'),
                ),
            ],
          ),
        ],
      ),
    );
  }
}
