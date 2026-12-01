#!/usr/bin/env python3
"""Check abc-parser SemVer compliance and public API additions against a base rev."""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import tempfile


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


def doc_json(workdir: pathlib.Path, target_dir: pathlib.Path, tc: str | None) -> pathlib.Path:
    env = os.environ.copy()
    if tc:
        env["RUSTUP_TOOLCHAIN"] = tc
    env["RUSTC_BOOTSTRAP"] = "1"
    env["RUSTDOCFLAGS"] = "-Z unstable-options --output-format json"
    env.pop("CARGO_BUILD_WARNINGS", None)
    subprocess.run(
        [
            "cargo",
            "doc",
            "-p",
            "abc-parser",
            "--all-features",
            "--no-deps",
            "--target-dir",
            str(target_dir),
        ],
        cwd=workdir,
        env=env,
        check=True,
    )
    return target_dir / "doc" / "abc_parser.json"


def public_items(json_path: pathlib.Path) -> set[str]:
    data = json.loads(json_path.read_text(encoding="utf-8"))
    paths, index = data["paths"], data["index"]
    items = {
        f"{p['kind']} {'::'.join(p['path'])}"
        for p in paths.values()
        if p.get("crate_id") == 0
    }
    for item in index.values():
        impl = item["inner"].get("impl")
        if not impl or impl.get("blanket_impl") is not None or impl.get("is_synthetic"):
            continue
        owner_id = (impl.get("for") or {}).get("resolved_path", {}).get("id")
        owner_info = paths.get(str(owner_id)) if owner_id is not None else None
        if not owner_info or owner_info.get("crate_id") != 0:
            continue
        owner = "::".join(owner_info["path"])
        if impl.get("trait") is None:
            for mid in impl.get("items", []):
                if (m := index.get(str(mid))) and m.get("name"):
                    items.add(f"method {owner}::{m['name']}")
        else:
            tr = impl["trait"]
            tr_info = paths.get(str(tr.get("id")))
            tr_name = "::".join(tr_info["path"]) if tr_info else tr.get("path", "")
            items.add(f"impl {owner} : {tr_name}")
    return items


def main() -> int:
    base_rev = sys.argv[1] if len(sys.argv) > 1 else "origin/main"
    extra_args = sys.argv[2:]
    root = pathlib.Path(
        subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip()
    )

    base_ver = subprocess.check_output(
        ["git", "show", f"{base_rev}:VERSION"], cwd=root, text=True
    ).strip()
    head_ver = (root / "VERSION").read_text(encoding="utf-8").strip()
    base_major, base_minor = (int(x) for x in base_ver.split(".")[:2])
    head_major, head_minor = (int(x) for x in head_ver.split(".")[:2])
    check_additions = (head_ver == base_ver) or (
        base_major >= 1 and (head_major, head_minor) == (base_major, base_minor)
    )

    tc = active_toolchain(root)
    cache = root / "target" / "semver-checks"
    with tempfile.TemporaryDirectory(prefix="abc-semver-") as tmp:
        base_dir = pathlib.Path(tmp)
        subprocess.run(
            ["git", "worktree", "add", "--detach", str(base_dir), base_rev],
            cwd=root,
            check=True,
        )
        try:
            head_json = doc_json(root, cache / "rustdoc-head", tc)
            base_json = doc_json(base_dir, cache / "rustdoc-base", tc)
        finally:
            subprocess.run(
                ["git", "worktree", "remove", "--force", str(base_dir)],
                cwd=root,
                check=False,
            )

    cmd = [
        "cargo",
        "semver-checks",
        "--current-rustdoc",
        str(head_json),
        "--baseline-rustdoc",
        str(base_json),
    ]
    if head_ver == base_ver:
        cmd += ["--release-type", "patch"]
    cmd += extra_args
    res = subprocess.run(cmd, cwd=root)
    if res.returncode != 0:
        return res.returncode

    if check_additions:
        added = sorted(public_items(head_json) - public_items(base_json))
        if added:
            print(
                f"error: public API additions in abc-parser require a version bump "
                f"({base_ver} -> {head_ver}):",
                file=sys.stderr,
            )
            for entry in added:
                print(f"  + {entry}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
