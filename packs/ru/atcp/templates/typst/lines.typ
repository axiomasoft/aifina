#set text(font: "Liberation Sans", lang: "ru")
#let doc = sys.inputs.document
#let h = doc.header
#let fixed(raw, scale, trim: false) = {
  let sign = if raw.starts-with("-") { "−" } else { "" }
  let digits = raw.trim("-", at: start)
  let padded = "0" * calc.max(0, scale + 1 - digits.len()) + digits
  let split = padded.len() - scale
  let fraction = padded.slice(split)
  if trim { fraction = fraction.trim("0", at: end) }
  sign + padded.slice(0, split) + if fraction == "" { "" } else { "," + fraction }
}
#let money(m) = fixed(m.minor, h.minor_exponent)
Документ #h.id от #h.doc_signed_on \
Дата операции: #h.economic_date
#table(columns: 6,
  table.header([Строка], [Количество], [Цена], [Без налога], [Налог], [Всего]),
  ..doc.lines.enumerate().map(((i, l)) => (
    str(i + 1), fixed(l.qty_scaled_11, 11, trim: true),
    fixed(l.price_scaled_11, 11, trim: true),
    money(l.totals.net), money(l.totals.vat), money(l.totals.gross)
  )).flatten())
Итого #h.totals.gross.currency: #money(h.totals.gross), в том числе налог #money(h.totals.vat).
