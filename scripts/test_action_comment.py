#!/usr/bin/env python3
"""`scripts/action-comment.py` 的回归测试（仅标准库，CI 直接执行）。

覆盖：基线报告的新增 / 已消除 / 既有分组、只读旧报告兼容、单元格注入转义、
以及超长评论按行边界截断。
"""

from __future__ import annotations

import importlib.util
import json
import unittest
from pathlib import Path
from unittest import mock

_SCRIPT = Path(__file__).with_name("action-comment.py")
_spec = importlib.util.spec_from_file_location("action_comment", _SCRIPT)
assert _spec is not None and _spec.loader is not None
action_comment = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(action_comment)


class ActionCommentTest(unittest.TestCase):
    def test_基线报告按新增已消除既有分组(self) -> None:
        report = {
            "schemaVersion": "1",
            "totalScore": 85,
            "critical": 1,
            "warning": 1,
            "info": 0,
            "findings": [
                {"id": "deps-health.vuln:GHSA-1", "severity": "critical", "title": "新问题"}
            ],
            "baseline": {
                "baselineFindingCount": 2,
                "currentFindingCount": 3,
                "newCount": 2,
                "resolvedCount": 1,
                "existingCount": 1,
                "newCriticalCount": 1,
                "new": [
                    {"id": "deps-health.vuln:GHSA-1", "severity": "critical", "title": "新问题"},
                    {"id": "structure.todo", "severity": "warning", "title": "新增警告"},
                ],
                "resolved": [
                    {"id": "security.env-file", "severity": "warning", "title": "已整改"}
                ],
                "existing": [
                    {"id": "style.long-files", "severity": "info", "title": "历史遗留"}
                ],
            },
        }

        body = action_comment.format_comment(report)

        self.assertIn(action_comment.MARKER, body)
        self.assertIn("基线对比：🆕 新增 2 条（其中 Critical 1）", body)
        self.assertIn("✅ 已消除 1 条", body)
        self.assertIn("📌 既有 1 条", body)
        self.assertIn("### 🆕 新增结论（2）", body)
        self.assertIn("### ✅ 已消除结论（1）", body)
        self.assertIn("deps-health.vuln:GHSA-1", body)
        self.assertIn("structure.todo", body)
        self.assertIn("security.env-file", body)
        self.assertIn("<details><summary>📌 既有结论 1 条（已在基线中）</summary>", body)
        self.assertIn("style.long-files", body)
        # 带基线时不再重复渲染顶层 findings 全量表格。
        self.assertEqual(body.count("| 🔴 critical |"), 1)

    def test_旧报告无基线保持原表格输出(self) -> None:
        report = {
            "totalScore": 92,
            "critical": 0,
            "warning": 1,
            "info": 0,
            "findings": [
                {"id": "style.readme", "severity": "warning", "title": "缺少 README"}
            ],
            "baseline": None,
        }

        body = action_comment.format_comment(report)

        self.assertIn("| 🟠 warning | `style.readme` 缺少 README |", body)
        self.assertNotIn("### 🆕 新增结论", body)
        self.assertNotIn("基线对比", body)

    def test_基线计数存在但缺明细时如实说明(self) -> None:
        report = {
            "totalScore": None,
            "critical": 0,
            "warning": 0,
            "info": 0,
            "findings": [],
            "baseline": {
                "newCount": 1,
                "resolvedCount": 2,
                "existingCount": 0,
                "newCriticalCount": 0,
            },
        }

        body = action_comment.format_comment(report)

        self.assertIn("总分未定", body)
        self.assertIn("没有新增结论明细（报告仅提供计数）。", body)
        self.assertIn("没有已消除结论明细（报告仅提供计数）。", body)
        self.assertNotIn("<details>", body)

    def test_表格单元格转义注入字符(self) -> None:
        report = {
            "totalScore": 60,
            "critical": 1,
            "warning": 0,
            "info": 0,
            "findings": [],
            "baseline": {
                "newCount": 1,
                "resolvedCount": 1,
                "existingCount": 0,
                "newCriticalCount": 1,
                "new": [
                    {
                        "id": "evil|id`x\n| 🔴 critical | injected |",
                        "severity": "critical",
                        "title": "标题 | 竖线\n第二行",
                    }
                ],
                "resolved": [
                    {
                        "id": "old|id`y",
                        "severity": "warning",
                        "title": "旧 | 标题",
                    }
                ],
                "existing": [],
            },
        }

        body = action_comment.format_comment(report)

        # 原始管道符 / 换行 / 反引号不得原样进入表格行。
        self.assertNotIn("evil|id", body)
        self.assertNotIn("标题 | 竖线", body)
        self.assertNotIn("| 🔴 critical | injected |", body)
        self.assertIn("`evil\\|id'x \\| 🔴 critical \\| injected \\|`", body)
        self.assertIn("标题 \\| 竖线 第二行", body)
        self.assertIn("`old\\|id'y` 旧 \\| 标题", body)
        # 每一行表格都由同一行开头和结尾，不会被换行破坏列数。
        for line in body.splitlines():
            if line.startswith("| ") and line != "| 严重度 | 问题 |":
                self.assertEqual(line.count(" | "), 1, line)

    def test_基线变更评审分组与Critical警告(self) -> None:
        report = {
            "totalScore": 85,
            "critical": 1,
            "warning": 0,
            "info": 0,
            "findings": [],
            "baseline": {
                "newCount": 0,
                "resolvedCount": 0,
                "existingCount": 1,
                "newCriticalCount": 0,
                "new": [],
                "resolved": [],
                "existing": [
                    {"id": "accepted.critical", "severity": "critical", "title": "既有 Critical"}
                ],
            },
        }
        diff = {
            "schemaVersion": "1",
            "acceptedCount": 2,
            "removedCount": 1,
            "acceptedCriticalCount": 1,
            "accepted": [
                {"id": "accepted.critical", "severity": "critical", "title": "接受 Critical"},
                {"id": "accepted.warning", "severity": "warning", "title": "接受 Warning"},
            ],
            "removed": [
                {"id": "removed.warning", "severity": "warning", "title": "已整改"}
            ],
        }

        body = action_comment.format_comment(report, diff)

        self.assertIn("### 🔄 基线变更（本 PR 评审）", body)
        self.assertIn("✅ 接受 2 条（其中 Critical 1）", body)
        self.assertIn("🗑 移除 1 条", body)
        self.assertIn("⚠ 本 PR 将 1 条 Critical 纳入基线，请评审确认这是有意接受。", body)
        self.assertIn("#### ✅ 接受的基线结论（2）", body)
        self.assertIn("#### 🗑 移除的基线结论（1）", body)
        self.assertIn("`accepted.critical`", body)
        self.assertIn("`removed.warning`", body)
        # 基线变更位于扫描结论分组之前，评审者先看到本 PR 接受了什么。
        self.assertLess(body.index("### 🔄 基线变更"), body.index("### 🆕 新增结论"))

    def test_基线变更无变化与缺明细说明(self) -> None:
        report = {
            "totalScore": 90,
            "critical": 0,
            "warning": 0,
            "info": 0,
            "findings": [],
            "baseline": None,
        }
        no_change = action_comment.format_comment(
            report,
            {"acceptedCount": 0, "removedCount": 0, "acceptedCriticalCount": 0},
        )
        self.assertIn("本 PR 的基线文件没有 id 级变化。", no_change)
        self.assertNotIn("纳入基线，请评审确认", no_change)

        missing_detail = action_comment.format_comment(
            report,
            {"acceptedCount": 1, "removedCount": 2, "acceptedCriticalCount": 0},
        )
        self.assertIn("没有接受结论明细（仅提供计数）。", missing_detail)
        self.assertIn("没有移除结论明细（仅提供计数）。", missing_detail)

    def test_基线变更表格转义注入字符(self) -> None:
        report = {
            "totalScore": 80,
            "critical": 0,
            "warning": 0,
            "info": 0,
            "findings": [],
            "baseline": None,
        }
        diff = {
            "acceptedCount": 1,
            "removedCount": 1,
            "acceptedCriticalCount": 0,
            "accepted": [
                {
                    "id": "bad|id`a\n| 🔴 critical | x |",
                    "severity": "warning",
                    "title": "标题 | 换行\n注入",
                }
            ],
            "removed": [
                {"id": "old|id`b", "severity": "info", "title": "旧 | 标题"}
            ],
        }

        body = action_comment.format_comment(report, diff)

        self.assertNotIn("bad|id", body)
        self.assertNotIn("标题 | 换行", body)
        self.assertIn("`bad\\|id'a \\| 🔴 critical \\| x \\|`", body)
        self.assertIn("标题 \\| 换行 注入", body)
        self.assertIn("`old\\|id'b` 旧 \\| 标题", body)
        for line in body.splitlines():
            if line.startswith("| ") and line != "| 严重度 | 问题 |":
                self.assertEqual(line.count(" | "), 1, line)

    def test_分块响应也能解析json(self) -> None:
        class FakeResponse:
            length = None  # 分块传输时 HTTPResponse 的 length 为 None

            def __init__(self, raw: bytes) -> None:
                self._raw = raw

            def read(self) -> bytes:
                return self._raw

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

        payload = [{"id": 7, "body": action_comment.MARKER}]
        fake = FakeResponse(json.dumps(payload).encode("utf-8"))
        with mock.patch.object(
            action_comment.urllib.request, "urlopen", return_value=fake
        ) as urlopen:
            result = action_comment.api_request(
                "GET", "https://api.github.com/repos/o/r/issues/1/comments", "tok"
            )
        self.assertEqual(result, payload)
        req = urlopen.call_args[0][0]
        self.assertEqual(req.get_method(), "GET")
        self.assertEqual(req.get_header("Authorization"), "Bearer tok")

    def test_超长正文按行边界截断(self) -> None:
        full = "line-one\nline-two\nline-three\n"
        self.assertEqual(action_comment.truncate_body(full, 100), full)
        self.assertEqual(action_comment.truncate_body(full, 20), "line-one\nline-two")
        self.assertEqual(action_comment.truncate_body(full, 12), "line-one")
        # 没有换行可切时退回硬截断，仍不越界。
        self.assertEqual(action_comment.truncate_body("x" * 20, 5), "xxxxx")


if __name__ == "__main__":
    unittest.main()
