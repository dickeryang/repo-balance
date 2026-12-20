# 更新日志

本文件记录仓衡 RepoBalance 每个版本的显著变更。
格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [0.5.1] - 2026-12-20

### 新增

- **WASM 检查器插件（沙箱）**：第三方检查器可用任意能产出 WASM 的语言编写，运行在 wasmi 0.40 纯解释器中：
  - **能力边界**：模块不得声明任何 import（文件系统 / 网络 / WASI / 环境变量一律无入口），加载期直接拒绝；每次 `check` 新建 Store / Instance，状态不跨调用累积；
  - **ABI v1（JSON 进出）**：导出 `memory` + `rb_alloc(len)->ptr` + `rb_meta()->packed` + `rb_check(ptr,len)->packed`；元数据校验 id / 名称 / 维度 / 切片计划（最多 16 个，`working_tree` 明确拒绝），输出校验维度必须已声明、字段长度、条数上限，并统一加 `plugin.<id>.` 命名空间后去重排序；
  - **资源上限**：单次 50M 指令燃料、64 MiB 线性内存、48 MiB 输入、8 MiB 输出、1,000 条结论、64 KiB 元数据；单内存 / 单表且限制初始内存页与表大小；模块文件 64 MiB（桌面端导入 32 MiB）；超限 / 陷阱只让本插件失败（运行期转一条 `plugin.<id>.host.error` 的 Info 结论，且不计入维度覆盖度），不中断整次扫描；`host.` 为宿主保留命名空间，插件输出不得冒用；
  - **CLI**：`rb scan … --plugin FILE`（可重复）加载插件；新增 `rb plugin FILE` 只读校验（WASM / 无 import / 元数据 / ABI）；`--json` 增加 `pluginCount` 字段，人类可读输出列出已启用插件；
  - **桌面端**：设置页新增「检查器插件（WASM）」：导入（先校验后原子写入应用数据目录 `plugins/<id>.wasm`）、列表（名称 / id / 版本 / 维度 / 体积，加载失败显示原因）、移除（文件名白名单拒绝路径穿越）；目录扫描忽略隐藏文件与符号链接、读取有界、错误不回显绝对路径，耗时的枚举 / 导入放到阻塞线程池；扫描启动前统一装配注册表，任何插件加载失败快速失败，不静默跳过；
  - 内核结构调整：`Checker::id` 返回 `&str`（插件 id 运行时载入）、`ScanProgress.checker_id` 改为 `String`、`SliceData` 补 `Serialize/Deserialize`（`snake_case` 键名与文档一致）、新增 `RbError::Plugin`；
  - 文档：[`docs/plugins.md`](docs/plugins.md)（ABI / 元数据 / 输入输出 / 资源与失败语义）；新增 22 个沙箱与 ABI 用例、10 个桌面端插件目录 / 体积 / 路径穿越 / 导入用例、1 个错误映射用例。

### 新增（插件生态 / 离线漏洞库 / Report as Code 收口）

- **插件生态收口**：
  - 最小示例插件 `examples/plugins/todo-scan/`（`#![no_std]`、零宿主导入、手写 JSON 解析，扫描工作区 `TODO` / `FIXME`，最多 6 条 Warning 样本）与 `scripts/build-example-plugin.sh`（检查 `wasm32-unknown-unknown` → 构建 → 复制到 `target/example-plugins/` → `rb plugin` 校验）；CI 质量门禁新增「示例插件构建与 ABI 校验」步骤；ABI v1 冻结；
  - 桌面端设置页每插件启用 / 停用开关：停用偏好存应用数据目录 `plugin-preferences.json`（原子写，缺失 / 损坏降级为全部启用并告警），停用插件不加载、不校验、不参与扫描、不计入维度覆盖度；移除插件清理偏好，重新导入同名停用插件保持停用；新增 2 个偏好持久化与停用跳过校验用例；
  - 文档：[`docs/plugins.md`](docs/plugins.md) 补示例插件构建校验与桌面端启停说明。
- **离线漏洞库随包分发**：
  - `scripts/build-vuln-index.sh` 支持 `--ecosystems` 裁剪（默认 5 个生态）、`--version` / `--updated` 元数据、`.gz` 后缀或 `--gzip` 压缩（gzip 固定 mtime=0、不写文件名，输出确定性）、首行元数据注释 `# repobalance-vuln-index version=… updated=… ecosystems=…`、行 / 区间确定性排序与空字段剔除；
  - `rb-core::vuln` 新增 gzip 自动识别解码 `decode_index_bytes` / `load_index_bytes`（解压后 512 MiB 上限、UTF-8 校验、损坏明确报错）与 `parse_index_metadata`，新增 3 个中文用例（gzip 加载、损坏压缩 / 非 UTF-8、元数据解析）；
  - CLI `--vuln-db` 支持 JSONL 与 `.jsonl.gz`；未指定时自动发现可执行文件旁 / `resources/` / `../share/repobalance/` 的 `vuln-index.jsonl(.gz)`，缺失或损坏仅 stderr 告警并退回结构检查，显式 `--vuln-db` 失败仍退出 1；新增 2 个自动发现与损坏降级用例；
  - 桌面端：新增 `flate2` 依赖；`load_vuln_index` 优先级为用户导入（应用数据目录 `vuln-index.jsonl`）> 随包内置基线（`resource_dir()` 的 `vuln-index.jsonl.gz`，兼容根与 `resources/` 两种布局），损坏用户文件回退内置；`import_vuln_index` 支持 `.jsonl` / `.jsonl.gz`（先解压校验再原子落盘明文，唯一临时文件）；`vuln_index_info` 返回 `source` / `version` / 条目数 / 更新时间（优先头部日期否则 mtime）/ 体积；设置页展示「内置基线：版本 / 条目数 / 更新时间」与用户覆盖提示；新增 4 个 gzip / 状态 / 回退 / 原子写用例；
  - `crates/rb-app/tauri.conf.json` 增加 `bundle.resources: ["resources/*"]`，`crates/rb-app/resources/README.md` 说明由发布流水线生成；`.github/workflows/build-desktop.yml` 新增 `vuln-index` job（失败 warning 不阻断发布、Release notes 追加未内置提示），三平台打包前下载索引到 bundle resources，CLI 压缩包同时携带 `vuln-index.jsonl.gz`；
  - 文档：[`docs/distribution.md`](docs/distribution.md) 新增「离线漏洞库随包分发」（构建参数、随包 / 发现顺序、降级口径、体积预算与验收项），[`docs/ci-integration.md`](docs/ci-integration.md) 同步离线索引用法。
- **Report as Code 基线（MVP）**：
  - 报告 JSON 增加 `schemaVersion`（`REPORT_SCHEMA_VERSION = "1"`，旧报告 / 旧持久化缺字段按默认兼容；桌面端 DTO 同步）；
  - 新增 `rb-core::baseline`：`Baseline` / `BaselineFinding` / `BaselineDiff`，按 finding id 对齐输出新增 / 已消除 / 既有与新增严重度计数；`--save-baseline FILE` 显式原子写基线（自动创建父目录、同目录唯一临时文件 + rename，失败不破坏原文件；约定 `.repobalance/baseline.json`）；`--baseline FILE` 读取校验（文件缺失 / JSON 非法 / 版本不支持退出码 1）；新增 6 个中文用例；
  - CLI：带 `--baseline` 时 `--ci` / `--json` 仅在新增 Critical 时退出码 2，未带基线保持任一 Critical 口径；人类可读 / CI 输出给出基线摘要与分组；`--json` 顶层增加 `baseline` 对象（`baselineFindingCount` / `currentFindingCount` / `newCount` / `resolvedCount` / `existingCount` / `newCriticalCount` / `newWarningCount` / `newInfoCount` / `new` / `resolved` / `existing`），未带基线为 `null`；新增 1 个 JSON 结构用例与端到端基线用例；
  - 官方 GitHub Action：新增 `baseline` 输入（自动检查 CLI 是否支持 `--baseline`，旧 CLI 明确报错）、输出 `new-critical-count` / `new-count` / `resolved-count` / `existing-count`；`conclusion` 带基线时按新增 Critical 判定；`scripts/action-comment.py` 评论分组展示新增 / 已消除 / 既有（既有折叠在 `<details>`），沿用稳定标记原位更新、单元格转义与行边界截断；新增 `scripts/test_action_comment.py`（5 个标准库回归用例覆盖分组 / 旧报告兼容 / 缺明细 / 注入转义 / 行边界截断）并接入 CI 质量门禁；
  - 文档与安全边界：[`docs/ci-integration.md`](docs/ci-integration.md) 新增基线章节与 JSON 示例；README / README_EN / [`docs/roadmap.md`](docs/roadmap.md) / [`SECURITY.md`](SECURITY.md) / [`SECURITY_EN.md`](SECURITY_EN.md) 如实标注 `--save-baseline` 为仓库内第二种可选写入（仅显式触发、原子写，GUI 不写基线）。
- **Report as Code PR 评审闭环**：
  - `rb-core::baseline`：`Baseline` 新增可选来源字段 `commit` / `branch`（`with_provenance`，旧基线缺字段按 `None` 兼容且序列化省略）；新增 `BaselineChange` 与 `Baseline::diff_baseline`（目标分支基线 vs PR 基线，按 finding id 对齐输出接受 / 移除、各严重度计数与 `is_empty`；同一 id 仅改 severity / title / 总分不算变更）；新增 3 个基线用例（接受 / 移除对齐与计数、同 id 集合无变更、来源字段兼容）；
  - `GitRepo::head_provenance` 返回 HEAD 提交 SHA 与当前分支名（空仓库 / detached HEAD 缺省），`--save-baseline` 自动写入基线来源；新增 1 个用例；
  - CLI：新增只读子命令 `rb baseline diff --base <base.json> --head <head.json> [--json|--markdown]`（人类可读摘要 + 接受 / 移除分项；`--markdown` 接受 / 移除表格与接受 Critical 警告，单元格转义沿用既有口径；退出码 0 成功、1 参数 / 读取 / 解析失败，不写文件、不扫描仓库）；JSON 输出含 `base` / `head` 元信息（路径 / repoPath / createdAt / totalScore / commit / branch / findingCount）与 `accepted*` / `removed*` 计数及明细；新增 2 个 JSON / Markdown 与参数解析用例，端到端基线用例断言来源字段落盘；
  - 官方 GitHub Action：新增 `baseline-base` 输入（显式指定目标分支基线路径）与 `baseline-changed` / `baseline-accepted-count` / `baseline-removed-count` / `baseline-accepted-critical-count` 输出；`pull_request` 事件且启用 `baseline` 时，在独立步骤读取目标分支同路径基线（`baseline-base` 优先；否则 `git fetch --depth=1` + `git show`，首次引入基线 / 读取失败仅提示跳过），调用 `rb baseline diff --json`，旧 CLI 告警跳过且不影响扫描门禁；`scripts/action-comment.py` 评论新增「🔄 基线变更（本 PR 评审）」分组（接受 / 移除表格、接受 Critical 显式警告、沿用转义与截断），回归用例增至 8 个；
  - 文档：[`docs/ci-integration.md`](docs/ci-integration.md) 新增 `rb baseline diff` 用法、JSON 示例、基线来源字段与 Action PR 评审说明；README / README_EN / [`docs/roadmap.md`](docs/roadmap.md) / CHANGELOG 同步。
- **CI 接入补齐**：`docs/ci-integration.md` 新增 GitLab CI 模板（预编译 CLI 与源码构建两种）与 pre-commit hook 模板（`rb ignore` + `rb scan --ci --quiet`，自动检测 `.repobalance/baseline.json` 或 `RB_BASELINE`）；同步 README / README_EN / roadmap 标记本版计划项完成、明确不做项保持未做。

### 修复

- **CI 与依赖修复（2026-12-20）**：
  - **浅克隆自体检误报超大提交**：CI `actions/checkout` 默认 `fetch-depth: 1`（以及远程体检浅克隆）下边界提交父对象缺失，历史采集把边界树里的全部 215 个文件记为边界提交首次引入 → `commit-habits` 误报 Critical 导致自体检失败；现读取 `.git/shallow`，把边界提交整棵树按「窗口前已存在」保守排除，元数据 / 内容两条历史采集同口径，并补浅克隆回归用例；
  - **供应链公告清零**：合入 cargo-patch 组（`serde_json` 1.0.157 修复 RUSTSEC-2026-0649 / 0650 / 0659，另含 regex / serde / thiserror / flate2 / tokio 补丁）并 `cargo update` 升级 `url` 2.5.9（RUSTSEC-2026-0592）、`cookie` 0.18.4（RUSTSEC-2026-0594）、`libz-sys` 1.1.33（RUSTSEC-2026-0544）、`rustix` 1.1.6（RUSTSEC-2026-0486）；`deny.toml` 审慎忽略 typst 0.13 → citationberg 传递的 `quick-xml` 0.36.2 两条 DoS 公告（PDF 模板不使用 bibliography / CSL，应用内不解析外部 XML；上游 citationberg 最新版仍约束 `^0.38.1`），`cargo deny check` 通过；
  - **Dependabot 待处理 PR 收束**：合入 npm-patch 组（`element-plus` 2.14.9 / `vue` 3.5.47 / `vitest` 1.6.1）并以 `cargo update` 升级 `tauri-plugin-dialog` 2.8.4 / `tauri-plugin-fs` 2.7.1 / `rfd` 0.17.2 替代过期基线的 #8；在 GitHub 仓库创建缺失的 `dependencies` 标签，消除三条 Dependabot 配置报错；前端 58 用例与全量 Rust 用例通过。
  - **macOS 通用构建失败（openssl-sys 交叉编译）**：v0.5.0 遗留问题——`libgit2-sys` 在 macOS 上虽走 SecureTransport 仍依赖 `openssl-sys`，macOS arm64 runner 交叉编译 x86_64 分支时无法复用 arm64 Homebrew OpenSSL（`pkg-config` 拒绝交叉编译），且动态链接 Homebrew OpenSSL 的产物在用户机器上不可移植；新增 rb-core / rb-app 的 `vendored-openssl` feature，发布流水线 macOS 的 Tauri 应用与 CLI 双架构切片均以静态 OpenSSL 构建（Linux 仍用系统 OpenSSL、Windows 用 WinHTTP），两种产物不再依赖 Homebrew 动态库；
- **发布前全量一致性审查修复·第七轮（2026-12-20）**：
  - **离线索引严重度解析与合并**：`scripts/build-vuln-index.sh` 原 CVSS 回退判断 `"/CVSS:" in score` 匹配不到标准 `CVSS:3.1/...` 向量且取末段不是分值 → 现支持数字分、CVSS v3.x / v2 向量按规范计算基础分（v4 不猜测、留空回落 Warning），`database_specific` / `ecosystem_specific` 统一大小写并补 `MEDIUM`，同一公告多 affected 合并按 `缺失 < info < warning < critical` 取更严重等级；新增 `scripts/test_build_vuln_index.py` 用本地 `file://` OSV 归档夹具离线回归映射 / 区间 / 排序 / 确定性 gzip，并接入 CI；
  - **macOS 自带 Bash 3.2 多字节变量名崩溃与发布说明卡死**：`$VAR` 紧跟全角标点被解析成非法变量名，`set -u` 下报 `unbound variable` 且错误文案乱码 → `scripts/build-vuln-index.sh` / `scripts/release-notes.sh` / `scripts/build-example-plugin.sh` / `scripts/build-demo-fixture.sh` 与 `action.yml` 全部改为 `${VAR}` 写法；`release-notes.sh` 的 `${BODY//[[:space:]]/}` 判空在本版大段多字节正文上于 Bash 3.2 卡死（>120s）→ 改用 `grep -q '[^[:space:]]'` 线性扫描；
  - **Action PR 基线对比输出与跨平台**：解析 `baseline-diff.json` 改为捕获失败、先校验再写输出（解析 / 读取失败仅告警且 `baseline-*` 保持为空，不再静默输出 `0/false`；跳过对比时也不写伪计数，与文档「仅在可对比时输出」一致）；目标分支读取优先使用 `base.sha`（原优先 `base_ref` 与文档不符）；Windows 下 `RUNNER_TEMP` 先归一化为正斜杠，避免临时基线路径失效；
  - **PR 评论 API 分块响应**：`scripts/action-comment.py` 的 `api_request` 依赖 `HTTPResponse.length`，GitHub 分块响应（chunked）时为 `None` 被当成空响应，GET 评论列表返回 `{}` → 找不到既有评论而重复发表；现完整读取响应体再解析 JSON，回归用例增至 9 个；
  - **基线来源字段 Markdown 转义**：`rb baseline diff --markdown` / PR 评论中手工编辑或含反引号的 `commit` / `branch` 原样插入 code span 会破坏 Markdown → 统一经 `md_cell` 转义并补用例；
  - **漏洞库更新时间校验**：桌面端 `parse_updated_timestamp` 原先只检查 `1..=31` 接受 `2024-02-31` 等不存在的日期 → 现按公历（含闰年）校验并只接受严格 `YYYY-MM-DD`，补非法日期用例；
  - **插件启停操作互斥**：`PluginPanel.vue` 导入 / 启停 / 移除仅按各自 busy key 禁用按钮，并发操作会互相覆盖 busy 状态 → 任一操作进行中禁用全部操作按钮并在处理器加守卫，避免重复提交与竞态。
- **发布前全面审查修复·第六轮（2026-12-16）**：
  - **前端取消 / 重置竞态**：`cancelScan` 在 `start_scan` 代际号返回前点击会丢失取消 → 记录取消意图，代际号到达后立即补发；`resetToConnect` / `switchRepo` 原先只清前端状态不取消后端，且立即注销监听 → 现在会取消当前代际（或让在途启动收尾后补发取消），下一次启动先等待在途启动 / 取消落地；批量被重置中止时当前项按「跳过」而非「失败」处理；移除后端并不发送的 `scan-cancelled` 死监听；`loadConfig` 同样把 `<= 0` 阈值归一化回默认
  - **扫描事件携带后端代际号**：`scan-progress` / `scan-done` / `scan-error` 载荷统一附带 `generation`（完成 / 失败为 `{ generation, report | error }`），前端在启动返回代际前按代际暂存、返回后只应用匹配本轮的事件，被取消或被新扫描取代的旧轮迟到 `scan-done` / `scan-error` / 进度事件不再污染新一轮状态
  - **PDF 导出安全与一致性**：补齐取消扫描提示块（与 MD / HTML / 前端同口径）；文档标题 / finding id 不再插入零宽断点（保证可复制检索）；引擎版本、维度名、雷达标签等动态文本改为 `#("…")` 字符串字面量注入，恶意 markup 不再被解析或破坏排版
  - **导出口径统一**：Markdown 导出补总分与取消标记，仓库路径 / 标题等动态文本转义、行内代码与证据围栏按反引号数量自适应加长；JSON 导出补 `totalScore`（全 N/A 为 `null`）；补 MD / JSON / PDF 用例覆盖
  - **扫描切片采集**：工作区内容只读一次，先按 glob / 忽略规则过滤再计入预算；历史 / 依赖内容切片同样先忽略过滤再去重、读取与计预算（新增过滤版本 API，避免被忽略文件挤占预算）
  - **远程体检取消与代际**：`clone_shallow_with_cancel` 支持克隆期间取消（新增 `RbError::Cancelled` 映射）；后端 `begin_scan` 允许取代「已取消但尚未退出」的旧扫描（代际递增保证旧 `finish_scan` 不会误清新状态）；`rb scan-url` 报告中的仓库标签改为 URL 而非临时克隆目录
  - **发布与配置漂移**：桌面端发布流水线补建 `rb` CLI 二进制并随 Release 上传三平台 `repo-balance-cli-*.tar.gz`；`action.yml` 的 `args` 改用 `shlex.split` 解析；AtomGit 流水线产出 JSON 报告 artifact；修正自定义规则负向前瞻示例、忽略规则 lint 列表、支持文档网络说明、CI 集成示例 / JSON 示例 / CLI 产物名、分发清单、README / 路线图文档同步
- **v0.5.0 发布前遗留问题的收尾**（对应 0.5.0 各轮审查中如实记录、但本轮未做的观察项）：
  - **「未扫描」不再静默**：工作区 / 历史 / 依赖三类内容切片采集时记录跳过文件的路径与原因（超大 / 预算耗尽 / 二进制 / 读取失败），按忽略规则复筛后汇总进 `ScanReport.content_skipped` → DTO `contentSkipped` → JSON / Markdown / HTML / PDF / CLI `--json` 与报告页同源展示；旧报告缺字段按 0 处理，不影响历史载入
  - **`cancel_scan` 代际 CAS**：后端改为按代际隔离的取消标志（`begin_scan` 返回代际号与专属标志，`cancel_scan(generation)` 在同一临界区内校验代际并置位，`finish_scan` 仅匹配代际才收尾）；前端 `startScan` 回传代际号给取消调用，批量衔接瞬间迟到的旧代取消不再误伤下一轮
  - **PDF 雷达图标签溢出**：标签半径 29→26mm、字号 8→7pt、名称限 4 字（含省略号）、箱体 `clip: true` 兜底；评分表仍保留完整维度名，近水平辐条的标签不再越出箱体数毫米
  - **文档漂移**：补录第五轮一致性审查（发布前最后一轮）到 0.5.0；修正定版后仍写「版本号未定」的开头说明

## [0.5.0] - 2026-11-21

对应仓库 `master` 分支，版本已定为 0.5.0。检查器体系、评分口径与四格式报告导出（JSON / Markdown / HTML / PDF）均已落地（进度见 [`docs/roadmap.md`](docs/roadmap.md)）。

### 修复

- **远程体检入口的「消失」观感**（入口本身一直存在，未被移除）：
  - 连接页错误卡片原先以 `v-if / v-else-if` 链与接入区互斥——远程体检失败后 URL 输入框被整体遮住，必须先点「回到接入页」才能找回；现改为错误卡片与接入区**并列渲染**，失败后可直接改 URL 重试或改选本地目录
  - 顶栏「更换仓库」按钮原先仅看 `selectedPath`，远程体检全程没有该目标（目标是 URL），按钮消失；现 `selectedPath || remoteUrl` 均显示
  - 重新发起体检时清掉上一轮的 `repoError`，错误不再残留到成功后的连接页
  - 前端测试补「失败后再次发起，旧错误不残留」用例（45 用例）
- **已完成功能的一致性审查修复·第四轮（2026-11-01，子代理全量扫描 + 人工验证 + 脚本实测）**：
  - **符号链接绕过内容上限**：FileContents 采集用 lstat 大小判 1 MiB 上限、读取却跟随链接——仓库里的 `ln -s /data/huge.iso` 可把整份目标文件读进内存；现读取前用跟随链接的 metadata 复核（与 dependency_file_contents 口径一致）
  - **大文件阈值清空即 0**：阈值为 0 时 `size >= 0` 对所有文件成立，全仓每个文件都成「大文件」、报告被淹没；前端 setter 与后端 `to_core_config` 双层归一化回 1 MiB
  - **僵尸分支阈值溢出**：1e15 天经 u64 饱和再 `as i64` 变 -1，所有非当前分支被判「超过 -1 天未活跃」；现饱和到 `i64::MAX`（等价不限）
  - **进度条倒退**：big-files 的「提交历史」与「历史文件内容」两段采集各占一段进度，百分比会在 90% 处回落到 10%；UI 单调取最大（阶段文案仍如实显示当前阶段，可能重复出现「历史」）
  - **历史总分口径统一**：`HistoryEntry.totalScore` 改为可空（全 N/A → null，列表显示「—」），与趋势图一致；`scoreDelta` 任一侧无结论时为 null；删除 0 分兜底的 `totalScoreOf`
  - **跨仓库对比被禁止**：findings 按 id 的集合差会把「另一个仓库本来没有」误报成「已消除」；UI 给出说明文案，store 层再兜一层（跨仓库返回 null）
  - **更新面板重试死状态**：安装成功但重启失败（权限 / 签名拦截）后，重试按钮点击无任何反应；无下载句柄时改为回退再次重启
  - **忽略规则编辑器在别的页面弹「丢弃修改」模态**：设置页以 `v-show` 常驻，watcher 无条件弹确认会阻断接入页换仓库；现仅在设置页可见时确认，回到设置页再补一次跟随
  - **超大提交规则样本窗口未标注**：该规则仅对最近 20 个提交判定，沉默不等于「历史里没有」；evidence 现如实标注「仅最近 N 个提交」
  - **发布脚本三处**：`bump-version.sh` 改两阶段（先全量校验再写盘，中途失败不再留下「一半已改」的状态）；`$VAR（` 紧跟全角括号在 `set -u` 下解析成未定义变量（bump / build-vuln-index / release-notes 共 4 处，错误路径必崩）；cask URL 从选中的 dmg 文件名派生（此前硬编码 `_universal.dmg`，回退到 aarch64 包时安装 404）
  - 实测：bump-version `0.1.0→0.9.9→0.1.0` 往返后五个文件 + Cargo.lock 的 sha256 完全复原；「版本号已是」「格式不合法」两条错误路径提示正常
  - 观察项（本轮未做，如实记录；已在「未发布」中修复）：内容预算耗尽 / 超大文件导致的「未扫描」在报告里仍静默（需切片携带 skipped 计数并透传到报告与导出，跨层改动）
  - 新增用例：阈值 0 归一化、极限阈值不误报、超大提交样本窗口、跨仓库拒绝、历史分 null（Rust 44 + 前端 50）
- **已完成功能的一致性审查修复·第五轮（2026-11-21，发布前最后一轮）**：
  - **漏洞索引多轮区间折叠成非法区间**：`scripts/build-vuln-index.sh` 把同一公告的多段 introduced / fixed 折叠后，修复后再次引入的公告早期受影响版本整段漏报，无后续修复时产出 `introduced > fixed` 的死条目（永不命中但状态页仍显示「已载入」）；改按「每个 introduced 开启新区间」重构，事件循环逻辑用三组用例独立验证
  - **通配版本尾段误判**（npm `1.x` / `1.2.*`、Cargo `1.*`）：原按字符串段当成大于一切数字段，既漏报又误报；截断为已知前缀（如 `1.x` → `1`）
  - **yarn.lock v2（Berry）静默漏检**：`version: 1.2.3` 形式的版本行不被解析，补齐解析
  - **忽略规则裸模式语义**：`dist` 按 gitignore 语义同时忽略同名目录内容；lint 新增空路径段检查（`a//b` 静默失效），CLI / GUI / 前端文案同步
  - 自定义规则表单拦截 Rust regex 不支持的 JS 语法（前瞻 / 反向引用），避免保存后在扫描阶段失败
  - `bump-version.sh` 收尾提醒追加 CHANGELOG compare 基线与 README 版本字样两处文档漂移检查；README 分节标题去掉 `v0.1.x` 版本字样
  - 新增用例：yarn v2、通配截断、裸模式语义、空段 lint（Rust 44 + 259 + 1、前端 50 全绿）
- **已完成功能的一致性审查修复·第三轮（2026-11-01，子代理全量扫描 + 人工验证）**：
  - **CLI `--json` 总分整数截断**：`Scores::total()` 与界面 / 导出的四舍五入口径不一致，75.5 在 CLI 显示 75、GUI 显示 76（Action 输出与 PR 评论同受影响）；现四处共用四舍五入口径
  - **导入 / 解析畸形历史条目致崩溃**：旧版本结构或手工构造的条目（缺 `report` / `savedAt` 非法）会让趋势图抛 TypeError、排序得 NaN；`parseHistory` 加最小形状守卫，不兼容条目跳过并提示条数
  - **漏洞库单行损坏废掉全库**：任一行 JSON 解析失败即整库报错 → 扫描时静默退化为「不查漏洞」，而状态页仍显示「已载入」；现坏行跳过、好行保留，全坏才报错
  - **PR 评论 Markdown 注入与破损截断**：finding 的 id/title（可来自自定义规则）含 `|`/反引号/换行会破坏评论表格；评论超长硬截断会产生破损结构；现单元格转义 + 行边界截断（已实测转义行为）
  - `ScanReportDto.cancelled` 补 `#[serde(default)]`（字段演进纪律：后加字段必须有 default，否则旧持久化数据反序列化直接失败）
  - i18n 插值两处高风险点（导出路径 / 仓库名）改函数式 `replace`，防 `$&`、`$'` 模式注入
  - 观察项（本轮不修，如实记录；均已在「未发布」中修复）：`cancel_scan` 检查-置位两步间存在毫秒级竞态窗口（批量衔接瞬间点取消可能误取消下一轮，需代际 CAS 根治）；PDF 雷达图标签在极端字号下可能溢出箱体数毫米
  - 新增用例：总分四舍五入、坏行跳过、畸形历史条目、快照竞态等（Rust 44 + 前端 49）；i18n 中英键对齐 162/162 无差集
- **已完成功能的一致性审查修复·第二轮（2026-10-31，子代理全量扫描 + 人工验证）**：
  - **僵尸分支标题硬编码「90 天」**：阈值可配（默认 90），用户改小后标题与 evidence 自相矛盾（如「超过 90 天」vs「未活跃： 约 45 天」）；现标题随配置阈值动态生成
  - **损坏的扫描历史会被静默清空**：半截 / 手改坏的 `scan-history.json` 原先被当空数组载入并解除「暂停写入」，下一次写盘即覆盖丢失全部历史；现 `load_scan_history` 校验顶层数组，损坏时报错走「暂停写入」保护路径
  - **CLI `--json` 可产生非法 JSON**：`json_escape` 只转义 5 种字符，文件名 / 提交摘要里的垂直制表、换页等裸 C0 控制字符会让 `jq` / `JSON.parse` 解析失败；现按 RFC 8259 全量转义
  - **漏洞库导入非原子写**：写入中途崩溃会留半截 JSONL，状态页显示「已载入」但扫描时静默失效；现临时文件 + rename（与历史 / 忽略规则同口径）
  - **`--since-days` 天文数字溢出**：极大值在「天数 → 秒」换算回绕出错误时间窗（release 静默产出空结论报告）；现设上限 365000 天并明确报错
  - **仓库快照竞态**：快速切换仓库时慢返回的旧快照会把界面盖成「路径 B、快照 A」的错位组合；`fetchRepoInfo` / `openBatchReport` 加代际防护，`resetToConnect` 使在途请求失效
  - 大文件检查器注释与实现的比较符口径修正（`>=`）；新增用例：僵尸分支标题阈值、`json_escape` 控制字符、快照竞态、连续删除串行落盘（Rust 44 + 前端 48）
- **已完成功能的一致性审查修复（2026-10-31）**：
  - **HTML 导出总分口径**：此前全 N/A 报告显示「0 分」并套红色样式、平均分整数截断——与界面 / PDF 的「N/A + 四舍五入」口径不一致，「未覆盖」被画成「零分」（评分口径修复初衷的漏网之鱼）；现三处共用 `report_pdf::total_score` 同一实现
  - **Markdown 导出补生成时间行**：HTML / PDF 均有，Markdown 缺失，归档不可追溯
  - **扫描防重入**：`startScan` / `startRemoteScan` 在扫描未结束时直接拒绝（此前仅批量入口有防线）；当前 UI 下接入页扫描中不可见（v-show），该防线保证未来新增入口不破坏「单扫描」前提
  - **历史写盘串行化**：快速连续删除 / 写入时按调用顺序落盘（`persistChain` 链），修复并发乱序让旧快照后到覆盖新快照、已删条目下次启动「复活」的竞态（与批量扫描串行写盘同一问题域）；`deleteHistory` / `clearHistory` 返回写盘 promise
  - 新增用例：HTML 总分 N/A 与四舍五入、连续删除串行落盘、扫描防重入（前端 47 用例）

### 安全

- 依赖升级修复 `cargo deny` 新公告：`tokio` → 1.54.1（RUSTSEC-2026-0386，`AsyncFd` I/O 安全问题，经由更新插件引入的 reqwest 传递依赖）、`libz-sys` → 1.1.31（RUSTSEC-2026-0418，构建脚本向 build 目录泄漏环境变量）
- `deny.toml` 许可证白名单新增 `CDLA-Permissive-2.0`（`webpki-root-certs` 的数据许可，内容为 Mozilla CA 根证书清单，非代码著佐权）

### 新增

- **PDF 导出**：报告页导出行新增 `⬇ PDF`，Rust 侧以 typst 0.13（Apache-2.0，MSRV 1.80）排版 A4 报告：仓库信息表、五维评分表、雷达图与全部结论，evidence 保持掩码
  - 中文字体取**系统 CJK 字体**（macOS 苹方 / Windows 微软雅黑·黑体·宋体 / Linux Noto CJK·文泉驿），不随安装包分发、导出全程离线；全部缺失时报错并给出各平台安装指引
  - 雷达图为 **typst 原生 polygon 绘制**而非嵌 SVG：svg2pdf 未启用 `text` feature 会静默丢弃 SVG 文本，原生绘制才可靠
  - 生成时间如实标注 UTC；总分为已覆盖维度平均（全 N/A 显示 N/A），与界面同口径
  - **远程体检报告（`repo_path` 为 URL）同样可导出**：HTML 导出的仓库路径行补 `word-break` 断行；PDF 对无内置断点的超长 token（无斜杠长域名、长哈希等，typst 只在 `/ : ? & =` 等字符处断行）在 60 字符处插零宽空格兜底，避免撑出 A4 页边；新增远程 URL 报告的导出测试（Markdown / HTML 转义 / PDF）
  - 前端导出失败**不再静默**：IPC 错误传播到界面以消息提示（含缺字体指引）；依赖树新增 typst（编译时间与体积相应增加，含内嵌基础拉丁 / emoji 字体），`deny.toml` 白名单补 `BSD-2-Clause`（arrayref、kamadak-exif）；CI Linux 门禁安装 `fonts-noto-cjk` 保证测试字体确定性
- **官方 GitHub Action（其它仓库一行接入体检）**：`uses: dickeryang/repo-balance@v0`
  - composite action 下载 Release 内预编译 CLI（darwin-universal / linux-x64 / windows-x64），**本地扫描零上传**；存在 Critical 结论时任务失败（`fail-on: never` 可只报告不拦截），输出 `total-score` / `critical-count` / `conclusion` 供自定义门禁，JSON 报告默认上传 artifact
  - 可选 PR 评论：带稳定标记**原位更新**（重复运行不刷屏），展示总分 / 三级计数 / 受限扫描范围与结论列表；fork PR 默认 token 只读时 403 降级为警告，不让体检结论变红
  - **刻意未做 docker action**（原规划的调整，理由如实记录）：复用 Release 的 CLI 产物免去每次运行的容器内 Rust 编译（分钟级 → 秒级），也无需维护镜像仓库；`build-desktop.yml` 相应新增三平台 CLI 产物（Linux 产物要求 glibc ≥ 2.35）
  - 单次扫描两用：`--json` 模式同样以退出码 2 反映 Critical，报告与门禁不需要扫两遍
  - 用法、输入 / 输出与边界见 `docs/ci-integration.md`
- **版本号一键同步（`scripts/bump-version.sh`）**：`Cargo.toml` / `Cargo.lock` / `tauri.conf.json` / `ui/package.json` + `package-lock.json` / `CITATION.cff` 五处文件一次同步
  - `--dry-run` 预览；**package-lock 只替换根版本两处**（顶层 + `packages[""]`）——依赖树中存在恰好 0.1.0 的第三方包，全局替换会误伤
  - `docs/distribution.md` 新增「发布检查单」：升版本 → 补 CHANGELOG → 双端推送 → 签名 secret → 打 tag → 验收资产 → 人工分发，与 bump 脚本衔接
- **应用内更新（可选、手动触发）**：设置页新增「软件更新」卡片，检查 → 展示版本说明与下载进度 → 安装 → 一键重启
  - `tauri-plugin-updater` + `@tauri-apps/plugin-updater` 负责检查、下载与安装，`tauri-plugin-process` 负责安装后重启；新增能力 `updater:default` / `process:default`
  - **默认不联网**：没有后台轮询；只有用户点击「检查更新」或显式开启「启动时自动检查」（本机偏好，默认关闭）时才发起请求，且只取版本元数据与安装包，不携带仓库内容、路径、扫描结果或设备标识
  - 安装包走 **minisign 验签**：公钥内置于 `tauri.conf.json`，签名缺失或不匹配一律拒绝安装
  - 发布侧新增 `crates/rb-app/tauri.updater.conf.json`（`createUpdaterArtifacts`），仅在 CI 配置了 `TAURI_SIGNING_PRIVATE_KEY` 时合并；未配置私钥不会让发布失败，只告警并降级为「手动下载」
  - 定位表述修正：README / SECURITY 的「纯本地零网络」改为「默认零网络 + 唯一的手动更新通道」，并新增「网络行为」章节（原文「不引入 HTTP 客户端」已不再成立，如实修正而非保留旧说法）
- **分发清单与发布说明自动化**
  - `scripts/gen-packaging-manifests.sh`：按真实发布资产的 SHA-256 生成 Homebrew Cask / Scoop / WinGet 三套清单；缺 dmg / setup.exe / 便携 zip 任一即失败，绝不生成指向不存在文件的清单
  - 发布工作流新增 `manifests` job：下载 Release 资产 → 计算校验和 → 生成清单 → 作为附件回传；Windows 额外产出便携 zip，Scoop 的 `bin` 直接指向 exe，不静默运行 NSIS 安装器
  - `scripts/release-notes.sh`：从 CHANGELOG 提取 Release 正文（容忍 `v` 前缀，缺小节时退出码 1）；`.github/release.yml` 作为按标签分类的兜底，Release 与 CHANGELOG 不再可能出现两套说法
  - 推送 brew tap / Scoop bucket / winget-pkgs 需要各自仓库与凭证，保持人工 PR，操作手册见 `docs/distribution.md`
- **更新流程单测**：14 个用例覆盖检查 / 发现新版本 / 重复检查释放旧句柄 / 下载进度（含无 Content-Length）/ 安装失败原地重试 / 连点去重 / 自动检查偏好持久化；连点去重用例发现并修复了「phase 在 await 之后才置位导致并发两次查询」的竞态
- **离线漏洞库管理（设置页）**：漏洞库此前只能手工拷贝到应用数据目录，现可在设置页导入 JSONL 索引并查看状态（条目数 / 更新时间 / 体积）
  - 新增 `import_vuln_index` / `vuln_index_info` 命令；**先验后写**：解析失败或空索引一律拒绝落盘，不会用损坏 / 空库覆盖既有可用索引
  - 保持**纯离线**定位：导入不做任何网络请求（索引仍由 `scripts/build-vuln-index.sh` 生成）
- **忽略规则编辑器（设置页）**：`.repobalance-ignore` 此前只能手工编辑，现可在设置页选定仓库后直接查看与修改
  - 新增 `read_ignore_rules` / `write_ignore_rules` / `check_ignore_rules` / `ignore_defaults` 四个 IPC 命令；保存走**原子写**（临时文件 + rename），失败不留残留临时文件
  - 「试算」**不落盘**求值，口径与扫描同源（`parse_with_defaults` 与扫描入口 `load_from` 共用同一实现，并有测试锁定两者一致）：内置默认 + 用户规则、最后匹配胜出
  - 试算返回被忽略文件数 / 占比 / 字节总数（遍历工作区文件元数据的**精确值**，非采样外推）与最多 20 条路径样本，超出时如实标注「仅显示前 20 个」
  - **静态检查**「写了却不会生效」的三类规则：空模式（`/`、`!` 等无有效路径段）、反斜杠分隔、规则重复；**只提示、不阻止保存**（带注释或待定条目的中间态是用户的自由）
  - CLI 新增 `rb ignore <path>`：同口径只读校验，存在可疑规则时退出码 1，可放进 CI / pre-commit
  - 这是桌面端 GUI **唯一写入被检查仓库**的操作（只写根目录这一个文件，不触碰 git 对象库与提交历史；0.5.1 起 CLI 另有显式 `--save-baseline` 原子写基线文件，见上文「新增」），README 安全章节与设置页均已如实标注；语法与口径见 [`docs/ignore-rules.md`](docs/ignore-rules.md)
- **多仓库批量体检**：连接页「批量选择目录」→ 串行队列 → 汇总对比看板（新视图 `BatchView`）
  - 队列逐仓复用单仓扫描管线（`scan-done` / `scan-error` 按代际号收尾，无需新增扫描命令）；**单仓失败只在队列里标红，不中断整批**；取消批量会中止当前仓库并把剩余标记为跳过
  - 看板：整批进度 + 每仓状态 / 总分 / 问题数 / 严重数 / 用时；已完成仓库按总分排序对比，平均分只统计已完成仓库（未覆盖维度不参与），失败原因直接展示在对应行
  - 完成的仓库照常写入扫描历史（趋势图可继续看演进），并可一键跳回报告页查看详情
  - 新增 `select_directories` 命令（多选目录，**不预校验**每个目录是否为 git 仓库——批量场景下「一个坏目录中断整批」不可接受）
- **健康度趋势曲线**：历史页新增「健康度趋势」卡片，按仓库绘制「总分 + 五维」折线（`TrendChart`，纯内联 SVG，无图表依赖）
  - N/A 维度**断线不插值**，不把「无结论」画成断崖下跌；图例可点击隐藏 / 显示单条曲线，单点 tooltip 标注时间与取值
  - 仓库下拉按最近扫描时间排序并显示扫描次数；X 轴刻度按点数抽稀（最多约 6 个，保留首尾）
  - 数据源为本地扫描历史，页面如实标注「全局最多保留 20 条」的上限；不足两次扫描时提示补扫
- **自定义规则（配置驱动检查器 `custom-rules`）**：用户以 JSON 定义「正则 + 路径 glob + 严重度 + 维度 + 话术」，把团队自有规约变成可复现的体检结论
  - 正则由 `regex` 执行（线性时间、无回溯），用户正则不会拖垮扫描；命中按「规则 × 文件」聚合，证据含命中次数、前 5 处行号与**已掩码**的首个匹配样本
  - 单条规则最多产出 50 条文件级结论，超出时追加一条 `info` 结论如实说明「共命中 N 个文件，仅列出前 50 个」，避免宽泛正则淹没报告
  - GUI：连接页「检查器配置」新增「自定义规则」分组（表单即时校验 ID 唯一 / 正则可编译 / 必填项），支持 JSON 导入导出；CLI 新增 `--rules FILE`
  - 规则非法（JSON 结构 / 正则 / ID 重复）一律**快速失败**，不做静默降级；无规则时不注册该检查器，避免无规则的维度假满分
  - 新增契约 `Checker::categories()`（默认返回 `category()`）：跨维度检查器如实声明覆盖维度，评分口径不变
  - 格式与行为口径见 [`docs/custom-rules.md`](docs/custom-rules.md)
- **四个新检查器**，五个评分维度首次全部由真实规则产出结论：
  - `secrets`（安全）：私钥头 / AWS Access Key / GitHub·GitLab token / `.env` 赋值 / 高熵密钥赋值，正则 + 香农熵双通道；evidence 构造时即掩码，示例值走停用词白名单
  - `zombie-branches`（分支）：已合并未删除、超 N 天未活跃（默认 90 天，可配）、无远端追踪
  - `commit-habits`（历史）：超大提交（>50 文件 Warning / >200 Critical）、低质提交信息占比、深夜提交比例（按提交时区换算）
  - `deps-health`（依赖）：锁定文件缺失 / 未提交 / 被删、同生态多包管理器混用
- **切片体系扩展**：`SliceData` 由两个变体扩展为 `FileContents` / `FullHistory` / `BranchGraph` / `DependencyFiles`；`FileContents` 载荷升级为携带文本内容（单文件 1 MiB、全仓 32 MiB 预算、二进制探测跳过）
- **进度事件增强**：`ScanProgress` 增加 `checkerId` 与 `findingCount`，扫描页检查器列表由进度事件实时驱动（待运行 → 运行中 → 完成 + 结论数）
- **配置面板**：五个检查器独立开关 + 僵尸分支未活跃天数；新增 `zombieBranchDays` 配置项
- **忽略规则内置默认项**：`target/`、`node_modules/` 等构建产物目录默认忽略（可用 `!` 否定），依赖切片同步过滤忽略目录
- **英文版文档**：`README_EN.md`、`CONTRIBUTING_EN.md`、`SECURITY_EN.md`、`CODE_OF_CONDUCT_EN.md`，与中文版双向互链
- **治理文件**：`SUPPORT.md`（含未签名安装 / 误报处理 / 评分口径等 FAQ）、`GOVERNANCE.md`（维护模型、角色演进、决策流程与项目底线）、`AUTHORS.md`、`CITATION.cff`（通过 CFF 1.2.0 官方 schema 字段校验）；`CONTRIBUTING.md`、`CHANGELOG.md`、issue/PR 模板、`.editorconfig` / `.gitattributes`
- **演示能力**：`scripts/build-demo-fixture.sh` 支持在全新克隆上自动初始化演示仓库（幂等，产出五类合成问题数据，新增未解决冲突标记样例）
- **合并冲突残留检查器**（Structure 维度）：检出工作区与历史提交中残留的 `<<<<<<<` / `=======` / `>>>>>>>` 冲突标记
  - 三重防误报：完整三元组按行序齐备才计数（单独 `=======` 永不命中）、文档示例停用词白名单、复用 `.repobalance-ignore`
  - 历史口径仅说明「通常无需处理」并给出可选的 `git filter-repo` 命令，不强制重写历史
  - 新增 `HistoryFileContents` 切片与历史文件内容采集（受预算约束）
- **检查器耗时统计**：`ScanReport` 新增 `checkerTimings`（各检查器 `check` 阶段毫秒耗时，按注册顺序）
- **大仓库性能闸门**：历史遍历支持「最多 N 个提交」与「最近 N 天」两个限制条件
  - CLI 新增 `--max-commits N` / `--since-days N`（两者可叠加取交集）
  - GUI 配置面板新增「历史范围」分组（留空 = 不限）
  - 受限扫描在 CLI 输出、报告页、Markdown / HTML 导出中**如实标注**范围，避免受限结论被误读为全量结论
- **扫描前规模预估**：新增 `scan_estimate` 命令，返回提交数 / 文件数 / 工作区体积（精确值）与历史对象数、预计耗时（采样外推的粗估）
  - 连接页新增「扫描规模预估」卡片：分 small / medium / large / huge 四档，大仓库给出建议限制并提供「应用建议」一键收敛
- **扫描历史迁移到应用数据目录**：由 localStorage 改为 `<app_data_dir>/scan-history.json`（原子写入）
  - 突破 localStorage 约 5MB 上限，不随浏览器缓存清理丢失，可直接备份
  - 首次启动自动把旧版 localStorage 数据一次性迁入文件后清理旧键
- **依赖漏洞检测（离线漏洞库）**：接入 OSV 风格离线索引，依赖维度由「仅结构检查」升级为「结构 + 已知漏洞」
  - 新增切片 `DependencyFileContents`，解析 Cargo.lock / Cargo.toml / package-lock.json / package.json / yarn.lock / go.mod / requirements.txt / pom.xml 的（包名, 版本）
  - 自写跨生态版本比较（semver 与 Maven / PEP 440 常见子集），无新依赖
  - 结论 id 为 `deps-health.vuln:<公告号>:<包名>`；按「公告 + 包名」去重，版本优先采信锁定文件
  - **可选增强**：未接入漏洞库时依赖维度行为与接入前完全一致（不报错、不扣分）
  - CLI 新增 `--vuln-db FILE`；桌面端从应用数据目录 `vuln-index.jsonl` 自动载入
  - 新增 `scripts/build-vuln-index.sh`：从 OSV 下载并转为紧凑 JSONL（**开发者手工执行，运行时仍零网络**）
- **历史导入导出入口**：历史页新增「导入 / 导出」按钮
  - 导入：文件对话框选 JSON，Rust 侧校验顶层为数组（非法/非数组直接报错），前端按 id 合并去重（现有条目优先）并提示新增条数
  - 导出：保存对话框（默认文件名 `repo-balance-history.json`），写盘后提示文件名
  - 复用既有的 `app.dialog()` Rust 侧 API，不新增 capabilities 权限，权限最小集保持不变

### 修复

- **安全：`git2` 0.19 → 0.21**（依赖树审计发现 3 条 unsound 公告）
  - RUSTSEC-2026-0008（`Buf` 解引用产生未定义行为，修复版 ≥ 0.20.4）
  - RUSTSEC-2026-0183（`Remote::list()` 空指针，修复版 ≥ 0.21.0）
  - RUSTSEC-2026-0184（`BlameHunk` 空指针签名，修复版 ≥ 0.21.0）
  - 适配 0.21 的 API 变更：`Commit::summary()` 由 `Option<&str>` 变为 `Result<Option<&str>>`（新增容错取值 helper），`TreeEntry::name()` 由 `Option<&str>` 变为 `Result<&str>`（非 UTF-8 名跳过，语义不变）
  - 剩余 `glib` 0.18 不健全公告（RUSTSEC-2024-0429）登记为带说明的豁免：来自 Linux GTK 传递依赖，修复需上游升级 gtk-rs 栈
- **评分口径**：无检查器覆盖的维度此前恒为 100 分（雷达图 4/5 为占位假数据），现改为 N/A；总分 = 已覆盖维度平均
- **打包后前端白屏**：`cargo build --release -p rb-app` 未启用 `custom-protocol`，`tauri-build` 置 `cfg(dev)` 导致不内嵌前端资源、改从 `devUrl` 加载。补齐 `custom-protocol` feature 声明并修正 README 构建命令
- **窗口初始位置**：窗口可能被放至非主显示器，现固定居中于主屏
- **前端 ESLint 配置失效**：`@typescript-eslint/recommended` 引用错误导致 `npm run lint` 直接崩溃，现修正解析器分区与 `dist` 排除
- **依赖误报**：`node_modules/` 内的嵌套清单/锁定文件不再被当作仓库自身依赖口径
- **格式归一**：`rustfmt` 对 21 个文件做纯格式化（此前代码不符合自己声明的格式规范）
- **MSRV 声明**：README/`Cargo.toml` 由「Rust 1.77+」修正为 **1.88+**（依赖树实测下界，1.77 无法构建）
- **限流假阳性**：限制历史范围后，窗口最旧提交会「继承」父树中本就已存在的 blob，被误判为超大提交（实测出现「docs 提交引入 154 个文件」）。现对窗口边界提交做父树比对，只保留窗口内真正引入的 blob
- **自定义规则：海量命中不再无限占用内存**：`find_offsets` 改为返回「偏移量（最多 4096）+ 真实命中总数」——`x*` 这类几乎逐字节命中的正则会让偏移数组随文件体积线性膨胀（1 MiB 文件可达百万级 `usize`）；结论里的「命中 N 处」仍是真实总数，不受行号截断影响（实测 37k 命中的结论正常产出，内存有界）
- **自定义规则：同一行多处命中只列一次行号**（原先会出现「行 1, 1, 1」这类噪音）
- **批量体检：历史写盘改为串行 await**：整批会连续写入多次扫描历史，原先多个 `saveScanHistory` 可能并发落盘并乱序完成，历史文件会留下旧快照（历史回退）；现每轮 `await` 后再扫下一个仓库
- **远程仓库体检：HTTPS 克隆一律失败（`there is no TLS stream available`）**：`git2` 声明为 `default-features = false`，而 git2 0.21 的 `default` 本身为空，编译出的 libgit2 **不带任何 TLS 后端**——所有 HTTPS 远程 URL 都在克隆阶段失败，扫描中止后回到接入页（表现即「远程体检不生效、进不到报告页」）
  - 根因修复：显式开启 `https` feature。各平台后端 macOS = SecureTransport、Windows = WinHTTP、Linux = 系统 OpenSSL（CI 已装 `libssl-dev`），不引入 vendored OpenSSL
  - **远程体检失败时错误不可见**：接入页错误卡片原先只在「已选仓库」时渲染，而远程来源没有本地路径（`selectedPath` 为空），用户只看到「回到接入页」却不知道原因；现错误卡片独立于 `selectedPath` 渲染，并给出「返回接入页」出口
  - `ssh://`（以及未配置 `insteadOf` 的 `git@host:`）仍不支持——未启用 git2 的 `ssh` feature；但不再抛出无信息量的 `unsupported URL protocol`，改为「改用 HTTPS 地址 / 用 `url.<HTTPS 前缀>.insteadOf` 改写」的可执行提示
  - 进度页标题在远程体检时显示目标 URL（原先因 `selectedPath` 为空而空白）
  - 新增 store 回归用例：远程体检「记住 URL + 清空本地目标 / 完成后进报告页 / 失败留在接入页且错误可见」

### 变更

- **设置页独立化**：检查器开关 / 阈值 / 历史范围 / 自定义规则 / 忽略规则编辑器从连接页拆出为独立设置页（视图 6，顶栏「设置」入口）
  - 连接页只保留「选仓库（本地 / 远程 / 批量）→ 规模预估 → 开始体检」，并在底部给出设置页跳转
  - 配置全局生效、保存在本机；唯一写入被检查仓库的是用户在忽略规则编辑器里保存的 `.repobalance-ignore`；改动在下一次扫描时生效
- 报告与导出中的维度评分改为可空；未覆盖维度在界面显示 N/A
- `.repobalance-ignore` 语义扩展：内置默认忽略项与用户规则合并，用户否定规则优先级更高

### 工程与流程

- **前端单元测试（Vitest）**：`npm run test` 覆盖 store 的配置持久化 / 历史合并与迁移 / 评分口径 / 趋势聚合 / 批量调度状态机，以及忽略规则编辑器的纯函数 `ui/src/utils/ignore.ts`（30 用例）
  - node 环境 + `src/test/setup.ts` 提供的最小 `localStorage` 实现，不引入 jsdom，依赖与启动开销最小
  - 批量调度用「预置每轮结果 + 同步回推事件」的 IPC mock 在进程内跑完整批循环，覆盖失败不中断、取消后剩余跳过、`resetToConnect` 中止不留「进行中」三个关键回归
  - 为便于单测，`parseHistory` / `mergeHistory` / `loadConfig` / `totalScoreOf` / `totalOrNullOf` / `repoNameOf` 以具名导出暴露（应用代码仍只消费 store 实例）
  - CI 质量门禁新增「前端单元测试」步骤
- **CI 质量门禁**（新增 `.github/workflows/ci.yml`）：rustfmt / clippy（`-D warnings`）/ 单元测试 / 前端 lint 与构建，与 PR 模板承诺的门禁一一对应
- **供应链审计**：`deny.toml` + cargo-deny（许可证白名单、漏洞、依赖来源），CI 独立 job 执行；Dependabot 每周自动升级（Rust / npm / Actions）
- **覆盖率**：rb-core 覆盖率摘要（cargo-llvm-cov）纳入 CI
- **评审归属**：新增 `.github/CODEOWNERS`
- **打包矩阵**：新增 Linux（`.deb` / `.AppImage`），消除 README 声称产出 Linux 包但 CI 不构建的不一致
- **AtomGit 流水线**：增加「质量门禁」阶段（格式 / clippy / rb-core 测试）

## [0.1.0] - 2026-10-06

首个发布版本：可用的本地 Git 仓库体检台骨架。

### 新增

- Tauri 2 桌面壳（Rust 原生 WebView）+ Vue 3 / TypeScript / Pinia / Vite 4 前端
- 检查器插件体系：`Checker` trait、注册表、两阶段编排（plan → merge → collect → check）、`ScanContext` 切片上下文
- 大文件检查器：工作区 + 历史双通道，阈值可配（默认 1 MiB）
- 扫描编排：阶段进度事件（snapshot / workdir / history / check / done）、取消并产出部分报告
- 报告导出：JSON / Markdown / HTML（自包含，内联 SVG 雷达图）
- 扫描历史：localStorage 持久化 + 两次扫描差异对比（新增 / 消除的问题项）
- 忽略规则：`.repobalance-ignore`（gitignore 风格，含否定规则）
- 检查器配置：阈值调整与启用/禁用
- 浅色 / 深色主题，雷达图全屏
- 国际化：中英文界面切换（自写字典，localStorage 持久化）
- CLI 模式：`rb scan <path> [--ci|--json|--quiet]`
- CI 集成：GitHub Actions 自身体检 + 跨平台打包 workflow，AtomGit 流水线示例

### 安全

- CSP `default-src 'self'`、权限最小集（无 `fs` / `shell`）、纯本地零网络、evidence 掩码

[0.5.1]: https://github.com/dickeryang/repo-balance/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/dickeryang/repo-balance/compare/v0.1.0...v0.5.0
[0.1.0]: https://github.com/dickeryang/repo-balance/releases/tag/v0.1.0
