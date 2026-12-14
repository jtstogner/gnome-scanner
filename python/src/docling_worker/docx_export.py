"""Markdown-to-DOCX exporter supporting python-docx with a pure-stdlib fallback."""

from __future__ import annotations

import re
import zipfile
from pathlib import Path
from typing import Any
from xml.sax.saxutils import escape

_RE_TABLE_SEP = re.compile(r"^\s*\|?(?:\s*:?-+:?\s*\|)+\s*$")
_RE_HR = re.compile(r"^\s*[-*_]{3,}\s*$")
_RE_ORDERED = re.compile(r"^\s*\d+\.\s+(.*)$")


def _clean_inline(text: str) -> str:
    return text.replace("**", "").replace("__", "").replace("`", "").strip()


def _parse_blocks(markdown: str) -> list[tuple[str, Any]]:
    """Parses Markdown into simple block tuples: heading, bullet, ordered, table, hr, paragraph."""
    lines = markdown.replace("\r\n", "\n").splitlines()
    blocks: list[tuple[str, Any]] = []
    i = 0
    while i < len(lines):
        raw = lines[i]
        stripped = raw.strip()
        if not stripped:
            i += 1
            continue

        if _RE_HR.match(stripped):
            blocks.append(("hr", None))
            i += 1
            continue

        if stripped.startswith("#"):
            level = len(stripped) - len(stripped.lstrip("#"))
            level = max(1, min(3, level))
            text = _clean_inline(stripped.lstrip("#").strip())
            if text:
                blocks.append(("heading", (level, text)))
            i += 1
            continue

        if stripped.startswith("|") and "|" in stripped[1:]:
            rows: list[list[str]] = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                row_line = lines[i].strip()
                if not _RE_TABLE_SEP.match(row_line):
                    cells = [_clean_inline(c) for c in row_line.strip("|").split("|")]
                    rows.append(cells)
                i += 1
            if rows:
                blocks.append(("table", rows))
            continue

        if stripped.startswith(("- ", "* ")):
            blocks.append(("bullet", _clean_inline(stripped[2:])))
            i += 1
            continue

        m_ord = _RE_ORDERED.match(stripped)
        if m_ord:
            blocks.append(("ordered", _clean_inline(m_ord.group(1))))
            i += 1
            continue

        para_lines = [_clean_inline(stripped)]
        i += 1
        while i < len(lines):
            nxt = lines[i].strip()
            if (
                not nxt
                or nxt.startswith("#")
                or nxt.startswith(("- ", "* "))
                or nxt.startswith("|")
                or _RE_HR.match(nxt)
                or _RE_ORDERED.match(nxt)
            ):
                break
            para_lines.append(_clean_inline(nxt))
            i += 1
        blocks.append(("paragraph", " ".join(para_lines)))

    return blocks


def _write_with_python_docx(blocks: list[tuple[str, Any]], output_path: Path) -> None:
    from docx import Document  # type: ignore[import-untyped]

    doc = Document()
    for kind, payload in blocks:
        if kind == "heading":
            level, text = payload
            doc.add_heading(text, level=level)
        elif kind == "bullet":
            doc.add_paragraph(payload, style="List Bullet")
        elif kind == "ordered":
            doc.add_paragraph(payload, style="List Number")
        elif kind == "hr":
            doc.add_page_break()
        elif kind == "table":
            rows = payload
            col_count = max(len(r) for r in rows)
            table = doc.add_table(rows=len(rows), cols=col_count)
            table.style = "Table Grid"
            for r_idx, row in enumerate(rows):
                for c_idx in range(col_count):
                    val = row[c_idx] if c_idx < len(row) else ""
                    table.cell(r_idx, c_idx).text = val
        elif kind == "paragraph":
            doc.add_paragraph(payload)
    doc.save(str(output_path))


def _write_minimal_docx(blocks: list[tuple[str, Any]], output_path: Path) -> None:
    body_xml: list[str] = []
    for kind, payload in blocks:
        if kind == "heading":
            _, text = payload
            body_xml.append(
                f"<w:p><w:r><w:rPr><w:b/><w:sz w:val=\"32\"/></w:rPr>"
                f"<w:t xml:space=\"preserve\">{escape(text)}</w:t></w:r></w:p>"
            )
        elif kind == "bullet":
            body_xml.append(
                f"<w:p><w:r><w:t xml:space=\"preserve\">• {escape(payload)}</w:t></w:r></w:p>"
            )
        elif kind == "ordered":
            body_xml.append(
                f"<w:p><w:r><w:t xml:space=\"preserve\">- {escape(payload)}</w:t></w:r></w:p>"
            )
        elif kind == "hr":
            body_xml.append("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>")
        elif kind == "table":
            rows_xml = []
            for row in payload:
                cells_xml = "".join(
                    (
                        '<w:tc><w:p><w:r><w:t xml:space="preserve">'
                        f"{escape(c)}"
                        "</w:t></w:r></w:p></w:tc>"
                    )
                    for c in row
                )
                rows_xml.append(f"<w:tr>{cells_xml}</w:tr>")
            body_xml.append(f"<w:tbl>{''.join(rows_xml)}</w:tbl>")
        elif kind == "paragraph":
            body_xml.append(
                f"<w:p><w:r><w:t xml:space=\"preserve\">{escape(payload)}</w:t></w:r></w:p>"
            )

    doc_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
        f"<w:body>{''.join(body_xml)}<w:sectPr/></w:body>"
        "</w:document>"
    )
    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" '
        'ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/word/document.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
        "</Types>"
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        'Target="word/document.xml"/>'
        "</Relationships>"
    )

    with zipfile.ZipFile(output_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", content_types)
        zf.writestr("_rels/.rels", rels)
        zf.writestr("word/document.xml", doc_xml)


def markdown_to_docx(markdown: str, output_path: Path) -> None:
    """Exports Markdown text to a `.docx` file."""
    output_path.parent.mkdir(parents=True, exist_ok=True)
    blocks = _parse_blocks(markdown)
    try:
        _write_with_python_docx(blocks, output_path)
    except ImportError:
        _write_minimal_docx(blocks, output_path)
