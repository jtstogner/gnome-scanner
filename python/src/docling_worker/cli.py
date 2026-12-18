"""Command-line entrypoint for the GNOME Scanner Docling OCR worker."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import TextIO

from .docx_export import markdown_to_docx
from .engine import check_environment, run_docling_ocr
from .pdf_render import render_pdf_to_images
from .protocol import emit_event
from .xlsx_export import markdown_tables_to_xlsx


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="gnome-scanner-ocr",
        description="Docling OCR worker for GNOME Scanner",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Check Python and Docling availability and exit",
    )
    parser.add_argument(
        "--images",
        nargs="+",
        type=Path,
        default=[],
        help="Input page image paths in page order",
    )
    parser.add_argument(
        "--engine",
        choices=["auto", "rapidocr", "easyocr", "tesseract"],
        default="auto",
        help="Docling OCR backend engine",
    )
    parser.add_argument(
        "--lang",
        default="en",
        help="Comma-separated OCR language codes (default: en)",
    )
    parser.add_argument(
        "--full-page-ocr",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="Force full-page OCR even if a text layer is detected (default: enabled)",
    )
    parser.add_argument(
        "--confidence",
        type=float,
        default=0.5,
        help="Minimum OCR confidence threshold 0.05..0.95 (default: 0.5)",
    )
    parser.add_argument(
        "--det-box-thresh",
        type=float,
        default=0.5,
        help="Text-box detection threshold 0.10..0.90 (default: 0.5)",
    )
    parser.add_argument(
        "--ocr-scale",
        type=float,
        default=3.0,
        help="OCR render scale multiplier 1.5..5.0 (default: 3.0)",
    )
    parser.add_argument(
        "--json-lines",
        action="store_true",
        help="Emit progress/result/error events as JSON lines",
    )
    parser.add_argument(
        "--serve",
        action="store_true",
        help="Run as a persistent warm JSON-lines worker reading requests on stdin",
    )
    parser.add_argument(
        "--markdown-to-docx",
        type=Path,
        default=None,
        help="Read Markdown from stdin and export a DOCX file to this path",
    )
    parser.add_argument(
        "--markdown-to-xlsx",
        type=Path,
        default=None,
        help="Read Markdown from stdin and export detected tables to an Excel .xlsx workbook",
    )
    parser.add_argument(
        "--render-pdf",
        type=Path,
        default=None,
        help="Render an existing PDF into PNG images inside --out-dir",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=None,
        help="Output directory for --render-pdf",
    )
    parser.add_argument(
        "--dpi",
        type=int,
        default=200,
        help="Render DPI for --render-pdf (default: 200)",
    )
    return parser


def serve_loop(in_stream: TextIO, out_stream: TextIO) -> int:
    """Processes JSON-line OCR requests sequentially while keeping Docling models cached."""
    emit_event(out_stream, {"event": "ready"})

    def on_progress(current: int, total: int, message: str) -> None:
        emit_event(
            out_stream,
            {
                "event": "progress",
                "current": current,
                "total": total,
                "message": message,
            },
        )

    for raw_line in in_stream:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as exc:
            emit_event(out_stream, {"event": "error", "message": f"Invalid JSON request: {exc}"})
            continue

        if req.get("command") == "shutdown":
            break

        raw_images = req.get("images") or []
        if not raw_images:
            emit_event(out_stream, {"event": "error", "message": "No input images specified"})
            continue

        image_paths = [Path(p) for p in raw_images]
        languages = [str(x).strip() for x in (req.get("languages") or ["en"]) if str(x).strip()]
        if not languages:
            languages = ["en"]

        try:
            result = run_docling_ocr(
                image_paths=image_paths,
                engine=str(req.get("engine", "auto")),
                languages=languages,
                force_full_page_ocr=bool(req.get("force_full_page_ocr", True)),
                confidence_threshold=float(req.get("confidence_threshold", 0.5)),
                det_box_thresh=float(req.get("det_box_thresh", 0.5)),
                ocr_scale=float(req.get("ocr_scale", 3.0)),
                progress_cb=on_progress,
                use_cache=True,
            )
            emit_event(out_stream, {"event": "result", "data": result.to_dict()})
        except Exception as exc:
            emit_event(out_stream, {"event": "error", "message": str(exc)})

    return 0


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.serve:
        return serve_loop(sys.stdin, sys.stdout)

    if args.check:
        status = check_environment()
        sys.stdout.write(json.dumps(status.to_dict(), ensure_ascii=False) + "\n")
        sys.stdout.flush()
        return 0

    if args.markdown_to_docx is not None:
        markdown_text = sys.stdin.read()
        try:
            markdown_to_docx(markdown_text, args.markdown_to_docx)
        except Exception as exc:
            sys.stderr.write(f"Error: {exc}\n")
            return 1
        return 0

    if args.markdown_to_xlsx is not None:
        markdown_text = sys.stdin.read()
        try:
            markdown_tables_to_xlsx(markdown_text, args.markdown_to_xlsx)
        except Exception as exc:
            sys.stderr.write(f"Error: {exc}\n")
            return 1
        return 0

    if args.render_pdf is not None:
        if args.out_dir is None:
            sys.stderr.write("Error: --out-dir is required with --render-pdf\n")
            return 2
        try:
            rendered = render_pdf_to_images(args.render_pdf, args.out_dir, dpi=args.dpi)
        except Exception as exc:
            sys.stderr.write(f"Error: {exc}\n")
            return 1
        sys.stdout.write(json.dumps([str(p) for p in rendered]) + "\n")
        sys.stdout.flush()
        return 0

    if not args.images:
        msg = "No input images specified. Pass --images <paths...> or --check."
        if args.json_lines:
            emit_event(sys.stdout, {"event": "error", "message": msg})
        else:
            sys.stderr.write(msg + "\n")
        return 2

    languages = [item.strip() for item in args.lang.split(",") if item.strip()] or ["en"]

    def on_progress(current: int, total: int, message: str) -> None:
        if args.json_lines:
            emit_event(
                sys.stdout,
                {
                    "event": "progress",
                    "current": current,
                    "total": total,
                    "message": message,
                },
            )

    try:
        result = run_docling_ocr(
            image_paths=args.images,
            engine=args.engine,
            languages=languages,
            force_full_page_ocr=args.full_page_ocr,
            confidence_threshold=args.confidence,
            det_box_thresh=args.det_box_thresh,
            ocr_scale=args.ocr_scale,
            progress_cb=on_progress,
        )
    except Exception as exc:
        if args.json_lines:
            emit_event(sys.stdout, {"event": "error", "message": str(exc)})
        else:
            sys.stderr.write(f"Error: {exc}\n")
        return 1

    if args.json_lines:
        emit_event(sys.stdout, {"event": "result", "data": result.to_dict()})
    else:
        sys.stdout.write(json.dumps(result.to_dict(), indent=2, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
