#!/usr/bin/env python3
"""Download and convert The Session tunes.json into testdata/corpus."""

from __future__ import annotations

import argparse
import collections
import datetime
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

REPO = "adactio/TheSession-data"
REPO_URL = f"https://github.com/{REPO}"
JSON_PATH = "json/tunes.json"
USER_AGENT = "abc-parser-update-script"
LFS_PREFIX = b"version https://git-lfs.github.com/spec/v1"
DOC_FILES = ("LICENSE.md", "README.md", "README.mdown")
LICENSE_NAME = "LICENSE.md"
PROVENANCE_NAME = "PROVENANCE.the_session.md"
DEFAULT_SAMPLE_RATE = 0.02
SAMPLE_MODULUS = 10_000
SAMPLE_STRATEGY_HASH = "sha256(tune_id:setting_id)"
SAMPLE_STRATEGY_ALL = "all"
COMMIT_RE = re.compile(r"^- Commit:\s*`?([0-9a-fA-F]{40})`?\s*$", re.MULTILINE)
SHA256_RE = re.compile(r"^- SHA-256:\s*`?([0-9a-fA-F]{64})`?\s*$", re.MULTILINE)
SAMPLE_RATE_RE = re.compile(r"^- Sample-Rate:\s*`?([^`\s]+)`?\s*$", re.MULTILINE)
SAMPLE_STRATEGY_RE = re.compile(r"^- Sample-Strategy:\s*`?([^`\s]+)`?\s*$", re.MULTILINE)


def repo_root() -> pathlib.Path:
    return pathlib.Path(
        subprocess.check_output(
            ["git", "rev-parse", "--show-toplevel"],
            text=True,
        ).strip()
    )


def fetch_bytes(url: str, accept: str | None = None) -> bytes:
    headers = {"User-Agent": USER_AGENT}
    if accept is not None:
        headers["Accept"] = accept
    request = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(request) as response:
        return response.read()


def resolve_commit(ref: str) -> tuple[str, str]:
    """Return ``(full_sha, committer_date)`` for ``ref``."""
    url = f"https://api.github.com/repos/{REPO}/commits/{ref}"
    payload = json.loads(
        fetch_bytes(url, accept="application/vnd.github+json").decode("utf-8")
    )
    sha = payload["sha"]
    date = payload["commit"]["committer"]["date"]
    return sha, date


def parse_lfs_pointer(data: bytes) -> tuple[str, int] | None:
    """Return ``(sha256_hex, size_bytes)`` if ``data`` is a Git LFS pointer."""
    if not data.startswith(LFS_PREFIX):
        return None
    sha256_hex: str | None = None
    size_bytes: int | None = None
    for line in data.decode("utf-8").splitlines():
        if line.startswith("oid sha256:"):
            sha256_hex = line.removeprefix("oid sha256:").strip()
        elif line.startswith("size "):
            size_bytes = int(line.removeprefix("size ").strip())
    if sha256_hex is None or size_bytes is None:
        raise RuntimeError("malformed Git LFS pointer for json/tunes.json")
    return sha256_hex, size_bytes


def fetch_tunes_json(commit_sha: str) -> tuple[bytes, str]:
    """Download ``json/tunes.json`` at ``commit_sha``, following Git LFS if needed."""
    raw_url = f"https://raw.githubusercontent.com/{REPO}/{commit_sha}/{JSON_PATH}"
    raw = fetch_bytes(raw_url)
    pointer = parse_lfs_pointer(raw)
    if pointer is None:
        return raw, hashlib.sha256(raw).hexdigest()

    expected_sha256, expected_size = pointer
    media_url = f"https://media.githubusercontent.com/media/{REPO}/{commit_sha}/{JSON_PATH}"
    print(f"Following Git LFS pointer to {media_url} ...")
    content = fetch_bytes(media_url)
    actual_size = len(content)
    actual_sha256 = hashlib.sha256(content).hexdigest()
    if actual_size != expected_size:
        raise RuntimeError(
            f"LFS size mismatch for {JSON_PATH}: expected {expected_size}, got {actual_size}"
        )
    if actual_sha256 != expected_sha256:
        raise RuntimeError(
            f"LFS sha256 mismatch for {JSON_PATH}: "
            f"expected {expected_sha256}, got {actual_sha256}"
        )
    return content, actual_sha256


def validate_sample_rate(sample_rate: float) -> float:
    if not (0.0 < sample_rate <= 1.0):
        raise ValueError(
            f"sample rate must be in (0.0, 1.0], got {sample_rate!r}"
        )
    return sample_rate


def format_sample_rate(sample_rate: float) -> str:
    if sample_rate >= 1.0:
        return "1.0"
    return f"{sample_rate:g}"


def sample_strategy(sample_rate: float) -> str:
    return SAMPLE_STRATEGY_ALL if sample_rate >= 1.0 else SAMPLE_STRATEGY_HASH


def in_sample(tune: dict[str, object], sample_rate: float) -> bool:
    """Deterministically select a stable subset of tunes by ``(tune_id, setting_id)``."""
    if sample_rate >= 1.0:
        return True
    threshold = round(sample_rate * SAMPLE_MODULUS)
    tune_id = str(tune.get("tune_id", "")).strip()
    setting_id = str(tune.get("setting_id", "")).strip()
    digest = hashlib.sha256(f"{tune_id}:{setting_id}".encode("utf-8")).digest()
    bucket = int.from_bytes(digest[:8], "big") % SAMPLE_MODULUS
    return bucket < threshold


def recorded_provenance(
    provenance_path: pathlib.Path,
) -> tuple[str | None, str | None, str | None, str | None]:
    """Return ``(commit_sha, source_sha256, sample_rate, sample_strategy)``."""
    if not provenance_path.is_file():
        return None, None, None, None
    text = provenance_path.read_text(encoding="utf-8")
    commit_match = COMMIT_RE.search(text)
    sha256_match = SHA256_RE.search(text)
    rate_match = SAMPLE_RATE_RE.search(text)
    strategy_match = SAMPLE_STRATEGY_RE.search(text)
    return (
        commit_match.group(1).lower() if commit_match else None,
        sha256_match.group(1).lower() if sha256_match else None,
        rate_match.group(1) if rate_match else None,
        strategy_match.group(1) if strategy_match else None,
    )


def format_provenance(
    *,
    commit_sha: str,
    commit_date: str,
    source_sha256: str,
    sample_rate: float,
    sampled_tunes: int,
    total_tunes: int,
    downloaded_at: str,
) -> str:
    blob_url = f"{REPO_URL}/blob/{commit_sha}/{JSON_PATH}"
    return (
        "# The Session Data\n\n"
        f"- Repository: `{REPO_URL}`\n"
        f"- Origin: `{blob_url}`\n"
        f"- Commit: `{commit_sha}`\n"
        f"- Commit-Date: `{commit_date}`\n"
        f"- SHA-256: `{source_sha256}`\n"
        f"- Sample-Rate: `{format_sample_rate(sample_rate)}`\n"
        f"- Sample-Strategy: `{sample_strategy(sample_rate)}`\n"
        f"- Sampled-Tunes: `{sampled_tunes}`\n"
        f"- Total-Tunes: `{total_tunes}`\n"
        f"- Downloaded: `{downloaded_at}`\n"
    )


def sanitize_type(tune_type: str) -> str:
    slug = re.sub(r"[^a-z0-9-]+", "_", tune_type.strip().lower()).strip("_")
    return slug or "unknown"


def tune_sort_key(tune: dict[str, object]) -> tuple[int, int, str, str]:
    tune_id = str(tune.get("tune_id", ""))
    setting_id = str(tune.get("setting_id", ""))
    tune_num = int(tune_id) if tune_id.isdigit() else sys.maxsize
    setting_num = int(setting_id) if setting_id.isdigit() else sys.maxsize
    return (tune_num, setting_num, tune_id, setting_id)


def format_tune_abc(tune: dict[str, object]) -> str:
    setting_id = str(tune.get("setting_id", "")).strip()
    name = str(tune.get("name", "")).strip()
    composer = str(tune.get("composer", "")).strip()
    tune_type = str(tune.get("type", "")).strip()
    meter = str(tune.get("meter", "")).strip()
    mode = str(tune.get("mode", "")).strip()
    body = str(tune.get("abc", "")).replace("\r\n", "\n").replace("\r", "\n").strip("\n")

    lines = [f"X:{setting_id}", f"T:{name}"]
    if composer:
        lines.append(f"C:{composer}")
    if tune_type:
        lines.append(f"R:{tune_type}")
    if meter:
        lines.append(f"M:{meter}")
    if mode:
        lines.append(f"K:{mode}")
    if body:
        lines.append(body)
    return "\n".join(lines)


def dir_matches(existing: pathlib.Path, staged: pathlib.Path) -> bool:
    if not existing.is_dir():
        return False
    existing_files = sorted(p.name for p in existing.iterdir() if p.is_file())
    staged_files = sorted(p.name for p in staged.iterdir() if p.is_file())
    if existing_files != staged_files:
        return False
    return all(
        (existing / name).read_bytes() == (staged / name).read_bytes()
        for name in staged_files
    )


def replace_dir(target: pathlib.Path, staging: pathlib.Path) -> None:
    if target.exists():
        shutil.rmtree(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.move(str(staging), str(target))


def update_the_session(
    root: pathlib.Path,
    ref: str,
    *,
    sample_rate: float = DEFAULT_SAMPLE_RATE,
) -> None:
    sample_rate = validate_sample_rate(sample_rate)
    rate_str = format_sample_rate(sample_rate)
    strategy_str = sample_strategy(sample_rate)

    corpus_dir = root / "testdata" / "corpus"
    target = corpus_dir / "the_session"
    provenance_target = corpus_dir / PROVENANCE_NAME
    previous_commit, previous_sha256, previous_rate, previous_strategy = (
        recorded_provenance(provenance_target)
    )

    commit_sha, commit_date = resolve_commit(ref)
    print(f"Resolved {REPO}@{ref} -> {commit_sha} ({commit_date})")

    raw_json, source_sha256 = fetch_tunes_json(commit_sha)
    downloaded_at = datetime.datetime.now(datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )
    tunes = json.loads(raw_json.decode("utf-8"))
    if not isinstance(tunes, list) or not tunes:
        raise RuntimeError(f"{JSON_PATH} did not contain a non-empty JSON array")

    total_tunes = len(tunes)
    sampled_tunes = 0
    grouped: dict[str, list[dict[str, object]]] = collections.defaultdict(list)
    for tune in tunes:
        if not isinstance(tune, dict):
            raise RuntimeError(f"unexpected non-object entry in {JSON_PATH}")
        if not in_sample(tune, sample_rate):
            continue
        sampled_tunes += 1
        grouped[sanitize_type(str(tune.get("type", "")))].append(tune)

    if sampled_tunes == 0:
        raise RuntimeError(
            f"sample rate {rate_str} selected 0 tunes out of {total_tunes}"
        )

    with tempfile.TemporaryDirectory(prefix="abc-the-session-") as tmp:
        tmp_path = pathlib.Path(tmp)
        staging = tmp_path / "the_session"
        staging.mkdir()

        for slug in sorted(grouped):
            entries = sorted(grouped[slug], key=tune_sort_key)
            rendered = "\n\n".join(format_tune_abc(entry) for entry in entries) + "\n"
            (staging / f"{slug}.abc").write_text(rendered, encoding="utf-8")

        for doc_name in DOC_FILES:
            doc_url = f"https://raw.githubusercontent.com/{REPO}/{commit_sha}/{doc_name}"
            try:
                doc_bytes = fetch_bytes(doc_url)
            except urllib.error.HTTPError as error:
                if error.code == 404 and doc_name != LICENSE_NAME:
                    continue
                raise
            (staging / doc_name).write_bytes(doc_bytes)

        is_new_content = (
            previous_commit != commit_sha.lower()
            or previous_sha256 != source_sha256.lower()
            or previous_rate != rate_str
            or previous_strategy != strategy_str
        )
        if not is_new_content and dir_matches(target, staging):
            print(
                f"The Session corpus is unchanged "
                f"(commit: {commit_sha}, sha256: {source_sha256}, "
                f"sample_rate: {rate_str}); {PROVENANCE_NAME} not modified."
            )
            return

        replace_dir(target, staging)
        if is_new_content:
            provenance_target.write_text(
                format_provenance(
                    commit_sha=commit_sha,
                    commit_date=commit_date,
                    source_sha256=source_sha256,
                    sample_rate=sample_rate,
                    sampled_tunes=sampled_tunes,
                    total_tunes=total_tunes,
                    downloaded_at=downloaded_at,
                ),
                encoding="utf-8",
            )

    print(
        f"Updated The Session corpus: {len(grouped)} .abc files "
        f"({sampled_tunes}/{total_tunes} tunes, sample_rate={rate_str}) "
        f"from {commit_sha} (sha256: {source_sha256})."
    )


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Download and convert The Session tunes.json into testdata/corpus."
    )
    parser.add_argument(
        "--ref",
        default="main",
        help="Git branch, tag, or commit hash in adactio/TheSession-data (default: main).",
    )
    sampling = parser.add_mutually_exclusive_group()
    sampling.add_argument(
        "--sample-rate",
        type=float,
        default=None,
        help=(
            "Deterministic fraction of tunes to keep in (0.0, 1.0] "
            f"(default: {DEFAULT_SAMPLE_RATE})."
        ),
    )
    sampling.add_argument(
        "--full",
        action="store_true",
        help="Import all tunes (equivalent to --sample-rate 1.0).",
    )
    return parser


def resolve_sample_rate(args: argparse.Namespace) -> float:
    if args.full:
        return 1.0
    if args.sample_rate is not None:
        return validate_sample_rate(args.sample_rate)
    return DEFAULT_SAMPLE_RATE


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    try:
        sample_rate = resolve_sample_rate(args)
    except ValueError as error:
        parser.error(str(error))
    update_the_session(repo_root(), args.ref, sample_rate=sample_rate)
    return 0


if __name__ == "__main__":
    sys.exit(main())
