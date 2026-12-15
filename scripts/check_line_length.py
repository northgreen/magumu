#!/usr/bin/env python3
"""扫描工作区非忽略文件的物理行宽，不修改文件或打印源代码内容。"""

import argparse
import json
import subprocess
import sys
from pathlib import Path


def inspect_file(path, limit):
    """UTF-8码点计数；CRLF不计入行长，Tab计一个字符，不模拟终端列宽。"""
    if path.is_symlink():
        return [], "symlink"
    try:
        data = path.read_bytes()
    except OSError as error:
        return [], type(error).__name__
    if b"\0" in data:
        return [], "binary"
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return [], "non-utf8"
    findings = []
    for number, line in enumerate(text.split("\n"), 1):
        length = len(line.removesuffix("\r"))
        if length > limit:
            findings.append({"line": number, "length": length})
    return findings, None


def scan(root, limit):
    """返回逐文件发现与跳过原因；枚举失败由调用方处理。"""
    # 由工作区的版本工具解释忽略规则，保护构建产物和用户配置。
    command = (
        ["jj", "--no-pager", "file", "list", "-T", r'path ++ "\0"']
        if (root / ".jj").is_dir()
        else ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"]
    )
    process = subprocess.run(
        command,
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    names = sorted(set(process.stdout.decode("utf-8").split("\0")) - {""})
    files = []
    skipped = []
    scanned = 0
    for name in names:
        findings, reason = inspect_file(root / name, limit)
        if reason:
            skipped.append({"path": name, "reason": reason})
            continue
        scanned += 1
        if findings:
            files.append(
                {
                    "path": name,
                    "count": len(findings),
                    "maximum": max(item["length"] for item in findings),
                    "lines": findings,
                }
            )
    return {
        "limit": limit,
        "scanned_files": scanned,
        "affected_files": len(files),
        "long_lines": sum(item["count"] for item in files),
        "files": files,
        "skipped": skipped,
    }


def main():
    """只读CLI；正常返回0，--check发现长行返回1，扫描失败返回2。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--limit", type=int, default=80, help="字符数上限，默认80")
    parser.add_argument("--json", action="store_true", help="输出完整JSON报告")
    parser.add_argument("--details", action="store_true", help="列出每一行的行号与长度")
    parser.add_argument("--check", action="store_true", help="发现超长行时返回退出码1")
    args = parser.parse_args()
    if args.limit < 1:
        parser.error("--limit必须大于0")
    root = Path(__file__).resolve().parents[1]
    try:
        report = scan(root, args.limit)
    except (OSError, subprocess.CalledProcessError, UnicodeError) as error:
        print(f"扫描失败：{error}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        for file in report["files"]:
            print(f"{file['path']}: {file['count']}行，最长{file['maximum']}字符")
            if args.details:
                for line in file["lines"]:
                    location = f"{file['path']}:{line['line']}"
                    print(f"  {location}: {line['length']}字符")
        print(
            f"扫描{report['scanned_files']}个文本文件；"
            f"{report['affected_files']}个文件有超过{args.limit}字符的行，"
            f"共{report['long_lines']}行；跳过{len(report['skipped'])}个文件"
        )
    return 1 if args.check and report["affected_files"] else 0


if __name__ == "__main__":
    sys.exit(main())
