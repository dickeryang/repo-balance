#!/usr/bin/env python3
"""`scripts/build-vuln-index.sh` 的离线回归测试（仅标准库 + 本地 file:// 夹具）。

覆盖：严重度取值优先级（affected / 顶层 database_specific / ecosystem_specific）、
CVSS 数字与 v3 / v2 向量回退、同一公告多 affected 合并取更严重等级、区间转换与
排序、首行元数据、gzip 确定性（固定 mtime / 不写文件名）。
"""

from __future__ import annotations

import gzip
import json
import os
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).with_name("build-vuln-index.sh")


def write_osv_archive(root: Path, eco_dir: str, advisories: list[dict], extra_files: dict[str, str] | None = None) -> None:
    """把公告写成 OSV 归档目录结构：`<root>/<eco_dir>/all.zip`。"""
    eco_path = root / eco_dir
    eco_path.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(eco_path / "all.zip", "w", zipfile.ZIP_DEFLATED) as zf:
        for adv in advisories:
            zf.writestr(f"{adv['id']}.json", json.dumps(adv, ensure_ascii=False))
        for name, content in (extra_files or {}).items():
            zf.writestr(name, content)


def run_build(fixture: Path, out: Path, *extra: str) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["OSV_BASE_URL"] = fixture.as_uri()
    return subprocess.run(
        ["bash", str(SCRIPT), str(out), *extra],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )


def read_index(path: Path) -> tuple[str, dict[tuple[str, str, str], dict]]:
    raw = path.read_bytes()
    if raw.startswith(b"\x1f\x8b"):
        raw = gzip.decompress(raw)
    lines = raw.decode("utf-8").splitlines()
    header = lines[0]
    rows = {}
    for line in lines[1:]:
        row = json.loads(line)
        rows[(row["eco"], row["pkg"], row["id"])] = row
    return header, rows


class BuildVulnIndexTest(unittest.TestCase):
    def make_fixture(self, root: Path) -> Path:
        fixture = root / "osv"
        npm_advisories = [
            {
                "id": "GHSA-numeric-info",
                "summary": "numeric score",
                "severity": [{"type": "CVSS_V3", "score": "3.1"}],
                "affected": [{"package": {"name": "numeric-pkg"}}],
            },
            {
                "id": "GHSA-cvss3-critical",
                "summary": "vector critical",
                "severity": [
                    {
                        "type": "CVSS_V3",
                        "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H",
                    }
                ],
                "affected": [
                    {
                        "package": {"name": "cvss3-pkg"},
                        "ranges": [
                            {
                                "type": "SEMVER",
                                "events": [{"introduced": "0"}, {"fixed": "2.0.0"}],
                            }
                        ],
                    }
                ],
            },
            {
                "id": "GHSA-cvss3-warning",
                "summary": "vector warning",
                "severity": [
                    {
                        "type": "CVSS_V3",
                        "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:L/A:N",
                    }
                ],
                "affected": [{"package": {"name": "cvss3-warn"}}],
            },
            {
                "id": "GHSA-cvss2-critical",
                "summary": "v2 vector critical",
                "severity": [{"type": "CVSS_V2", "score": "AV:N/AC:L/Au:N/C:P/I:P/A:P"}],
                "affected": [{"package": {"name": "cvss2-pkg"}}],
            },
            {
                "id": "GHSA-eco-high",
                "summary": "ecosystem_specific severity",
                "affected": [
                    {
                        "package": {"name": "eco-pkg"},
                        "ecosystem_specific": {"severity": "HIGH"},
                    }
                ],
            },
            {
                "id": "GHSA-merge-upgrade",
                "summary": "line1\nline2",
                "affected": [
                    {
                        "package": {"name": "merge-pkg"},
                        "database_specific": {"severity": "LOW"},
                        "ranges": [
                            {
                                "type": "SEMVER",
                                "events": [{"introduced": "1.0.0"}, {"fixed": "1.2.0"}],
                            }
                        ],
                    },
                    {
                        "package": {"name": "merge-pkg"},
                        "database_specific": {"severity": "MODERATE"},
                    },
                ],
            },
            {
                "id": "GHSA-no-severity",
                "summary": "unknown level",
                "database_specific": {"severity": "NOT_A_LEVEL"},
                "severity": [
                    {
                        "type": "CVSS_V4",
                        "score": "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:H/VI:H/VA:H/SC:N/SI:N/SA:N",
                    }
                ],
                "affected": [{"package": {"name": "none-pkg"}}],
            },
            {
                "id": "GHSA-ranges",
                "summary": "multi event ranges",
                "affected": [
                    {
                        "package": {"name": "ranges-pkg"},
                        "ranges": [
                            {
                                "type": "SEMVER",
                                "events": [
                                    {"introduced": "0"},
                                    {"fixed": "1.0.0"},
                                    {"introduced": "2.0.0"},
                                    {"fixed": "2.5.0"},
                                    {"introduced": "3.0.0"},
                                ],
                            }
                        ],
                    }
                ],
            },
        ]
        cargo_advisories = [
            {
                "id": "RUSTSEC-1",
                "summary": "cargo advisory",
                "affected": [{"package": {"name": "serde"}}],
            }
        ]
        write_osv_archive(fixture, "npm", npm_advisories, {"broken.json": "{not-json"})
        write_osv_archive(fixture, "crates.io", cargo_advisories)
        return fixture

    def test_严重度映射与区间转换及确定性gzip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture = self.make_fixture(root)
            args = (
                "--ecosystems",
                "cargo,npm",
                "--version",
                "v-test",
                "--updated",
                "2026-12-20",
            )
            plain = root / "out.jsonl"
            res = run_build(fixture, plain, *args)
            self.assertEqual(res.returncode, 0, res.stderr)
            header, rows = read_index(plain)
            self.assertEqual(
                header,
                "# repobalance-vuln-index version=v-test updated=2026-12-20 ecosystems=npm,cargo",
            )
            # 排序：(生态短名, 包名小写, 公告 id)
            self.assertEqual(
                [(k[0], k[1], k[2]) for k in rows.keys()],
                sorted(rows.keys()),
            )

            sev = {row["id"]: row.get("sev") for row in rows.values()}
            self.assertEqual(sev["GHSA-numeric-info"], "info")
            self.assertEqual(sev["GHSA-cvss3-critical"], "critical")
            self.assertEqual(sev["GHSA-cvss3-warning"], "warning")
            self.assertEqual(sev["GHSA-cvss2-critical"], "critical")
            self.assertEqual(sev["GHSA-eco-high"], "critical")
            # 同一公告多 affected：LOW → MODERATE 应升级为 warning
            self.assertEqual(sev["GHSA-merge-upgrade"], "warning")
            # CVSS v4 不支持粗分、无显式等级：字段省略（运行时回落 Warning）
            self.assertNotIn("sev", rows[("npm", "none-pkg", "GHSA-no-severity")])

            merge_row = rows[("npm", "merge-pkg", "GHSA-merge-upgrade")]
            self.assertEqual(merge_row["summary"], "line1 line2")
            self.assertEqual(
                merge_row["ranges"],
                [{"introduced": "1.0.0", "fixed": "1.2.0"}],
            )
            ranges_row = rows[("npm", "ranges-pkg", "GHSA-ranges")]
            self.assertEqual(
                ranges_row["ranges"],
                [
                    {"fixed": "1.0.0"},
                    {"introduced": "2.0.0", "fixed": "2.5.0"},
                    {"introduced": "3.0.0"},
                ],
            )
            # 空值字段剔除后的裸公告不含可选字段
            self.assertEqual(
                rows[("cargo", "serde", "RUSTSEC-1")]["ranges"],
                [],
            )

            gz1 = root / "one.jsonl.gz"
            gz2 = root / "two.jsonl.gz"
            self.assertEqual(run_build(fixture, gz1, *args).returncode, 0)
            self.assertEqual(run_build(fixture, gz2, *args).returncode, 0)
            self.assertEqual(gz1.read_bytes(), gz2.read_bytes())
            self.assertTrue(gz1.read_bytes().startswith(b"\x1f\x8b"))
            _, gz_rows = read_index(gz1)
            self.assertEqual(set(gz_rows), set(rows))

    def test_未知生态与非法元数据被拒绝(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture = self.make_fixture(root)
            res = run_build(fixture, root / "out.jsonl", "--ecosystems", "npm,ruby")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("不支持的生态", res.stderr)
            res = run_build(
                fixture,
                root / "out.jsonl",
                "--ecosystems",
                "npm",
                "--updated",
                "2026-12-20 #bad",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("非法的更新时间", res.stderr)


if __name__ == "__main__":
    unittest.main()
