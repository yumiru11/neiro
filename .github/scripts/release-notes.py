#!/usr/bin/env python3
"""从 CHANGELOG.md 提取指定版本的更新说明，供 GitHub Release 正文使用。

用法：release-notes.py <CHANGELOG.md> <version> <输出文件>
若 CHANGELOG 中没有对应版本条目，则写出空文件并打印提示，由 GitHub
自动生成的发布说明兜底。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path


def extract_version_section(changelog: str, version: str) -> str | None:
    """返回 ``## [version]`` 到下一个版本标题或链接定义之间的正文。"""
    heading = re.compile(rf"^## \[{re.escape(version)}\](?:[^\n]*)$", re.MULTILINE)
    match = heading.search(changelog)
    if match is None:
        return None
    rest = changelog[match.end() :]
    end = re.search(r"^(?:## \[|\[[^\]]+\]:\s)", rest, re.MULTILINE)
    body = (rest[: end.start()] if end else rest).strip()
    return body or None


def main() -> int:
    if len(sys.argv) != 4:
        print(
            "用法：release-notes.py <CHANGELOG.md> <version> <输出文件>",
            file=sys.stderr,
        )
        return 2

    changelog_path = Path(sys.argv[1])
    version = sys.argv[2].removeprefix("v")
    output_path = Path(sys.argv[3])

    section = extract_version_section(
        changelog_path.read_text(encoding="utf-8"), version
    )
    if section is None:
        output_path.write_text("", encoding="utf-8")
        print(
            f"CHANGELOG.md 未找到版本 {version} 的条目，仅使用 GitHub 自动生成的发布说明",
            file=sys.stderr,
        )
        return 0

    output_path.write_text(f"## 更新内容\n\n{section}\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
