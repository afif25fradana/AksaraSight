"""Serialization and disk persistence helpers for OCR document results."""

import dataclasses
import html
import json
from pathlib import Path
import re
from typing import Dict, Optional, Sequence, Set, Union

from core.docx_export import export_to_docx_bytes
from core.models import FormattedOutput, JobConfig, OCRResult, OutputFormat

# Reserved device names on Windows operating systems (case-insensitive)
WINDOWS_RESERVED_NAMES: frozenset[str] = frozenset({
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
})


class _OTSLCell:
    """Internal cell representation for OTSL grid reconstruction."""

    __slots__ = ("cell_type", "text", "colspan", "rowspan")

    def __init__(self, cell_type: str, text: str = "") -> None:
        self.cell_type = cell_type
        self.text = text
        self.colspan = 1
        self.rowspan = 1


_OTSL_TAG_RE = re.compile(r"<(?:fcel|ecel|lcel|ucel|xcel|nl)>")
_OTSL_CELL_OR_SPAN_RE = re.compile(r"<(?:lcel|ucel|xcel|fcel|ecel)>")
_OTSL_SEGMENT_TOKEN_RE = re.compile(
    r"(?P<open_table>(?:<html>\s*<body>\s*)?<table\b[^>]*>)"
    r"|(?P<close_table></table>(?:\s*</body>\s*</html>)?)"
    r"|(?P<nl_blank><nl>[ \t]*\r?\n[ \t]*\r?\n)"
    r"|(?P<trunc_notice>\n\n\[\.\.\.output truncated at token limit\.\.\.\])",
    re.IGNORECASE,
)
_BARE_OTSL_OR_EMPTY_CELL_RE = re.compile(
    r"(?:\s*(?:<(?:fcel|ecel|lcel|ucel|xcel|nl)>|<td></td>|<th></th>)\s*)+",
    re.IGNORECASE,
)
_BARE_TAG_ITEM_RE = re.compile(
    r"<(?:fcel|ecel|lcel|ucel|xcel|nl)>|<td></td>|<th></th>",
    re.IGNORECASE,
)


def trim_repetition_loop(
    text: str,
    *,
    finish_reason_truncated: bool = False,
) -> tuple[str, bool]:
    """Detect and trim degenerate repeating tail loops in OCR model output.

    Scans candidate tails for primitive repeating units (1..200 chars, >= 8 repeats).
    When finish_reason_truncated is False, gates trimming on a >= 120-char repeated-tail
    floor and requires >= 24 consecutive tags for bare OTSL/empty HTML cell units so wide
    legitimate empty rows do not trigger false truncation.
    """
    if not text:
        return text, False

    candidates = [text]
    stripped = text.rstrip()
    if stripped and stripped != text:
        candidates.append(stripped)

    for candidate in candidates:
        n = len(candidate)
        max_period = min(200, n // 8)
        for period in range(1, max_period + 1):
            unit = candidate[-period:]
            count = 1
            pos = n - period
            while pos >= period and candidate[pos - period : pos] == unit:
                count += 1
                pos -= period

            if count < 8:
                continue

            # Skip non-primitive periods (multiples of a smaller repeating unit)
            if period > 1 and unit in (unit + unit)[1:-1]:
                continue

            repeated_chars = period * count
            if not finish_reason_truncated:
                if repeated_chars < 120:
                    continue
                if _BARE_OTSL_OR_EMPTY_CELL_RE.fullmatch(unit):
                    bare_tag_count = count * len(_BARE_TAG_ITEM_RE.findall(unit))
                    if bare_tag_count < 24:
                        continue

            trimmed = candidate[: pos + period] + "\n\n[...output truncated at token limit...]"
            return trimmed, True

    return text, False


def _strip_stray_otsl_tags(text: str) -> str:
    """Replace <nl> with newlines and strip stray OTSL cell/span tags."""
    return _OTSL_CELL_OR_SPAN_RE.sub("", text.replace("<nl>", "\n"))


def _split_otsl_segments(text: str) -> list[str]:
    """Split text into isolated table/prose segments on </table> and outside-<nl> blank lines."""
    tokens = list(_OTSL_SEGMENT_TOKEN_RE.finditer(text))
    if not tokens:
        return [text]

    close_suffix_counts = [0] * (len(tokens) + 1)
    for idx in range(len(tokens) - 1, -1, -1):
        close_suffix_counts[idx] = close_suffix_counts[idx + 1] + (
            1 if tokens[idx].lastgroup == "close_table" else 0
        )

    segments: list[str] = []
    seg_start = 0
    table_depth = 0

    for idx, match in enumerate(tokens):
        kind = match.lastgroup
        if kind == "open_table":
            if close_suffix_counts[idx + 1] > table_depth:
                if table_depth == 0 and match.start() > seg_start:
                    preceding = text[seg_start : match.start()]
                    if _OTSL_TAG_RE.search(preceding):
                        segments.append(preceding)
                        seg_start = match.start()
                table_depth += 1
        elif kind == "close_table":
            if table_depth > 0:
                table_depth -= 1
            if table_depth == 0:
                segments.append(text[seg_start : match.end()])
                seg_start = match.end()
        elif kind == "nl_blank" and table_depth == 0:
            nl_end = match.start() + 4
            segments.append(text[seg_start:nl_end])
            seg_start = match.end()
        elif kind == "trunc_notice" and table_depth == 0:
            if match.start() > seg_start:
                segments.append(text[seg_start : match.start()])
            seg_start = match.start()

    if seg_start < len(text):
        segments.append(text[seg_start:])

    return segments


def _parse_otsl_rows(table_raw: str) -> list[list[_OTSLCell]]:
    """Parse raw OTSL tag stream into a 2D list of _OTSLCell objects."""
    parts = re.split(r"(<fcel>|<ecel>|<lcel>|<ucel>|<xcel>|<nl>)", table_raw)
    rows: list[list[_OTSLCell]] = []
    current_row: list[_OTSLCell] = []
    current_cell: Optional[_OTSLCell] = None

    idx = 1
    while idx < len(parts):
        tag = parts[idx]
        content = parts[idx + 1] if idx + 1 < len(parts) else ""
        idx += 2

        if tag == "<nl>":
            if current_cell is not None:
                current_row.append(current_cell)
                current_cell = None
            if current_row:
                rows.append(current_row)
                current_row = []
        elif tag == "<fcel>":
            if current_cell is not None:
                current_row.append(current_cell)
            current_cell = _OTSLCell("fcel", content.strip())
        elif tag == "<ecel>":
            if current_cell is not None:
                current_row.append(current_cell)
            current_cell = _OTSLCell("ecel", "")
        elif tag in ("<lcel>", "<ucel>", "<xcel>"):
            if current_cell is not None:
                current_row.append(current_cell)
            current_cell = _OTSLCell(tag[1:-1], "")

    if current_cell is not None:
        current_row.append(current_cell)
    if current_row:
        rows.append(current_row)
    return rows


def _should_absorb_leading_cell(
    leading_text: str,
    rows: list[list[_OTSLCell]],
) -> bool:
    """Return True when leading_text before the first OTSL tag is an omitted <fcel>."""
    if not rows or not leading_text.strip() or _OTSL_TAG_RE.search(leading_text):
        return False
    if leading_text.endswith((" ", "\t", ":")):
        return False
    if len(rows) == 1:
        return not leading_text.endswith((".", "!", "?", ";"))
    return len(rows[0]) < max(len(row) for row in rows[1:])


def _convert_otsl_segment(seg: str) -> str:
    """Convert a single isolated OTSL segment into HTML table + surrounding prose."""
    if not _OTSL_TAG_RE.search(seg):
        return seg.strip("\r\n")

    first_match = re.search(r"<fcel>|<ecel>", seg)
    if not first_match:
        return _strip_stray_otsl_tags(seg).strip()

    raw_prefix = seg[:first_match.start()]
    raw_prefix = re.sub(
        r"(?:<html>\s*<body>\s*)?<table\b[^>]*>\s*(?!.*</table>)",
        "",
        raw_prefix,
        flags=re.IGNORECASE | re.DOTALL,
    )
    last_nl_idx = max(raw_prefix.rfind("\n"), raw_prefix.rfind("<nl>"))
    if last_nl_idx == -1:
        prefix_head = ""
        trailing_line = raw_prefix
    elif raw_prefix[last_nl_idx:].startswith("<nl>"):
        prefix_head = raw_prefix[: last_nl_idx + 4]
        trailing_line = raw_prefix[last_nl_idx + 4 :]
    else:
        prefix_head = raw_prefix[: last_nl_idx + 1]
        trailing_line = raw_prefix[last_nl_idx + 1 :]

    span_tail_match = re.search(
        r"(?P<spans>(?:<(?:lcel|ucel|xcel)>[ \t]*)+)$",
        trailing_line,
    )
    if span_tail_match:
        trailing_spans = span_tail_match.group("spans")
        leading_text = trailing_line[: span_tail_match.start("spans")]
    else:
        trailing_spans = ""
        leading_text = trailing_line

    table_part = seg[first_match.start():]
    suffix = ""
    table_split = re.split(
        r"</table>(?:\s*</body>\s*</html>)?",
        table_part,
        maxsplit=1,
        flags=re.IGNORECASE,
    )
    if len(table_split) == 2:
        table_raw, suffix = table_split
        suffix = _strip_stray_otsl_tags(suffix)
    else:
        table_raw = table_part

    if not leading_text.strip():
        prefix = _strip_stray_otsl_tags(prefix_head)
        rows = _parse_otsl_rows(trailing_spans + table_raw)
    else:
        rows_with_spans = _parse_otsl_rows(trailing_spans + table_raw)
        if _should_absorb_leading_cell(leading_text, rows_with_spans):
            rows = rows_with_spans
            rows[0].insert(0, _OTSLCell("fcel", leading_text.strip()))
            prefix = _strip_stray_otsl_tags(prefix_head)
        else:
            prefix = _strip_stray_otsl_tags(raw_prefix)
            rows = _parse_otsl_rows(table_raw) if trailing_spans else rows_with_spans

    if not rows:
        return seg

    num_rows = len(rows)
    num_cols = max(len(row) for row in rows)
    for row in rows:
        while len(row) < num_cols:
            row.append(_OTSLCell("ecel", ""))

    consumed: set[tuple[int, int]] = set()
    placements: list[tuple[int, int, _OTSLCell]] = []
    grid_text: list[list[str]] = [[""] * num_cols for _ in range(num_rows)]

    for r in range(num_rows):
        for c in range(num_cols):
            if (r, c) in consumed:
                continue
            cell = rows[r][c]
            if cell.cell_type in ("fcel", "ecel"):
                colspan = 1
                while (
                    c + colspan < num_cols
                    and (r, c + colspan) not in consumed
                    and rows[r][c + colspan].cell_type == "lcel"
                ):
                    colspan += 1

                rowspan = 1
                while r + rowspan < num_rows:
                    row_valid = True
                    for dc in range(colspan):
                        if (r + rowspan, c + dc) in consumed:
                            row_valid = False
                            break
                        target_type = rows[r + rowspan][c + dc].cell_type
                        if dc == 0:
                            if target_type != "ucel":
                                row_valid = False
                                break
                        elif target_type in ("fcel", "ecel"):
                            row_valid = False
                            break
                    if not row_valid:
                        break
                    rowspan += 1

                cell.colspan = colspan
                cell.rowspan = rowspan
                for dr in range(rowspan):
                    for dc in range(colspan):
                        consumed.add((r + dr, c + dc))
                        grid_text[r + dr][c + dc] = cell.text
                placements.append((r, c, cell))
            else:
                consumed.add((r, c))
                placements.append((r, c, _OTSLCell("ecel", "")))

    effective_cols = num_cols
    while effective_cols > 1 and all(
        grid_text[r][effective_cols - 1] == "" for r in range(num_rows)
    ):
        effective_cols -= 1

    row_placements: list[list[tuple[int, _OTSLCell]]] = [[] for _ in range(num_rows)]
    for r, c, cell in placements:
        if c < effective_cols:
            row_placements[r].append((c, cell))

    table_lines = ["<table>"]
    for r in range(num_rows):
        if row_placements[r]:
            table_lines.append("  <tr>")
            for c, cell in row_placements[r]:
                emitted_colspan = min(cell.colspan, effective_cols - c)
                attrs = []
                if emitted_colspan > 1:
                    attrs.append(f'colspan="{emitted_colspan}"')
                if cell.rowspan > 1:
                    attrs.append(f'rowspan="{cell.rowspan}"')
                attr_str = f" {' '.join(attrs)}" if attrs else ""
                escaped_text = (
                    html.escape(cell.text)
                    .replace("\r\n", "\n")
                    .replace("\r", "\n")
                    .replace("\n", "<br />")
                )
                table_lines.append(f"    <td{attr_str}>{escaped_text}</td>")
            table_lines.append("  </tr>")
        else:
            table_lines.append("  <tr></tr>")
    table_lines.append("</table>")
    table_html = "\n".join(table_lines)

    result = ""
    if prefix.strip():
        result += prefix.strip("\r\n").rstrip() + "\n\n"
    result += table_html
    if suffix.strip():
        result += "\n\n" + suffix.lstrip()
    return result


def convert_otsl_to_html(otsl_text: str) -> str:
    """Convert OTSL (Open Table Structure Language) string into standard HTML table.

    Supports <fcel> (filled cell), <ecel> (empty cell), <lcel> (left merge/colspan),
    <ucel> (upper merge/rowspan), <xcel> (cross merge), and <nl> (newline/row break).
    If no OTSL tags are detected, returns otsl_text unchanged.
    """
    if not otsl_text or not _OTSL_TAG_RE.search(otsl_text):
        return otsl_text

    segments = _split_otsl_segments(otsl_text)
    rendered: list[str] = []
    for seg in segments:
        converted = _convert_otsl_segment(seg)
        if converted.strip():
            rendered.append(converted)

    return "\n\n".join(rendered) if rendered else ""


def sanitize_filename_stem(stem: str) -> str:
    """Sanitize a file stem for cross-platform filesystem safety.

    - Replaces forbidden filesystem characters (< > : " / \\ | ? *) with underscores.
    - Strips trailing periods and spaces (which Windows NTFS silently discards or rejects).
    - Escapes Windows DOS device reserved names (CON, PRN, AUX, NUL, COM1-9, LPT1-9)
      by prefixing with an underscore.
    - Falls back to 'ocr_result' if the stem becomes empty.

    Args:
        stem: Raw string stem candidate.

    Returns:
        str: Cleaned, safe filename stem.
    """
    cleaned = re.sub(r'[<>:"/\\|?*]', "_", stem.strip())
    cleaned = cleaned.rstrip(". ")
    if not cleaned:
        cleaned = "ocr_result"

    if cleaned.upper() in WINDOWS_RESERVED_NAMES:
        cleaned = f"_{cleaned}"

    return cleaned


def resolve_unique_stem(
    base_stem: str,
    output_dir: Union[str, Path],
    used_stems: Optional[Set[str]] = None,
    extensions: Optional[Union[str, Sequence[str], Set[str]]] = None,
) -> str:
    """Resolve a collision-free, cross-platform sanitized file stem.

    Checks collisions against:
    1. Pre-existing files in output_dir matching the target extensions.
    2. Other stems claimed in the current process/batch (via used_stems tracking set).

    Note on atomicity:
        This check relies on filesystem existence checks and in-memory tracking. It does
        not acquire filesystem-level locks or guarantee atomic reservation against
        concurrent external processes writing to the same directory simultaneously.

    Args:
        base_stem: Proposed filename stem.
        output_dir: Target destination folder.
        used_stems: Optional set of stems already claimed in this batch. Updated in-place.
        extensions: Optional extension or collection of extensions to check for collisions
            (e.g. (".docx",) or [".md", ".json"]). Defaults to (".md", ".json", ".docx")
            for backward compatibility. Extensions are normalized with a leading dot.

    Returns:
        str: A safe, unique file stem.
    """
    out_dir = Path(output_dir)
    safe_base = sanitize_filename_stem(base_stem)
    stem = safe_base
    counter = 1

    tracked_stems = used_stems if used_stems is not None else set()

    if extensions is None:
        target_exts: tuple[str, ...] = (".md", ".json", ".docx")
    elif isinstance(extensions, str):
        cleaned_ext = extensions.strip()
        target_exts = (cleaned_ext if cleaned_ext.startswith(".") else f".{cleaned_ext}",)
    else:
        target_exts = tuple(
            dict.fromkeys(
                ext.strip() if ext.strip().startswith(".") else f".{ext.strip()}"
                for ext in extensions
            )
        )

    while (
        stem in tracked_stems
        or any((out_dir / f"{stem}{ext}").exists() for ext in target_exts)
    ):
        counter += 1
        stem = f"{safe_base}_{counter}"

    tracked_stems.add(stem)
    return stem


def sanitize_export_path(
    file_path: Union[str, Path],
    base_dir: Optional[Union[str, Path]] = None,
) -> str:
    """Sanitize a document file path for exported artifacts to avoid leaking user home paths.

    Attempts to relativize the path to base_dir (or Path.cwd()). If the path lies outside
    that base directory, attempts to relativize to Path.home() (stripping the OS username/home
    prefix), and falls back to Path(file_path).name if across drives or un-relativizable.

    Args:
        file_path: Raw source document path.
        base_dir: Optional reference directory to relativize against (defaults to Path.cwd()).

    Returns:
        str: Relativized and privacy-safe path representation using standard forward slashes.
    """
    raw = str(file_path)
    if not raw or raw in ("<in-memory>", "<bytes>"):
        return raw

    try:
        target = Path(file_path).resolve()
    except Exception:
        return Path(raw).name

    # 1. Try relative to base_dir or cwd
    try:
        ref_dir = Path(base_dir if base_dir is not None else Path.cwd()).resolve()
        return str(target.relative_to(ref_dir)).replace("\\", "/")
    except (ValueError, RuntimeError):
        pass

    # 2. Try relative to user home directory (strips C:/Users/<username>)
    try:
        home_dir = Path.home().resolve()
        return str(target.relative_to(home_dir)).replace("\\", "/")
    except (ValueError, RuntimeError):
        pass

    # 3. Fallback to bare filename if across drives or non-relativizable
    return target.name


def sanitize_export_error(
    error: Optional[str],
    file_path: Optional[Union[str, Path]] = None,
    base_dir: Optional[Union[str, Path]] = None,
) -> Optional[str]:
    """Sanitize an error string in exported JSON to avoid leaking local user home paths.

    Args:
        error: Raw error message string.
        file_path: Optional associated document path to match and relativize.
        base_dir: Optional reference directory for path relativization.

    Returns:
        Optional[str]: Sanitized error message without absolute user home paths.
    """
    if not error:
        return error

    sanitized = str(error)

    # 1. If file_path is provided, replace occurrences of its raw and resolved forms
    if file_path and str(file_path) not in ("<in-memory>", "<bytes>", ""):
        raw_str = str(file_path)
        sanitized_path = sanitize_export_path(file_path, base_dir=base_dir)

        variants = {raw_str, raw_str.replace("\\", "/"), raw_str.replace("/", "\\")}
        try:
            resolved_str = str(Path(file_path).resolve())
            variants.update({resolved_str, resolved_str.replace("\\", "/"), resolved_str.replace("/", "\\")})
        except Exception:
            pass

        for var in sorted(variants, key=len, reverse=True):
            if var and var in sanitized:
                sanitized = sanitized.replace(var, sanitized_path)

    # 2. Defense-in-depth: replace user home directory if still present
    try:
        home_dir = str(Path.home().resolve())
        if home_dir and home_dir in sanitized:
            sanitized = sanitized.replace(home_dir, "~")
        home_dir_fwd = home_dir.replace("\\", "/")
        if home_dir_fwd and home_dir_fwd in sanitized:
            sanitized = sanitized.replace(home_dir_fwd, "~")
    except Exception:
        pass

    return sanitized


def _reconstruct_sanitized_exception(
    exc: Exception,
    file_path: Optional[Union[str, Path]] = None,
    base_dir: Optional[Union[str, Path]] = None,
) -> Exception:
    """Reconstruct an exception with sanitized path representation without crashing or losing OSError attributes.

    For OSError / PermissionError / FileNotFoundError instances with standard (errno, strerror, filename)
    signatures, reconstructs with sanitized filename and message while preserving errno.
    For other exception types, attempts reconstruction with the sanitized string or safely falls back
    to OSError(sanitized_str) to prevent TypeError on custom exception signatures.
    """
    raw_str = str(exc)
    sanitized_str = sanitize_export_error(raw_str, file_path=file_path, base_dir=base_dir) or raw_str

    if isinstance(exc, OSError):
        errno_val = getattr(exc, "errno", None)
        strerror_val = getattr(exc, "strerror", None)
        filename_val = getattr(exc, "filename", None)
        if errno_val is not None and strerror_val is not None and filename_val is not None:
            sanitized_fn = sanitize_export_path(filename_val, base_dir=base_dir)
            sanitized_err = sanitize_export_error(strerror_val, file_path=file_path, base_dir=base_dir) or strerror_val
            try:
                # Reconstruct standard OS exception preserving errno, strerror, and sanitized filename
                new_exc = type(exc)(errno_val, sanitized_err, sanitized_fn)
                return new_exc
            except Exception:
                pass

    try:
        return type(exc)(sanitized_str)
    except Exception:
        return OSError(sanitized_str)


def format_output(
    result: OCRResult,
    output_format: OutputFormat,
    sanitize_path: bool = False,
    base_dir: Optional[Union[str, Path]] = None,
) -> FormattedOutput:
    """Format an OCRResult into output strings or bytes according to the requested format.

    Reuses OCRResult.markdown, OCRResult.to_json(), and export_to_docx_bytes()
    without duplicating formatting or joining logic.

    Args:
        result: Aggregated document OCRResult instance.
        output_format: Target format (MARKDOWN, JSON, BOTH, or DOCX).
        sanitize_path: If True, relativizes file_path in exported JSON and DOCX to avoid leaking
            local user home directories.
        base_dir: Optional reference directory for path relativization.

    Returns:
        FormattedOutput: Mapping of format name ('markdown', 'json', 'docx')
            to serialized content (strings for markdown/json, binary bytes for docx).
    """
    outputs: FormattedOutput = {}

    if output_format in (OutputFormat.MARKDOWN, OutputFormat.BOTH):
        outputs["markdown"] = result.markdown

    if output_format in (OutputFormat.JSON, OutputFormat.BOTH):
        if sanitize_path:
            data = result.to_dict()
            data["file_path"] = sanitize_export_path(result.file_path, base_dir=base_dir)
            if data.get("error"):
                data["error"] = sanitize_export_error(data["error"], file_path=result.file_path, base_dir=base_dir)
            for page_dict in data.get("pages", []):
                if page_dict.get("error"):
                    page_dict["error"] = sanitize_export_error(
                        page_dict["error"], file_path=result.file_path, base_dir=base_dir
                    )
            outputs["json"] = json.dumps(data, indent=2, ensure_ascii=False)
        else:
            outputs["json"] = result.to_json()

    if output_format == OutputFormat.DOCX:
        if sanitize_path and result.error:
            sanitized_err = sanitize_export_error(result.error, file_path=result.file_path, base_dir=base_dir)
            sanitized_result = dataclasses.replace(result, error=sanitized_err)
            outputs["docx"] = export_to_docx_bytes(sanitized_result)
        else:
            outputs["docx"] = export_to_docx_bytes(result)

    return outputs


def save_artifacts(
    result: OCRResult,
    config: JobConfig,
    output_dir: Union[str, Path],
    base_name: Optional[str] = None,
    used_stems: Optional[Set[str]] = None,
    sanitize_path: bool = True,
    base_dir: Optional[Union[str, Path]] = None,
) -> Dict[str, Path]:
    """Persist formatted OCR outputs to disk files with collision safety.

    Determines file stem from base_name or result.file_path, ensures the target
    directory exists, guarantees collision-free unique stems, and writes the configured
    format artifacts as UTF-8 files (for text) or binary files (for docx).

    Args:
        result: Aggregated document OCRResult.
        config: Job configuration specifying target output_format.
        output_dir: Destination folder path.
        base_name: Optional explicit base filename stem without extension.
        used_stems: Optional set tracking stems allocated within an export batch.
        sanitize_path: Whether to relativize file_path in exported JSON (default True).
        base_dir: Optional reference directory for path relativization.

    Returns:
        Dict[str, Path]: Mapping of format name to absolute Path of each created file.
    """
    out_dir = Path(output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    if base_name:
        candidate_stem = base_name.strip()
    else:
        src_path = str(result.file_path)
        if src_path and src_path not in ("<in-memory>", "<bytes>", ""):
            candidate_stem = Path(src_path).stem
        else:
            candidate_stem = "ocr_result"

    format_extensions: Dict[OutputFormat, Sequence[str]] = {
        OutputFormat.MARKDOWN: (".md",),
        OutputFormat.JSON: (".json",),
        OutputFormat.BOTH: (".md", ".json"),
        OutputFormat.DOCX: (".docx",),
    }
    try:
        active_exts = format_extensions.get(OutputFormat(config.output_format), (".md", ".json", ".docx"))
    except (ValueError, TypeError):
        active_exts = (".md", ".json", ".docx")

    safe_stem = resolve_unique_stem(
        candidate_stem,
        output_dir=out_dir,
        used_stems=used_stems,
        extensions=active_exts,
    )

    formatted = format_output(
        result,
        config.output_format,
        sanitize_path=sanitize_path,
        base_dir=base_dir,
    )
    saved_paths: Dict[str, Path] = {}

    targets = [
        ("markdown", ".md", False),
        ("json", ".json", False),
        ("docx", ".docx", True),
    ]
    for fmt_key, ext, is_binary in targets:
        if fmt_key in formatted:
            target_file = out_dir / f"{safe_stem}{ext}"
            temp_file = target_file.with_suffix(f"{ext}.tmp")
            try:
                if is_binary:
                    temp_file.write_bytes(formatted[fmt_key])  # type: ignore[arg-type]
                else:
                    temp_file.write_text(formatted[fmt_key], encoding="utf-8")  # type: ignore[arg-type]
                temp_file.replace(target_file)
            except Exception as exc:
                temp_file.unlink(missing_ok=True)
                if sanitize_path:
                    raise _reconstruct_sanitized_exception(exc, file_path=result.file_path, base_dir=base_dir) from None
                raise
            saved_paths[fmt_key] = target_file.resolve()

    return saved_paths
