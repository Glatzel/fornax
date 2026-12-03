#!/usr/bin/env python3
"""Regression tests for scripts/check-doc-links.py."""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "check-doc-links.py"


def run_checker(root: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--root", str(root)],
        text=True,
        capture_output=True,
    )


def init_repo(root: Path, files: dict[str, str]) -> None:
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    subprocess.run(["git", "add", "."], cwd=root, check=True)


def test_archive_broken_links_are_ignored() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        init_repo(
            root,
            {
                "/".join(["docs", "README.md"]): "# Docs\n\nSee [guide](guide.md).\n",
                "/".join(["docs", "guide.md"]): "# Guide\n\nValid.\n",
                "/".join(["docs", "archive", "old.md"]): "# Old\n\nBroken [link](does-not-exist.md).\n",
            },
        )
        res = run_checker(root)
        assert res.returncode == 0, res.stderr


def test_active_link_to_archive_is_forbidden() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        init_repo(
            root,
            {
                "/".join(["docs", "README.md"]): "# Docs\n\nSee [old](archive/old.md).\n",
                "/".join(["docs", "archive", "old.md"]): "# Old\n",
            },
        )
        res = run_checker(root)
        assert res.returncode == 1
        assert "forbidden link to archive" in res.stderr


def test_active_source_doc_path_to_archive_is_forbidden() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        target = "/".join(["docs", "archive", "old.md"])
        init_repo(
            root,
            {
                "src/lib.rs": f"// See {target} for details.\n",
                target: "# Old\n",
            },
        )
        res = run_checker(root)
        assert res.returncode == 1
        assert "forbidden link to archive" in res.stderr


def test_broken_active_link_fails() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        init_repo(
            root,
            {
                "/".join(["docs", "README.md"]): "# Docs\n\nSee [missing](missing.md).\n",
            },
        )
        res = run_checker(root)
        assert res.returncode == 1
        assert "missing missing.md" in res.stderr


if __name__ == "__main__":
    test_archive_broken_links_are_ignored()
    test_active_link_to_archive_is_forbidden()
    test_active_source_doc_path_to_archive_is_forbidden()
    test_broken_active_link_fails()
    print("check-doc-links-test: ok")
