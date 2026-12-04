#!/usr/bin/env python3
"""Deterministic, offline Mermaid syntax and complexity linter.

Supports `.mmd` files and `.md` files (extracting ```mermaid fenced blocks).
Uses only the Python standard library; optional `--mmdc` validation invokes
`mmdc` with `shell=False` if installed on PATH.
"""
from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Iterable

MAX_FLOWCHART_NODES = 30
MAX_SUBGRAPH_DEPTH = 3

MERMAID_FENCE_START = re.compile(r"^\s*```mermaid\s*$")
FENCE_END = re.compile(r"^\s*```\s*$")

BLOCK_OPEN_FLOWCHART = re.compile(r"^\s*subgraph\b")
BLOCK_OPEN_SEQUENCE = re.compile(
    r"^\s*(?:loop|alt|opt|par|critical|break|rect)\b"
)
BLOCK_END = re.compile(r"^\s*end\s*$")

LEGACY_GRAPH = re.compile(r"^\s*graph\s+(?:TB|TD|BT|RL|LR)\b")
FLOWCHART_DECL = re.compile(r"^\s*flowchart\s+(?:TB|TD|BT|RL|LR)\b")
SEQUENCE_DECL = re.compile(r"^\s*sequenceDiagram\b")

# Sequence activation shorthand: A->>+B:, A-->>-B:, A->+B:, A-->-B:
SEQ_ACTIVATE_SHORTHAND = re.compile(
    r"^\s*(?P<src>[A-Za-z_](?:[A-Za-z0-9_]|-(?![->x\)]))*)\s*"
    r"(?:--?>>|--?>|--?x|--?\))\s*"
    r"(?P<op>[+-])(?P<dst>[A-Za-z_][\w-]*)\s*:"
)
SEQ_ACTIVATE_EXPLICIT = re.compile(r"^\s*activate\s+(?P<actor>[A-Za-z_][\w-]*)\s*$")
SEQ_DEACTIVATE_EXPLICIT = re.compile(r"^\s*deactivate\s+(?P<actor>[A-Za-z_][\w-]*)\s*$")

# Node definitions / references in flowcharts
# Matches ID followed by a shape opener: [, (, {, ((, ([, [(, {{, [[
NODE_SHAPE_RE = re.compile(
    r"(?<![A-Za-z0-9_-])([A-Za-z_][A-Za-z0-9_-]*)\s*"
    r"(?:"
    r"\(\[[^\]]*\]\)"          # stadium ([...])
    r"|\[\([^\)]*\)\]"         # cylinder [(...)]
    r"|\[\[[^\]]*\]\]"         # subroutine [[...]]
    r"|\{\{[^}]*\}\}"          # hexagon {{...}}
    r"|\(\([^)]*\)\)"          # circle ((...))
    r"|\[(?:\"[^\"]*\"|[^\]\n]*)\]"  # square [...]
    r"|\{(?:\"[^\"]*\"|[^}\n]*)\}"   # diamond {...}
    r"|\((?:\"[^\"]*\"|[^)\n]*)\)"   # rounded (...)
    r")"
)

# Square-bracket node label: ID["..."] or ID[...] (respects quoted strings containing ']')
SQUARE_LABEL_RE = re.compile(
    r"(?<![A-Za-z0-9_-])(?P<id>[A-Za-z_][A-Za-z0-9_-]*)\[(?P<body>\"(?:\\.|[^\"\n])*\"|[^\]\n]+)\]"
)

# Edge endpoints for node counting
EDGE_SPLIT_RE = re.compile(
    r"\s*(?:--+\>|--+\||-\.-\>?|==+\>|---|-\.-)\s*(?:\|[^|]*\|\s*)?"
)

FLOWCHART_KEYWORDS = {
    "flowchart",
    "graph",
    "subgraph",
    "end",
    "classDef",
    "class",
    "style",
    "linkStyle",
    "click",
    "direction",
    "TB",
    "TD",
    "BT",
    "RL",
    "LR",
}


@dataclass
class Issue:
    file: str
    block: int
    line: int
    severity: str  # "error" | "warning" | "info"
    rule: str
    message: str


@dataclass
class MermaidBlock:
    index: int
    start_line: int
    content: str


def extract_blocks(path: Path, text: str) -> list[MermaidBlock]:
    """Extract Mermaid blocks from .md or treat .mmd/stdin as a single block."""
    if path.suffix.lower() in {".md", ".markdown"}:
        blocks: list[MermaidBlock] = []
        lines = text.splitlines()
        in_block = False
        start_line = 0
        buf: list[str] = []
        for idx, line in enumerate(lines, start=1):
            if not in_block and MERMAID_FENCE_START.match(line):
                in_block = True
                start_line = idx + 1
                buf = []
            elif in_block and FENCE_END.match(line):
                blocks.append(
                    MermaidBlock(
                        index=len(blocks) + 1,
                        start_line=start_line,
                        content="\n".join(buf),
                    )
                )
                in_block = False
                buf = []
            elif in_block:
                buf.append(line)
        return blocks
    return [MermaidBlock(index=1, start_line=1, content=text)]


def _strip_quoted_strings(line: str) -> str:
    return re.sub(r'"[^"]*"', '""', line)


def _detect_diagram_type(lines: list[str]) -> str:
    for raw in lines:
        s = raw.strip()
        if not s or s.startswith("%%"):
            continue
        if FLOWCHART_DECL.match(s) or LEGACY_GRAPH.match(s):
            return "flowchart"
        if SEQUENCE_DECL.match(s):
            return "sequence"
        if s.startswith("classDiagram"):
            return "class"
        if s.startswith("stateDiagram"):
            return "state"
        if s.startswith("erDiagram"):
            return "er"
        return "other"
    return "unknown"


def _check_square_labels(
    file_label: str, block: MermaidBlock, line_no: int, line: str
) -> list[Issue]:
    issues: list[Issue] = []
    stripped = line.strip()
    if stripped.startswith(("%%", "classDef ", "linkStyle ", "style ", "class ", "subgraph ")):
        return issues

    # Remove edge labels |...| so brackets inside edge labels aren't misparsed as node IDs
    cleaned = re.sub(r"\|\"[^\"]*\"\|", "| |", line)
    cleaned = re.sub(r"\|[^|\n]*\|", "| |", cleaned)

    for match in SQUARE_LABEL_RE.finditer(cleaned):
        node_id = match.group("id")
        body = match.group("body")
        if node_id in FLOWCHART_KEYWORDS:
            continue
        # Skip valid Mermaid special bracket shapes: [(...)], [[...]], [/.../], [\...\]
        if (
            (body.startswith("(") and body.endswith(")"))
            or (body.startswith("[") and body.endswith("]"))
            or (body.startswith("/") and (body.endswith("/") or body.endswith("\\")))
            or (body.startswith("\\") and (body.endswith("/") or body.endswith("\\")))
        ):
            continue
        # Properly quoted label: ["..."]
        if body.startswith('"') and body.endswith('"') and len(body) >= 2:
            continue
        # Unquoted label with special syntax characters
        if any(ch in body for ch in ("(", ")", "{", "}", "<", ">", "|")):
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=line_no,
                    severity="error",
                    rule="unquoted-special-label",
                    message=(
                        f"Node '{node_id}' has unquoted special characters in label '[{body}]'; "
                        f"wrap in double quotes: {node_id}[\"...\"]"
                    ),
                )
            )
    return issues


def _collect_flowchart_nodes(line: str, nodes: set[str]) -> None:
    stripped = line.strip()
    if not stripped or stripped.startswith(("%%", "classDef ", "linkStyle ", "style ", "class ", "direction ", "subgraph ", "end", "flowchart ", "graph ")):
        return
    # Remove :::class suffixes and quoted edge labels before scanning IDs
    no_class = re.sub(r":::[A-Za-z_][A-Za-z0-9_-]*", "", stripped)
    for m in NODE_SHAPE_RE.finditer(no_class):
        nid = m.group(1)
        if nid not in FLOWCHART_KEYWORDS:
            nodes.add(nid)
    # Also capture bare node IDs on edges like `A --> B`
    if re.search(r"-->|---|-\.->|-\.-|==>", no_class):
        parts = EDGE_SPLIT_RE.split(no_class)
        for part in parts:
            m = re.match(r"^\s*([A-Za-z_][A-Za-z0-9_-]*)", part)
            if m and m.group(1) not in FLOWCHART_KEYWORDS:
                nodes.add(m.group(1))


def lint_block(file_label: str, block: MermaidBlock) -> list[Issue]:
    issues: list[Issue] = []
    lines = block.content.splitlines()
    if not lines:
        return issues

    # 1. %%{init} placement must be line 1 of block if present
    for offset, raw in enumerate(lines):
        if "%%{init" in raw and offset > 0:
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=block.start_line + offset,
                    severity="error",
                    rule="init-placement",
                    message="%%{init} directive must be on line 1 of the Mermaid block (no leading blank lines or text).",
                )
            )

    diagram_type = _detect_diagram_type(lines)
    block_stack: list[tuple[str, int]] = []
    max_subgraph_depth = 0
    flowchart_nodes: set[str] = set()
    active_counts: dict[str, int] = {}
    last_seq_line = block.start_line

    for offset, raw in enumerate(lines):
        line_no = block.start_line + offset
        stripped = raw.strip()
        if not stripped or stripped.startswith("%%"):
            continue

        # 2. Legacy `graph` warning
        if LEGACY_GRAPH.match(stripped):
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=line_no,
                    severity="warning",
                    rule="legacy-graph",
                    message="Legacy 'graph' declaration detected; prefer 'flowchart' for better subgraph and renderer support.",
                )
            )

        if diagram_type == "flowchart":
            # 3. Literal \n inside flowchart labels
            if r"\n" in stripped and not stripped.startswith(("classDef ", "linkStyle ", "style ")):
                # Check inside brackets/braces/parens (label regions)
                if re.search(r"[\[\(\{][^\]\)\}]*\\n", stripped):
                    issues.append(
                        Issue(
                            file=file_label,
                            block=block.index,
                            line=line_no,
                            severity="error",
                            rule="flowchart-escaped-newline",
                            message="Literal '\\n' found in flowchart label; use '<br/>' for line breaks in flowcharts.",
                        )
                    )

            # 4. Unquoted special chars in square-bracket labels
            issues.extend(_check_square_labels(file_label, block, line_no, raw))

            # 5. Subgraph balance & depth
            if BLOCK_OPEN_FLOWCHART.match(stripped):
                block_stack.append(("subgraph", line_no))
                if len(block_stack) > max_subgraph_depth:
                    max_subgraph_depth = len(block_stack)
            elif BLOCK_END.match(stripped):
                if not block_stack:
                    issues.append(
                        Issue(
                            file=file_label,
                            block=block.index,
                            line=line_no,
                            severity="error",
                            rule="unbalanced-blocks",
                            message="Unexpected 'end' with no matching opening 'subgraph'.",
                        )
                    )
                else:
                    block_stack.pop()

            _collect_flowchart_nodes(raw, flowchart_nodes)

        elif diagram_type == "sequence":
            last_seq_line = line_no
            # 5. Sequence block balance (loop/alt/opt/par/critical/break/rect vs end)
            if BLOCK_OPEN_SEQUENCE.match(stripped):
                kw = stripped.split()[0]
                block_stack.append((kw, line_no))
            elif BLOCK_END.match(stripped):
                if not block_stack:
                    issues.append(
                        Issue(
                            file=file_label,
                            block=block.index,
                            line=line_no,
                            severity="error",
                            rule="unbalanced-blocks",
                            message="Unexpected 'end' with no matching sequence block opener.",
                        )
                    )
                else:
                    block_stack.pop()

            # 6. Sequence activation balancing (+ / - and activate / deactivate)
            m_short = SEQ_ACTIVATE_SHORTHAND.match(raw)
            if m_short:
                op = m_short.group("op")
                src = m_short.group("src")
                dst = m_short.group("dst")
                if op == "+":
                    active_counts[dst] = active_counts.get(dst, 0) + 1
                else:
                    # In Mermaid `B-->>-A:`, `-` deactivates the sender `B` (`src`)
                    if active_counts.get(src, 0) <= 0:
                        issues.append(
                            Issue(
                                file=file_label,
                                block=block.index,
                                line=line_no,
                                severity="error",
                                rule="unbalanced-activations",
                                message=f"Deactivation '-' on '{src}' without a matching '+' activation.",
                            )
                        )
                    else:
                        active_counts[src] -= 1
            else:
                m_act = SEQ_ACTIVATE_EXPLICIT.match(raw)
                m_deact = SEQ_DEACTIVATE_EXPLICIT.match(raw)
                if m_act:
                    actor = m_act.group("actor")
                    active_counts[actor] = active_counts.get(actor, 0) + 1
                elif m_deact:
                    actor = m_deact.group("actor")
                    if active_counts.get(actor, 0) <= 0:
                        issues.append(
                            Issue(
                                file=file_label,
                                block=block.index,
                                line=line_no,
                                severity="error",
                                rule="unbalanced-activations",
                                message=f"Explicit 'deactivate {actor}' without a matching activation.",
                            )
                        )
                    else:
                        active_counts[actor] -= 1

    # Check unclosed blocks
    for kw, opened_line in block_stack:
        issues.append(
            Issue(
                file=file_label,
                block=block.index,
                line=opened_line,
                severity="error",
                rule="unbalanced-blocks",
                message=f"Unclosed '{kw}' block opened on line {opened_line}; missing matching 'end'.",
            )
        )

    # Check unclosed sequence activations
    if diagram_type == "sequence":
        for actor, count in sorted(active_counts.items()):
            if count > 0:
                issues.append(
                    Issue(
                        file=file_label,
                        block=block.index,
                        line=last_seq_line,
                        severity="error",
                        rule="unbalanced-activations",
                        message=f"Participant '{actor}' has {count} unclosed '+' activation(s); missing matching '-'.",
                    )
                )

    # Check subgraph depth and node count thresholds
    if diagram_type == "flowchart":
        if max_subgraph_depth > MAX_SUBGRAPH_DEPTH:
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=block.start_line,
                    severity="warning",
                    rule="max-subgraph-depth",
                    message=(
                        f"Subgraph nesting depth is {max_subgraph_depth} "
                        f"(recommended <= {MAX_SUBGRAPH_DEPTH})."
                    ),
                )
            )
        if len(flowchart_nodes) > MAX_FLOWCHART_NODES:
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=block.start_line,
                    severity="warning",
                    rule="node-count-limit",
                    message=(
                        f"Diagram contains {len(flowchart_nodes)} nodes "
                        f"(recommended <= {MAX_FLOWCHART_NODES}); split into C4 L1/L2/L3 layers."
                    ),
                )
            )

    return issues


def run_mmdc_check(file_label: str, block: MermaidBlock, mmdc_path: str) -> list[Issue]:
    issues: list[Issue] = []
    with tempfile.TemporaryDirectory(prefix="sogo-mermaid-") as tmpdir:
        in_path = Path(tmpdir) / "diagram.mmd"
        out_path = Path(tmpdir) / "diagram.svg"
        in_path.write_text(block.content + "\n", encoding="utf-8")
        proc = subprocess.run(
            [mmdc_path, "-i", str(in_path), "-o", str(out_path)],
            shell=False,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout or "mmdc failed").strip().splitlines()
            issues.append(
                Issue(
                    file=file_label,
                    block=block.index,
                    line=block.start_line,
                    severity="error",
                    rule="mmdc-render",
                    message=f"mmdc render failed: {err[0] if err else 'unknown error'}",
                )
            )
    return issues


def lint_paths(
    paths: Iterable[Path], use_mmdc: bool = False
) -> tuple[list[Issue], int]:
    all_issues: list[Issue] = []
    total_blocks = 0
    mmdc_path = shutil.which("mmdc") if use_mmdc else None
    if use_mmdc and not mmdc_path:
        all_issues.append(
            Issue(
                file="<env>",
                block=0,
                line=0,
                severity="warning",
                rule="mmdc-missing",
                message="--mmdc requested, but 'mmdc' was not found on PATH; skipped CLI render check.",
            )
        )

    for path in paths:
        text = path.read_text(encoding="utf-8")
        blocks = extract_blocks(path, text)
        total_blocks += len(blocks)
        for blk in blocks:
            all_issues.extend(lint_block(str(path), blk))
            if mmdc_path:
                all_issues.extend(run_mmdc_check(str(path), blk, mmdc_path))

    return all_issues, total_blocks


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Deterministic offline Mermaid syntax and complexity linter."
    )
    parser.add_argument(
        "files",
        nargs="+",
        help="One or more .mmd or .md files to lint.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Treat warnings as errors (non-zero exit code).",
    )
    parser.add_argument(
        "--mmdc",
        action="store_true",
        help="Also validate each diagram using mmdc if installed on PATH.",
    )
    args = parser.parse_args(argv)

    paths = [Path(f) for f in args.files]
    missing = [str(p) for p in paths if not p.is_file()]
    if missing:
        msg = f"File(s) not found: {', '.join(missing)}"
        if args.json:
            print(json.dumps({"ok": False, "error": msg, "issues": []}, indent=2))
        else:
            print(f"ERROR: {msg}", file=sys.stderr)
        return 2

    issues, total_blocks = lint_paths(paths, use_mmdc=args.mmdc)
    errors = sum(1 for i in issues if i.severity == "error")
    warnings = sum(1 for i in issues if i.severity == "warning")
    ok = errors == 0 and (not args.strict or warnings == 0)

    if args.json:
        payload = {
            "ok": ok,
            "summary": {
                "files": len(paths),
                "blocks": total_blocks,
                "errors": errors,
                "warnings": warnings,
            },
            "issues": [asdict(i) for i in issues],
        }
        print(json.dumps(payload, indent=2))
    else:
        for i in issues:
            loc = f"{i.file}:{i.line}" if i.line else i.file
            print(f"[{i.severity.upper()}] {loc} (block {i.block}, {i.rule}): {i.message}")
        status = "OK" if ok else "FAILED"
        print(
            f"Mermaid lint {status}: {total_blocks} block(s), "
            f"{errors} error(s), {warnings} warning(s)."
        )

    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
