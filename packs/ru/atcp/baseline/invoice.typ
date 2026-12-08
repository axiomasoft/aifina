#let invoice(number, date, lines) = [
  = Счёт-фактура № #number от #date
  #table(columns: 3, [Наименование], [Стоимость], [НДС], ..lines.flatten())
]
