#let order = json("/__data/request.json")
#set document(title: "Order confirmation")
#set text(font: "Liberation Sans")
#set text(size: 10pt)
= Order confirmation
#order.id #h(1fr) #order.economicDate
#parbreak()
Contract stage #order.stageId
#table(
  columns: (1fr, auto),
  table.header([*Item*], [*Quantity*]),
  ..order.lines.map(line => {
    let digits = "00000000000" + line.quantity
    let pivot = digits.len() - 11
    (line.itemId, str(int(digits.slice(0, pivot))) + "." + digits.slice(pivot))
  }).flatten()
)
