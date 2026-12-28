"""One-shot raster/Docling adapter, launched only inside the isolated model process."""
import base64
import io
import json
import sys
from decimal import Decimal
sys.path.append("/opt/docling")
from PIL import Image


class QuotaExceeded(Exception):
    pass


def decode(raw, mime, budget, page_limit, span_limit):
    import cv2
    import numpy as np

    pages = []
    qr = None

    def append(image, spans):
        nonlocal budget, qr
        required = image.width * image.height * 3
        if required > budget:
            raise QuotaExceeded("raster quota exceeded")
        budget -= required
        rgb = image.convert("RGB")
        if qr is None and not spans:
            value, _, _ = cv2.QRCodeDetector().detectAndDecode(np.asarray(rgb))
            qr = value or None
        pages.append(dict(width=rgb.width, height=rgb.height,
                          rgb=base64.b64encode(rgb.tobytes()).decode("ascii"), spans=spans))

    if mime == "application/pdf":
        import pymupdf
        with pymupdf.open(stream=raw, filetype="pdf") as doc:
            if len(doc) > page_limit:
                raise QuotaExceeded("page quota exceeded")
            for page in doc:
                if round(page.rect.width + 1) * round(page.rect.height + 1) * 3 > budget:
                    raise QuotaExceeded("page quota exceeded")
                pix = page.get_pixmap(colorspace=pymupdf.csRGB, alpha=False)
                spans = []
                for item in page.get_texttrace():
                    color = item["color"]
                    white = color == 1 or color in ((1,), (1, 1, 1))
                    if item["type"] != 3 and item["opacity"] and item["size"] >= 3 and not white:
                        continue
                    if span_limit == 0:
                        raise QuotaExceeded("span quota exceeded")
                    span_limit -= 1
                    rect = pymupdf.Rect(item["bbox"]) * page.rotation_matrix
                    spans.append(dict(text="", contrast_milli=1000, opacity=round(Decimal(str(item["opacity"])) * 255),
                                      font_millipt=round(Decimal(str(item["size"])) * 1000), render_mode=item["type"],
                                      bounds=dict(left=int(rect.x0), right=round(rect.x1),
                                                  bottom=pix.height-round(rect.y1), top=pix.height-int(rect.y0))))
                append(Image.frombytes("RGB", (pix.width, pix.height), pix.samples), spans)
    else:
        with Image.open(io.BytesIO(raw), formats=("PNG", "JPEG")) as img:
            append(img, [])
    return dict(pages=pages, qr=None if any(p["spans"] for p in pages) else qr)


def extract(raw, width, height, index, limit):
    from pathlib import Path
    from docling.datamodel.base_models import InputFormat
    from docling.datamodel.pipeline_options import PdfPipelineOptions, TableFormerMode, TesseractCliOcrOptions
    from docling.document_converter import DocumentConverter, PdfFormatOption

    options = PdfPipelineOptions(artifacts_path=Path("/models"), do_ocr=True,
                                 ocr_options=TesseractCliOcrOptions(lang=["rus", "eng"], force_full_page_ocr=True))
    options.table_structure_options.mode = TableFormerMode.ACCURATE
    converter = DocumentConverter(format_options={InputFormat.PDF: PdfFormatOption(pipeline_options=options)})
    path = Path("/tmp/page.pdf")
    import pymupdf
    png = io.BytesIO()
    Image.frombytes("RGB", (width, height), raw).save(png, "PNG")
    with pymupdf.open() as raster_doc:
        page = raster_doc.new_page(width=width, height=height)
        page.insert_image(page.rect, stream=png.getvalue())
        raster_doc.save(path)
    doc = converter.convert(path).document
    cells = []
    for item, _ in doc.iterate_items():
        for text, box in elements(item):
            if len(cells) >= limit:
                raise QuotaExceeded("OCR cell quota exceeded")
            size = doc.pages[1].size
            box = box.to_top_left_origin(size.height)
            def scale(value, extent):
                return max(0, min(1000, round(Decimal(str(value)) * 1000 / Decimal(str(extent)))))
            left, right = scale(box.l, size.width), scale(box.r, size.width)
            top, bottom = scale(box.t, size.height), scale(box.b, size.height)
            cells.append(dict(fieldKey="text", textValue=text, confidenceNano=0,
                              boxCoords=dict(pageIndex=index, xMilli=left, yMilli=top,
                                             widthMilli=right-left, heightMilli=bottom-top)))
    return cells


def elements(item):
    if hasattr(item, "data") and hasattr(item.data, "table_cells"):
        for cell in item.data.table_cells:
            if cell.bbox is not None:
                yield cell.text, cell.bbox
    elif hasattr(item, "text") and item.prov:
        yield item.text, item.prov[0].bbox


raw = sys.stdin.buffer.read()
try:
    if sys.argv[1] == "decode":
        result = decode(raw, sys.argv[2], *map(int, sys.argv[3:]))
    else:
        result = extract(raw, *map(int, sys.argv[2:]))
except QuotaExceeded:
    sys.exit(65)
json.dump(result, sys.stdout, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
