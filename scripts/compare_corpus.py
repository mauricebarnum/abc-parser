#!/usr/bin/env python3
"""Compare release-build `abc-lint` and `abc-musicxml` corpus outputs between a
base Git revision and the current working tree using a detached worktree.

Examples:
    python3 scripts/compare_corpus.py origin/main
    python3 scripts/compare_corpus.py main --mode lint --filter local/
    python3 scripts/compare_corpus.py HEAD~1 --mode musicxml --annotate verbose
"""

from __future__ import annotations

import argparse
import concurrent.futures
import difflib
import hashlib
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass


@dataclass(frozen=True)
class LintResult:
    returncode: int
    stdout: str
    stderr: str


@dataclass(frozen=True)
class MusicXmlResult:
    returncode: int
    stdout: str
    stderr: str
    files: dict[str, tuple[str, int]]  # relative filename -> (sha256, byte_len)


def git_root() -> pathlib.Path:
    out = subprocess.check_output(
        ["git", "rev-parse", "--show-toplevel"],
        text=True,
    ).strip()
    return pathlib.Path(out)


def active_toolchain(root: pathlib.Path) -> str | None:
    if tc := os.environ.get("RUSTUP_TOOLCHAIN", "").strip():
        return tc
    try:
        out = subprocess.check_output(
            ["rustup", "show", "active-toolchain"],
            cwd=root,
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()
        return out.split()[0] if out else None
    except (FileNotFoundError, subprocess.CalledProcessError):
        return None


def collect_abc_files(corpus_dir: pathlib.Path, substring_filter: str | None) -> list[str]:
    files: list[str] = []
    needle = substring_filter.replace("\\", "/").strip() if substring_filter else None
    for path in corpus_dir.rglob("*"):
        if path.is_file() and path.suffix.lower() == ".abc":
            rel = path.relative_to(corpus_dir).as_posix()
            if needle and needle not in rel:
                continue
            files.append(rel)
    files.sort()
    return files


def build_release_bins(
    workdir: pathlib.Path,
    target_dir: pathlib.Path,
    packages: list[str],
    tc: str | None,
    label: str,
) -> dict[str, pathlib.Path]:
    env = os.environ.copy()
    if tc:
        env["RUSTUP_TOOLCHAIN"] = tc
    env.pop("CARGO_BUILD_WARNINGS", None)

    cmd = ["cargo", "build", "--release", "--target-dir", str(target_dir)]
    for pkg in packages:
        cmd.extend(["-p", pkg, "--bin", pkg])

    print(f"[corpus-diff] building {label} release binaries ({', '.join(packages)})...", flush=True)
    subprocess.run(cmd, cwd=workdir, env=env, check=True)

    exe_suffix = ".exe" if os.name == "nt" else ""
    return {
        pkg: target_dir / "release" / f"{pkg}{exe_suffix}"
        for pkg in packages
    }


def run_lint_file(binary: pathlib.Path, corpus_dir: pathlib.Path, rel_path: str) -> LintResult:
    proc = subprocess.run(
        [str(binary), "--free-text", "warn", rel_path],
        cwd=corpus_dir,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    return LintResult(returncode=proc.returncode, stdout=proc.stdout, stderr=proc.stderr)


def format_lint_snapshot(rel_path: str, result: LintResult) -> str:
    parts = [f"FILE {rel_path}\n", f"EXIT {result.returncode}\n"]
    if result.stdout:
        parts.append("--- stdout ---\n")
        parts.append(result.stdout)
        if not result.stdout.endswith("\n"):
            parts.append("\n")
    if result.stderr:
        parts.append("--- stderr ---\n")
        parts.append(result.stderr)
        if not result.stderr.endswith("\n"):
            parts.append("\n")
    return "".join(parts)


SOFTWARE_TAG_RE = re.compile(rb"<software>abc-musicxml [^<]*</software>")


def normalize_musicxml_bytes(data: bytes, normalize_software: bool) -> bytes:
    if not normalize_software:
        return data
    return SOFTWARE_TAG_RE.sub(b"<software>abc-musicxml VERSION</software>", data, count=1)


def run_musicxml_file(
    binary: pathlib.Path,
    corpus_dir: pathlib.Path,
    rel_path: str,
    annotate: str,
    out_dir: pathlib.Path,
    normalize_software: bool,
) -> MusicXmlResult:
    proc = subprocess.run(
        [
            str(binary),
            "--recover",
            "--annotate",
            annotate,
            "--out-dir",
            str(out_dir),
            rel_path,
        ],
        cwd=corpus_dir,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    out_dir_str = str(out_dir)
    stdout = proc.stdout.replace(out_dir_str, "<out-dir>")
    stderr = proc.stderr.replace(out_dir_str, "<out-dir>")
    file_hashes: dict[str, tuple[str, int]] = {}
    if out_dir.exists():
        for produced in sorted(out_dir.rglob("*")):
            if produced.is_file():
                data = normalize_musicxml_bytes(produced.read_bytes(), normalize_software)
                digest = hashlib.sha256(data).hexdigest()
                file_hashes[produced.relative_to(out_dir).as_posix()] = (digest, len(data))
    return MusicXmlResult(
        returncode=proc.returncode,
        stdout=stdout,
        stderr=stderr,
        files=file_hashes,
    )


def format_context_diff(
    expected_text: str,
    actual_text: str,
    fromfile: str,
    tofile: str,
    max_lines: int = 120,
) -> str:
    diff_lines = list(
        difflib.context_diff(
            expected_text.splitlines(keepends=True),
            actual_text.splitlines(keepends=True),
            fromfile=fromfile,
            tofile=tofile,
            n=3,
        )
    )
    if len(diff_lines) > max_lines:
        omitted = len(diff_lines) - max_lines
        diff_lines = diff_lines[:max_lines] + [f"... ({omitted} more diff line(s) omitted)\n"]
    return "".join(diff_lines)


def compare_lint(
    base_bin: pathlib.Path,
    head_bin: pathlib.Path,
    corpus_dir: pathlib.Path,
    files: list[str],
    jobs: int,
    max_diffs: int,
    base_rev: str,
) -> tuple[int, list[str]]:
    def check_one(rel_path: str) -> tuple[str, str | None]:
        base_res = run_lint_file(base_bin, corpus_dir, rel_path)
        head_res = run_lint_file(head_bin, corpus_dir, rel_path)
        if base_res == head_res:
            return rel_path, None
        base_snap = format_lint_snapshot(rel_path, base_res)
        head_snap = format_lint_snapshot(rel_path, head_res)
        diff = format_context_diff(
            base_snap,
            head_snap,
            fromfile=f"{base_rev}:{rel_path}",
            tofile=f"HEAD:{rel_path}",
        )
        return rel_path, f"abc-lint diff in {rel_path}:\n{diff}"

    diffs: list[str] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for _rel, mismatch in pool.map(check_one, files):
            if mismatch is not None:
                diffs.append(mismatch)
    return len(diffs), diffs[:max_diffs]


def compare_musicxml(
    base_bin: pathlib.Path,
    head_bin: pathlib.Path,
    corpus_dir: pathlib.Path,
    files: list[str],
    jobs: int,
    annotate: str,
    normalize_software: bool,
    max_diffs: int,
    base_rev: str,
) -> tuple[int, int, list[str]]:
    def check_one(rel_path: str) -> tuple[str, int, str | None]:
        with tempfile.TemporaryDirectory(prefix="abc-mxml-cmp-") as tmp:
            tmp_path = pathlib.Path(tmp)
            base_out = tmp_path / "base"
            head_out = tmp_path / "head"
            base_res = run_musicxml_file(
                base_bin, corpus_dir, rel_path, annotate, base_out, normalize_software
            )
            head_res = run_musicxml_file(
                head_bin, corpus_dir, rel_path, annotate, head_out, normalize_software
            )
            tune_count = sum(1 for name in head_res.files if name.endswith(".musicxml"))
            if base_res == head_res:
                return rel_path, tune_count, None

            lines = [f"abc-musicxml diff in {rel_path}:"]
            if base_res.returncode != head_res.returncode:
                lines.append(
                    f"  exit code: {base_rev}={base_res.returncode}, HEAD={head_res.returncode}"
                )
            if base_res.stdout != head_res.stdout:
                lines.append(
                    format_context_diff(
                        base_res.stdout,
                        head_res.stdout,
                        fromfile=f"{base_rev}:stdout",
                        tofile="HEAD:stdout",
                    )
                )
            if base_res.stderr != head_res.stderr:
                lines.append(
                    format_context_diff(
                        base_res.stderr,
                        head_res.stderr,
                        fromfile=f"{base_rev}:stderr",
                        tofile="HEAD:stderr",
                    )
                )
            base_names = set(base_res.files)
            head_names = set(head_res.files)
            for missing in sorted(base_names - head_names):
                lines.append(f"  - removed output: {missing}")
            for added in sorted(head_names - base_names):
                lines.append(f"  + added output:   {added}")

            changed = [
                name
                for name in sorted(base_names & head_names)
                if base_res.files[name] != head_res.files[name]
            ]
            for name in changed[:3]:
                b_sha, b_len = base_res.files[name]
                h_sha, h_len = head_res.files[name]
                lines.append(
                    f"  ! changed {name}: {base_rev}={b_sha[:12]} ({b_len}B) -> HEAD={h_sha[:12]} ({h_len}B)"
                )
                b_bytes = normalize_musicxml_bytes((base_out / name).read_bytes(), normalize_software)
                h_bytes = normalize_musicxml_bytes((head_out / name).read_bytes(), normalize_software)
                b_text = b_bytes.decode("utf-8", errors="replace")
                h_text = h_bytes.decode("utf-8", errors="replace")
                lines.append(
                    format_context_diff(
                        b_text,
                        h_text,
                        fromfile=f"{base_rev}:{rel_path}/{name}",
                        tofile=f"HEAD:{rel_path}/{name}",
                        max_lines=60,
                    )
                )
            if len(changed) > 3:
                lines.append(f"  ... and {len(changed) - 3} more changed output file(s)")
            return rel_path, tune_count, "\n".join(lines)

    diffs: list[str] = []
    total_tunes = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for _rel, tune_count, mismatch in pool.map(check_one, files):
            total_tunes += tune_count
            if mismatch is not None:
                diffs.append(mismatch)
    return len(diffs), total_tunes, diffs[:max_diffs]


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Compare release-build abc-lint and abc-musicxml outputs across "
            "testdata/corpus/ between a base Git revision and the working tree."
        )
    )
    parser.add_argument(
        "base_rev",
        nargs="?",
        default="origin/main",
        help="Git revision to compare against (default: origin/main)",
    )
    parser.add_argument(
        "--mode",
        choices=("all", "lint", "musicxml"),
        default="all",
        help="Which tool outputs to compare (default: all)",
    )
    parser.add_argument(
        "--corpus-dir",
        type=pathlib.Path,
        default=None,
        help="Corpus directory to scan (default: <repo>/testdata/corpus)",
    )
    parser.add_argument(
        "--filter",
        dest="substring_filter",
        default=None,
        help="Only compare .abc files whose relative path contains this substring",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=os.cpu_count() or 1,
        help="Number of parallel worker threads (default: CPU count)",
    )
    parser.add_argument(
        "--annotate",
        choices=("none", "line", "verbose"),
        default="none",
        help="Annotation level passed to abc-musicxml (default: none)",
    )
    parser.add_argument(
        "--strict-software",
        action="store_true",
        help="Do not normalize the build-specific <software>abc-musicxml ...</software> version tag",
    )
    parser.add_argument(
        "--max-diffs",
        type=int,
        default=10,
        help="Maximum detailed file diffs to print per mode (default: 10)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if args.jobs < 1:
        print("error: --jobs must be at least 1", file=sys.stderr)
        return 2
    if args.max_diffs < 1:
        print("error: --max-diffs must be at least 1", file=sys.stderr)
        return 2

    root = git_root()
    corpus_dir = (args.corpus_dir or (root / "testdata" / "corpus")).resolve()
    if not corpus_dir.is_dir():
        print(f"error: corpus directory does not exist: {corpus_dir}", file=sys.stderr)
        return 2

    files = collect_abc_files(corpus_dir, args.substring_filter)
    if not files:
        print(f"error: no .abc files matched under {corpus_dir}", file=sys.stderr)
        return 2

    packages: list[str] = []
    if args.mode in ("all", "lint"):
        packages.append("abc-lint")
    if args.mode in ("all", "musicxml"):
        packages.append("abc-musicxml")

    tc = active_toolchain(root)
    cache = root / "target" / "corpus-diff"
    base_dir = cache / "worktree"
    t0 = time.monotonic()

    cache.mkdir(parents=True, exist_ok=True)
    if base_dir.exists():
        subprocess.run(
            ["git", "worktree", "remove", "--force", str(base_dir)],
            cwd=root,
            check=False,
        )
    subprocess.run(
        ["git", "worktree", "add", "--detach", str(base_dir), args.base_rev],
        cwd=root,
        check=True,
    )
    try:
        head_bins = build_release_bins(root, cache / "head", packages, tc, "HEAD")
        base_bins = build_release_bins(base_dir, cache / "base", packages, tc, args.base_rev)
    finally:
        subprocess.run(
            ["git", "worktree", "remove", "--force", str(base_dir)],
            cwd=root,
            check=False,
        )

    exit_code = 0

    if "abc-lint" in packages:
        t_lint = time.monotonic()
        total_lint_diffs, lint_diffs = compare_lint(
            base_bins["abc-lint"],
            head_bins["abc-lint"],
            corpus_dir,
            files,
            args.jobs,
            args.max_diffs,
            args.base_rev,
        )
        dt_lint = time.monotonic() - t_lint
        if total_lint_diffs == 0:
            print(
                f"[corpus-diff] abc-lint: IDENTICAL across {len(files)} file(s) "
                f"in {dt_lint:.2f}s"
            )
        else:
            exit_code = 1
            print(
                f"[corpus-diff] abc-lint: {total_lint_diffs} of {len(files)} file(s) differ "
                f"({dt_lint:.2f}s)",
                file=sys.stderr,
            )
            for block in lint_diffs:
                print(block, file=sys.stderr)
            if total_lint_diffs > len(lint_diffs):
                print(
                    f"... and {total_lint_diffs - len(lint_diffs)} additional abc-lint diff(s) omitted",
                    file=sys.stderr,
                )

    if "abc-musicxml" in packages:
        t_xml = time.monotonic()
        total_xml_diffs, tune_count, xml_diffs = compare_musicxml(
            base_bins["abc-musicxml"],
            head_bins["abc-musicxml"],
            corpus_dir,
            files,
            args.jobs,
            args.annotate,
            not args.strict_software,
            args.max_diffs,
            args.base_rev,
        )
        dt_xml = time.monotonic() - t_xml
        if total_xml_diffs == 0:
            print(
                f"[corpus-diff] abc-musicxml (--annotate {args.annotate}): IDENTICAL across "
                f"{len(files)} file(s) ({tune_count} tune(s)) in {dt_xml:.2f}s"
            )
        else:
            exit_code = 1
            print(
                f"[corpus-diff] abc-musicxml (--annotate {args.annotate}): "
                f"{total_xml_diffs} of {len(files)} file(s) differ ({dt_xml:.2f}s)",
                file=sys.stderr,
            )
            for block in xml_diffs:
                print(block, file=sys.stderr)
            if total_xml_diffs > len(xml_diffs):
                print(
                    f"... and {total_xml_diffs - len(xml_diffs)} additional abc-musicxml diff(s) omitted",
                    file=sys.stderr,
                )

    total_dt = time.monotonic() - t0
    print(f"[corpus-diff] finished in {total_dt:.2f}s")
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
