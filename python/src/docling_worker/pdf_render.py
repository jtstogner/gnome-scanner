"""PDF page rasterizer using pypdfium2 as a fallback when pdftoppm is absent."""

from __future__ import annotations

from pathlib import Path


def render_pdf_to_images(pdf_path: Path, out_dir: Path, dpi: int = 200) -> list[Path]:
    """Renders every page of `pdf_path` into PNG images in `out_dir`."""
    if not pdf_path.is_file():
        raise FileNotFoundError(f"PDF file not found: {pdf_path}")

    try:
        import pypdfium2 as pdfium  # type: ignore[import-untyped]
    except ImportError as exc:
        raise RuntimeError(
            "pypdfium2 is not installed and pdftoppm was not found. "
            "Install poppler-utils or run gnome-scanner-setup-ocr."
        ) from exc

    out_dir.mkdir(parents=True, exist_ok=True)
    scale = max(72, min(600, dpi)) / 72.0
    doc = pdfium.PdfDocument(str(pdf_path))
    outputs: list[Path] = []
    try:
        for idx in range(len(doc)):
            page = doc[idx]
            bitmap = page.render(scale=scale)
            pil_image = bitmap.to_pil()
            dest = out_dir / f"pdf_page_{idx + 1:04d}.png"
            pil_image.save(dest, format="PNG")
            outputs.append(dest)
            page.close()
    finally:
        doc.close()

    return outputs
