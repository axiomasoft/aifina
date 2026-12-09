#set page(paper: "a4", margin: 18mm)
#set text(font: "Liberation Sans", lang: "ru")
#let d = json(bytes(sys.inputs.at("payload_json")))
= Досье проверки контрагента
Организация: #d.org \
Контрагент: #d.party \
Дата проверки: #d.date \
Результат: #d.disposition (#d.score / 100) \
SHA-256 подписанного манифеста: #d.digest
