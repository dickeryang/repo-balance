# 仓衡 RepoBalance 功能路线图

> 本文档是仓衡的权威规划文档，与 README「规划」章节保持一致。
> 规则：每个版本发布时同步更新勾选状态；**未完成的功能不得在 README 中标记为已完成**。
> 最近更新：2026-12-20

---

## 〇、现状盘点（2026-12-20）

### 已落地

| 能力 | 状态 | 说明 |
|---|---|---|
| Checker 插件契约 | ✅ | trait + 注册表 + plan/merge 两阶段编排，`rb-core` 零 tauri 依赖 |
| WASM 检查器插件 | ✅ | wasmi 沙箱（零宿主导入、燃料 / 内存 / 输出上限）；ABI v1（`rb_alloc` / `rb_meta` / `rb_check`，JSON 进出），元数据 / 切片计划 / 输出维度校验；CLI `--plugin` + `rb plugin`，桌面端导入 / 列表 / 移除与每插件启用 / 停用（停用不加载、不校验、不占维度覆盖度）；最小示例插件 `examples/plugins/todo-scan/` 与构建 / ABI 校验回归；见 [`plugins.md`](plugins.md) |
| 六个内置检查器 | ✅ | 大文件 / 敏感信息 / 僵尸分支 / 提交习惯 / 依赖健康 / 合并冲突残留，五维均有真实结论 |
| 敏感信息检查器 | ✅ | 私钥头、AWS Access Key、GitHub/GitLab token、`.env` 赋值、高熵密钥（正则 + 香农熵双通道），evidence 构造时掩码 + 停用词白名单 |
| 僵尸分支检查器 | ✅ | 已合并未删除、超 N 天未活跃（默认 90 天可配）、无远端追踪；`BranchGraph` 切片 |
| 提交习惯检查器 | ✅ | 超大提交（>50 Warning / >200 Critical）、低质信息占比、深夜比例（按提交时区） |
| 合并冲突残留检查器 | ✅ | 工作区与历史提交中残留的冲突标记；三重防误报（三元组齐备 / 文档示例停用词 / 忽略规则），历史口径不强制改史 |
| 自定义规则检查器 | ✅ | JSON 定义「正则 + 路径 glob + 严重度 + 维度 + 话术」，GUI 表单管理与导入导出、CLI `--rules`；按「规则 × 文件」聚合、样本掩码、单规则 50 文件上限；无规则不注册（不产生假满分） |
| 依赖健康检查器 | ✅ | 锁定文件缺失/未提交/被删、同生态多管理器混用；接入离线漏洞库后追加已知漏洞结论（切片 `DependencyFiles` + `DependencyFileContents`） |
| 评分口径 | ✅ | 未覆盖维度 N/A（非 100），总分 = 已覆盖维度平均 |
| 文件内容切片 | ✅ | `FileContents` 携带受预算约束的文本内容（单文件 1 MiB / 全仓 32 MiB / 二进制跳过） |
| 忽略规则 | ✅ | `.repobalance-ignore` + 否定规则；内置默认忽略 `target/`、`node_modules/` 等构建目录（可 `!` 否定） |
| 忽略规则编辑器 | ✅ | 设置页选定仓库后直接读写 `.repobalance-ignore`（原子写）；「试算」不落盘求值（口径与扫描同源）并给出被忽略文件数 / 占比 / 体积与样本；静态检查「写了却不会生效」的规则；CLI `rb ignore <path>` 同口径只读校验；见 [`ignore-rules.md`](ignore-rules.md) |
| 扫描编排 | ✅ | 进度事件（snapshot/workdir/history/check/done，check 逐检查器带 finding 数）、取消、部分报告 |
| 报告导出 | ✅ | JSON / Markdown / HTML（自包含，内联 SVG 雷达图）/ PDF（typst 排版），四格式口径一致（总分、取消标记、范围 / 内容跳过说明），evidence 掩码 |
| PDF 导出 | ✅ | typst 0.13（Apache-2.0）排版 A4 报告 + 原生 polygon 雷达图（svg2pdf 无 text feature，不嵌 SVG）；系统 CJK 字体（不随包分发、不联网），缺失时给出各平台安装指引；时间标注 UTC；CI Linux 装 `fonts-noto-cjk` |
| 大仓库性能闸门 | ✅ | 历史遍历支持「最多 N 个提交」/「最近 N 天」（CLI `--max-commits` / `--since-days`，GUI「历史范围」分组）；受限扫描在 CLI / 报告页 / 导出中如实标注 |
| 扫描规模预估 | ✅ | `scan_estimate` 返回提交数/文件数/体积（精确）+ 历史对象数与耗时（采样外推）；连接页四档展示并给出建议限制 |
| 扫描历史与对比 | ✅ | 应用数据目录 `scan-history.json` 持久化（原子写入，旧 localStorage 一次性迁移），新增/消除问题项对比 |
| 多仓库批量体检 | ✅ | 多选目录 → 串行队列 → 汇总对比看板（`BatchView`，视图 5）：整批进度、每仓状态 / 总分 / 问题数 / 严重数 / 用时、按总分排序对比；单仓失败不中断整批，取消可中止并标记剩余；完成仓库写入扫描历史，可跳转报告页 |
| 健康度趋势分析 | ✅ | 历史页按仓库绘制「总分 + 五维」折线与时间轴（`TrendChart`）：N/A 维度断线不插值、图例可隐藏曲线、tooltip 标注单点时间与取值；数据源为本地扫描历史（全局最多 20 条，页面如实标注） |
| 国际化 | ✅ | 中英切换（自写字典） |
| CLI | ✅ | `rb scan <path> [--ci\|--json\|--quiet] [--max-commits N] [--since-days N] [--vuln-db FILE] [--rules FILE] [--plugin FILE]… [--baseline FILE] [--save-baseline FILE]`；另有 `rb ignore` / `rb plugin` 只读校验子命令与 `rb baseline diff --base FILE --head FILE [--json\|--markdown]` 只读基线对比；Report as Code 基线与显式原子写基线 |
| 依赖漏洞检测 | ✅ | 离线 OSV 索引（JSONL / `.jsonl.gz`，头部版本 / 更新时间 / 生态元数据）+ 8 类依赖文件解析 + 自写跨生态版本比较；桌面端随安装包内置只读基线、CLI 产物随附索引并自动发现，用户导入 / `--vuln-db` 显式优先；缺失 / 损坏告警退回结构检查 |
| CI | ✅ | 质量门禁（fmt / clippy -D warnings / test / 示例插件构建与 ABI 校验 / Action 评论脚本回归 / 前端 lint+单测+build）+ 自体检 + Release 跨平台打包（含 Linux、离线索引与三平台 CLI 产物）+ GitHub Action / GitLab CI / pre-commit 模板 |
| 供应链治理 | ✅ | `deny.toml`（许可证白名单 / 漏洞 / 来源，cargo-deny）、Dependabot 周更、`.github/CODEOWNERS` |
| 覆盖率 | ✅ | rb-core 覆盖率摘要纳入 CI（cargo-llvm-cov） |
| MSRV | ✅ | 声明 `rust-version = 1.88`（依赖树实测下界），CI 与实际一致 |
| 安全设计 | ✅ | CSP 最小集、权限最小集、默认零网络（唯一出站为手动的更新检查）、更新包 minisign 验签、evidence 掩码 |
| 贡献者基础设施 | ✅ | CONTRIBUTING / CODE_OF_CONDUCT / SECURITY / CHANGELOG / SUPPORT / GOVERNANCE / AUTHORS / CITATION.cff / issue 模板（bug+feature）/ PR 模板 / .editorconfig / .gitattributes |
| 双语文档 | ✅ | README / CONTRIBUTING / SECURITY / CODE_OF_CONDUCT 四份文档中英互链（CHANGELOG 保持单语，避免双份同步负担） |
| 安装体验说明 | ✅ | README 载明发布包未签名及 macOS/Windows 放行方式（含命令），并指向源码自构建 |
| 演示可复现 | ✅ | `scripts/build-demo-fixture.sh` 在全新克隆上自动初始化演示仓库（幂等，四类合成数据） |
| AtomGit 露出 | ✅ | README 顶部 G-Star+Star+Fork+Download 徽章、托管与同步章节、AtomGit logo |
| 离线漏洞库管理与随包分发 | ✅ | 发布流水线 `vuln-index` job 生成裁剪 / 确定性 / gzip 基线索引随安装包与 CLI 产物分发（失败仅告警不阻断发布）；设置页显示「内置基线：版本 / 条目数 / 更新时间」，用户可导入 JSONL / `.jsonl.gz` 覆盖（先验后写、原子写，损坏回退内置基线）；运行时保持零网络 |
| 设置页独立化 | ✅ | 检查器开关 / 阈值 / 历史范围 / 自定义规则 / 忽略规则编辑器拆出为独立设置页（视图 6，顶栏「设置」），连接页只留选仓库与规模预估；配置全局生效、存本机（GUI 写入被检查仓库的仅有用户保存的 `.repobalance-ignore`；CLI 另有显式 `--save-baseline` 写入基线文件） |
| 前端单元测试 | ✅ | Vitest（node 环境 + 内存 `localStorage`，零 DOM 依赖）：覆盖配置持久化 / 历史合并与迁移 / 评分口径 / 趋势聚合 / 批量调度状态机 / 取消与重置竞态 / 忽略规则编辑器纯函数 / 更新流程状态机（58 用例），已接入 CI 质量门禁 |
| 应用内更新 | ✅ | `tauri-plugin-updater` + minisign 验签：设置页手动检查、展示说明与下载进度、安装后重启；**默认不联网**（无后台轮询），可选「启动时自动检查」；发布流水线按签名私钥产出 `.sig` 与 `latest.json`，密钥缺失时降级为「仅手动下载」并给出 warning |
| 分发清单与发布说明 | ✅ | `scripts/gen-packaging-manifests.sh` 按真实资产 SHA-256 生成 Homebrew Cask / Scoop / WinGet 清单并附到 Release（推送 tap / bucket / winget-pkgs 仍由维护者提 PR，见 [`distribution.md`](distribution.md)）；`scripts/release-notes.sh` 从 CHANGELOG 提取 Release 正文，缺小节时回退通用文案；Windows 额外产出便携 zip 供 Scoop 使用 |
| 官方 GitHub Action | ✅ | `uses: dickeryang/repo-balance@v0` 一行接入：Release 内预编译 CLI 本地体检（composite，非 docker），Critical 失败 + 可选 PR 原位评论 + `total-score` 等输出；`baseline` 输入只拦新增 Critical 并输出 `new-critical-count` / `new-count` / `resolved-count` / `existing-count`，PR 评论分组展示新增 / 已消除；PR 自动读取目标分支基线并把「基线变更（接受 / 移除，接受 Critical 警告）」加入评论，新增 `baseline-base` 输入与 `baseline-changed` / `baseline-accepted-count` / `baseline-removed-count` / `baseline-accepted-critical-count` 输出；三平台 CLI 产物同目录随附 `vuln-index.jsonl.gz` |
| PR 评审闭环（Report as Code） | ✅ | 基线记录生成时 `commit` / `branch`；`rb baseline diff` 只读比较目标分支基线与 PR 基线，按 finding id 输出接受 / 移除及严重度计数（`--json` / `--markdown`）；同一 id 仅改严重度 / 标题 / 总分不算变更；接受 Critical 在 Markdown / PR 评论中显式警告，由评审者决定是否接受 |
| 版本号一键同步 | ✅ | `scripts/bump-version.sh` 同步 `Cargo.toml` / `Cargo.lock` / `tauri.conf.json` / `ui/package.json` + `package-lock.json` / `CITATION.cff`（lock 只动根版本两处），`docs/distribution.md` 附发布检查单 |
| 双端同步 | ✅ | 同一提交推送 AtomGit + GitHub（G-Star 要求同步不超过 1 个月） |

### 关键缺口

1. ✅ **已关闭（v0.5.1 开发完成）**：离线漏洞库索引随安装包与三平台 CLI 产物分发（发布流水线构建阶段生成，运行时零网络）；设置页显示内置基线版本 / 条目数 / 更新时间并保留用户导入覆盖入口。
2. 包管理器清单只到「生成 + 附到 Release」：推送到 brew tap / Scoop bucket / winget-pkgs 需要各自仓库与凭证，由维护者按 [`distribution.md`](distribution.md) 提 PR。macOS 公证 / Windows 代码签名证书用户明确暂不考虑（2026-12-12），不列为当前缺口。

---

## 〇·一、v0.5.1 版本范围（2026-12-20 发布）

**版本主题：插件生态收口 + 离线漏洞库随包 + 报告基线（Report as Code 基础）。**
**周期：4~6 周。目标：把 v0.5 的「单机体检 + 零散自动化」推进到「可扩展插件 + 开箱离线漏洞检测 + 团队 CI 基线门禁」。**

### 已完成、随 v0.5.1 发布

- [x] **WASM 检查器插件（沙箱 ABI v1）**（2026-12-15 落地，见长期规划与 [`plugins.md`](plugins.md)）：wasmi 零宿主导入沙箱、CLI `--plugin` / `rb plugin`、桌面端导入 / 列表 / 移除。
  - v0.5.1 稳定性收口已完成：ABI v1 冻结不改；补最小示例插件 `examples/plugins/todo-scan/` 及 `scripts/build-example-plugin.sh` 构建 / 校验脚本，示例插件用 `rb plugin` 的校验进 CI 回归。
- [x] **v0.5.0 发布后补齐（2026-12-16 已合入 master，随 v0.5.1 发布）**：`cancel_scan` 代际 CAS、未扫描内容披露 `contentSkipped`、PDF 雷达图标签溢出修复、桌面发布流水线补建 CLI 二进制（v0.5.0 tag 缺少 `rb` 构建步骤，CLI 资产自下一版 Release 起才齐备）、`action.yml` 的 `args` 改用 `shlex` 解析、文档一致性修正；逐条见 CHANGELOG 0.5.1 小节。v0.5.0 tag 与已发布资产不可变，以上问题只能以 v0.5.1 发布补齐。
- [x] **插件启停开关（桌面端）**：设置页每个插件可启用 / 停用（本机偏好 `plugin-preferences.json`，不删插件文件）；停用插件不加载、不校验、不参与扫描、不计入维度覆盖度；移除插件清理偏好；CLI 行为不变（显式 `--plugin` 才加载）。

### 交付项（按优先级，均已完成）

- [x] **1. 离线漏洞库随包分发**（关闭关键缺口 #1）
  - `scripts/build-vuln-index.sh` 支持 `--ecosystems` 裁剪到受支持生态、确定性排序与 gzip（`.jsonl.gz` / `--gzip`，固定 mtime=0）、首行元数据注释（`version` / `updated` / `ecosystems`）；发版流水线 `vuln-index` job 据此生成基线索引；
  - 桌面端把基线索引作为 Tauri bundle resource 随安装包分发，设置页显示「内置基线：版本 / 条目数 / 更新时间」；用户仍可导入新版 JSONL / `.jsonl.gz` 索引覆盖（先验后写、原子写、损坏回退内置基线）；
  - 三平台 CLI 产物随附同版本 `vuln-index.jsonl.gz`，默认自动发现可执行文件旁 / `resources/` / `../share/repobalance/` 的索引；`--vuln-db FILE` 显式指定时优先；缺失或损坏告警并退回结构检查，不阻断扫描；
  - **运行时仍零网络**：索引只在发布流水线构建阶段联网生成，应用内不提供联网更新；生成失败仅告警不阻断发布，Release notes 自动提示；
  - 验收：全新离线环境安装后，直接扫描含已知漏洞依赖的测试仓库能产出漏洞结论；无索引 / 损坏索引 / 空库时行为与既有防护一致（单元测试覆盖 gzip 加载、自动发现、损坏降级、用户导入覆盖与原子写）。
- [x] **2. Report as Code 基线（MVP）**
  - 报告 JSON 增加 `schemaVersion`；新增 `rb scan <path> --save-baseline FILE`（显式原子写基线，约定路径 `.repobalance/baseline.json`）与 `--baseline FILE`（按 finding id 对齐，输出新增 / 已消除 / 既有）；
  - 使用 `--baseline` 时 `--ci` / `--json` 仅在**新增 Critical** 时退出码 2（未带基线保持既有「任一 Critical 失败」口径，不破坏兼容）；`--json` 增加 `baseline` 对比字段；
  - 官方 GitHub Action 增加 `baseline` 输入与 `new-critical-count` / `new-count` / `resolved-count` / `existing-count` 输出，PR 评论分组展示新增 / 已消除；稳定标记原位更新、转义与截断规则沿用；
  - 云端分享 / 加密链接本期不做，保持纯本地；
  - 验收：新增 / 已消除 / 既有三类 diff 与退出码有单测；基线写入失败不破坏原文件；旧报告缺字段按兼容处理；README 安全边界与 [`ci-integration.md`](ci-integration.md) 同步（显式写基线是仓库内第二种可选写入，已如实标注）。
- [x] **3. CI 接入补齐**（中期遗留的「未做」项）
  - GitLab CI 模板（复用 Release 预编译 CLI 或源码构建两种示例）与 pre-commit hook 模板（`rb ignore` + `rb scan --ci`，可配基线）已写入 [`ci-integration.md`](ci-integration.md)；
  - 验收：[`ci-integration.md`](ci-integration.md) 给出可直接复制的 GitLab 与 pre-commit 示例，与 GitHub Action 行为口径一致。
- [x] **4. Report as Code PR 评审闭环**（在基线 MVP 之上补齐整改项 → PR 评审闭环）
  - 基线格式保持 `schemaVersion = "1"`，新增可选来源字段 `commit` / `branch`（`--save-baseline` 自动记录 HEAD 与分支；旧基线缺字段按 `None` 兼容）；
  - 新增只读 `rb baseline diff --base <base.json> --head <head.json> [--json|--markdown]`：按 finding id 对齐得到本 PR 接受 / 移除的基线结论与各严重度计数，接受 Critical 在 Markdown 中高亮警告；不写文件、不扫描、不联网；
  - 官方 GitHub Action 新增 `baseline-base` 输入与 `baseline-changed` / `baseline-accepted-count` / `baseline-removed-count` / `baseline-accepted-critical-count` 输出；`pull_request` 事件启用 `baseline` 时自动从目标分支读取同路径基线（首次引入或读取失败提示跳过），调用 `rb baseline diff --json`，PR 评论新增「🔄 基线变更（本 PR 评审）」分组；旧 CLI 告警跳过、不影响扫描门禁；
  - 验收：基线变更（接受 / 移除 / 同 id 无变更）与来源字段有单测；CLI JSON / Markdown 输出与参数解析有单测；Action 评论脚本 9 个回归用例通过（含分块响应解析）；README / README_EN / [`ci-integration.md`](ci-integration.md) 同步。

### 明确不做（本期范围外）

- 不做云端报告协作 / 账号 / 加密分享链接（Report as Code 仅做仓库内基线闭环）；
- 不做在线插件市场 / 联网安装插件、不做插件 ABI v2 或每插件配置表单（参数化场景继续用自定义规则）；
- 不做 rb-core C ABI / wasm 库导出、仓库基准分；
- 不做 macOS 公证 / Windows 代码签名、不代推包管理器仓库（既有决定不变）。

### 验收与发布门槛

- [x] `cargo fmt --all -- --check`、`cargo clippy --all-targets --workspace`（零 warning）、`cargo test --workspace`、前端 lint + Vitest + build 全绿，CI 自身体检零 Critical；
- [x] 新增用例：示例插件校验与启停、漏洞索引随包 / 缺省 / 损坏回退 / 导入覆盖、基线 diff 三类结果与退出码、基线变更（接受 / 移除 / 同 id 无变更）与来源字段兼容、`rb baseline diff` JSON / Markdown / 参数解析、Action 评论新增 / 已消除分组与基线变更分组 / 注入转义；
- [x] 文档同步：README / README_EN / roadmap / CHANGELOG / SECURITY / `plugins.md` / `ci-integration.md` / `distribution.md`（新增索引资产验收项）；
- [x] 发布前全量一致性审查已完成（2026-12-20 第七轮：漏洞索引严重度解析 / Bash 3.2 多字节变量 / Action 基线输出与跨平台 / 评论 API 分块响应 / 基线来源转义 / 更新日期校验 / 插件操作互斥，详见 CHANGELOG）；`scripts/release-notes.sh` 已验证可从 CHANGELOG 0.5.1 小节提取正文（`[未发布]` 已定版为 `[0.5.1] - 2026-12-20`；另修复 CI 浅克隆超大提交误报与依赖安全公告、收束 Dependabot 待处理 PR，详见 CHANGELOG 0.5.1 小节）。

### 风险与应对

| 风险 | 应对 |
|---|---|
| 漏洞库体积导致安装包膨胀 | 裁剪到受支持生态 + 压缩 + 确定性构建；记录各平台包体增量，超预算时降级为 Release 独立资产 + 一键离线导入（并如实更新路线图） |
| 发版流水线联网生成索引失败 | 索引构建失败不阻断桌面安装包发布，降级为不内置并在 Release 说明中标注 warning |
| finding id 不稳定导致基线 diff 噪声 | 固定 finding id 生成口径并加回归测试；若检查器升级导致 id 变更，需在 CHANGELOG 提示刷新基线 |
| 新增仓库写入破坏「只写忽略规则」承诺 | 基线写入仅由显式 `--save-baseline` 触发、原子写，README / SECURITY 双端同步；`rb baseline diff` 与 PR 基线变更对比全程只读 |
| PR 中接受 Critical 绕过门禁 | 基线变更在 PR 评论中按接受 / 移除分组展示并单独警告接受 Critical，`baseline-*` 计数可供分支保护规则校验；是否接受仍由评审者决定，不自动拦截 |
| 范围膨胀 | 明确不做列表；插件 ABI v1 冻结，插件只补示例与启停 |

---

## 一、短期（0~2 个月）

**阶段目标：修复「四维假满分」诚信问题。**（G-Star 已进入孵化，认证结果不作为本阶段验收阻塞项。）

### Sprint 1 · v0.2.0（第 1~3 周）

- [x] **敏感信息检查器**（Security 维度）
  - 基于已有 `FileContents` 切片，不引入新切片类型（切片载荷扩展为携带文本内容）；
  - 内置规则：私钥头（`-----BEGIN … PRIVATE KEY-----`）、AWS Access Key、GitHub / GitLab token、`.env` 赋值模式；
  - 高熵字符串检测作为第二通道（香农熵 ≥ 4.2、长度 ≥ 20、键名含 key/token/secret 等），降低纯正则的漏报；
  - evidence 沿用既有掩码机制，构造时即掩码；停用词白名单跳过文档示例值。
- [x] **僵尸分支检查器**（Branches 维度）
  - `SliceData` 增加 `BranchGraph` 变体，引擎采集分支拓扑（tip 日期 / 是否已合并 / 有无远端追踪）；
  - 规则：已合并未删除、超 90 天未活跃（`zombie_branch_days` 可配）、无远端追踪的本地分支。
- [x] **评分口径修复**
  - 无检查器覆盖的维度显示 `N/A` 而非 100；
  - 总分改为「已覆盖维度平均」，避免新增检查器后分数反升的误导。
- [x] **README 规划区修正**：未实现的功能（PDF 导出等）从「已完成」移至本文档对应位置。
- [x] **贡献者基础设施四件套**
  - `CONTRIBUTING.md`（含代码纪律、新增检查器三步法、质量门禁）、
    issue 模板（bug / feature）、PR 模板；
  - README 增加「参与贡献」章节。
- [x] **G-Star 前置准备（代码侧）**
  - README 顶部加 AtomGit G-Star / Star / Fork / Download 官方徽章（硬性要求：项目内有 AtomGit 露出）；
  - README 增加「托管与同步」章节，写明国内 AtomGit 官方托管地址与双端同步约定；
  - `docs/AtomGit-logo.svg`（官方指南提供）随 README 展示。
- [x] **G-Star 申请与孵化**（2026-12-12 用户确认已进入孵化阶段）
  - 申请提交不再是待办；仓库简介 / Topics / License 识别等前置材料此前已备齐（见上条）；
  - 认证结果等待中，不再作为代码侧遗漏或短期验收阻塞项跟踪。

### Sprint 2 · v0.3.0（第 4~6 周）

- [x] **提交习惯检查器**（History 维度）——已提前至本轮落地
  - 基于 `snapshot.recent_commits` + `FullHistory` 切片聚合：超大提交（>50 文件 Warning / >200 Critical）、`wip` / `fix typo` 类低质信息占比（样本 ≥5 且 >30%）、深夜提交比例（按提交时区换算）。
- [x] **依赖健康检查器 · 轻量版**（Deps 维度）——已提前至本轮落地
  - 仅结构检查：锁定文件缺失 / 未提交 / 被删（manifest 与 lock 不同步）、同生态多包管理器混用；
  - 版本解析与漏洞库见中期任务 1。
- [x] **历史持久化迁移**
  - localStorage → 应用数据目录 `scan-history.json`（`std::fs` 直写，**不引入 fs 插件**，保持权限最小集）；
  - 原子写入（临时文件 + rename）；首次启动把旧 localStorage 数据一次性迁入后清理旧键；
  - 收益：突破 5MB 上限、不随清缓存丢失、可手工备份；为中期趋势分析铺路。
- [x] **大仓库性能**
  - 历史遍历增加 `--max-commits` / `--since-days` 限制（GUI「历史范围」分组，两者可叠加取交集）；
  - 扫描前展示规模预估（提交数/文件数/体积为精确值，历史对象数与耗时为采样外推）；
  - 受限扫描在 CLI、报告页与 Markdown / HTML / PDF 导出中如实标注范围。
- [x] **历史导入导出入口**
  - 历史页头部新增「导入 / 导出」按钮；
  - 导入：文件对话框选 JSON → Rust 侧校验顶层为数组 → 前端按 id 合并去重（现有条目优先）→ 提示新增条数；
  - 导出：保存对话框（默认文件名 `repo-balance-history.json`）→ 写盘并提示文件名；
  - 走与报告导出相同的 `app.dialog()` Rust 侧 API，不新增 capabilities 权限。

### 短期验收标准

- [x] `cargo test --workspace` 全绿；每个新检查器覆盖「命中 / 不命中 / 边界阈值 / 忽略规则」四类用例（沿用现有中文测试名 + `TestRepo` 范式）；
- [x] 对真实中型仓库扫描，五个维度均产出真实结论（本仓库自体验证：五维全部计分，无占位假分）；
- G-Star 已进入孵化阶段，认证结果等待中，不作为短期验收阻塞项。

---

## 二、中期（2~6 个月）

**阶段目标：从「本地体检工具」演进为「团队仓库治理工具」。**

- [x] **依赖漏洞数据库**（Deps 维度升级）✅ 已于 2026-10-14 落地
  - 解析 Cargo.lock / Cargo.toml / package-lock.json / package.json / yarn.lock / go.mod / requirements.txt / pom.xml 的（包名, 版本）；
  - 集成 **OSV 离线库**（紧凑 JSONL 索引，由 `scripts/build-vuln-index.sh` 生成，**运行时零网络**）；
  - 差异化卖点成立：一个工具检测全栈依赖漏洞（单语言工具如 `cargo audit` 只能覆盖一种生态）；
  - 设计为**可选增强**：未放置索引时依赖维度退回结构检查，不报错、不扣分。
- [x] **配置驱动的自定义规则** ✅ 已于 2026-10-16 落地
  - 用户以 JSON 定义规则（正则 + 路径 glob + 严重度 + 维度 + 话术），GUI 表单管理与 JSON 导入导出（CLI `--rules`）；
  - 先于插件机制落地，覆盖声明式规则；需要跨语言 / 可计算逻辑时使用 2026-12-15 落地的 WASM 插件；
  - 新增 `Checker::categories()` 默认方法：跨维度检查器如实声明覆盖维度，评分口径零妥协；
  - 格式与行为口径见 [`custom-rules.md`](custom-rules.md)。
- [x] **远程仓库体检** ✅ 已于 2026-10-19 落地
  - 输入 URL → 浅克隆到临时目录 → 本地扫描 → 自动清理（`TempDir` RAII，不落盘残留）；
  - CLI `rb scan-url <url> [--depth N]`；GUI 连接页新增远程 URL 直扫入口（`start_remote_scan` 命令）；
  - 报告内 `repo_path` 以 URL 为准（临时目录是实现细节）；本地路径源回退全量克隆（libgit2 本地传输不支持浅抓取）；
  - 复用 tempfile 依赖，保持纯本地语义。
- [x] **多仓库批量体检** ✅ 已于 2026-10-20 落地
  - 仓库队列串行扫描（多选目录 → 队列 → 逐个复用单仓扫描管线，无需新增 Rust 扫描命令）；
  - 汇总对比看板（`BatchView`）：整批进度 + 每仓状态 / 总分 / 问题数 / 严重数 / 用时，
    完成仓库按总分排序对比，平均分只统计已完成仓库；
  - 单仓失败只在队列里标红、不中断整批；取消批量会中止当前仓库并把剩余标记为跳过；
  - 完成的仓库照常写入扫描历史（趋势图可继续看演进），可一键跳回报告页查看详情；
  - 面向团队仓库治理场景，是认证后拉新与传播的主打功能。
- [x] **健康度趋势曲线** ✅ 已于 2026-10-20 落地
  - 基于已迁本地文件的历史数据，按仓库绘制「总分 + 五维」折线（时间轴为保存时间升序）；
  - 沿用五维既有语义色与 `filter.*` 文案；**N/A 维度断线不插值**（插值等于伪造未覆盖维度的结论）；
  - 图例点击隐藏 / 显示曲线，单点 tooltip 标注时间与取值；仓库下拉按最近扫描时间排序；
  - 数据源沿用历史保留策略（全局最多 20 条），页面如实标注该上限。
- [x] **设置页独立化** ✅ 已于 2026-10-20 落地
  - 检查器开关 / 阈值 / 历史范围 / 自定义规则 / 忽略规则编辑器从「连接页」拆出为独立设置页（视图 6，顶栏「设置」入口）；
  - 连接页只保留「选仓库（本地 / 远程 / 批量）→ 规模预估 → 开始体检」，并在底部给出设置页跳转；
  - 配置全局生效、存本机；GUI 唯一的仓库写入例外是忽略规则编辑器按用户显式操作写入仓库根目录的 `.repobalance-ignore`（见下条；CLI 另有显式 `--save-baseline` 写基线）。
- [x] **忽略规则编辑器** ✅ 已于 2026-10-23 落地
  - 设置页选定仓库后直接读写根目录 `.repobalance-ignore`：文件不存在时以空内容开始、保存即创建，写入为原子写（临时文件 + rename）；
  - 「试算」**不落盘**求值，口径与扫描同源（`parse_with_defaults` 与 `load_from` 同一实现，有测试锁定一致性）：内置默认 + 用户规则、最后匹配胜出；
  - 试算返回被忽略文件数 / 占比 / 字节总数（精确值，非采样外推）与最多 20 条路径样本，超出时如实标注「仅显示前 20 个」；
  - 静态检查「写了却不会生效」的三类规则：空模式（`/`、`!`）、反斜杠分隔、规则重复；**只提示不阻止保存**（注释与中间态是用户的自由）；
  - CLI `rb ignore <path>` 同口径只读校验，存在可疑规则时退出码 1，可放进 CI / pre-commit；
  - 语法与口径见 [`ignore-rules.md`](ignore-rules.md)；这是 GUI 唯一写入被检查仓库的操作（v0.5.1 起 CLI 另有显式 `--save-baseline` 原子写基线文件，README / SECURITY 已如实标注两处可选写入）。
- [x] **分发渠道扩展** ✅ 已于 2026-10-30 落地
  - 应用内更新（`tauri-plugin-updater`）：设置页手动检查 → 展示版本说明与下载进度 → 安装后重启；
    minisign 验签（公钥内置），发布流水线按私钥产出 `.sig` 与 `latest.json`；
  - **刻意不做后台静默轮询**：默认不联网是核心承诺，联网只在用户点击或显式开启
    「启动时自动检查」时发生；未配置签名私钥时流水线不失败，降级为「仅手动下载」；
  - Release notes 规范化：`scripts/release-notes.sh` 从 CHANGELOG 提取正文，
    缺小节时回退通用文案；`.github/release.yml` 作为按标签分类的兜底；
  - 分发清单：`scripts/gen-packaging-manifests.sh` 由真实资产 SHA-256 生成
    Homebrew Cask / Scoop / WinGet 清单，发布 job 自动附到 Release；Windows 额外
    产出便携 zip（Scoop 的 `bin` 直接指向 exe，不静默跑 NSIS）；
  - 推送 tap / bucket / winget-pkgs 需各自仓库与凭证，保持人工 PR；
    操作手册见 [`distribution.md`](distribution.md)。
- [x] **前端测试** ✅ 已于 2026-10-20 落地
  - 引入 Vitest（`npm run test`，node 环境 + 最小 `localStorage` 实现，不引入 jsdom）；
  - 覆盖 store 的配置持久化 / 历史合并与迁移 / 评分口径 / 趋势聚合 / 批量调度状态机（22 个用例），
    以及忽略规则编辑器的纯函数 `ui/src/utils/ignore.ts`（5 个用例，占比 / 字节格式化 / 脏标记 / 规则计数）；
  - 批量调度用「预置每轮结果 + 同步回推事件」的 IPC mock 在进程内跑完整批循环，含失败不中断、
    取消后剩余跳过、中止不留「进行中」三个关键回归；
  - 已接入 CI 质量门禁（`前端单元测试（Vitest）` 步骤），`README` 与 `package.json` 脚本同步。

### 中期验收标准

- v0.5.0 发布（批量体检、趋势图、远程体检、OSV 漏洞检测、前端单测、设置页独立化、应用内更新与包管理器清单均已落地），中期事项全部完成；
- AtomGit star 达到三位数（批量体检面向团队场景，易形成传播）。

---

## 三、长期（6~12+ 个月）

**阶段目标：建立生态位，从应用走向平台。**

- [x] **官方 GitHub Action** ✅ 已于 2026-10-31 落地
  - composite action（`action.yml`）：下载 Release 内预编译 CLI → 本地体检 → Critical 使任务失败 → 可选 PR 原位评论（稳定标记，重复运行只编辑同一条）；
  - **刻意未用 docker action**（与原规划不同，理由如实记录）：复用 Release 的 CLI 产物免去每次运行的容器内 Rust 编译（分钟级 → 秒级），也不需要维护镜像仓库；打包流水线新增三平台 CLI 产物（darwin-universal / linux-x64 / windows-x64，Linux 要求 glibc ≥ 2.35）；
  - 单次扫描两用：`--json` 模式同样以退出码 2 反映 Critical，报告与门禁不扫两遍；输出 `total-score` / `critical-count` / `conclusion` 供自定义门禁；
  - v0.5.1 扩展：`baseline` 输入只拦新增 Critical，新增 `new-critical-count` 等输出，PR 评论分组展示新增 / 已消除；
  - fork PR 的默认 token 只读，评论 403 降级为警告，不让体检结论变红；
  - 配套 GitLab CI 模板与 pre-commit hook 已于 v0.5.1 补齐（见 [`ci-integration.md`](ci-integration.md)）。
- [x] **PDF 导出** ✅ 已于 2026-10-31 落地
  - typst 0.13（Apache-2.0，MSRV 1.80）排版 A4 报告：信息表、五维评分表、原生 polygon 雷达图与全部结论（evidence 保持掩码）；
  - 中文字体取系统 CJK 字体（macOS 苹方 / Windows 微软雅黑等 / Linux Noto CJK·文泉驿），不随安装包分发、导出全程离线；全缺失时报错并给出各平台安装指引；
  - **雷达图用 typst 原生 polygon 绘制而非嵌 SVG**：svg2pdf 未启用 `text` feature 会静默丢弃 SVG 文本；
  - 生成时间如实标注 UTC；总分与界面同口径（已覆盖维度平均，全 N/A 显示 N/A）；
  - 前端导出失败由静默改为消息提示；CI Linux 门禁安装 `fonts-noto-cjk` 保证测试字体确定性。
- [x] **检查器插件机制（WASM 沙箱）** ✅ 已于 2026-12-15 落地
  - 选用 **wasmi 0.40 纯解释器**而非 wasmtime / extism（与原规划不同，理由如实记录）：
    无 JIT、无 WASI / 宿主导入模型，wasmi 自身 MSRV 1.80 低于项目 1.88 门槛，接入成本与攻击面都更小；
  - ABI v1 为 JSON 进出：模块导出 `memory` / `rb_alloc` / `rb_meta` / `rb_check`，
    **任何 import 一律在加载期拒绝**（文件系统 / 网络 / 环境变量没有入口）；
  - 元数据校验（ABI、id、维度、切片计划）与输出校验（维度必须已声明、字段长度、
    条数上限、id 统一加 `plugin.<id>.` 命名空间并去重排序）；
  - 资源上限：单次调用 50M 指令燃料、64 MiB 线性内存、8 MiB 输出、1000 条结论；
    超限 / 陷阱只让本插件失败（运行期转一条 `plugin.<id>.host.error` 的 Info 结论且
    不计入维度覆盖度），不中断整次扫描；
  - CLI `--plugin FILE`（可重复）+ `rb plugin FILE` 只读校验；桌面端设置页导入 / 列表 /
    移除（忽略隐藏文件与符号链接、有限读取、错误不回显绝对路径、原子写入），插件存于
    应用数据目录，不写入被检查仓库；加载失败在扫描启动前明确报错；
  - 插件作者文档见 [`plugins.md`](plugins.md)；22 个沙箱 / ABI 用例 + 10 个桌面端插件
    目录 / 体积 / 路径穿越 / 导入用例。
- [ ] **团队报告协作（Report as Code）**
  - 报告存入团队 Git 仓库，整改项经 PR 评审闭环（v0.5.1 已落地仓库内基线对比、显式 `--save-baseline`、CI 门禁、`rb baseline diff` 与 Action PR 基线变更评审；接受 Critical 的决策仍由评审者在 PR 中做出）；
  - 可选加密分享链接作为云增值，仍留待后续，默认保持纯本地（本期明确不做）。
- [ ] **rb-core 跨语言嵌入**
  - 暴露 C ABI / wasm 包，供 IDE 插件、DevOps 平台嵌入检查引擎——从应用变为库。
- [ ] **仓库基准分**
  - opt-in 匿名化基准数据集：「你的仓库健康度在同类项目中排在什么位置」；
  - 必须明示 opt-in，与纯本地定位做显式区隔。

---

## 四、执行原则

1. **架构纪律不可破**：`rb-core` 零 tauri 依赖、git2 类型不逃逸 git 模块、公共类型 derive 序列化、非测试代码禁 `unwrap()` / `expect()`。这是 CLI / CI / 插件化的根基。
2. **新检查器必须带测试**：每个检查器至少覆盖「命中 / 不命中 / 边界阈值 / 忽略规则」四类用例。
3. **文档与代码同步**：README 与本文档不得超前于实现；每次版本发布同步勾选。
4. **发布节奏**：每 4~6 周一个 minor 版本，Release notes + 技术博客同步发布，为 AtomGit / GitHub 导流。
