# 仓衡 RepoBalance

[English](README_EN.md) | 简体中文

[![AtomGit G-Star](https://atomgit.com/dickeryang/repo-balance/star/new_badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Star](https://atomgit.com/dickeryang/repo-balance/star/badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Fork](https://atomgit.com/dickeryang/repo-balance/fork/badge.svg)](https://atomgit.com/dickeryang/repo-balance)
[![AtomGit Download](https://atomgit.com/dickeryang/repo-balance/download/badge.svg)](https://atomgit.com/dickeryang/repo-balance/releases)
[![质量门禁](https://github.com/dickeryang/repo-balance/actions/workflows/ci.yml/badge.svg)](https://github.com/dickeryang/repo-balance/actions/workflows/ci.yml)

用华为云码道 CodeArts 代码智能体独立开发一个跨平台桌面应用「仓衡 · Git 仓库健康度体检台」，对本地 Git 仓库做结构化健康体检：大文件、僵尸分支、提交习惯、依赖健康、敏感信息残留扫描，输出可导出的体检报告。

## 托管与同步

本项目国内官方托管在 **AtomGit**，并参与 [AtomGit G-Star 开源摘星计划](https://atomgit.com/GitCode/G-Star_guiding)。

<a href="https://atomgit.com/dickeryang/repo-balance"><img src="docs/AtomGit-logo.svg" alt="AtomGit" width="28"></a> [国内 AtomGit 托管：https://atomgit.com/dickeryang/repo-balance](https://atomgit.com/dickeryang/repo-balance)

| 平台 | 地址 | 说明 |
|---|---|---|
| AtomGit（国内官方） | https://atomgit.com/dickeryang/repo-balance | 国内官方托管，G-Star 认证所在平台 |
| GitHub（国际镜像） | https://github.com/dickeryang/repo-balance | 与 AtomGit 同步更新 |

> **同步约定**：每次发布同一提交双端推送，保持两端内容一致。G-Star 要求多平台维护时同步更新不得晚于其他平台超过 1 个月，否则 AtomGit 有权取消认证；本项目以「双端同步推送」为发布标准动作。

## 演示

**选择仓库并启动体检：**

![选择仓库演示](docs/repobalance-git-demo-repo-select.gif)

**扫描历史对比（新增/消除的问题项）：**

![历史对比演示](docs/repobalance-git-demo-history-compare.gif)

### 生成演示仓库（体验全部检查项）

`demo-repo/` 是本地生成的合成样例（已被 `.gitignore` 忽略，克隆后并不存在）。一条命令即可创建：

```bash
bash scripts/build-demo-fixture.sh
```

脚本**幂等**、不重写或 amend 既有提交，产出四类合成数据：

| 合成内容 | 演示的检查项 |
|---|---|
| `big.bin`（5 MiB，已提交且留在工作区） | 大文件 · Warning |
| `.env`（含赋值配置） | 敏感信息残留 · Warning |
| `old-branch`（含未合并 `wip` 提交） | 僵尸分支 · Info |
| `leaked.txt`（`DEMO KEY` 占位块） | 敏感信息规则的「停用词白名单」形态（不产出结论） |

随后可在应用内点击「试试演示仓库 demo-repo」，或用 CLI 直接体检：

```bash
cargo run -p rb-core --bin rb scan ./demo-repo
```

## 技术栈

| 层 | 技术 |
|---|---|
| 桌面壳 | Tauri 2（Rust 原生 WebView，零 Electron） |
| 前端 | Vue 3 + TypeScript + Pinia + Vite 4 |
| 检查器内核 | Rust（git2 + rayon + serde + thiserror + wasmi 插件沙箱） |
| 通信 | Tauri IPC（invoke 命令 + emit 事件） |

## 前置环境

| 工具 | 最低版本 | 说明 |
|---|---|---|
| Rust | 1.88+ | 依赖树 MSRV 下界（`darling` / `plist` / `time` 声明 1.88）；`rustup update stable` |
| Node.js | 14.18+ | Vite 4 最低要求 |
| npm | 6+ | 或 pnpm / yarn |
| Windows SDK | 10+ | 仅 Windows 构建需要（dbghelp.lib + advapi32.lib） |

### 安装 Tauri CLI

```bash
cargo install tauri-cli --version "^2"
```

## 开发模式

### 1. 安装前端依赖

```bash
cd ui
npm install --registry https://registry.npmjs.org/
cd ..
```

> 若 npm 默认源为内网镜像，需加 `--registry https://registry.npmjs.org/` 指向官方源（`@tauri-apps/api` 等包需从官方源拉取）。

### 2. 启动开发服务器

**方式一（推荐）：Tauri dev 一体化启动**

```bash
cargo tauri dev
```

此命令自动启动 Vite devServer（5173 端口）+ Rust 热重载，打开 1200×800 桌面窗口。

**方式二：分终端启动**

```bash
# 终端 1：前端 devServer
cd ui && npm run dev

# 终端 2：Rust 侧
cargo run -p rb-app
```

### 3. 质量门禁

以下命令与 CI（[`.github/workflows/ci.yml`](.github/workflows/ci.yml)）完全一致，提交前请本地跑通：

```bash
# Rust 格式（rustfmt）
cargo fmt --all -- --check

# Rust 静态检查（零 warning 门禁）
cargo clippy --all-targets --workspace -- -D warnings

# Rust 测试
cargo test --workspace

# 示例插件构建 + ABI 校验，Action / 漏洞库脚本回归
bash scripts/build-example-plugin.sh
python3 scripts/test_action_comment.py
python3 scripts/test_build_vuln_index.py

# 前端 lint + 单测 + 构建
cd ui && npm run lint && npm run test && npm run build
```

> CI 还包含两个独立 job：**依赖许可证与漏洞审计**（cargo-deny，门禁配置见 [`deny.toml`](deny.toml)）与
> **rb-core 覆盖率摘要**（cargo-llvm-cov）。

## 打包发布

### 生产构建

```bash
cargo tauri build
```

此命令依次执行：
1. `npm run build`（前端产出 `ui/dist/`）
2. `cargo build --release -p rb-app --features custom-protocol`（Rust 编译优化，内嵌前端资源）
3. 打包为平台安装包

产物位于 `target/release/bundle/`：

| 平台 | 产物 | 路径 |
|---|---|---|
| Windows | `.msi` 安装包 + `.exe` | `target/release/bundle/msi/` |
| Windows | NSIS `.exe` 安装包 | `target/release/bundle/nsis/` |
| macOS | `.dmg` + `.app` | `target/release/bundle/dmg/` |
| Linux | `.deb` + `.AppImage` | `target/release/bundle/deb/` |

### 安装与首次运行（未签名说明）

发布包**未做代码签名**（开源项目的常见状态），首次运行会被系统拦截：

| 平台 | 系统提示 | 处理方式 |
|---|---|---|
| macOS | 「Apple 无法检查其是否包含恶意软件」 | 右键应用 → 打开；或 `xattr -dr com.apple.quarantine "/Applications/仓衡.app"` |
| Windows | SmartScreen 蓝色警告 | 点「更多信息」→「仍要运行」 |

介意风险可从源码自行构建（见上方构建命令），全部构建步骤均可本地复现。

### 仅构建前端（不打包桌面应用）

```bash
cd ui && npm run build
```

产出 `ui/dist/`（index.html + assets/），可用于 Web 预览或嵌入其他容器。

### 仅构建 Rust 二进制（不打包安装包）

```bash
cargo build --release -p rb-app --features custom-protocol
```

产出 `target/release/rb-app`（Windows 为 `rb-app.exe`），前端资源已内嵌，可直接运行。

> ⚠️ 必须带 `--features custom-protocol`。缺省时 tauri 编译为 dev 模式
> （`tauri-build` 置 `cfg(dev)`），不内嵌前端资源而改从 `devUrl`
> （`http://localhost:5173`）加载，无 dev server 时界面全白。

## CLI 模式（无需 GUI）

rb-core 可独立编译为命令行工具，不依赖 Tauri：

```bash
cargo run -p rb-core --bin rb scan ./demo-repo
```

输出仓库摘要 + 体检结论（finding 列表含严重度、证据、修复建议）。

远程仓库同理（浅克隆到临时目录后复用同一条扫描管线，退出即清理，不在本机落盘）：

```bash
cargo run -p rb-core --bin rb scan-url https://host/repo.git
```

除体检外，还可**只读校验忽略规则**（与 GUI 编辑器「试算」同一口径，不写任何文件）：

```bash
cargo run -p rb-core --bin rb ignore ./demo-repo
```

打印用户规则条数 + 内置默认条数，并列出「写了却不会生效」的规则（空模式 / 反斜杠 / 重复）；存在可疑规则时退出码为 1，可放进 CI 或 pre-commit。

还可用 WASM 插件扩展检查器（沙箱运行、零宿主导入）：

```bash
# 只读校验插件 ABI / 元数据
cargo run -p rb-core --bin rb plugin ./todo-scan.wasm

# 扫描时加载一个或多个插件
cargo run -p rb-core --bin rb scan ./demo-repo --plugin ./todo-scan.wasm
```

插件 ABI（`rb_alloc` / `rb_meta` / `rb_check`）、输入输出 JSON 与资源上限见 [`docs/plugins.md`](docs/plugins.md)。`--json` 输出中的 `pluginCount` 表示本次实际加载的插件数；仓库自带最小示例插件 `examples/plugins/todo-scan/`，运行 `bash scripts/build-example-plugin.sh` 一键构建并校验。

离线漏洞库与报告基线（CI 接入细节见 [`docs/ci-integration.md`](docs/ci-integration.md)）：

```bash
# 显式建立 / 刷新仓库内基线（原子写；约定路径 .repobalance/baseline.json）
cargo run -p rb-core --bin rb scan ./demo-repo --save-baseline .repobalance/baseline.json

# 带基线扫描：仅新增 Critical 以退出码 2 失败；--json 输出带 baseline 对比字段
cargo run -p rb-core --bin rb scan ./demo-repo --ci --baseline .repobalance/baseline.json

# PR 评审：对比目标分支基线与 PR 基线（只读；--json / --markdown 可接 CI 评论）
git show main:.repobalance/baseline.json > /tmp/base-baseline.json
cargo run -p rb-core --bin rb baseline diff --base /tmp/base-baseline.json --head .repobalance/baseline.json --markdown

# 离线漏洞库索引：默认自动发现可执行文件旁的 vuln-index.jsonl(.gz)，也可显式指定
cargo run -p rb-core --bin rb scan ./demo-repo --vuln-db ./vuln-index.jsonl.gz
```

## 项目结构

```
repo-balance/
├── crates/
│   ├── rb-core/              # 检查器内核（零 tauri 依赖）
│   │   ├── src/
│   │   │   ├── checker/      # Checker trait + 注册表 + 切片计划 + 上下文 + 六个内置检查器
│   │   │   ├── engine/       # 扫描编排（plan → merge → collect → check）
│   │   │   ├── git/          # git2 只读门面（类型不逃逸）
│   │   │   ├── model/        # 数据模型（RepoSnapshot/Finding/ScanReport）
│   │   │   ├── plugin.rs     # WASM 检查器插件沙箱（wasmi / ABI v1 / 资源上限）
│   │   │   ├── rules.rs      # 自定义规则模型（校验 + 编译为线性时间正则）
│   │   │   └── bin/rb.rs     # CLI 入口
│   │   └── build.rs          # Windows advapi32 链接补齐
│   └── rb-app/              # Tauri 2 桌面壳
│       ├── src/
│       │   ├── main.rs       # Tauri Builder 入口
│       │   ├── commands.rs   # IPC 命令（扫描 / 历史 / 规则 / 忽略规则 / 导出）
│       │   ├── dto.rs        # camelCase DTO 镜像层
│       │   ├── error.rs      # 错误映射
│       │   └── state.rs      # 扫描状态管理
│       ├── capabilities/     # 权限最小集
│       ├── icons/            # 应用图标
│       ├── tauri.conf.json   # Tauri 配置（CSP/窗口/打包/更新端点与公钥）
│       ├── tauri.updater.conf.json # 发布专用覆盖（createUpdaterArtifacts，仅 CI 合并）
│       └── build.rs          # tauri-build
├── ui/                       # Vue 3 前端工程
│   ├── src/
│   │   ├── views/            # 六视图（接入/扫描/报告/历史/批量看板/设置）
│   │   ├── components/       # 通用组件（TopBar/RadarChart/TrendChart）
│   │   ├── stores/           # Pinia 状态管理
│   │   ├── ipc/              # IPC 封装（命令+事件）
│   │   ├── utils/            # 纯函数（与渲染分离，便于单测）
│   │   ├── styles/           # 主题样式（14 CSS 变量）
│   │   ├── test/             # 测试环境准备（内存 localStorage）
│   │   └── types/            # TS 类型镜像
│   ├── package.json
│   ├── vite.config.ts
│   └── vitest.config.ts      # Vitest 配置（node 环境，store 与纯函数单测）
├── docs/                     # 文档（路线图 / 自定义规则 / WASM 插件 / 忽略规则 / CI 集成 / 演示 GIF）
│   ├── roadmap.md            # 权威路线图（现状盘点 / 阶段目标 / 验收标准）
│   ├── custom-rules.md       # 自定义规则 JSON 格式与行为口径
│   ├── ignore-rules.md       # 忽略规则语法、内置默认项与编辑器 / CLI 口径
│   ├── plugins.md            # WASM 检查器插件 ABI、输入输出格式与资源上限
│   ├── distribution.md       # 发布与分发手册（更新签名 / 包管理器清单 / Release notes）
│   └── ci-integration.md     # CI 接入指南
├── design/                   # 品牌资产
│   ├── icon.svg              # 应用图标源文件
│   ├── preview.png           # 1024×1024 图标预览（可直接用作代码平台项目头像）
│   └── preview-64.png        # 64×64 图标
├── scripts/                  # 演示夹具 / 漏洞库索引 / 发布说明 / 包管理器清单生成
└── Cargo.toml                # workspace 根
```

## 安全设计

- **CSP**: `default-src 'self'`（禁止外部资源加载）
- **权限最小集**: `core:default` + `dialog:allow-open` + `core:event:default`（无 fs/shell）
- **路径来源**: 仅系统目录选择对话框，无自由文本输入
- **本地落盘范围**: 除用户主动导出的报告、应用数据目录的 `scan-history.json`（扫描历史）、`plugin-preferences.json`（插件启停偏好）、`vuln-index.jsonl`（用户导入的漏洞库索引）与 `plugins/`（用户显式导入的 WASM 检查器插件）外，被检查仓库内只有两处**显式可选写入**——用户在设置页保存的 `.repobalance-ignore`（忽略规则必须随仓库走，与 `.gitignore` 同理）与 CLI 显式传入 `--save-baseline FILE` 时原子写入的基线文件（约定 `.repobalance/baseline.json`，用于 Report as Code 基线对比；同目录临时文件 + rename，失败不破坏原文件；GUI 不写基线）；不触碰 git 对象库与提交历史
- **默认不联网**: 本地扫描、评分、历史、导出、漏洞库导入与内置漏洞库基线读取全程不发起网络请求；离线漏洞库索引只在发布流水线构建阶段联网生成，运行时不提供联网更新；出站仅限用户显式触发的两处——远程仓库体检（只对用户输入的 URL 做 HTTPS 浅克隆，不读取/保存凭证）与设置页「检查更新」（默认关闭，可开启启动时自动检查）——均不携带仓库内容或设备标识
- **插件沙箱**: WASM 检查器在 wasmi 解释器中运行，**禁止任何宿主导入**（无文件系统 / 网络 / 环境变量入口），并受燃料、内存与输出上限约束；插件加载失败在扫描启动前明确报错，不会静默跳过
- **更新验签**: 更新包由发布流水线的 minisign 私钥签名、公钥内置，签名缺失或不匹配一律拒绝安装
- **evidence 掩码**（内置检查器）：证据在 rb-core 构造时掩码，导出/IPC 不复原；WASM 插件结论由插件自行掩码（宿主不二次掩码，见 [`docs/plugins.md`](docs/plugins.md)）
- **rb-core 零 tauri 依赖**: 内核可独立编译为 CLI，不耦合 UI 框架

## 规划

> 完整路线图（含现状盘点、阶段目标与验收标准）见 [`docs/roadmap.md`](docs/roadmap.md)。
> 以下仅为概要；未完成的功能一律标记为未完成，文档不超前于实现。
> 已完成版本的能力归档见下方「版本历史」，逐条变更见 [`CHANGELOG.md`](CHANGELOG.md)。

### 最新版本：v0.5.1（2026-12-20 发布）

> 完整范围、验收标准与风险见 [`docs/roadmap.md`](docs/roadmap.md)「v0.5.1 版本范围」。

**本版已完成并随 v0.5.1 发布：**

- [x] **WASM 检查器插件（沙箱 ABI v1）**：第三方检查器运行在 wasmi 零宿主导入沙箱中（无法访问文件系统 / 网络 / 环境变量），受 50M 指令燃料、64 MiB 内存、8 MiB 输出与 1000 条结论上限约束；ABI v1 以 JSON 进出（`rb_alloc` / `rb_meta` / `rb_check`），插件结论统一加 `plugin.<id>.` 命名空间；CLI `--plugin FILE` + `rb plugin FILE` 校验，设置页可导入 / 查看 / 移除（存于本机应用数据目录，不写入被检查仓库）；见 [`docs/plugins.md`](docs/plugins.md)
- [x] **v0.5.0 发布后补齐（随 v0.5.1 发布）**：`cancel_scan` 代际 CAS、未扫描内容披露（`contentSkipped`）、PDF 雷达图标签溢出修复、发布流水线补建三平台 CLI 二进制、`action.yml` 的 `args` 改用 `shlex` 解析，以及相关文档一致性修正（逐条见 CHANGELOG 0.5.1 小节）
- [x] **插件生态收口**：新增最小示例插件 `examples/plugins/todo-scan/` 与 `scripts/build-example-plugin.sh` 构建 / ABI 校验并纳入 CI 回归；设置页每插件启用 / 停用（偏好存本机 `plugin-preferences.json`，停用不加载、不校验、不占维度覆盖度）；ABI v1 冻结，不做 ABI v2 / 在线插件市场
- [x] **漏洞库随包分发**：发版流水线 `vuln-index` job 以 `scripts/build-vuln-index.sh` 生成裁剪到受支持生态的确定性 gzip 索引（头部元数据注释，失败仅告警不阻断发布）；桌面端随安装包内置只读基线（设置页显示「内置基线：版本 / 条目数 / 更新时间」，仍可导入新版 JSONL / `.jsonl.gz` 原子覆盖）；三平台 CLI 产物随附 `vuln-index.jsonl.gz` 并自动发现（`--vuln-db` 显式优先，缺失 / 损坏告警退回结构检查）；运行时保持零网络；见 [`docs/distribution.md`](docs/distribution.md)
- [x] **Report as Code 基线（MVP）**：报告 JSON 增加 `schemaVersion`；`--save-baseline FILE` 显式原子写基线（约定 `.repobalance/baseline.json`，不破坏原文件），`--baseline FILE` 按 finding id 输出新增 / 已消除 / 既有；带基线时 `--ci` / `--json` 仅在新增 Critical 时退出码 2，未带基线保持既有口径；`--json` 增加 `baseline` 对比字段；GitHub Action 增加 `baseline` 输入与 `new-critical-count` 等输出，PR 评论分组展示新增 / 已消除并沿用稳定标记原位更新、转义与截断；见 [`docs/ci-integration.md`](docs/ci-integration.md)
- [x] **Report as Code PR 评审闭环**：基线记录生成时的 `commit` / `branch`；新增只读 `rb baseline diff --base FILE --head FILE [--json|--markdown]` 比较目标分支与 PR 基线，按 finding id 输出接受 / 移除分组与严重度计数（接受 Critical 高亮）；GitHub Action 新增 `baseline-base` 输入与 `baseline-changed` 等输出，在 PR 中自动读取目标分支基线并把「基线变更」加入评论（旧 CLI 或首次引入基线仅提示跳过，不影响扫描门禁）；见 [`docs/ci-integration.md`](docs/ci-integration.md)
- [x] **CI 接入补齐**：`docs/ci-integration.md` 新增 GitLab CI 模板（预编译 CLI 与源码构建两种）与 pre-commit hook 模板（`rb ignore` + `rb scan --ci`，可配基线）；云端分享 / 加密链接、rb-core C ABI / wasm、仓库基准分等明确不做

### 中长期（v0.5.1 → v1.0）

- [ ] **团队报告协作后续**：Report as Code 仓库内基线与 PR 评审闭环已在 v0.5.1 落地；仅可选加密分享链接留待后续，默认保持纯本地
- [ ] **rb-core 跨语言嵌入**：暴露 C ABI / wasm 包，供 IDE 插件、DevOps 平台嵌入检查引擎
- [ ] **仓库基准分**：opt-in 匿名化基准数据集，与纯本地定位做显式区隔

## 版本历史

> 完整逐条变更与修复审查记录见 [`CHANGELOG.md`](CHANGELOG.md)；路线图验收记录见 [`docs/roadmap.md`](docs/roadmap.md)。

### v0.5.1（2026-12-20）

- **插件生态**：WASM 检查器插件沙箱（wasmi 零宿主导入、ABI v1 冻结）、CLI `--plugin` / `rb plugin` 与设置页导入 / 列表 / 启用停用 / 移除；最小示例插件与 CI 构建校验
- **离线漏洞库随包**：发布流水线生成裁剪 / 确定性 gzip 索引，桌面安装包内置基线（设置页展示版本与更新时间），三平台 CLI 产物随附并自动发现；运行时仍零网络
- **Report as Code**：报告 `schemaVersion`、`--save-baseline` / `--baseline`、只读 `rb baseline diff`（JSON / Markdown）、PR 基线来源字段与 Action `baseline` / `baseline-base` 输入及评论分组
- **CI 与供应链**：补齐 GitLab CI / pre-commit 模板；修复浅克隆自体检超大提交误报；清理依赖安全公告（cargo-deny 通过）；修复 Dependabot 缺失标签并收束待处理依赖更新 PR

### v0.5.0（2026-11-21）

- **检查器与评分**：六个内置检查器全部落地（大文件 / 敏感信息 / 僵尸分支 / 提交习惯 / 依赖健康 / 合并冲突残留），五维均有真实结论；评分口径修复（未覆盖维度显示 N/A，总分只平均已覆盖维度）；自定义规则检查器（JSON 规则 + GUI 表单 + CLI `--rules`）
- **报告与导出**：JSON / Markdown / HTML / PDF 四格式导出口径一致，evidence 保持掩码；PDF 用 typst + 系统 CJK 字体（缺失时给出各平台安装指引）；未参与文本检查的文件数在报告页与导出中如实标注
- **历史与趋势**：扫描历史落盘 `scan-history.json`（旧 localStorage 自动迁移）、导入 / 导出 JSON 备份、两次扫描结果对比、健康度趋势曲线（N/A 维度断线不插值）
- **批量与远程**：多仓库批量体检与汇总对比看板；远程仓库 URL 浅克隆体检（HTTPS 开箱可用）
- **依赖与忽略规则**：离线 OSV 漏洞库检测（8 类依赖文件、跨生态版本匹配）、设置页漏洞库管理；忽略规则编辑器（试算 / 静态检查 / 原子写）与 CLI `rb ignore`
- **桌面体验**：独立设置页、应用内更新（minisign 验签、默认不联网）、中英文切换、大仓库历史范围闸门、扫描规模预估
- **CI 与工程**：官方 GitHub Action（预编译 CLI 本地体检 + PR 原位评论）、分发清单与 Release notes 自动化、版本号一键同步、前端 Vitest 单测、质量门禁与供应链审计

### v0.1.0（2026-10-06）

首个可用版本：Tauri 2 + Vue 3 桌面骨架、检查器体系契约、大文件检查器、扫描进度与取消、JSON / Markdown / HTML 导出、localStorage 扫描历史与对比、忽略规则、浅色 / 深色主题与中英文界面、CLI `rb scan` 与初始 CI / 跨平台打包流水线。

## 参与贡献

欢迎提 issue 与 PR，完整流程、代码纪律与新增检查器的写法见 [`CONTRIBUTING.md`](CONTRIBUTING.md)（[English](CONTRIBUTING_EN.md)）。

- 遇到问题先看 [`SUPPORT.md`](SUPPORT.md)（含未签名安装、误报处理、评分口径等常见问题）
- 缺陷与功能建议：使用 [issue 模板](.github/ISSUE_TEMPLATE)
- 提交 PR：请对照 [PR 模板](.github/PULL_REQUEST_TEMPLATE.md) 的验证清单
- 社区行为准则：[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)（[English](CODE_OF_CONDUCT_EN.md)）
- 安全漏洞：请**勿**公开提交，按 [`SECURITY.md`](SECURITY.md)（[English](SECURITY_EN.md)）的私密渠道报告
- 项目治理与角色：[`GOVERNANCE.md`](GOVERNANCE.md) ｜ 贡献者名单：[`AUTHORS.md`](AUTHORS.md)
- 版本变更记录：[`CHANGELOG.md`](CHANGELOG.md)（Keep a Changelog + 语义化版本）

## 许可证

本项目基于 [Apache License 2.0](LICENSE) 开源发布。