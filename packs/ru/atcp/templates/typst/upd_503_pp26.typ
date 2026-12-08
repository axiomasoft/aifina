= Универсальный передаточный документ
#include "lines.typ"
#if sys.inputs.show_advances [5б. Авансовые счета-фактуры: #sys.inputs.document.advance_invoices.map(a => a.invoice_number + " от " + a.invoice_date).join(", ")]
