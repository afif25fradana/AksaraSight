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


def _strip_stray_otsl_tags(text: str) -> str:
    """Replace <nl> with newlines and strip stray OTSL cell/span tags."""
    return _OTSL_CELL_OR_SPAN_RE.sub("", text.replace("<nl>", "\n"))


def convert_otsl_to_html(otsl_text: str) -> str:
    """Convert OTSL (Open Table Structure Language) string into standard HTML table.

    Supports <fcel> (filled cell), <ecel> (empty cell), <lcel> (left merge/colspan),
    <ucel> (upper merge/rowspan), <xcel> (cross merge), and <nl> (newline/row break).
    If no OTSL tags are detected, returns otsl_text unchanged.
    """
    if not otsl_text:
        return otsl_text

    first_match = re.search(r"<fcel>|<ecel>", otsl_text)
    if not first_match:
        if _OTSL_TAG_RE.search(otsl_text):
            return _strip_stray_otsl_tags(otsl_text).strip()
        return otsl_text

    prefix = otsl_text[:first_match.start()]
    prefix = re.sub(r"(?:<html>\s*<body>\s*)?<table>\s*(?!.*</table>)", "", prefix, flags=re.IGNORECASE | re.DOTALL)
    prefix = _strip_stray_otsl_tags(prefix)

    table_part = otsl_text[first_match.start():]
    suffix = ""
    table_split = re.split(r"</table>(?:\s*</body>\s*</html>)?", table_part, maxsplit=1, flags=re.IGNORECASE)
    if len(table_split) == 2:
        table_raw, suffix = table_split
        suffix = _strip_stray_otsl_tags(suffix)
    else:
        table_raw = table_part

    tag_pattern = re.compile(r"(<fcel>|<ecel>|<lcel>|<ucel>|<xcel>|<nl>)")
    parts = tag_pattern.split(table_raw)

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

    if not rows:
        return otsl_text

    num_rows = len(rows)
    for r in range(num_rows):
        num_cols = len(rows[r])
        for c in range(num_cols):
            cell = rows[r][c]
            if cell.cell_type in ("fcel", "ecel"):
                # Calculate colspan via consecutive <lcel> to the right
                colspan = 1
                while c + colspan < num_cols and rows[r][c + colspan].cell_type == "lcel":
                    colspan += 1
                cell.colspan = colspan

                # Calculate rowspan via consecutive <ucel> below
                rowspan = 1
                while (
                    r + rowspan < num_rows
                    and c < len(rows[r + rowspan])
                    and rows[r + rowspan][c].cell_type == "ucel"
                ):
                    rowspan += 1
                cell.rowspan = rowspan

    table_lines = ["<table>"]
    for r in range(num_rows):
        row_cells_html = []
        for c in range(len(rows[r])):
            cell = rows[r][c]
            if cell.cell_type in ("fcel", "ecel"):
                attrs = []
                if cell.colspan > 1:
                    attrs.append(f'colspan="{cell.colspan}"')
                if cell.rowspan > 1:
                    attrs.append(f'rowspan="{cell.rowspan}"')
                attr_str = f" {' '.join(attrs)}" if attrs else ""
                escaped_text = html.escape(cell.text)
                row_cells_html.append(f"<td{attr_str}>{escaped_text}</td>")
        if row_cells_html:
            table_lines.append("  <tr>")
            for cell_html in row_cells_html:
                table_lines.append(f"    {cell_html}")
            table_lines.append("  </tr>")
    table_lines.append("</table>")
    table_html = "\n".join(table_lines)

    result = ""
    if prefix.strip():
        result += prefix.rstrip() + "\n\n"
    result += table_html
    if suffix.strip():
        result += "\n\n" + suffix.lstrip()
    return result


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
