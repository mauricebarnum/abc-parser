#!/usr/bin/env python3
"""Download and extract the Nottingham Music Database into testdata/corpus."""

from __future__ import annotations

import datetime
import hashlib
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

NOTTINGHAM_URL = "http://ifdo.ca/~seymour/nottingham/nottingham_database.zip"
PROVENANCE_NAME = "PROVENANCE.nottingham_database.md"
SHA256_RE = re.compile(r"^- SHA-256:\s*`?([0-9a-fA-F]{64})`?\s*$", re.MULTILINE)


def repo_root() -> pathlib.Path:
    return pathlib.Path(
        subprocess.check_output(
            ["git", "rev-parse", "--show-toplevel"],
            text=True,
        ).strip()
    )


def file_sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def recorded_sha256(provenance_path: pathlib.Path) -> str | None:
    if not provenance_path.is_file():
        return None
    match = SHA256_RE.search(provenance_path.read_text(encoding="utf-8"))
    return match.group(1).lower() if match else None


def format_provenance(sha256_hex: str, downloaded_at: str) -> str:
    return (
        "# Nottingham Music Database\n\n"
        f"- Origin: `{NOTTINGHAM_URL}`\n"
        f"- SHA-256: `{sha256_hex}`\n"
        f"- Downloaded: `{downloaded_at}`\n"
    )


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


def update_nottingham(root: pathlib.Path) -> None:
    corpus_dir = root / "testdata" / "corpus"
    target = corpus_dir / "nottingham_database"
    provenance_target = corpus_dir / PROVENANCE_NAME
    previous_sha256 = recorded_sha256(provenance_target)

    with tempfile.TemporaryDirectory(prefix="abc-nottingham-") as tmp:
        tmp_path = pathlib.Path(tmp)
        archive_path = tmp_path / "nottingham_database.zip"
        staging = tmp_path / "nottingham_database"
        staging.mkdir()

        print(f"Downloading {NOTTINGHAM_URL} ...")
        urllib.request.urlretrieve(NOTTINGHAM_URL, archive_path)
        downloaded_at = datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        )
        archive_sha256 = file_sha256(archive_path)

        abc_count = 0
        doc_count = 0
        tune_count = 0
        with zipfile.ZipFile(archive_path) as archive:
            for info in sorted(archive.infolist(), key=lambda item: item.filename):
                if info.is_dir():
                    continue
                name = pathlib.PurePosixPath(info.filename).name
                if not name:
                    continue
                data = archive.read(info.filename)
                (staging / name).write_bytes(data)
                if name.endswith(".abc"):
                    abc_count += 1
                    tune_count += sum(
                        1
                        for line in data.decode("utf-8", errors="replace").splitlines()
                        if line.startswith("X:")
                    )
                else:
                    doc_count += 1

        if abc_count == 0:
            raise RuntimeError("archive contained no .abc files")

        is_new_content = previous_sha256 != archive_sha256
        if not is_new_content and dir_matches(target, staging):
            print(
                f"Nottingham database is unchanged "
                f"(sha256: {archive_sha256}); {PROVENANCE_NAME} not modified."
            )
            return

        replace_dir(target, staging)
        if is_new_content:
            provenance_target.write_text(
                format_provenance(archive_sha256, downloaded_at),
                encoding="utf-8",
            )

    print(
        f"Updated Nottingham database: {abc_count} .abc files "
        f"({tune_count} X: tunes), {doc_count} doc files "
        f"(sha256: {archive_sha256})."
    )


def main() -> int:
    update_nottingham(repo_root())
    return 0


if __name__ == "__main__":
    sys.exit(main())
