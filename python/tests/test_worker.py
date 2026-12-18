"""Unit tests for the Docling OCR worker."""

from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout
from dataclasses import dataclass
from pathlib import Path

from docling_worker.bbox import markdown_to_plain_text, normalize_bbox
from docling_worker.cli import main, serve_loop
from docling_worker.docx_export import markdown_to_docx
from docling_worker.engine import _CONVERTER_CACHE, run_docling_ocr


@dataclass
class _FakeBBox:
    l: float  # noqa: E741
    t: float
    r: float
    b: float
    coord_origin: str = "TOPLEFT"


@dataclass
class _FakeProv:
    page_no: int
    bbox: _FakeBBox


@dataclass
class _FakeItem:
    text: str
    prov: list[_FakeProv]


@dataclass
class _FakeSize:
    width: float
    height: float


@dataclass
class _FakePage:
    size: _FakeSize


class _FakeDocument:
    def __init__(self, markdown: str, items: list[_FakeItem], width: float, height: float) -> None:
        self._markdown = markdown
        self._items = items
        self.pages = {1: _FakePage(size=_FakeSize(width=width, height=height))}

    def export_to_markdown(self) -> str:
        return self._markdown

    def export_to_dict(self) -> dict:
        return {"texts": [{"text": it.text} for it in self._items]}

    def iterate_items(self):
        for item in self._items:
            yield item, 0


class _FakeConvResult:
    def __init__(self, document: _FakeDocument) -> None:
        self.document = document


class _FakeConverter:
    def __init__(self, docs_by_name: dict[str, _FakeDocument]) -> None:
        self._docs = docs_by_name

    def convert(self, source: str) -> _FakeConvResult:
        name = Path(source).name
        return _FakeConvResult(self._docs[name])


class BboxAndPlainTextTests(unittest.TestCase):
    def test_normalize_topleft(self) -> None:
        x, y, w, h = normalize_bbox(100, 200, 300, 250, 1000, 1000, "TOPLEFT")
        self.assertAlmostEqual(x, 0.1)
        self.assertAlmostEqual(y, 0.2)
        self.assertAlmostEqual(w, 0.2)
        self.assertAlmostEqual(h, 0.05)

    def test_normalize_bottomleft_and_clamping(self) -> None:
        # BOTTOMLEFT: t=800, b=700 on height=1000 -> top=200 (0.2), height=100 (0.1)
        x, y, w, h = normalize_bbox(-20, 800, 520, 700, 1000, 1000, "BOTTOMLEFT")
        self.assertAlmostEqual(x, 0.0)
        self.assertAlmostEqual(y, 0.2)
        self.assertAlmostEqual(w, 0.52)
        self.assertAlmostEqual(h, 0.1)

    def test_normalize_zero_page_size(self) -> None:
        self.assertEqual(normalize_bbox(1, 2, 3, 4, 0, 100, "TOPLEFT"), (0.0, 0.0, 0.0, 0.0))

    def test_markdown_to_plain_text(self) -> None:
        md = "# Invoice\n\n**Total**: $42.00\n\n| Item | Price |\n| --- | --- |\n| Paper | $10 |\n"
        plain = markdown_to_plain_text(md)
        self.assertIn("Invoice", plain)
        self.assertIn("Total: $42.00", plain)
        self.assertIn("Paper  $10", plain)
        self.assertNotIn("---", plain)


class EngineAndCliTests(unittest.TestCase):
    def test_run_docling_ocr_multipage_aggregation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            p1 = Path(tmp) / "page1.png"
            p2 = Path(tmp) / "page2.png"
            p1.write_bytes(b"png1")
            p2.write_bytes(b"png2")

            fake_docs = {
                "page1.png": _FakeDocument(
                    markdown="# Header One\n\nFirst page body",
                    items=[
                        _FakeItem("Header One", [_FakeProv(1, _FakeBBox(50, 50, 450, 110))]),
                        _FakeItem("First page body", [_FakeProv(1, _FakeBBox(50, 150, 600, 200))]),
                    ],
                    width=1000,
                    height=1000,
                ),
                "page2.png": _FakeDocument(
                    markdown="Second page summary",
                    items=[
                        _FakeItem(
                            "Second page summary",
                            [_FakeProv(1, _FakeBBox(100, 800, 700, 720, "BOTTOMLEFT"))],
                        )
                    ],
                    width=1000,
                    height=1000,
                ),
            }

            events: list[tuple[int, int, str]] = []
            result = run_docling_ocr(
                image_paths=[p1, p2],
                engine="rapidocr",
                languages=["en"],
                force_full_page_ocr=True,
                progress_cb=lambda c, t, m: events.append((c, t, m)),
                converter_factory=lambda *_: _FakeConverter(fake_docs),
            )

            self.assertIn("# Header One", result.markdown)
            self.assertIn("---", result.markdown)
            self.assertIn("Second page summary", result.plain_text)
            self.assertEqual(result.docling_json["page_count"], 2)
            self.assertEqual(len(result.pages), 2)
            self.assertEqual(result.pages[0].blocks[0].text, "Header One")
            self.assertAlmostEqual(result.pages[1].blocks[0].y, 0.2)
            self.assertTrue(any(c == 2 and t == 2 for c, t, _ in events))

    def test_furniture_layers_traverse_pictures_and_table_cells(self) -> None:
        @dataclass
        class _FakeCell:
            text: str
            bbox: _FakeBBox

        @dataclass
        class _FakeTableData:
            table_cells: list[_FakeCell]

        @dataclass
        class _FakeTableItem:
            data: _FakeTableData
            prov: list[_FakeProv]

        class _LayerAwareDoc:
            def __init__(self) -> None:
                self.pages = {1: _FakePage(size=_FakeSize(width=1000, height=1000))}
                self.md_kwargs: dict = {}
                self.iter_kwargs: dict = {}

            def export_to_markdown(
                self,
                included_content_layers=None,
                traverse_pictures: bool = False,
            ) -> str:
                self.md_kwargs = {
                    "included_content_layers": included_content_layers,
                    "traverse_pictures": traverse_pictures,
                }
                return "Body text\n\nBottom Footer Block" if traverse_pictures else "Body text"

            def export_to_dict(self) -> dict:
                return {"ok": True}

            def iterate_items(
                self,
                included_content_layers=None,
                traverse_pictures: bool = False,
            ):
                self.iter_kwargs = {
                    "included_content_layers": included_content_layers,
                    "traverse_pictures": traverse_pictures,
                }
                yield _FakeItem("Body text", [_FakeProv(1, _FakeBBox(50, 100, 400, 150))]), 0
                yield (
                    _FakeTableItem(
                        data=_FakeTableData(
                            table_cells=[
                                _FakeCell("Cell A", _FakeBBox(50, 300, 200, 340)),
                            ]
                        ),
                        prov=[_FakeProv(1, _FakeBBox(50, 300, 500, 400))],
                    ),
                    0,
                )
                yield (
                    _FakeItem(
                        "Bottom Footer Block",
                        [_FakeProv(1, _FakeBBox(50, 900, 700, 960))],
                    ),
                    0,
                )

        doc = _LayerAwareDoc()
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "scan.png"
            p.write_bytes(b"png")
            result = run_docling_ocr(
                image_paths=[p],
                converter_factory=lambda *_: _FakeConverter({"scan.png": doc}),
            )

        self.assertTrue(doc.md_kwargs["traverse_pictures"])
        self.assertTrue(doc.iter_kwargs["traverse_pictures"])
        self.assertIn("Bottom Footer Block", result.markdown)
        self.assertIn("Bottom Footer Block", result.plain_text)
        extracted_texts = [b.text for b in result.pages[0].blocks]
        self.assertEqual(extracted_texts, ["Body text", "Cell A", "Bottom Footer Block"])

    def test_cli_check_outputs_valid_json(self) -> None:
        buf = io.StringIO()
        with redirect_stdout(buf):
            code = main(["--check"])
        self.assertEqual(code, 0)
        payload = json.loads(buf.getvalue())
        self.assertTrue(payload["available"])
        self.assertIn("python_version", payload)
        self.assertEqual(payload["executable"], sys.executable)

    def test_cli_json_lines_reports_missing_file_error(self) -> None:
        buf = io.StringIO()
        with redirect_stdout(buf):
            code = main(["--json-lines", "--images", "/nonexistent/scan.png"])
        self.assertEqual(code, 1)
        event = json.loads(buf.getvalue().strip())
        self.assertEqual(event["event"], "error")
        self.assertIn("not found", event["message"].lower())

    def test_html_and_docx_export(self) -> None:
        md = (
            "# Document Title\n\n- First item\n- Second item\n\n"
            "| Col1 | Col2 |\n| --- | --- |\n| A | B |\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            docx_path = Path(tmp) / "out.docx"
            markdown_to_docx(md, docx_path)
            self.assertTrue(docx_path.is_file())
            with zipfile.ZipFile(docx_path, "r") as zf:
                names = zf.namelist()
                self.assertIn("word/document.xml", names)
                xml_data = zf.read("word/document.xml").decode("utf-8")
                self.assertIn("Document Title", xml_data)
                self.assertIn("First item", xml_data)
                self.assertIn("Col1", xml_data)

            # Also test CLI --markdown-to-docx via stdin
            docx_cli = Path(tmp) / "cli.docx"
            old_stdin = sys.stdin
            try:
                sys.stdin = io.StringIO("# Hello\n\nWorld")
                code = main(["--markdown-to-docx", str(docx_cli)])
            finally:
                sys.stdin = old_stdin
            self.assertEqual(code, 0)
            self.assertTrue(docx_cli.is_file())

            # Test HTML aggregation in run_docling_ocr
            p = Path(tmp) / "p.png"
            p.write_bytes(b"png")
            result = run_docling_ocr(
                image_paths=[p],
                converter_factory=lambda *_: _FakeConverter(
                    {
                        "p.png": _FakeDocument(
                            markdown="Hello **World**",
                            items=[
                                _FakeItem(
                                    "Hello World",
                                    [_FakeProv(1, _FakeBBox(10, 10, 200, 40))],
                                )
                            ],
                            width=400,
                            height=400,
                        )
                    }
                ),
            )
            self.assertIn("<!DOCTYPE html>", result.html)
            self.assertIn("Hello **World**", result.html)

    def test_cli_forwards_sensitivity_options(self) -> None:
        from unittest.mock import patch

        from docling_worker.protocol import OcrResult

        captured: dict = {}

        def fake_run(**kwargs):
            captured.update(kwargs)
            return OcrResult(markdown="ok", plain_text="ok", docling_json={}, pages=[])

        with tempfile.TemporaryDirectory() as tmp:
            img = Path(tmp) / "p.png"
            img.write_bytes(b"png")
            buf = io.StringIO()
            with patch("docling_worker.cli.run_docling_ocr", side_effect=fake_run):
                with redirect_stdout(buf):
                    code = main(
                        [
                            "--images",
                            str(img),
                            "--confidence",
                            "0.25",
                            "--det-box-thresh",
                            "0.30",
                            "--ocr-scale",
                            "4.0",
                        ]
                    )
        self.assertEqual(code, 0)
        self.assertAlmostEqual(captured["confidence_threshold"], 0.25)
        self.assertAlmostEqual(captured["det_box_thresh"], 0.30)
        self.assertAlmostEqual(captured["ocr_scale"], 4.0)

    def test_markdown_tables_to_xlsx_export(self) -> None:
        from docling_worker.xlsx_export import markdown_tables_to_xlsx

        md = (
            "# Report\n\n"
            "| Zone | Temp |\n| --- | --- |\n| North | 22.4 |\n| South | 24.1 |\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            xlsx_path = Path(tmp) / "tables.xlsx"
            count = markdown_tables_to_xlsx(md, xlsx_path)
            self.assertEqual(count, 1)
            self.assertTrue(xlsx_path.is_file())
            with zipfile.ZipFile(xlsx_path, "r") as zf:
                names = zf.namelist()
                self.assertIn("xl/workbook.xml", names)
                self.assertIn("xl/worksheets/sheet1.xml", names)
                sheet_xml = zf.read("xl/worksheets/sheet1.xml").decode("utf-8")
                self.assertIn("North", sheet_xml)
                self.assertIn("24.1", sheet_xml)

    def test_serve_loop_reuses_converter_cache_and_handles_errors(self) -> None:
        from unittest.mock import patch

        build_calls = 0

        def fake_build(**kwargs):
            nonlocal build_calls
            build_calls += 1
            return _FakeConverter(
                {
                    "scan.png": _FakeDocument(
                        markdown="Cached hello",
                        items=[
                            _FakeItem(
                                "Cached hello",
                                [_FakeProv(1, _FakeBBox(10, 10, 90, 40))],
                            )
                        ],
                        width=200,
                        height=200,
                    )
                }
            )

        _CONVERTER_CACHE.clear()
        with tempfile.TemporaryDirectory() as tmp:
            img = Path(tmp) / "scan.png"
            img.write_bytes(b"png")
            req1 = json.dumps({"images": [str(img)], "engine": "auto", "languages": ["en"]})
            req2 = json.dumps({"images": [], "engine": "auto"})
            req3 = json.dumps({"images": [str(img)], "engine": "auto", "languages": ["en"]})
            shutdown = json.dumps({"command": "shutdown"})
            in_stream = io.StringIO(f"{req1}\n{req2}\n{req3}\n{shutdown}\n")
            out_stream = io.StringIO()

            with patch("docling_worker.engine.build_converter", side_effect=fake_build):
                code = serve_loop(in_stream, out_stream)

        _CONVERTER_CACHE.clear()
        self.assertEqual(code, 0)
        self.assertEqual(build_calls, 1)
        events = [json.loads(line) for line in out_stream.getvalue().splitlines() if line.strip()]
        self.assertEqual(events[0]["event"], "ready")
        results = [e for e in events if e["event"] == "result"]
        errors = [e for e in events if e["event"] == "error"]
        self.assertEqual(len(results), 2)
        self.assertEqual(len(errors), 1)
        self.assertIn("Cached hello", results[1]["data"]["markdown"])


if __name__ == "__main__":
    unittest.main()
