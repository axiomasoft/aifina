/// Thin Flutter view for «Электронные документы → Подписать» (B62a).
///
/// Built strictly with `package:aifina_ui/aifina_ui.dart` (0 Material/Cupertino,
/// 0 `double`/`num` for money, 0 business logic). State lives in [UkepSigningController]
/// outside this widget tree so resize (`1366 <-> narrow`), panel close/reopen, and route
/// switches preserve `pendingAttempt`, `selectedCertThumbprint`, and focus return.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'ukep_signing_controller.dart';

class UkepSigningView extends StatelessWidget {
  const UkepSigningView({
    super.key,
    required this.controller,
    required this.isWide,
    required this.rowFocusNodes,
    required this.onReload,
    required this.onSelectEnvelope,
    required this.onSelectCert,
    required this.onSign,
    required this.onRecoverReceipt,
    required this.onOpenDraft,
    required this.onOpenArtifact,
    required this.onBackToList,
  });

  final UkepSigningController controller;
  final bool isWide;
  final Map<String, FocusNode> rowFocusNodes;
  final VoidCallback onReload;
  final ValueChanged<String> onSelectEnvelope;
  final ValueChanged<String> onSelectCert;
  final VoidCallback onSign;
  final VoidCallback onRecoverReceipt;
  final VoidCallback onOpenDraft;
  final ValueChanged<UkepArtifactOpenMode> onOpenArtifact;
  final VoidCallback onBackToList;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final showSplit = isWide;
    final showList = showSplit || !c.narrowShowingDetail;
    final showDetail = showSplit || c.narrowShowingDetail;

    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.escape): () {
          if (!isWide && c.narrowShowingDetail) onBackToList();
        },
        const SingleActivator(LogicalKeyboardKey.arrowDown): () => _moveSelection(1),
        const SingleActivator(LogicalKeyboardKey.arrowUp): () => _moveSelection(-1),
      },
      child: Focus(
        debugLabel: 'ukep_signing_root',
        child: Column(
          key: const ValueKey('ukep_signing_root'),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(c),
            if (!c.compatibility.readAllowed) ...[
              const SizedBox(height: 8),
              AfCard(
                key: const ValueKey('ukep_incompatible_banner'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Несовместимая версия клиента', role: 'tax.urgent'),
                    const SizedBox(height: 6),
                    Text(c.compatibility.actionPrompt ?? 'Откройте поддерживаемый вход v1.', softWrap: true),
                  ],
                ),
              ),
            ] else ...[
              if (!c.compatibility.writeAllowed) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('ukep_readonly_compat_banner'),
                  child: Text(
                    c.compatibility.actionPrompt ?? 'Чтение квитанции разрешено; подписание отключено.',
                    softWrap: true,
                  ),
                ),
              ],
              if (!c.allowUkepSigning) ...[
                const SizedBox(height: 8),
                const AfCard(
                  key: ValueKey('ukep_rollback_banner'),
                  child: Text(
                    'Неподдерживаемая подпись скрыта (режим возврата). Путь к квитанции сохранён.',
                    softWrap: true,
                  ),
                ),
              ],
              if (c.hasPendingRecovery) ...[
                const SizedBox(height: 8),
                _pendingRecoveryBanner(c),
              ],
              if (c.errorMessage.isNotEmpty && !c.hasPendingRecovery) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('ukep_error_banner'),
                  child: Text(c.errorMessage, softWrap: true),
                ),
              ],
              if (c.lastNotice.isNotEmpty) ...[
                const SizedBox(height: 8),
                AfCard(
                  key: const ValueKey('ukep_notice_banner'),
                  child: Text(c.lastNotice, softWrap: true),
                ),
              ],
              const SizedBox(height: 10),
              if (showSplit)
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(width: 320, child: _listPane(c)),
                    const SizedBox(width: 12),
                    Expanded(child: _detailPane(c)),
                  ],
                )
              else ...[
                if (showList) _listPane(c),
                if (showDetail) _detailPane(c),
              ],
            ],
          ],
        ),
      ),
    );
  }

  void _moveSelection(int delta) {
    final c = controller;
    if (c.envelopes.isEmpty) return;
    final idx = c.envelopes.indexWhere((e) => e.envelopeId == c.selectedEnvelopeId);
    final next = (idx < 0 ? 0 : idx + delta).clamp(0, c.envelopes.length - 1);
    final item = c.envelopes[next];
    onSelectEnvelope(item.envelopeId);
    rowFocusNodes[item.envelopeId]?.requestFocus();
  }

  Widget _header(UkepSigningController c) {
    return AfCard(
      key: const ValueKey('ukep_header_card'),
      child: Wrap(
        spacing: 8,
        runSpacing: 6,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          const Text('Электронные документы → Подписать', softWrap: true),
          AfBadge(
            c.signatureStatus.labelRu,
            key: const ValueKey('ukep_signature_status_badge'),
            role: c.isSignatureConfirmed ? 'accounting.debit' : 'tax.urgent',
          ),
          AfBadge(
            c.deliveryStatus.labelRu,
            key: const ValueKey('ukep_delivery_status_badge'),
          ),
          AfButton(
            key: const ValueKey('ukep_reload_btn'),
            onPressed: c.busy ? null : onReload,
            child: const Text('Обновить'),
          ),
        ],
      ),
    );
  }

  Widget _pendingRecoveryBanner(UkepSigningController c) {
    final pending = c.pendingAttempt!;
    return AfCard(
      key: const ValueKey('ukep_pending_recovery_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const AfBadge('Ожидается проверка квитанции', role: 'tax.urgent'),
          const SizedBox(height: 6),
          Text(
            'Ключ попытки: ${pending.attemptKey} · Последняя версия: ${pending.lastConfirmedVersion}',
            softWrap: true,
          ),
          const SizedBox(height: 6),
          AfButton(
            key: const ValueKey('ukep_recover_receipt_btn'),
            onPressed: c.busy ? null : onRecoverReceipt,
            child: const Text('Проверить квитанцию'),
          ),
        ],
      ),
    );
  }

  Widget _listPane(UkepSigningController c) {
    return AfCard(
      key: const ValueKey('ukep_list_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('Документы на подпись', softWrap: true),
          const SizedBox(height: 8),
          if (c.envelopes.isEmpty)
            const Text('Документы не найдены.', softWrap: true)
          else
            for (final env in c.envelopes)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: AfButton(
                  key: ValueKey('ukep_env_row_${env.envelopeId}'),
                  focusNode: rowFocusNodes[env.envelopeId],
                  primary: env.envelopeId == c.selectedEnvelopeId,
                  onPressed: () => onSelectEnvelope(env.envelopeId),
                  child: Text('${env.documentTitle} · ${env.amount.formatDisplay()}', softWrap: true),
                ),
              ),
        ],
      ),
    );
  }

  Widget _detailPane(UkepSigningController c) {
    final ctx = c.activeContext;
    return AfCard(
      key: const ValueKey('ukep_detail_pane'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (!isWide) ...[
            AfButton(
              key: const ValueKey('ukep_back_btn'),
              onPressed: onBackToList,
              child: const Text('Назад к списку'),
            ),
            const SizedBox(height: 8),
          ],
          if (ctx == null)
            const Text('Выберите документ, чтобы проверить реквизиты и сертификат.', softWrap: true)
          else ...[
            Text('Титул: ${ctx.documentTitle} (${ctx.documentRevision})', key: const ValueKey('ukep_ctx_title'), softWrap: true),
            Text('Организация: ${ctx.orgTitle} (${ctx.orgId})', softWrap: true),
            Text('Адресат: ${ctx.recipient}', softWrap: true),
            Text('Сумма: ${ctx.amount.formatDisplay()}', softWrap: true),
            Text('Подписант: ${ctx.signerLabel}', softWrap: true),
            Text('Полномочие (МЧД): ${ctx.mandateId} v${ctx.mandateVersion} · Права: ${ctx.permissionVersion}', softWrap: true),
            const SizedBox(height: 8),
            if (c.status == UkepSignViewStatus.noSignerDevice) ...[
              AfCard(
                key: const ValueKey('ukep_no_device_card'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Text('Средство подписи недоступно. Черновик сохранён.', softWrap: true),
                    const SizedBox(height: 6),
                    AfButton(
                      key: const ValueKey('ukep_open_draft_btn'),
                      onPressed: onOpenDraft,
                      child: const Text('Открыть сохранённый черновик'),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 8),
            ],
            if (c.canShowSignAction && c.certificates.isNotEmpty) ...[
              const Text('Выберите сертификат (автовыбор отключён):', softWrap: true),
              const SizedBox(height: 6),
              for (final cert in c.certificates)
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: AfButton(
                    key: ValueKey('ukep_cert_${cert.thumbprint}'),
                    primary: c.selectedCertThumbprint == cert.thumbprint,
                    onPressed: () => onSelectCert(cert.thumbprint),
                    child: Text('${cert.subjectLabel} · до ${cert.validUntil}', softWrap: true),
                  ),
                ),
              const SizedBox(height: 6),
              AfButton(
                key: const ValueKey('ukep_sign_submit_btn'),
                primary: true,
                onPressed: c.busy || c.selectedCertThumbprint.isEmpty ? null : onSign,
                child: const Text('Подписать выбранным сертификатом'),
              ),
              const SizedBox(height: 10),
            ],
            if (c.confirmedReceipt != null) ...[
              AfCard(
                key: const ValueKey('ukep_receipt_card'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const AfBadge('Подтверждённая квитанция', role: 'accounting.debit'),
                    Text('Сертификат: ${c.confirmedReceipt!.certThumbprint}', softWrap: true),
                    Text('Статус подписи: ${c.confirmedReceipt!.signatureStatus}', softWrap: true),
                    Text('Эффектов: ${c.confirmedReceipt!.effects}', softWrap: true),
                    Text('Статус доставки (отдельно): ${c.confirmedReceipt!.deliveryStatus.labelRu}', softWrap: true),
                  ],
                ),
              ),
              const SizedBox(height: 8),
            ],
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                AfButton(
                  key: const ValueKey('ukep_open_signed_original_btn'),
                  onPressed: () => onOpenArtifact(UkepArtifactOpenMode.signedOriginal),
                  child: const Text('Открыть подписанный оригинал'),
                ),
                AfButton(
                  key: const ValueKey('ukep_open_printed_view_btn'),
                  onPressed: () => onOpenArtifact(UkepArtifactOpenMode.printedView),
                  child: const Text('Открыть печатное представление'),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}
