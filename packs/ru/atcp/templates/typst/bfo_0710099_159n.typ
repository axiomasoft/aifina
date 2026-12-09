#set text(font: "Liberation Sans", lang: "ru")
= Бухгалтерская отчётность
#sys.inputs.name, #sys.inputs.year г. (тыс. руб.)
#table(columns: 4, table.header([Строка], [Отчётный год], [Предыдущий год], [Два года назад]),
  ..sys.inputs.lines.pairs().map(((code, amounts)) => (code, ..amounts)).flatten())
