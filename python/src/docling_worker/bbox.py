"""Bounding box coordinate normalization and plain-text extraction helpers."""

from __future__ import annotations

import re
from typing import Any


def _origin_name(coord_origin: Any) -> str:
    if coord_origin is None:
        return "TOPLEFT"
    if hasattr(coord_origin, "value"):
        return str(coord_origin.value).upper()
    if hasattr(coord_origin, "name"):
        return str(coord_origin.name).upper()
    return str(coord_origin).upper()


def normalize_bbox(
    left: float,
    top: float,
    right: float,
    bottom: float,
    page_width: float,
    page_height: float,
    coord_origin: Any = "TOPLEFT",
) -> tuple[float, float, float, float]:
    """Converts a Docling bbox into normalized [0..1] top-left `(x, y, w, h)`."""
    if page_width <= 0.0 or page_height <= 0.0:
        return (0.0, 0.0, 0.0, 0.0)

    x0 = min(float(left), float(right))
    x1 = max(float(left), float(right))

    origin = _origin_name(coord_origin)
    if "BOTTOM" in origin:
        # BOTTOMLEFT: `top` is higher than `bottom` in PDF points.
        y_top_px = float(page_height) - max(float(top), float(bottom))
        y_bot_px = float(page_height) - min(float(top), float(bottom))
    else:
        y_top_px = min(float(top), float(bottom))
        y_bot_px = max(float(top), float(bottom))

    nx = max(0.0, min(1.0, x0 / float(page_width)))
    ny = max(0.0, min(1.0, y_top_px / float(page_height)))
    nx2 = max(0.0, min(1.0, x1 / float(page_width)))
    ny2 = max(0.0, min(1.0, y_bot_px / float(page_height)))

    nw = max(0.0, nx2 - nx)
    nh = max(0.0, ny2 - ny)
    return (nx, ny, nw, nh)


_RE_IMAGE = re.compile(r"!\[([^\]]*)\]\([^)]+\)")
_RE_LINK = re.compile(r"\[([^\]]+)\]\([^)]+\)")
_RE_HEADING = re.compile(r"^\s{0,3}#{1,6}\s+", re.MULTILINE)
_RE_TABLE_SEP = re.compile(r"^\s*\|?(?:\s*:?-+:?\s*\|)+\s*$", re.MULTILINE)
_RE_HR = re.compile(r"^\s*[-*_]{3,}\s*$", re.MULTILINE)


def markdown_to_plain_text(markdown: str) -> str:
    """Converts Docling Markdown into clean readable plain text."""
    text = markdown.replace("\r\n", "\n")
    text = _RE_IMAGE.sub(r"\1", text)
    text = _RE_LINK.sub(r"\1", text)
    text = _RE_HEADING.sub("", text)
    text = _RE_TABLE_SEP.sub("", text)
    text = _RE_HR.sub("", text)

    lines: list[str] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("|") and line.endswith("|"):
            cells = [c.strip() for c in line.strip("|").split("|")]
            line = "  ".join(c for c in cells if c)
        line = line.replace("**", "").replace("__", "").replace("`", "")
        if line.startswith("> "):
            line = line[2:]
        lines.append(line)

    collapsed: list[str] = []
    blank_run = 0
    for line in lines:
        if not line:
            blank_run += 1
            if blank_run <= 1 and collapsed:
                collapsed.append("")
        else:
            blank_run = 0
            collapsed.append(line)

    return "\n".join(collapsed).strip()
