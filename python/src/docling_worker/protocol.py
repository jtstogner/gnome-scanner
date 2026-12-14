"""JSON protocol models and JSON-lines streaming helpers."""

from __future__ import annotations

import json
from dataclasses import asdict, dataclass, field
from typing import Any, TextIO


@dataclass
class OcrTextBlock:
    text: str
    x: float
    y: float
    w: float
    h: float


@dataclass
class OcrPage:
    page_index: int
    width: float
    height: float
    blocks: list[OcrTextBlock] = field(default_factory=list)


@dataclass
class OcrResult:
    markdown: str
    plain_text: str
    docling_json: dict[str, Any]
    pages: list[OcrPage] = field(default_factory=list)
    html: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "markdown": self.markdown,
            "plain_text": self.plain_text,
            "html": self.html,
            "docling_json": self.docling_json,
            "pages": [
                {
                    "page_index": p.page_index,
                    "width": p.width,
                    "height": p.height,
                    "blocks": [asdict(b) for b in p.blocks],
                }
                for p in self.pages
            ],
        }


@dataclass
class WorkerStatus:
    available: bool
    docling_installed: bool
    python_version: str
    docling_version: str | None
    executable: str
    message: str

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


def emit_event(stream: TextIO, payload: dict[str, Any]) -> None:
    """Writes a single JSON-line event and flushes immediately."""
    stream.write(json.dumps(payload, ensure_ascii=False) + "\n")
    stream.flush()
