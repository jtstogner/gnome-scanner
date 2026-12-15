"""Minimal dependency-free OOXML (.xlsx) table exporter for Markdown tables."""

from __future__ import annotations

import zipfile
from pathlib import Path
from xml.sax.saxutils import escape


def _parse_table_row(line: str) -> list[str] | None:
    stripped = line.strip()
    if "|" not in stripped:
        return None
    inner = stripped.removeprefix("|").removesuffix("|")
    cells = [c.strip() for c in inner.split("|")]
    return cells if len(cells) >= 2 else None


def _is_separator_row(cells: list[str]) -> bool:
    return bool(cells) and all(
        (clean := c.strip(":")) != "" and set(clean) == {"-"} for c in cells
    )


def extract_markdown_tables(markdown: str) -> list[list[list[str]]]:
    """Extracts GFM pipe tables from Markdown text."""
    tables: list[list[list[str]]] = []
    lines = markdown.splitlines()
    idx = 0
    while idx < len(lines):
        header = _parse_table_row(lines[idx])
        if header is not None and idx + 1 < len(lines):
            sep = _parse_table_row(lines[idx + 1])
            if sep is not None and _is_separator_row(sep):
                rows = [header]
                idx += 2
                while idx < len(lines):
                    row = _parse_table_row(lines[idx])
                    if row is None:
                        break
                    rows.append(row)
                    idx += 1
                tables.append(rows)
                continue
        idx += 1
    return tables


def _col_letter(col_idx_zero: int) -> str:
    n = col_idx_zero + 1
    chars: list[str] = []
    while n > 0:
        n, rem = divmod(n - 1, 26)
        chars.append(chr(ord("A") + rem))
    return "".join(reversed(chars))


def _sheet_xml(rows: list[list[str]]) -> str:
    row_xml: list[str] = []
    for r_idx, row in enumerate(rows, start=1):
        cells: list[str] = []
        for c_idx, val in enumerate(row):
            ref = f"{_col_letter(c_idx)}{r_idx}"
            cells.append(
                f'<c r="{ref}" t="inlineStr"><is>'
                f'<t xml:space="preserve">{escape(val)}</t>'
                "</is></c>"
            )
        row_xml.append(f'<row r="{r_idx}">{"".join(cells)}</row>')
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        f'<sheetData>{"".join(row_xml)}</sheetData>'
        "</worksheet>"
    )


def markdown_tables_to_xlsx(markdown: str, output_path: Path) -> int:
    """Writes all Markdown tables to an Excel `.xlsx` workbook (one sheet per table)."""
    tables = extract_markdown_tables(markdown)
    if not tables:
        raise ValueError("No Markdown tables found in OCR output")

    output_path.parent.mkdir(parents=True, exist_ok=True)

    sheet_tags: list[str] = []
    rel_tags: list[str] = []
    override_tags: list[str] = []
    for i in range(1, len(tables) + 1):
        sheet_tags.append(f'<sheet name="Table {i}" sheetId="{i}" r:id="rId{i}"/>')
        rel_tags.append(
            f'<Relationship Id="rId{i}" '
            'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" '
            f'Target="worksheets/sheet{i}.xml"/>'
        )
        override_tags.append(
            f'<Override PartName="/xl/worksheets/sheet{i}.xml" '
            'ContentType="application/vnd.openxmlformats-officedocument.'
            'spreadsheetml.worksheet+xml"/>'
        )

    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" '
        'ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/xl/workbook.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.'
        'spreadsheetml.sheet.main+xml"/>'
        f"{''.join(override_tags)}"
        "</Types>"
    )
    root_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        'Target="xl/workbook.xml"/>'
        "</Relationships>"
    )
    workbook_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
        f"<sheets>{''.join(sheet_tags)}</sheets>"
        "</workbook>"
    )
    workbook_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        f"{''.join(rel_tags)}"
        "</Relationships>"
    )

    with zipfile.ZipFile(output_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", content_types)
        zf.writestr("_rels/.rels", root_rels)
        zf.writestr("xl/workbook.xml", workbook_xml)
        zf.writestr("xl/_rels/workbook.xml.rels", workbook_rels)
        for i, rows in enumerate(tables, start=1):
            zf.writestr(f"xl/worksheets/sheet{i}.xml", _sheet_xml(rows))

    return len(tables)
