#!/usr/bin/env bash
# 生成仓衡离线漏洞库索引（vuln-index.jsonl 或 vuln-index.jsonl.gz）。
#
# 用法：
#   bash scripts/build-vuln-index.sh [输出路径] [选项]
#
# 选项：
#   --ecosystems LIST   仅保留指定生态（逗号分隔：npm,pypi,go,cargo,maven；
#                       也接受 OSV 原名 PyPI / crates.io / Maven）。默认全部 5 个。
#   --version VERSION   写入索引头部的版本号（默认取 RB_VULN_VERSION 或 dev）。
#   --updated DATE      写入索引头部的更新时间（默认取 RB_VULN_UPDATED /
#                       SOURCE_DATE_EPOCH（UTC 日期）/ unknown）。
#   --gzip              强制 gzip 压缩（输出路径以 .gz 结尾时自动启用）。
#   -h, --help          显示帮助。
#
# 默认输出：./vuln-index.jsonl（release 流水线输出 vuln-index.jsonl.gz 并随包分发）
#
# 行为：
#   1. 从 OSV（https://osv.dev，Google 托管的公开漏洞库）下载所选生态全量归档；
#   2. 转换成仓衡的紧凑 JSONL 格式（每行一条公告），只保留匹配与展示所需字段；
#   3. 行顺序按 (生态, 包名小写, 公告 id) 排序、区间排序，首行写入
#      `# repobalance-vuln-index version=… updated=… ecosystems=…` 元数据注释；
#      gzip 使用固定 mtime=0，不写入文件名，保证相同输入与参数下字节确定性；
#   4. 输出到目标路径（明文或 gzip）。
#
# 说明（重要）：
#   - 本脚本是**开发者/运维手工或发布流水线执行**的离线数据准备步骤，
#     不在 cargo build 或应用运行时执行——仓衡运行时永远零网络，漏洞库是
#     「带过来的只读数据」而非「联网查询」；
#   - 桌面端内置基线索引随安装包分发（只读，不联网），用户仍可导入新版
#     JSONL / .jsonl.gz 覆盖；CLI 默认自动发现可执行文件旁的索引，也可用
#     --vuln-db FILE 显式指定；
#   - 未放置索引或索引损坏时依赖维度照常做结构检查，不报错、不阻断扫描。
#
# 依赖：curl、unzip、python3（macOS/Linux 常见环境均自带）。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/vuln-index.jsonl"
ECOSYSTEMS_ARG="${RB_VULN_ECOSYSTEMS:-}"
VERSION="${RB_VULN_VERSION:-dev}"
UPDATED="${RB_VULN_UPDATED:-}"
FORCE_GZIP=0
OUT_SET=0

info() { echo "[漏洞库] $*"; }
die() { echo "[漏洞库] 错误: $*" >&2; exit 1; }

usage() {
  sed -n '2,28p' "$0" | sed 's/^# \{0,1\}//'
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --ecosystems)
      [[ $# -ge 2 ]] || die "--ecosystems 需要生态列表"
      ECOSYSTEMS_ARG="$2"
      shift 2
      ;;
    --ecosystems=*)
      ECOSYSTEMS_ARG="${1#*=}"
      shift
      ;;
    --version)
      [[ $# -ge 2 ]] || die "--version 需要版本号"
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${1#*=}"
      shift
      ;;
    --updated)
      [[ $# -ge 2 ]] || die "--updated 需要日期"
      UPDATED="$2"
      shift 2
      ;;
    --updated=*)
      UPDATED="${1#*=}"
      shift
      ;;
    --gzip)
      FORCE_GZIP=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      if [[ $# -gt 0 ]]; then
        [[ "$OUT_SET" -eq 0 ]] || die "只能指定一个输出路径"
        OUT="$1"
        OUT_SET=1
        shift
      fi
      [[ $# -eq 0 ]] || die "多余的参数: $*"
      ;;
    -*)
      die "未知选项: ${1}（使用 --help 查看用法）"
      ;;
    *)
      [[ "$OUT_SET" -eq 0 ]] || die "只能指定一个输出路径（多余的参数: ${1}）"
      OUT="$1"
      OUT_SET=1
      shift
      ;;
  esac
done

for tool in curl unzip python3; do
  command -v "$tool" >/dev/null 2>&1 || die "缺少依赖: $tool"
done

# 默认全部 5 个生态；规范化到 OSV 目录名，并按固定顺序去重，保证头部元数据确定。
ALL_ECOSYSTEMS=("npm" "PyPI" "Go" "crates.io" "Maven")
normalize_eco() {
  case "$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" in
    npm) echo "npm" ;;
    pypi|py) echo "PyPI" ;;
    go) echo "Go" ;;
    cargo|crates|crates.io|cratesio) echo "crates.io" ;;
    maven) echo "Maven" ;;
    *) return 1 ;;
  esac
}
eco_short() {
  case "$1" in
    npm) echo "npm" ;;
    PyPI) echo "pypi" ;;
    Go) echo "go" ;;
    crates.io) echo "cargo" ;;
    Maven) echo "maven" ;;
  esac
}

if [[ -z "$ECOSYSTEMS_ARG" ]]; then
  ECOSYSTEMS_ARG="npm,PyPI,Go,crates.io,Maven"
fi
ECOSYSTEMS_ARG="${ECOSYSTEMS_ARG// /,}"
IFS=',' read -r -a REQUESTED <<< "$ECOSYSTEMS_ARG"
SELECTED=()
for req in "${REQUESTED[@]}"; do
  [[ -z "$req" ]] && continue
  norm="$(normalize_eco "$req")" || die "不支持的生态: ${req}（可选: npm,pypi,go,cargo,maven）"
  SELECTED+=("$norm")
done
ECOSYSTEMS=()
for eco in "${ALL_ECOSYSTEMS[@]}"; do
  for sel in "${SELECTED[@]}"; do
    if [[ "$sel" == "$eco" ]]; then
      ECOSYSTEMS+=("$eco")
      break
    fi
  done
done
[[ ${#ECOSYSTEMS[@]} -gt 0 ]] || die "至少选择一个生态"

ECOSYSTEM_SHORTS=""
for eco in "${ECOSYSTEMS[@]}"; do
  short="$(eco_short "$eco")"
  if [[ -z "$ECOSYSTEM_SHORTS" ]]; then
    ECOSYSTEM_SHORTS="$short"
  else
    ECOSYSTEM_SHORTS="$ECOSYSTEM_SHORTS,$short"
  fi
done

# 元数据只允许单 token（避免破坏首行注释格式）。
[[ "$VERSION" =~ ^[A-Za-z0-9._+-]+$ ]] || die "非法的版本号: ${VERSION}（仅允许字母数字 . _ + -）"
if [[ -z "$UPDATED" && -n "${SOURCE_DATE_EPOCH:-}" ]]; then
  UPDATED="$(python3 - "$SOURCE_DATE_EPOCH" <<'PY'
import datetime, sys
ts = int(sys.argv[1])
print(datetime.datetime.fromtimestamp(ts, datetime.timezone.utc).strftime("%Y-%m-%d"))
PY
)"
fi
if [[ -z "$UPDATED" ]]; then
  UPDATED="unknown"
fi
[[ "$UPDATED" =~ ^[A-Za-z0-9._+-]+$ ]] || die "非法的更新时间: $UPDATED"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

BASE_URL="${OSV_BASE_URL:-https://osv-vulnerabilities.storage.googleapis.com}"

for eco in "${ECOSYSTEMS[@]}"; do
  info "下载 $eco 归档…"
  curl -fsSL --retry 3 --retry-delay 2 --connect-timeout 20 --max-time 900 \
    "$BASE_URL/$eco/all.zip" -o "$TMP/$eco.zip" \
    || die "下载 $eco 归档失败（检查网络或 OSV 可用性）"
  mkdir -p "$TMP/$eco"
  unzip -q -o "$TMP/$eco.zip" -d "$TMP/$eco" || die "解压 $eco 归档失败"
done

mkdir -p "$(dirname "$OUT")"
info "转换为紧凑 JSONL…"
COUNT="$(python3 - "$TMP" "$OUT" "$VERSION" "$UPDATED" "$ECOSYSTEM_SHORTS" "$FORCE_GZIP" <<'PY'
import gzip
import glob
import io
import json
import math
import os
import sys

tmp, out, version, updated, eco_shorts, force_gzip = sys.argv[1:7]

# OSV 生态名 → 仓衡索引内的短名（须与 rb-core VulnEcosystem 的 serde 名一致）
ECO_MAP = {
    "npm": "npm",
    "PyPI": "pypi",
    "Go": "go",
    "crates.io": "cargo",
    "Maven": "maven",
}
# OSV severity（database_specific / ecosystem_specific）→ 仓衡 Severity
SEV_MAP = {
    "CRITICAL": "critical",
    "HIGH": "critical",
    "MODERATE": "warning",
    "MEDIUM": "warning",
    "LOW": "info",
}
SEV_RANK = {"info": 1, "warning": 2, "critical": 3}


def cvss3_base_score(metrics):
    """按 CVSS v3.x 规范由向量指标计算基础分（缺指标返回 None）。"""
    try:
        av = {"N": 0.85, "A": 0.62, "L": 0.55, "P": 0.2}[metrics["AV"]]
        ac = {"L": 0.77, "H": 0.44}[metrics["AC"]]
        ui = {"N": 0.85, "R": 0.62}[metrics["UI"]]
        scope_changed = metrics["S"] == "C"
        pr = {
            "N": 0.85,
            "L": 0.68 if scope_changed else 0.62,
            "H": 0.5 if scope_changed else 0.27,
        }[metrics["PR"]]
        w = {"H": 0.56, "L": 0.22, "N": 0.0}
        c, i, a = w[metrics["C"]], w[metrics["I"]], w[metrics["A"]]
    except KeyError:
        return None
    iss = 1 - (1 - c) * (1 - i) * (1 - a)
    if scope_changed:
        impact = 7.52 * (iss - 0.029) - 3.25 * (iss - 0.02) ** 15
    else:
        impact = 6.42 * iss
    if impact <= 0:
        return 0.0
    exploitability = 8.22 * av * ac * pr * ui
    raw = min((1.08 if scope_changed else 1.0) * (impact + exploitability), 10.0)
    # Roundup：向上取整到一位小数（先校正浮点误差）
    return math.ceil(round(raw * 10, 9)) / 10


def cvss2_base_score(metrics):
    """按 CVSS v2 规范由向量指标计算基础分（缺指标返回 None）。"""
    try:
        av = {"L": 0.395, "A": 0.646, "N": 1.0}[metrics["AV"]]
        ac = {"H": 0.35, "M": 0.61, "L": 0.71}[metrics["AC"]]
        au = {"M": 0.45, "S": 0.56, "N": 0.704}[metrics["AU"]]
        w = {"N": 0.0, "P": 0.275, "C": 0.660}
        c, i, a = w[metrics["C"]], w[metrics["I"]], w[metrics["A"]]
    except KeyError:
        return None
    impact = 10.41 * (1 - (1 - c) * (1 - i) * (1 - a))
    exploitability = 20 * av * ac * au
    factor = 0.0 if impact == 0 else 1.176
    return round(max(0.0, (0.6 * impact + 0.4 * exploitability - 1.5) * factor), 1)


def cvss_score(text):
    """解析 OSV severity.score 为 0~10 基础分：数字、CVSS v3.x 向量或 v2 向量。"""
    if isinstance(text, bool):
        return None
    if isinstance(text, (int, float)):
        score = float(text)
        return score if 0.0 <= score <= 10.0 else None
    if not isinstance(text, str):
        return None
    text = text.strip()
    if not text:
        return None
    try:
        score = float(text)
    except ValueError:
        score = None
    if score is not None:
        return score if 0.0 <= score <= 10.0 else None
    parts = text.upper().split("/")
    metrics = {}
    for part in parts:
        if ":" in part:
            key, value = part.split(":", 1)
            if key:
                metrics[key] = value
    head = parts[0]
    if head.startswith("CVSS:4"):
        return None  # CVSS v4 向量不作粗分猜测，交给默认回落
    if head.startswith("CVSS:3") or ("AV" in metrics and "PR" in metrics):
        return cvss3_base_score(metrics)
    if head.startswith("CVSS:2") or ("AV" in metrics and "AU" in metrics):
        return cvss2_base_score(metrics)
    return None


def sev_of(adv, affected):
    """严重程度取值顺序：affected.database_specific / ecosystem_specific →
    顶层 database_specific / ecosystem_specific → CVSS 基础分粗分 → 默认。"""
    scopes = (
        affected.get("database_specific") or {},
        affected.get("ecosystem_specific") or {},
        adv.get("database_specific") or {},
        adv.get("ecosystem_specific") or {},
    )
    for scope in scopes:
        raw = (scope or {}).get("severity")
        if isinstance(raw, str) and raw.strip().upper() in SEV_MAP:
            return SEV_MAP[raw.strip().upper()]
    # 无显式等级时按 CVSS 基础分粗分（>=7 critical，>=4 warning）
    best = None
    for item in adv.get("severity") or []:
        if not isinstance(item, dict):
            continue
        base = cvss_score(item.get("score", ""))
        if base is None:
            continue
        if base >= 7.0:
            level = "critical"
        elif base >= 4.0:
            level = "warning"
        else:
            level = "info"
        if best is None or SEV_RANK[level] > SEV_RANK[best]:
            best = level
        if best == "critical":
            break
    return best

records = {}

# 固定遍历顺序：即使不同文件系统的 os.listdir 顺序不同也不影响结果。
for eco_dir in sorted(os.listdir(tmp)):
    eco = ECO_MAP.get(eco_dir)
    if not eco:
        continue
    for path in sorted(glob.glob(os.path.join(tmp, eco_dir, "*.json"))):
        try:
            with open(path, encoding="utf-8") as fh:
                adv = json.load(fh)
        except (OSError, json.JSONDecodeError):
            continue  # 单条坏数据跳过，不中断整批
        aid = adv.get("id")
        if not aid:
            continue
        summary = (adv.get("summary") or "").replace("\n", " ").strip()
        if len(summary) > 160:
            summary = summary[:157] + "..."
        for affected in adv.get("affected") or []:
            pkg = (affected.get("package") or {}).get("name")
            if not pkg:
                continue
            ranges = []
            for r in affected.get("ranges") or []:
                # GIT 区间按提交哈希界定，版本比较无意义，跳过
                if r.get("type") == "GIT":
                    continue
                # OSV 语义：events 中每个 "introduced" 开启一段受影响区间，
                # 由紧随的 fixed / last_affected 关闭；漏洞修复后再次引入会出现
                # 多轮 introduced。
                cur = None
                for ev in r.get("events") or []:
                    if "introduced" in ev:
                        if cur is not None:
                            ranges.append(cur)  # 上一段未关闭（无 fixed）也如实保留
                        cur = {"introduced": ev["introduced"], "fixed": None, "last_affected": None}
                    elif "fixed" in ev and cur is not None:
                        cur["fixed"] = ev["fixed"]
                    elif "last_affected" in ev and cur is not None:
                        cur["last_affected"] = ev["last_affected"]
                if cur is not None:
                    ranges.append(cur)
            cleaned = []
            for rg in ranges:
                intro = rg["introduced"]
                if intro == "0":
                    intro = None  # "0" 等价于不限下界，省字节
                if intro or rg["fixed"] or rg["last_affected"]:
                    cleaned.append({"introduced": intro, "fixed": rg["fixed"], "last_affected": rg["last_affected"]})
            ranges = cleaned
            key = (eco, pkg.lower(), aid)
            rec = records.setdefault(key, {
                "id": aid,
                "eco": eco,
                "pkg": pkg,
                "ranges": [],
                "sev": sev_of(adv, affected),
                "summary": summary,
            })
            for r in ranges:
                if r not in rec["ranges"]:
                    rec["ranges"].append(r)
            # 同一公告跨多个 affected 时取更严重的等级（缺失 < info < warning < critical）
            s = sev_of(adv, affected)
            if SEV_RANK.get(s, 0) > SEV_RANK.get(rec.get("sev"), 0):
                rec["sev"] = s

rows = [records[k] for k in sorted(records)]
header = (
    f"# repobalance-vuln-index version={version} updated={updated} "
    f"ecosystems={eco_shorts}\n"
)

def write_lines(fh):
    fh.write(header)
    for r in rows:
        # 去掉空值字段并排序区间，压缩体积且保证确定性输出
        r["ranges"] = [{k: v for k, v in rg.items() if v is not None} for rg in r["ranges"]]
        r["ranges"].sort(
            key=lambda rg: (
                rg.get("introduced") or "",
                rg.get("fixed") or "",
                rg.get("last_affected") or "",
            )
        )
        if r["sev"] is None:
            del r["sev"]
        if not r["summary"]:
            del r["summary"]
        fh.write(json.dumps(r, ensure_ascii=False, separators=(",", ":")) + "\n")

compress = force_gzip == "1" or out.endswith(".gz")
if compress:
    # 固定 mtime=0、不写入文件名：相同输入与参数产出完全相同的 gzip 字节。
    with open(out, "wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
            buf = io.TextIOWrapper(gz, encoding="utf-8", newline="\n", write_through=True)
            write_lines(buf)
            buf.flush()
            buf.detach()
else:
    with open(out, "w", encoding="utf-8", newline="\n") as fh:
        write_lines(fh)

print(len(rows))
PY
)"

SIZE="$(du -h "$OUT" | awk '{print $1}')"
info "已生成: ${OUT}（${COUNT} 条公告，${SIZE}，生态: ${ECOSYSTEMS[*]}，版本: ${VERSION}，更新: ${UPDATED}）"
info "桌面端：发布流水线将索引随安装包内置；用户也可在设置页导入 JSONL / .jsonl.gz 覆盖"
info "CLI   ：随包索引放在可执行文件旁自动发现，或 rb scan . --ci --vuln-db $OUT"
