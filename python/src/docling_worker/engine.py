"""Docling DocumentConverter integration for scanned images."""

from __future__ import annotations

import importlib.metadata
import inspect
import sys
from pathlib import Path
from typing import Any, Callable

from .bbox import markdown_to_plain_text, normalize_bbox
from .protocol import OcrPage, OcrResult, OcrTextBlock, WorkerStatus

ProgressCallback = Callable[[int, int, str], None]
_CONVERTER_CACHE: dict[tuple[Any, ...], Any] = {}


def get_cached_converter(
    engine: str = "auto",
    languages: list[str] | None = None,
    force_full_page_ocr: bool = True,
    confidence_threshold: float = 0.5,
    det_box_thresh: float = 0.5,
    ocr_scale: float = 3.0,
) -> Any:
    """Returns a cached `DocumentConverter` so warm worker requests skip model reload."""
    langs = tuple(lang.strip() for lang in (languages or ["en"]) if lang.strip()) or ("en",)
    key = (
        engine.strip().lower(),
        langs,
        bool(force_full_page_ocr),
        round(float(confidence_threshold), 3),
        round(float(det_box_thresh), 3),
        round(float(ocr_scale), 2),
    )
    if key in _CONVERTER_CACHE:
        return _CONVERTER_CACHE[key]
    if len(_CONVERTER_CACHE) >= 2:
        _CONVERTER_CACHE.clear()
    converter = build_converter(
        engine=engine,
        languages=list(langs),
        force_full_page_ocr=force_full_page_ocr,
        confidence_threshold=confidence_threshold,
        det_box_thresh=det_box_thresh,
        ocr_scale=ocr_scale,
    )
    _CONVERTER_CACHE[key] = converter
    return converter


def check_environment() -> WorkerStatus:
    """Checks Python and Docling installation status without raising."""
    py_ver = f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}"
    try:
        import docling  # noqa: F401
    except ImportError:
        return WorkerStatus(
            available=True,
            docling_installed=False,
            python_version=py_ver,
            docling_version=None,
            executable=sys.executable,
            message="Docling is not installed. Run 'gnome-scanner-setup-ocr' to install it.",
        )

    try:
        docling_ver = importlib.metadata.version("docling")
    except importlib.metadata.PackageNotFoundError:
        docling_ver = getattr(sys.modules.get("docling"), "__version__", "installed")

    return WorkerStatus(
        available=True,
        docling_installed=True,
        python_version=py_ver,
        docling_version=docling_ver,
        executable=sys.executable,
        message=f"Docling {docling_ver} ready",
    )


def _apply_full_page_flag(ocr_opts_cls: type[Any], kwargs: dict[str, Any], full_page: bool) -> None:
    if not full_page:
        return
    try:
        sig = inspect.signature(ocr_opts_cls)
        params = sig.parameters
    except (TypeError, ValueError):
        params = {}

    if "mode" in params:
        try:
            from docling.datamodel.pipeline_options import OcrMode

            kwargs["mode"] = OcrMode.FULL_PAGE
            return
        except ImportError:
            pass
    if "force_full_page_ocr" in params:
        kwargs["force_full_page_ocr"] = True


def _resolve_auto_engine() -> str:
    """Resolves the concrete Linux OCR backend so sensitivity options are honored."""
    try:
        import onnxruntime  # noqa: F401
        import rapidocr  # noqa: F401

        return "rapidocr_onnx"
    except ImportError:
        pass
    try:
        import easyocr  # noqa: F401

        return "easyocr"
    except ImportError:
        pass
    try:
        import rapidocr  # noqa: F401
        import torch  # noqa: F401

        return "rapidocr_torch"
    except ImportError:
        pass
    return "auto"


def _set_if_supported(opts_cls: type[Any], kwargs: dict[str, Any], key: str, value: Any) -> None:
    try:
        params = inspect.signature(opts_cls).parameters
    except (TypeError, ValueError):
        params = {}
    if key in params or key in getattr(opts_cls, "model_fields", {}):
        kwargs[key] = value


def build_converter(
    engine: str = "auto",
    languages: list[str] | None = None,
    force_full_page_ocr: bool = True,
    confidence_threshold: float = 0.5,
    det_box_thresh: float = 0.5,
    ocr_scale: float = 3.0,
) -> Any:
    """Constructs a configured Docling `DocumentConverter`."""
    try:
        from docling.datamodel.base_models import InputFormat
        from docling.datamodel.pipeline_options import PdfPipelineOptions
        from docling.document_converter import DocumentConverter, PdfFormatOption
    except ImportError as exc:
        raise RuntimeError(
            "Docling is not installed in this Python environment. "
            "Run 'gnome-scanner-setup-ocr' to install Docling."
        ) from exc

    try:
        from docling.document_converter import ImageFormatOption
    except ImportError:
        ImageFormatOption = PdfFormatOption  # type: ignore[misc,assignment]

    langs = [lang.strip() for lang in (languages or ["en"]) if lang.strip()] or ["en"]
    conf = max(0.05, min(0.95, float(confidence_threshold)))
    box_thresh = max(0.10, min(0.90, float(det_box_thresh)))
    det_thresh = round(max(0.10, min(0.50, box_thresh * 0.6)), 3)
    scale = max(1.5, min(5.0, float(ocr_scale)))

    pipeline_options = PdfPipelineOptions()
    pipeline_options.do_ocr = True
    if hasattr(pipeline_options, "images_scale"):
        pipeline_options.images_scale = max(1.0, min(3.0, scale * 0.75))

    selected = engine.strip().lower()
    if selected == "auto":
        resolved = _resolve_auto_engine()
    else:
        resolved = selected

    if resolved in ("rapidocr", "rapidocr_onnx", "rapidocr_torch"):
        from docling.datamodel.pipeline_options import RapidOcrOptions

        kwargs: dict[str, Any] = {"lang": langs}
        if resolved == "rapidocr_torch":
            _set_if_supported(RapidOcrOptions, kwargs, "backend", "torch")
        elif resolved == "rapidocr_onnx":
            _set_if_supported(RapidOcrOptions, kwargs, "backend", "onnxruntime")
        _apply_full_page_flag(RapidOcrOptions, kwargs, force_full_page_ocr)
        _set_if_supported(RapidOcrOptions, kwargs, "text_score", conf)
        _set_if_supported(RapidOcrOptions, kwargs, "scale", scale)
        _set_if_supported(
            RapidOcrOptions,
            kwargs,
            "rapidocr_params",
            {
                "Det.box_thresh": box_thresh,
                "Det.thresh": det_thresh,
            },
        )
        pipeline_options.ocr_options = RapidOcrOptions(**kwargs)
    elif resolved == "easyocr":
        from docling.datamodel.pipeline_options import EasyOcrOptions

        kwargs = {"lang": langs}
        _apply_full_page_flag(EasyOcrOptions, kwargs, force_full_page_ocr)
        _set_if_supported(EasyOcrOptions, kwargs, "confidence_threshold", conf)
        _set_if_supported(EasyOcrOptions, kwargs, "scale", scale)
        pipeline_options.ocr_options = EasyOcrOptions(**kwargs)
    elif resolved == "tesseract":
        from docling.datamodel.pipeline_options import TesseractCliOcrOptions

        mapped_langs = ["eng" if lang == "en" else lang for lang in langs]
        kwargs = {"lang": mapped_langs}
        _apply_full_page_flag(TesseractCliOcrOptions, kwargs, force_full_page_ocr)
        _set_if_supported(TesseractCliOcrOptions, kwargs, "scale", scale)
        pipeline_options.ocr_options = TesseractCliOcrOptions(**kwargs)
    elif resolved == "auto":
        try:
            from docling.datamodel.pipeline_options import OcrAutoOptions

            kwargs = {"lang": langs}
            _apply_full_page_flag(OcrAutoOptions, kwargs, force_full_page_ocr)
            _set_if_supported(OcrAutoOptions, kwargs, "scale", scale)
            pipeline_options.ocr_options = OcrAutoOptions(**kwargs)
        except ImportError:
            if force_full_page_ocr and hasattr(pipeline_options, "ocr_options"):
                current = pipeline_options.ocr_options
                _apply_full_page_flag(type(current), kwargs := {}, force_full_page_ocr)
                for k, v in kwargs.items():
                    if hasattr(current, k):
                        setattr(current, k, v)
    else:
        raise ValueError(f"Unsupported OCR engine: {engine}")

    format_options = {
        InputFormat.PDF: PdfFormatOption(pipeline_options=pipeline_options),
        InputFormat.IMAGE: ImageFormatOption(pipeline_options=pipeline_options),
    }

    return DocumentConverter(format_options=format_options)


def _visible_content_layers() -> set[Any] | None:
    """Returns all visible Docling ContentLayers (including headers/footers in FURNITURE)."""
    try:
        from docling_core.types.doc import ContentLayer
    except ImportError:
        return None

    layers = {ContentLayer.BODY}
    for name in ("FURNITURE", "NOTES", "BACKGROUND"):
        layer = getattr(ContentLayer, name, None)
        if layer is not None:
            layers.add(layer)
    return layers


def _supported_layer_kwargs(fn: Any) -> dict[str, Any]:
    """Builds `included_content_layers` / `traverse_pictures` kwargs supported by `fn`."""
    kwargs: dict[str, Any] = {}
    try:
        params = inspect.signature(fn).parameters
    except (TypeError, ValueError):
        return kwargs

    if "included_content_layers" in params:
        layers = _visible_content_layers()
        if layers is not None:
            kwargs["included_content_layers"] = layers
    if "traverse_pictures" in params:
        kwargs["traverse_pictures"] = True
    return kwargs


def _export_markdown_all_layers(doc: Any) -> str:
    kwargs = _supported_layer_kwargs(doc.export_to_markdown)
    return (doc.export_to_markdown(**kwargs) or "").strip()


def _extract_html_body(raw_html: str) -> str:
    import re

    match = re.search(r"<body[^>]*>(.*?)</body>", raw_html, flags=re.IGNORECASE | re.DOTALL)
    if match:
        return match.group(1).strip()
    return raw_html.strip()


def _export_html_all_layers(doc: Any, fallback_md: str) -> str:
    import html as html_lib

    if hasattr(doc, "export_to_html"):
        kwargs = _supported_layer_kwargs(doc.export_to_html)
        try:
            raw = doc.export_to_html(**kwargs) or ""
            if raw.strip():
                return _extract_html_body(raw)
        except Exception:
            pass
    escaped = html_lib.escape(fallback_md)
    return f"<pre>{escaped}</pre>" if escaped else ""


def _wrap_html_document(page_fragments: list[str]) -> str:
    sections = "\n<hr class=\"page-break\"/>\n".join(
        f"<section class=\"ocr-page\" data-page=\"{i + 1}\">\n{frag}\n</section>"
        for i, frag in enumerate(page_fragments)
        if frag.strip()
    )
    return (
        "<!DOCTYPE html>\n"
        "<html lang=\"en\">\n"
        "<head>\n"
        "  <meta charset=\"utf-8\">\n"
        "  <title>Scanned Document</title>\n"
        "  <style>\n"
        "    body { font-family: system-ui, sans-serif; max-width: 900px; "
        "margin: 2rem auto; padding: 0 1rem; line-height: 1.5; color: #1e1e1e; }\n"
        "    table { border-collapse: collapse; width: 100%; margin: 1rem 0; }\n"
        "    th, td { border: 1px solid #ccc; padding: 0.4rem 0.6rem; text-align: left; }\n"
        "    hr.page-break { border: 0; border-top: 1px dashed #bbb; "
        "margin: 2rem 0; page-break-after: always; }\n"
        "  </style>\n"
        "</head>\n"
        "<body>\n"
        f"{sections}\n"
        "</body>\n"
        "</html>\n"
    )


def _image_dimensions(path: Path) -> tuple[float, float]:
    try:
        from PIL import Image

        with Image.open(path) as im:
            w, h = im.size
            return (float(w), float(h))
    except Exception:
        return (1000.0, 1000.0)


def _page_size_from_doc(
    doc: Any, page_no: int, fallback: tuple[float, float]
) -> tuple[float, float]:
    pages = getattr(doc, "pages", None)
    if isinstance(pages, dict):
        page_obj = pages.get(page_no) or pages.get(str(page_no))
        size = getattr(page_obj, "size", None)
        if size is not None:
            w = float(getattr(size, "width", 0.0) or 0.0)
            h = float(getattr(size, "height", 0.0) or 0.0)
            if w > 0.0 and h > 0.0:
                return (w, h)
    return fallback


def _append_bbox_block(
    blocks: list[OcrTextBlock],
    text: str,
    bbox: Any,
    page_no: int,
    doc: Any,
    fallback_size: tuple[float, float],
) -> None:
    if bbox is None or not text.strip():
        return
    pw, ph = _page_size_from_doc(doc, page_no, fallback_size)
    x, y, w, h = normalize_bbox(
        getattr(bbox, "l", 0.0),
        getattr(bbox, "t", 0.0),
        getattr(bbox, "r", 0.0),
        getattr(bbox, "b", 0.0),
        pw,
        ph,
        getattr(bbox, "coord_origin", "TOPLEFT"),
    )
    blocks.append(
        OcrTextBlock(
            text=text.strip(),
            x=x,
            y=y,
            w=w,
            h=h,
        )
    )


def _extract_page_blocks(doc: Any, fallback_size: tuple[float, float]) -> list[OcrTextBlock]:
    blocks: list[OcrTextBlock] = []
    if not hasattr(doc, "iterate_items"):
        return blocks

    iter_kwargs = _supported_layer_kwargs(doc.iterate_items)
    for entry in doc.iterate_items(**iter_kwargs):
        item = entry[0] if isinstance(entry, tuple) else entry
        prov_list = getattr(item, "prov", None) or []
        default_page_no = int(getattr(prov_list[0], "page_no", 1) or 1) if prov_list else 1

        text = getattr(item, "text", None)
        if text and str(text).strip():
            for prov in prov_list:
                bbox = getattr(prov, "bbox", None)
                page_no = int(getattr(prov, "page_no", default_page_no) or default_page_no)
                _append_bbox_block(blocks, str(text), bbox, page_no, doc, fallback_size)
            continue

        # Also extract table cells so Searchable PDFs cover tabular content.
        table_data = getattr(item, "data", None)
        table_cells = getattr(table_data, "table_cells", None)
        if table_cells:
            for cell in table_cells:
                cell_text = getattr(cell, "text", None)
                cell_bbox = getattr(cell, "bbox", None)
                if cell_text and str(cell_text).strip():
                    _append_bbox_block(
                        blocks, str(cell_text), cell_bbox, default_page_no, doc, fallback_size
                    )
    return blocks


def run_docling_ocr(
    image_paths: list[Path],
    engine: str = "auto",
    languages: list[str] | None = None,
    force_full_page_ocr: bool = True,
    confidence_threshold: float = 0.5,
    det_box_thresh: float = 0.5,
    ocr_scale: float = 3.0,
    progress_cb: ProgressCallback | None = None,
    converter_factory: Callable[..., Any] | None = None,
    use_cache: bool = False,
) -> OcrResult:
    """Runs Docling OCR across all page images and aggregates structured outputs."""
    if not image_paths:
        raise ValueError("No input image paths provided")

    for path in image_paths:
        if not path.is_file():
            raise FileNotFoundError(f"Input image not found: {path}")

    total = len(image_paths)
    if progress_cb:
        progress_cb(0, total, "Initializing Docling OCR converter...")

    factory = converter_factory or build_converter
    if factory is build_converter:
        loader = get_cached_converter if use_cache else build_converter
        converter = loader(
            engine=engine,
            languages=languages,
            force_full_page_ocr=force_full_page_ocr,
            confidence_threshold=confidence_threshold,
            det_box_thresh=det_box_thresh,
            ocr_scale=ocr_scale,
        )
    else:
        sig = inspect.signature(factory)
        has_varargs = any(
            p.kind == inspect.Parameter.VAR_POSITIONAL for p in sig.parameters.values()
        )
        if has_varargs or "confidence_threshold" in sig.parameters:
            converter = factory(
                engine,
                languages,
                force_full_page_ocr,
                confidence_threshold,
                det_box_thresh,
                ocr_scale,
            )
        else:
            converter = factory(engine, languages, force_full_page_ocr)

    markdown_parts: list[str] = []
    html_parts: list[str] = []
    page_dicts: list[dict[str, Any]] = []
    ocr_pages: list[OcrPage] = []

    for idx, image_path in enumerate(image_paths):
        if progress_cb:
            progress_cb(idx, total, f"Running Docling OCR on page {idx + 1} of {total}...")

        conv_result = converter.convert(str(image_path))
        doc = conv_result.document

        md = _export_markdown_all_layers(doc)
        markdown_parts.append(md)
        html_parts.append(_export_html_all_layers(doc, md))

        if hasattr(doc, "export_to_dict"):
            page_dict = doc.export_to_dict()
        else:
            page_dict = {"markdown": md}
        page_dicts.append({"page_index": idx, "source": image_path.name, "document": page_dict})

        fallback_w, fallback_h = _image_dimensions(image_path)
        page_w, page_h = _page_size_from_doc(doc, 1, (fallback_w, fallback_h))
        blocks = _extract_page_blocks(doc, (page_w, page_h))

        # Fallback if a backend produced markdown without provenance boxes.
        if not blocks and md:
            plain = markdown_to_plain_text(md)
            if plain:
                blocks.append(OcrTextBlock(text=plain, x=0.05, y=0.05, w=0.90, h=0.90))

        ocr_pages.append(
            OcrPage(
                page_index=idx,
                width=page_w,
                height=page_h,
                blocks=blocks,
            )
        )

        if progress_cb:
            progress_cb(idx + 1, total, f"Completed page {idx + 1} of {total}")

    combined_markdown = "\n\n---\n\n".join(part for part in markdown_parts if part)
    plain_text = "\n\n".join(
        markdown_to_plain_text(part) for part in markdown_parts if part.strip()
    ).strip()

    return OcrResult(
        markdown=combined_markdown,
        plain_text=plain_text,
        html=_wrap_html_document(html_parts),
        docling_json={"page_count": len(page_dicts), "pages": page_dicts},
        pages=ocr_pages,
    )
