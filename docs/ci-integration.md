# CI 集成

仓衡 `rb` CLI 支持在 CI 流水线中自动运行体检，按退出码反映结果。

## CLI 用法

```bash
rb scan <path> [--ci|--json|--quiet] [--max-commits N] [--since-days N] [--vuln-db FILE] [--rules FILE] [--plugin FILE]… [--baseline FILE] [--save-baseline FILE]
rb baseline diff --base <base.json> --head <head.json> [--json|--markdown]
```

### 选项

| 选项 | 说明 |
|------|------|
| `--ci` | CI 模式：简洁输出，适合日志展示 |
| `--json` | JSON 模式：单行 JSON 输出，适合机器解析 |
| `--quiet` | 静默模式：不输出详情，仅按退出码反映结果 |
| `--max-commits N` | 只遍历最新 N 个提交（N > 0），大仓库提速 |
| `--since-days N` | 只遍历最近 N 天的提交（N > 0），大仓库提速 |
| `--vuln-db FILE` | 离线漏洞库索引（JSONL 或 `.jsonl.gz`）；显式指定时优先，读取 / 解析失败退出码 1。未指定时自动发现内置索引，缺失或损坏仅告警并退回结构检查 |
| `--rules FILE` | 自定义规则（JSON 数组）；不指定则不启用 `custom-rules` 检查器 |
| `--plugin FILE` | WASM 检查器插件；可重复指定。加载失败（WASM / 元数据 / ABI / id 冲突）即退出码 1 |
| `--baseline FILE` | 与基线文件对比，按 finding id 输出新增 / 已消除 / 既有；`--ci` 仅在**新增 Critical** 时退出码 2。文件不存在 / 格式非法退出码 1 |
| `--save-baseline FILE` | 将本次扫描结论**显式**原子写入基线文件（约定路径 `.repobalance/baseline.json`）；失败退出码 1 且不破坏原文件 |

`--max-commits` 与 `--since-days` 可叠加，取交集。历史遍历与提交数近似线性，
超大仓库建议限制范围以控制流水线时长：

```bash
# 只看最近半年的历史（PR 流水线常用）
rb scan . --ci --since-days 180

# 只看最近 2000 个提交
rb scan . --ci --max-commits 2000
```

> **受限扫描会如实标注**：启用任一限制后，`--ci` 输出会多一行「范围」说明，
> `--json` 输出会多一个 `scope` 字段（全量扫描为 `null`），导出的报告同样带该说明。
> 请勿把受限结论当作全量结论解读。

## 依赖漏洞检测（离线漏洞库）

漏洞库是**离线索引文件**，扫描时不联网。索引只在开发者手工或发布流水线构建阶段
联网生成；运行时只是读取「带过来的只读数据」。CI 用法：

```bash
# 1) 生成索引（需网络，可在 CI 中缓存；.gz 后缀或 --gzip 自动压缩）
bash scripts/build-vuln-index.sh ./vuln-index.jsonl.gz \
  --ecosystems npm,cargo --version v0.5.1 --updated 2026-12-20

# 2) 扫描时指定（JSONL 与 .jsonl.gz 均可）
rb scan . --ci --vuln-db ./vuln-index.jsonl.gz
```

- 支持的依赖文件：`Cargo.lock` / `Cargo.toml` / `package-lock.json` / `package.json` /
  `yarn.lock` / `go.mod` / `requirements.txt` / `pom.xml`；
- **生态裁剪**：`--ecosystems` 接受逗号分隔的 `npm,pypi,go,cargo,maven`（也接受 OSV 原名
  `PyPI` / `crates.io` / `Maven`），默认全部 5 个；只保留用得到的生态可显著缩小索引；
- **确定性输出**：首行写入 `# repobalance-vuln-index version=… updated=… ecosystems=…`
  元数据注释，行按 `(生态, 包名小写, 公告 id)` 排序、区间排序，gzip 固定 `mtime=0`
  且不写文件名，相同输入与参数产出字节一致；
- **随包分发**：官方安装包内置只读基线索引（设置页显示版本 / 条目数 / 更新时间），
  三平台 CLI 产物同目录附带同版本 `vuln-index.jsonl.gz`；
- **自动发现优先级**：CLI 未传 `--vuln-db` 时依次查找可执行文件所在目录、
  可执行文件旁 `resources/`、`../share/repobalance/` 下的 `vuln-index.jsonl` /
  `vuln-index.jsonl.gz`；`--vuln-db` 显式指定永远优先。找不到索引或索引损坏时在
  stderr 告警并退回仅结构检查，**不阻断扫描**；
- **损坏 / 空库**：显式 `--vuln-db` 不可用时快速失败（退出码 1）；自动发现或桌面端
  内置索引不可用时仅告警降级（依赖维度仍做结构检查，不报错、不扣分）；
- 建议在 CI 中缓存索引文件并定期重新生成（漏洞库会持续更新）。

## Report as Code：基线对比

把一次扫描的结论固化为仓库内基线文件（推荐路径 `.repobalance/baseline.json`），
之后每次扫描按 finding id 对齐，区分**新增 / 已消除 / 既有**，让团队可以分批整改
既有问题、只拦截新引入的问题：

```bash
# 1) 首次建立基线（或整改后刷新基线）——仅显式 --save-baseline 才会写入
rb scan . --save-baseline .repobalance/baseline.json
git add .repobalance/baseline.json && git commit -m "chore: 建立仓衡体检基线"

# 2) CI / 本地对比：仅新增 Critical 以退出码 2 失败
rb scan . --ci --baseline .repobalance/baseline.json
```

- **按 finding id 对齐**：id 是检查器生成的稳定标识（如 `big-files.history:a.bin`），
  不含行号等易变信息；同一 id 即使证据文字变化也视为既有，不重复报新增；
- **退出码口径**：带 `--baseline` 时 `--ci`（以及 `--json`）仅在**新增 Critical** 时
  退出码 2；未带基线时保持既有「任一 Critical 即退出码 2」口径，不破坏兼容；
- **基线文件格式**：`schemaVersion`（当前 `"1"`） + `createdAt` / `repoPath` /
  `commit` / `branch`（后两项可选，记录生成基线的 HEAD 与分支）+ `totalScore` +
  `findings`（`id` / `severity` / `category` / `title`）。读取时校验 `schemaVersion`，
  省略时按当前版本兼容读取；文件缺失、JSON 非法或版本不支持均返回明确错误（退出码 1）；
- **原子写**：`--save-baseline` 使用同目录唯一临时文件 + rename，父目录不存在会自动
  创建；写入 / rename 失败不破坏原基线文件。该写入是**仓库内第二种可选写入**
  （第一种是 `.repobalance-ignore`），仅在显式传入 `--save-baseline` 时发生；GUI 不做
  基线写入；
- **刷新时机**：检查器升级导致 finding id 变化时，新增 / 已消除可能出现一次性抖动，
  请按 CHANGELOG 提示刷新基线；
- 默认基线路径只是约定，`--save-baseline` / `--baseline` 可指向任意路径（如
  `ci/baseline.json`）。

### PR 评审：比较两份基线（`rb baseline diff`）

PR 修改 `.repobalance/baseline.json`（整改后刷新基线，或接受既有问题）时，评审者需要看到
**基线本身**变了什么——而不是只看扫描结果：

```bash
# 取目标分支的基线（GitHub Action 会自动完成；其它 CI 可手动 fetch）
git fetch --depth=1 origin main
git show FETCH_HEAD:.repobalance/baseline.json > /tmp/base-baseline.json

# 对比：本 PR 接受 / 移除了哪些结论
rb baseline diff --base /tmp/base-baseline.json --head .repobalance/baseline.json
rb baseline diff --base /tmp/base-baseline.json --head .repobalance/baseline.json --json
rb baseline diff --base /tmp/base-baseline.json --head .repobalance/baseline.json --markdown
```

- **只读**：只读两份基线 JSON，不写文件、不扫描仓库、不联网；
- **对齐口径**：按 finding id；`accepted` 是 PR 基线新增的结论（被本 PR 接受为已知问题），
  `removed` 是 PR 基线去掉的结论（已整改或 id 变化）；同一 id 仅改 severity / title / 总分
  不算变更；
- **评审重点**：`acceptedCriticalCount` 单独计数，Markdown 会高亮提示；`rb baseline diff`
  本身退出码 0，是否接受由评审者在 PR 中决定，不替代人工评审；
- **基线来源**：`--save-baseline` 自动写入当前 HEAD `commit` 与 `branch`（空仓库 / detached
  HEAD 缺省为省略字段），diff 输出展示短 SHA 便于追溯基线来自哪个提交；
- **退出码**：0 成功（无变更也是 0）；1 参数错误 / 基线文件读取或解析失败。

`--json` 输出（供 CI / Action 解析）：

```json
{
  "schemaVersion": "1",
  "base": {
    "path": "/tmp/base-baseline.json",
    "repoPath": "/path/to/repo",
    "createdAt": 1,
    "totalScore": 80,
    "commit": "base-sha",
    "branch": "main",
    "findingCount": 2
  },
  "head": {
    "path": ".repobalance/baseline.json",
    "repoPath": "/path/to/repo",
    "createdAt": 2,
    "totalScore": 90,
    "commit": "head-sha",
    "branch": "fix/baseline",
    "findingCount": 3
  },
  "acceptedCount": 1,
  "removedCount": 1,
  "acceptedCriticalCount": 1,
  "acceptedWarningCount": 0,
  "acceptedInfoCount": 0,
  "removedCriticalCount": 0,
  "removedWarningCount": 1,
  "removedInfoCount": 0,
  "accepted": [{ "id": "secrets.env:.env", "severity": "critical", "title": "..." }],
  "removed": [{ "id": "big-files.history:old.bin", "severity": "warning", "title": "..." }]
}
```

## 自定义规则

把团队规约（禁用 API、遗留标记等）作为 JSON 规则随仓库一起提交，CI 即可零配置复现：

```bash
rb scan . --ci --rules ./ci/repobalance-rules.json
```

- 规则文件不存在 / JSON 非法 / 正则无法编译一律**快速失败**（退出码 1），不做静默降级；
- 格式与行为口径（命中聚合、样本掩码、单规则 50 文件上限）见 [`custom-rules.md`](custom-rules.md)。

## WASM 检查器插件

团队自有的检查器可以编译成 `.wasm` 随仓库提交，CI 用 `--plugin` 显式加载：

```bash
# 先校验插件（WASM 结构 / 零宿主导入 / 元数据 / ABI），再扫描
rb plugin ./ci/todo-scan.wasm
rb scan . --ci --plugin ./ci/todo-scan.wasm
```

- 插件在 wasmi 沙箱中运行，**禁止任何宿主导入**（不能访问文件系统 / 网络 / 环境变量），
  并受燃料、内存、输出与结论条数上限约束；
- 插件加载失败（文件损坏 / 元数据非法 / ABI 不匹配 / id 冲突）一律**快速失败**（退出码 1），
  不做静默降级；
- 运行期失败（陷阱 / 燃料耗尽 / 输出非法）只让该插件产出一条 `Info` 结论，整次扫描继续；
- ABI、元数据格式、输入输出 JSON 与资源上限见 [`plugins.md`](plugins.md)；
- 仓库自带最小示例插件 `examples/plugins/todo-scan/`，可运行
  `bash scripts/build-example-plugin.sh` 构建并用 `rb plugin target/example-plugins/todo-scan.wasm` 校验。

## 忽略规则校验

`.repobalance-ignore` 随仓库提交，但「写了却不会生效」的规则既不会报错、也不会生效
（反斜杠路径、空模式、重复规则）——CI 里加一行就能在合并前拦住：

```bash
rb ignore .
```

- **只读**校验，不写任何文件；打印用户规则条数 + 内置默认条数；
- 存在可疑规则时逐条列出「第 N 行 `模式`：原因」并以退出码 1 结束；仓库未配置忽略规则时退出码 0；
- 与 GUI 设置页「忽略规则」的试算同一口径（内置默认 + 用户规则，最后匹配胜出），
  语法与完整口径见 [`ignore-rules.md`](ignore-rules.md)。

### 退出码

| 码 | 含义 |
|----|------|
| 0 | 无 Critical 问题（带 `--baseline` 时为无新增 Critical） |
| 1 | 运行错误（仓库无法打开 / 参数非法 / 规则或插件加载失败 / 基线不可读等） |
| 2 | 存在 Critical 问题（带 `--baseline` 时为存在新增 Critical；CI 应标记失败） |

> `rb ignore` 独立口径：0 = 检查通过（含仓库未配置忽略规则），1 = 存在可疑规则 / 读取失败。
> `rb plugin` 独立口径：0 = 插件校验通过，1 = WASM / 元数据 / ABI 校验失败。

## 官方 GitHub Action（一行接入）

本仓库自带 composite action：下载 Release 里的预编译 CLI → 本地体检 → 出报告。
默认存在 Critical 结论时任务失败；可选 PR 原位更新评论；传入 `baseline` 后只拦截新增 Critical：

```yaml
# .github/workflows/repobalance.yml
name: 仓衡体检
on: [push, pull_request]
permissions:
  contents: read
  pull-requests: write   # 仅 comment: true 时需要
jobs:
  checkup:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dickeryang/repo-balance@v0
        with:
          path: .
          args: --max-commits 500      # 大仓库建议限范围
          baseline: .repobalance/baseline.json   # 可选；需 CLI v0.5.1+
          comment: true                # PR 上更新体检评论
```

### 输入

| 输入 | 默认 | 说明 |
|---|---|---|
| `path` | `.` | 要体检的仓库或目录 |
| `args` | 空 | 附加 CLI 参数（`--max-commits` / `--since-days` / `--rules` / `--vuln-db` / `--plugin`） |
| `baseline` | 空 | Report as Code 基线文件路径（相对工作区，如 `.repobalance/baseline.json`）。提供后仅新增 Critical 导致失败，并输出基线对比计数；需 CLI v0.5.1+，旧 CLI 会明确报错 |
| `baseline-base` | 空 | 可选：目标分支的基线文件路径（供 PR 基线变更评审对比）。留空时在 `pull_request` 事件自动从目标分支读取与 `baseline` 同路径的文件；首次引入基线或读取失败会跳过并提示 |
| `cli-version` | `latest` | CLI 来源 Release tag；建议 pin 到具体版本保证可复现（使用 `baseline` 时须 v0.5.1+） |
| `fail-on` | `critical` | `critical` = 存在 Critical / 新增 Critical 失败；`never` = 只报告不拦截 |
| `comment` | `false` | 在 PR 上发表 / 原位更新体检评论（仅 pull_request 事件） |
| `report-artifact` | `repo-balance-report` | JSON 报告 artifact 名；留空不上传 |
| `token` | `github.token` | 下载 CLI 与评论用；fork PR 场景建议传 PAT |

### 输出

| 输出 | 说明 |
|---|---|
| `total-score` | 总分（全部维度 N/A 时为空） |
| `critical-count` | 当前扫描的 Critical 总数 |
| `new-critical-count` | 新增 Critical 数（启用 `baseline` 时为相对基线新增；未启用时等于 `critical-count`） |
| `new-count` | 新增结论总数（未启用 `baseline` 时等于当前结论总数） |
| `resolved-count` | 已消除结论数（相对基线；未启用时为 `0`） |
| `existing-count` | 既有结论数（相对基线；未启用时为 `0`） |
| `baseline-changed` | 本 PR 是否修改了基线（`true` / `false`；仅在 PR、启用 `baseline` 且可对比时输出，否则为空） |
| `baseline-accepted-count` | 本 PR 基线接受的结论数（head 基线相对目标分支新增；仅在可对比时输出，否则为空） |
| `baseline-removed-count` | 本 PR 基线移除的结论数（目标分支基线相对 head 去掉；仅在可对比时输出，否则为空） |
| `baseline-accepted-critical-count` | 本 PR 基线接受的 Critical 数（评审重点；仅在可对比时输出，否则为空） |
| `conclusion` | `pass` / `critical`（启用 `baseline` 时按新增 Critical 判定，否则按任一 Critical 判定） |

可用于后续步骤自定义门禁（如 `new-critical-count` 大于 0 时告警、总分低于阈值时备注等）。

### 行为与边界

- **单次扫描两用**：`--json` 模式在存在 Critical（带基线时为新增 Critical）时同样以
  退出码 2 结束，报告与门禁不需要扫两遍；退出码口径见上文「退出码」；
- **基线与兼容**：未传 `baseline` 时行为与旧版完全一致；传入后 Action 会先检查
  `rb --help` 是否支持 `--baseline`，旧 CLI 明确报错而不是静默忽略；
- **评论原位更新**：评论带稳定标记，重复运行只编辑同一条，不会刷屏；启用基线时评论
  按「新增 / 已消除 / 既有」分组展示（既有结论折叠在 `<details>` 中），沿用单元格转义
  与行边界截断规则；fork PR 的默认 token 只读，评论 403 时降级为警告（体检结论不受影响）；
- **PR 基线变更评审**：在 `pull_request` 事件且提供 `baseline` 时，Action 会读取目标分支
  同路径基线（`baseline-base` 可显式指定；否则执行一次 `git fetch` 后 `git show`，
  首次引入基线 / 读取失败仅提示并跳过），调用 `rb baseline diff --json`，把结果写入
  评论的「🔄 基线变更（本 PR 评审）」分组（接受 / 移除分组展示，接受 Critical 单独警告）
  与 `baseline-*` 输出（仅在可对比时写出；跳过或解析失败时输出为空并给出提示 / 告警，不影响扫描门禁）；
  需要 CLI 支持 `rb baseline diff`，旧 CLI 会告警并跳过该分组
  （不影响扫描门禁）；该 `git fetch` 只发生在 CI 侧，应用运行时仍零网络；
- **CLI 产物**：action 下载对应平台的 Release 资产
  `repo-balance-cli-darwin-universal.tar.gz` / `repo-balance-cli-linux-x64.tar.gz` /
  `repo-balance-cli-windows-x64.tar.gz`，压缩包内同时包含 `rb`（Windows 为 `rb.exe`）与
  `vuln-index.jsonl.gz`，解压到同一目录后 CLI 自动发现索引；自 **包含这些资产的 Release 起**可用
  （此前版本的 Release 没有 CLI 产物，会 404）；
  Linux 产物在 ubuntu-22.04 构建，要求 glibc ≥ 2.35；macOS 为 universal 双架构；
- 引用建议 pin 到 tag（如 `@v0.5.1`）或 commit SHA，避免 master 变更影响流水线。

## GitLab CI 模板

以下两份模板可直接复制到 `.gitlab-ci.yml`，与 GitHub Action 行为口径一致
（`rb ignore` 先校验忽略规则，再 `rb scan --ci`；退出码 2 令 job 失败）。

### 方式一：复用 Release 预编译 CLI（推荐）

```yaml
repobalance:
  image: ubuntu:22.04
  rules:
    - if: '$CI_PIPELINE_SOURCE == "merge_request_event"'
    - if: '$CI_COMMIT_BRANCH'
  before_script:
    - apt-get update && apt-get install -y --no-install-recommends curl ca-certificates
    - |
      curl -fsSL -o /tmp/rb.tar.gz \
        "https://github.com/dickeryang/repo-balance/releases/latest/download/repo-balance-cli-linux-x64.tar.gz"
      tar -xzf /tmp/rb.tar.gz -C /usr/local/bin
      chmod +x /usr/local/bin/rb
  script:
    - rb ignore .
    - |
      if [ -f .repobalance/baseline.json ]; then
        rb scan . --ci --baseline .repobalance/baseline.json
      else
        rb scan . --ci
      fi
```

> 生产使用建议把 `latest` 换成具体版本 tag（例如 `v0.5.1`）保证可复现；压缩包解压到
> `/usr/local/bin` 后，同目录的 `vuln-index.jsonl.gz` 会被 CLI 自动发现。若需要固定索引版本
> 或裁剪生态，可在 job 里缓存 `scripts/build-vuln-index.sh` 的产物并用 `--vuln-db` 指定。

### 方式二：源码构建

```yaml
repobalance:
  image: rust:1.88-bookworm
  rules:
    - if: '$CI_PIPELINE_SOURCE == "merge_request_event"'
    - if: '$CI_COMMIT_BRANCH'
  cache:
    key: repobalance-cargo
    paths:
      - .cargo/registry/
      - target/
  variables:
    CARGO_HOME: "$CI_PROJECT_DIR/.cargo"
  script:
    - cargo build --release -p rb-core --bin rb
    - ./target/release/rb ignore .
    - ./target/release/rb scan . --ci --max-commits 500 --baseline .repobalance/baseline.json
```

首次接入时可在本地或一次性 job 中执行
`rb scan . --save-baseline .repobalance/baseline.json` 并将基线文件提交到仓库；
若暂不想启用基线门禁，去掉 `--baseline .repobalance/baseline.json` 即可。

## pre-commit hook 模板

把下面内容保存为仓库的 `.githooks/pre-commit`（`chmod +x`），并执行一次
`git config core.hooksPath .githooks` 让所有贡献者启用；也可复制到 `.git/hooks/pre-commit`
仅在本机生效：

```bash
#!/usr/bin/env bash
# 仓衡 pre-commit：先校验忽略规则，再执行 CI 口径扫描。
set -euo pipefail

RB="${RB_BIN:-rb}"
"$RB" ignore .

# 可选：配置基线门禁（需先把 .repobalance/baseline.json 提交到仓库）。
# 启用后仅新增 Critical 会阻止提交；不启用则任一 Critical 都会阻止提交。
BASELINE_ARGS=()
if [[ -n "${RB_BASELINE:-}" ]]; then
  BASELINE_ARGS=(--baseline "$RB_BASELINE")
elif [[ -f .repobalance/baseline.json ]]; then
  BASELINE_ARGS=(--baseline .repobalance/baseline.json)
fi

"$RB" scan . --ci --quiet "${BASELINE_ARGS[@]}"
```

- 需要本机可执行 `rb`（`RB_BIN=/path/to/rb` 可覆盖路径）；
- 退出码 0 放行，1（运行错误 / 规则非法）或 2（Critical / 新增 Critical）阻止提交；
- 紧急情况下可用 `git commit --no-verify` 跳过 hook（不建议纳入常规流程）；
- 想自动使用仓库内基线：提交 `.repobalance/baseline.json` 即可，hook 会优先读取；
  设置 `RB_BASELINE=ci/baseline.json` 可指定其它路径。

## 自建步骤（源码编译）

不想用 Action 或在非 GitHub 平台，可参考 `.github/workflows/repo-balance.yml` 的核心步骤
（在**仓库根目录**执行，产物落在 `target/release/`）：

```yaml
- name: 构建 rb CLI
  run: cargo build --release -p rb-core

- name: 运行仓衡体检
  run: target/release/rb scan . --ci
```

流水线在 push / PR 时触发，存在 Critical 问题时自动失败。

## 本仓库自身的流水线

本仓库用多条职责正交的流水线，可作接入参考：

| 流水线 | 文件 | 职责 |
|---|---|---|
| 质量门禁 | `.github/workflows/ci.yml` | 格式 / clippy（零 warning）/ 单元测试 / 示例插件构建与 ABI 校验 / Action 评论脚本回归 / 前端 lint、单测与构建；依赖许可证与漏洞审计（`deny.toml` + cargo-deny）；rb-core 覆盖率摘要 |
| 自身体检 | `.github/workflows/repo-balance.yml` | `rb scan . --ci` 扫描本仓库，存在 Critical 结论即失败 |
| 桌面打包 | `.github/workflows/build-desktop.yml` | tag 触发，先生成离线漏洞库索引，再打包 Windows / macOS / Linux 安装包与三平台 CLI 产物 |
| AtomGit 流水线 | `ci/atomgit-pipeline.yml` | AtomGit 侧的质量门禁（rb-core）+ 自身体检 |

> 格式门禁为 `cargo fmt --all -- --check`，本地提交前请先执行；完整贡献流程见 `CONTRIBUTING.md`。

## AtomGit 流水线

参考 `ci/atomgit-pipeline.yml`，在 AtomGit 仓库「流水线」设置中引用即可。
该文件分「质量门禁」（格式 / clippy / 测试，覆盖 rb-core）与「体检」两段；
`rb-app` 依赖 webkit2gtk 等桌面系统库，不在容器内构建。
GitLab CI 与 pre-commit hook 模板见上文对应小节（同样适用于 AtomGit / 自建 Git 服务手动配置）。

## 通用 Shell 示例

适用于任意 CI 系统（Jenkins / Drone / Gitea Actions 等）：

```bash
#!/bin/bash
set -e

# 构建 CLI
cargo build --release -p rb-core

# 运行体检（--ci 模式，Critical 时退出码 2）：先捕获退出码再判断，
# 避免 set -e 在到达判断分支前直接终止脚本。
code=0
./target/release/rb scan . --ci || code=$?

if [ "$code" -eq 2 ]; then
  echo "体检未通过：存在 Critical 问题"
  exit 1
elif [ "$code" -ne 0 ]; then
  echo "体检运行出错"
  exit 1
fi

echo "体检通过"
```

## JSON 输出示例

```bash
rb scan . --json
```

```json
{"schemaVersion":"1","repo":"/path/to/repo","totalScore":85,"findingCount":3,"critical":1,"warning":2,"info":0,"scope":null,"pluginCount":0,"checkerTimings":[{"checkerId":"big-files","durationMs":3}],"contentSkipped":{"oversized":0,"budgetExhausted":0,"binary":0,"readError":0},"baseline":null,"findings":[{"id":"big-files.history:a.bin","severity":"critical","title":"历史中存在大文件..."}]}
```

带 `--baseline` 时顶层 `baseline` 从 `null` 变为对比对象（无新增 / 已消除时数组为空）：

```json
{
  "schemaVersion": "1",
  "baseline": {
    "baselineFindingCount": 2,
    "currentFindingCount": 2,
    "newCount": 1,
    "resolvedCount": 1,
    "existingCount": 1,
    "newCriticalCount": 1,
    "newWarningCount": 0,
    "newInfoCount": 0,
    "new": [{ "id": "secrets.env:.env", "severity": "critical", "title": "..." }],
    "resolved": [{ "id": "big-files.history:old.bin", "severity": "critical", "title": "..." }],
    "existing": [{ "id": "commit-habits.size:<hash>", "severity": "warning", "title": "..." }]
  }
}
```

- `schemaVersion`：报告 JSON 结构版本（当前 `"1"`）；旧版报告缺字段按兼容处理；
- `totalScore` 在全部维度 N/A 时为 `null`；`scope` 在受限扫描时为范围说明字符串；
- `pluginCount` 为本次实际加载的 WASM 插件数；`checkerTimings` 为各检查器 check 阶段耗时；
- `contentSkipped` 按原因统计未参与文本检查的文件数（超大 / 预算耗尽 / 二进制 / 读取失败）；
- `baseline` 为 `null`（未传 `--baseline`）或包含新增 / 已消除 / 既有的计数与明细数组
  （`newCriticalCount` 即带基线时的门禁口径）。

可在 CI 中解析 JSON 后自定义质量门禁（如总分 < 70 或 `newCriticalCount > 0` 则失败）。
