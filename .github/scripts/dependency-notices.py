#!/usr/bin/env python3
"""Collect license texts from locked dependencies for one release target."""

import json
import subprocess
import sys
from pathlib import Path


def main(target: str, output: Path) -> None:
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", target,
    ], text=True))
    graph = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    packages = {package["id"]: package for package in metadata["packages"]}
    root = metadata["resolve"]["root"]
    seen = {root}
    pending = [root]
    while pending:
        for dep in graph[pending.pop()]["deps"]:
            if dep["pkg"] in seen or all(kind["kind"] == "dev" for kind in dep["dep_kinds"]):
                continue
            seen.add(dep["pkg"])
            pending.append(dep["pkg"])
    seen.remove(root)

    with output.open("w", encoding="utf-8") as report:
        report.write(f"Third-party dependency licenses for {target}\n")
        for package_id in sorted(seen, key=lambda key: (packages[key]["name"], packages[key]["version"])):
            package = packages[package_id]
            directory = Path(package["manifest_path"]).parent
            declared = package["license_file"]
            files = {
                entry for entry in directory.iterdir()
                if entry.is_file() and entry.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT"))
            }
            if declared:
                files.add(directory / declared)
            report.write(f"\n## {package['name']} {package['version']} ({package['license'] or 'see license file'})\n")
            for file in sorted(files):
                report.write(f"\n### {file.name}\n")
                report.write(file.read_text(encoding="utf-8", errors="replace"))
                report.write("\n")
            if not files:
                report.write("No standalone license file was found in the crate package.\n")


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]))
