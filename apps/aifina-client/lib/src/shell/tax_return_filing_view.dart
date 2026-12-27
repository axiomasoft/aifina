/// Thin Flutter view for reviewing a prepared declaration, explicitly choosing
/// a certificate, granting consent, and signing without enqueueing (`J29a`).
///
/// Uses `aifina_ui` primitives only (zero Material/Cupertino imports).
/// Wide (`>= 1366 px`): preparation summary & certificate selector side-by-side.
/// Narrow (`< 1366 px`): detail panel with explicit visible «Назад» button and `Escape`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'tax_return_filing_controller.dart';
import 'tax_return_filing_models.dart';

class TaxReturnFilingView extends StatelessWidget {
  const TaxReturnFilingView({
    super.key,
    required this.controller,
    required this.authorityController,
    required this.isWide,
    required this.onPrepare,
    required this.onAuthorityChanged,
    required this.onSelectCert,
    required this.onToggleConsent,
    required this.onSign,
    required this.onBack,
    this.onReturnToForm,
    this.focusNode,
    this.submitSlot,
  });

  final TaxReturnFilingController controller;
  final TextEditingController authorityController;
  final bool isWide;
  final VoidCallback onPrepare;
  final ValueChanged<String> onAuthorityChanged;
  final ValueChanged<String> onSelectCert;
  final ValueChanged<bool> onToggleConsent;
  final VoidCallback onSign;
  final VoidCallback onBack;
  final VoidCallback? onReturnToForm;
  final FocusNode? focusNode;
  final Widget? submitSlot;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    return Focus(
      focusNode: focusNode,
      onKeyEvent: (_, event) {
        if (event is KeyDownEvent &&
            event.logicalKey == LogicalKeyboardKey.escape &&
            c.panelOpen) {
          onBack();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: AfCard(
        key: const ValueKey('tax_return_filing_panel'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  'Подписание декларации · Очередь: ${c.queueState.labelRu}',
                  key: const ValueKey('tax_return_filing_queue_state'),
                  softWrap: true,
                ),
                if (c.panelOpen)
                  AfButton(
                    key: const ValueKey('tax_return_filing_back_btn'),
                    onPressed: onBack,
                    child: const Text('Назад'),
                  ),
                AfButton(
                  key: const ValueKey('tax_return_prepare_btn'),
                  onPressed: c.status == TaxFilingStatus.loading ? null : onPrepare,
                  child: const Text('Подготовить к подписи'),
                ),
              ],
            ),
            if (c.errorMessage.isNotEmpty) _errorCard(c),
            if (c.notice.isNotEmpty)
              AfCard(
                key: const ValueKey('tax_return_filing_notice'),
                child: Text(c.notice, softWrap: true),
              ),
            if (c.prepareContext != null)
              isWide
                  ? Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 12,
                      children: [
                        Expanded(child: _summaryCard(c)),
                        Expanded(child: _signerCard(c)),
                      ],
                    )
                  : Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 8,
                      children: [_summaryCard(c), _signerCard(c)],
                    ),
            if (c.signedPayload != null) _signedCard(c.signedPayload!),
            if (submitSlot != null) submitSlot!,
          ],
        ),
      ),
    );
  }

  Widget _errorCard(TaxReturnFilingController c) => AfCard(
    key: const ValueKey('tax_return_filing_error'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          '${c.errorCode}: ${c.errorMessage}'
          '${c.supportRef.isNotEmpty ? ' (код обращения: ${c.supportRef})' : ''}',
          softWrap: true,
        ),
        if (c.status == TaxFilingStatus.noSigner)
          AfButton(
            key: const ValueKey('tax_return_no_signer_return_btn'),
            onPressed: onReturnToForm ?? onBack,
            child: const Text('Вернуться к этой же форме'),
          ),
      ],
    ),
  );

  Widget _summaryCard(TaxReturnFilingController c) {
    final prep = c.prepareContext!;
    final amt = c.displayAmount;
    final mandate = prep.mandate;
    return AfCard(
      key: const ValueKey('tax_return_prepare_summary'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Text(
            'Форма: ${prep.formKnd} v${prep.formVersion} · ID: ${prep.aggregateId}',
            softWrap: true,
          ),
          Text(
            'Статус: ${prep.status.wire}'
            '${prep.periodLabel.isNotEmpty ? ' · Период: ${prep.periodLabel}' : ''}'
            '${amt != null ? ' · Сумма: ${amt.display}' : ''}',
            softWrap: true,
          ),
          Text(
            'Отпечаток файла (SHA-256): ${prep.contentSha256}',
            key: const ValueKey('tax_return_prepare_sha'),
            softWrap: true,
          ),
          Text(
            'Дайджест к подписи (Стрибог-256): ${prep.digestToSign}',
            key: const ValueKey('tax_return_prepare_digest'),
            softWrap: true,
          ),
          Text(
            mandate == null
                ? 'Полномочие (МЧД): прямое подписание (без доверенности)'
                : 'МЧД: ${mandate.mchdGuid} (${mandate.formatVersion}) · '
                    '${mandate.revoked ? 'ОТОЗВАНА' : 'действует'} · ${mandate.holderLabel}',
            key: const ValueKey('tax_return_prepare_mandate'),
            softWrap: true,
          ),
          AfTextField(
            key: const ValueKey('tax_return_authority_input'),
            controller: authorityController,
            label: 'Код налогового органа (4 цифры)',
            onChanged: onAuthorityChanged,
          ),
        ],
      ),
    );
  }

  Widget _signerCard(TaxReturnFilingController c) => AfCard(
    key: const ValueKey('tax_return_signer_card'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        const Text('Выбор сертификата (явное действие, без автовыбора):', softWrap: true),
        if (c.certificates.isEmpty)
          const Text('Доступные сертификаты не найдены.', softWrap: true),
        for (final cert in c.certificates)
          AfButton(
            key: ValueKey('tax_return_cert_${cert.thumbprint}'),
            primary: c.selectedCertThumbprint == cert.thumbprint,
            onPressed: () => onSelectCert(cert.thumbprint),
            child: Text(
              '${c.selectedCertThumbprint == cert.thumbprint ? '✓ ' : ''}'
              '${cert.subjectLabel} · ${cert.issuerLabel} · до ${cert.validUntil}'
              '${cert.revoked ? ' (ОТОЗВАН)' : ''}',
            ),
          ),
        AfButton(
          key: const ValueKey('tax_return_consent_toggle'),
          primary: c.consentConfirmed,
          onPressed: () => onToggleConsent(!c.consentConfirmed),
          child: Text(
            c.consentConfirmed
                ? '✓ Согласие на состав и адресата ${c.authorityCode} подтверждено'
                : 'Подтвердить состав, версию и адресата',
          ),
        ),
        AfButton(
          key: const ValueKey('tax_return_sign_btn'),
          primary: true,
          onPressed: c.canSign ? onSign : null,
          child: const Text('Подписать без постановки в очередь'),
        ),
      ],
    ),
  );

  Widget _signedCard(TaxReturnSignedPayload signed) => AfCard(
    key: const ValueKey('tax_return_signed_banner'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        Text(
          'Подписан только файл ${signed.returnId} · получатель ${signed.authorityCode} · '
          'сертификат ${signed.certLabel}',
          softWrap: true,
        ),
        Text(
          'Отпечаток: ${signed.contentSha256} · Очередь: пуста (NOT_QUEUED)',
          softWrap: true,
        ),
      ],
    ),
  );
}
