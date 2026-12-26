/// Explicitly unsaved local receipt draft form shown only when the chief
/// accountant queue is confirmed empty (`0` network writes).
library;

import 'package:aifina_ui/aifina_ui.dart';

import 'queue_helpers.dart';

class UnsavedReceiptForm extends StatelessWidget {
  const UnsavedReceiptForm({
    super.key,
    required this.draft,
    required this.numberController,
    required this.dateController,
    required this.counterpartyController,
    required this.sumController,
    required this.noteController,
    this.orgId = '',
    required this.orgTitle,
    required this.period,
    required this.onChanged,
    required this.onClose,
    required this.onReset,
    this.onOpenSupplierPicker,
    this.hasPendingSupplier = false,
    this.supplierDisabledReason,
  });

  final UnsavedReceiptDraft draft;
  final TextEditingController numberController;
  final TextEditingController dateController;
  final TextEditingController counterpartyController;
  final TextEditingController sumController;
  final TextEditingController noteController;
  final String orgId;
  final String orgTitle;
  final String period;
  final ValueChanged<UnsavedReceiptDraft> onChanged;
  final VoidCallback onClose;
  final VoidCallback onReset;
  final VoidCallback? onOpenSupplierPicker;
  final bool hasPendingSupplier;
  final String? supplierDisabledReason;

  @override
  Widget build(BuildContext context) {
    return AfCard(
      key: const ValueKey('chief_unsaved_receipt_form'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const Text('Новое поступление', softWrap: true),
              const AfBadge('Не сохранено', key: ValueKey('chief_unsaved_badge'), role: 'tax.urgent'),
              if (orgTitle.isNotEmpty || orgId.isNotEmpty)
                Text(
                  'Компания · ${orgTitle.isNotEmpty ? orgTitle : orgId}',
                  key: const ValueKey('chief_unsaved_org'),
                  softWrap: true,
                ),
              if (period.isNotEmpty) Text('Период · $period', softWrap: true),
            ],
          ),
          const Text(
            'Черновик хранится только локально и не отправлен на сервер.',
            key: ValueKey('chief_unsaved_hint'),
            softWrap: true,
          ),
          AfTextField(
            key: const ValueKey('chief_unsaved_number'),
            controller: numberController,
            label: 'Номер документа',
            onChanged: (v) => onChanged(draft.copyWith(number: v)),
          ),
          AfTextField(
            key: const ValueKey('chief_unsaved_date'),
            controller: dateController,
            label: 'Дата документа',
            onChanged: (v) => onChanged(draft.copyWith(date: v)),
          ),
          AfTextField(
            key: const ValueKey('chief_unsaved_counterparty'),
            controller: counterpartyController,
            label: 'Контрагент',
            onChanged: (v) => onChanged(draft.copyWith(counterparty: v, partyId: '')),
          ),
          if (draft.partyId.isNotEmpty || onOpenSupplierPicker != null || (supplierDisabledReason?.isNotEmpty ?? false))
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    if (draft.partyId.isNotEmpty)
                      AfBadge(
                        'Выбран · ${draft.partyId}',
                        key: const ValueKey('chief_unsaved_party_id'),
                        role: 'ink',
                      ),
                    if (onOpenSupplierPicker != null || (supplierDisabledReason?.isNotEmpty ?? false))
                      AfButton(
                        key: const ValueKey('chief_pick_supplier_btn'),
                        onPressed: (supplierDisabledReason?.isNotEmpty ?? false)
                            ? null
                            : onOpenSupplierPicker,
                        child: Text(
                          hasPendingSupplier
                              ? 'Возобновить подбор поставщика'
                              : 'Подобрать поставщика',
                        ),
                      ),
                  ],
                ),
                if (supplierDisabledReason != null && supplierDisabledReason!.isNotEmpty)
                  Text(
                    supplierDisabledReason!,
                    key: const ValueKey('chief_supplier_unavailable_note'),
                    softWrap: true,
                  ),
              ],
            ),
          AfTextField(
            key: const ValueKey('chief_unsaved_sum'),
            controller: sumController,
            label: 'Сумма (строкой)',
            onChanged: (v) => onChanged(draft.copyWith(sumText: v)),
          ),
          AfTextField(
            key: const ValueKey('chief_unsaved_note'),
            controller: noteController,
            label: 'Примечание',
            onChanged: (v) => onChanged(draft.copyWith(note: v)),
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('chief_unsaved_close_btn'),
                onPressed: onClose,
                child: const Text('Скрыть форму'),
              ),
              AfButton(
                key: const ValueKey('chief_unsaved_reset_btn'),
                onPressed: draft.hasContent ? onReset : null,
                child: const Text('Очистить черновик'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
