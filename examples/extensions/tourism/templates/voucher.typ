#let input = json("/__data/request.json")
#set page(width: 14cm, height: 8cm, margin: 12mm)
#set text(size: 12pt)
#text(fill: rgb("#176458"), size: 20pt)[#input.title]
#line(length: 100%, stroke: rgb("#176458"))
= Путёвка
Туры · #input.destination

#strong[Стоимость в минимальных единицах] #input.minor #input.currency
