# WASM 检查器插件

仓衡允许用 WebAssembly 编写第三方检查器。插件与内置检查器共享同一条扫描管线、
同一套评分与报告口径，但运行在 **wasmi 解释器沙箱**中：不能导入任何宿主函数，
因此无法访问文件系统、网络、环境变量或进程。

> 这是 v0.5.0 之后新增的能力，ABI 目前为 **v1**（已冻结，v0.6.0 不引入 ABI v2）。
> 破坏性变更会提升 ABI 版本，宿主只接受版本完全相等的插件。

---

## 快速开始

桌面端：设置页「检查器插件（WASM）」→「导入插件…」，选择 `.wasm` 文件。
插件保存在本机应用数据目录的 `plugins/` 下，**不会写入被检查的仓库**；
之后的扫描会自动加载插件目录内已启用（未停用）的 `.wasm`。

CLI：

```bash
# 只读校验：WASM 结构、无宿主导入、元数据、ABI 版本
rb plugin ./todo-scan.wasm

# 单次扫描加载一个或多个插件（可重复 --plugin）
rb scan ./demo-repo --plugin ./todo-scan.wasm
rb scan ./demo-repo --plugin ./todo-scan.wasm --plugin ./license-check.wasm
```

插件加载失败（文件损坏、元数据非法、ABI 不匹配、id 与其它检查器冲突）会
**快速失败**：设置页列出失败原因，扫描启动前明确报错，不会静默跳过。

`rb scan --json` 输出中的 `pluginCount` 表示本次实际加载的插件数；人类可读输出
会在仓库摘要后列出已启用的插件名称与 id。

### 示例插件与构建校验

仓库自带一个最小可运行的 Rust 示例插件 `examples/plugins/todo-scan/`（`#![no_std]`、
零宿主导入、不依赖插件 SDK）：读取输入中的工作区文件内容，扫描遗留 `TODO` / `FIXME`
标记，每仓最多产出 6 条 `Warning` 结论（完整路径清单在 `evidence` 中截断展示）。

```bash
# 构建示例 WASM → target/example-plugins/todo-scan.wasm，并自动执行 rb plugin 校验
bash scripts/build-example-plugin.sh

# 在演示仓库上运行
cargo run -q -p rb-core --bin rb scan ./demo-repo \
  --plugin ./target/example-plugins/todo-scan.wasm
```

脚本会先检查本机是否已安装 `wasm32-unknown-unknown` 目标（缺失时给出
`rustup target add wasm32-unknown-unknown` 提示），构建产物不入库；CI 质量门禁
（`.github/workflows/ci.yml`）会执行同一脚本，把示例插件构建与 ABI 校验作为回归。

### 桌面端启用 / 停用

- 设置页插件列表每项带启用开关；停用插件**不参与扫描、不参与维度覆盖度**，
  但仍保留在应用数据目录，随时可重新启用（不删除文件、不需要重新导入）；
- 启停偏好保存在应用数据目录的 `plugin-preferences.json`（仅存停用的插件文件名，
  原子写；文件缺失或损坏按全部启用降级并给出告警）；
- 停用的插件**不加载、不校验**：即使其 `.wasm` 文件随后损坏也不会阻塞扫描；
- 移除插件会同时清理其停用偏好；重新导入同名停用插件保持停用状态，需手动启用；
- CLI 行为不变：只有显式 `--plugin FILE` 才会加载插件，没有全局启停偏好。

---

## 模块契约（ABI v1）

### 必须满足

1. **零 import**：模块不得声明任何导入项（`env`、`wasi_snapshot_preview1` 等一律拒绝）。
   这是沙箱边界的硬约束，不是约定。
2. 导出线性内存 `memory`。
3. 导出以下三个函数（签名必须完全一致）：

| 导出 | 签名 | 作用 |
|---|---|---|
| `rb_alloc` | `(len: i32) -> i32` | 在 `memory` 中分配至少 `len` 字节，返回起始指针 |
| `rb_meta` | `() -> i64` | 返回打包后的元数据 JSON 指针 / 长度 |
| `rb_check` | `(ptr: i32, len: i32) -> i64` | 接收输入 JSON，返回打包后的结论 JSON 数组 |

### 打包指针

`rb_meta` / `rb_check` 的返回值是一个 64 位整数：

```text
高 32 位 = 指针（无符号）
低 32 位 = 字节长度（无符号）
```

宿主会校验区间是否落在当前线性内存内。长度 0、指针 + 长度溢出、越界读取
都会让本次插件调用失败。

### 生命周期

- 加载期：实例化 → 执行 start（如有）→ 调用 `rb_meta` → 解析并校验元数据。
- 每次 `check`：**新建 Store / Instance**，不复用上一次的实例状态；宿主把
  输入 JSON 写入 `rb_alloc` 返回的区间，再调用 `rb_check`。
- 元数据调用与 `check` 调用各自拥有完整的燃料预算；实例化 / start 也消耗燃料。

插件状态不会跨仓库、跨调用累积；需要缓存时请在单次调用内完成。

---

## 元数据 JSON

`rb_meta` 返回的对象：

```json
{
  "abi": 1,
  "id": "todo-scan",
  "name": "TODO 扫描",
  "version": "0.1.0",
  "description": "统计遗留 TODO / FIXME 标记",
  "category": "structure",
  "categories": ["structure"],
  "plan": ["full_history", { "file_contents": { "pattern": "all" } }]
}
```

| 字段 | 必填 | 约束 |
|---|---|---|
| `abi` | 是 | 必须等于 `1` |
| `id` | 是 | 小写字母 / 数字 / 连字符，1~64 字符，首尾不能是连字符 |
| `name` | 是 | 非空，≤128 字符 |
| `version` | 否 | ≤64 字符，建议语义化版本 |
| `description` | 否 | ≤1024 字符 |
| `category` | 是 | `structure` / `history` / `branches` / `deps` / `security` 之一 |
| `categories` | 否 | 缺省等价于 `[category]`；必须包含 `category`，不得重复 |
| `plan` | 否 | 最多 16 个切片；见下节 |

插件的注册 id 为 `plugin.<id>`；结论 id 会被统一加上 `plugin.<id>.` 前缀，
因此不能冒充内置检查器，也不会与其它插件冲突。

**只声明真正检查的维度**：评分覆盖度按 `categories` 计算。声明了却从不检查，
会让该维度出现「假满分」；这与内置检查器的纪律一致。

### 可声明的切片

| `plan` 写法 | 输入中的载荷 |
|---|---|
| `"full_history"` | 历史 blob 元数据（路径 / 大小 / 首次引入提交） |
| `"branch_graph"` | 本地分支拓扑（tip、是否已合并、是否有上游、是否当前分支） |
| `"dependency_files"` | 依赖清单 / 锁定文件元数据与 git 跟踪状态 |
| `"dependency_file_contents"` | 依赖文件文本内容（受读取预算约束） |
| `"history_file_contents"` | 历史 blob 文本内容（受读取预算约束） |
| `{ "file_contents": { "pattern": "all" } }` | 工作区文件内容；`pattern` 为 glob 或 `all` |

`working_tree` 目前不被插件计划支持（引擎不为它采集载荷），加载期会被拒绝。
需要工作区文件时请使用 `file_contents` + `pattern: "all"`。

---

## 输入 JSON

宿主写入 `rb_check` 的输入形如：

```json
{
  "abi": 1,
  "snapshot": {
    "path": "/path/to/repo",
    "branch_count": 2,
    "branches": ["main", "old-feature"],
    "commit_count": 128,
    "recent_commits": [
      { "id": "…", "summary": "…", "author": "…", "time": 1700000000, "time_offset": 480 }
    ],
    "file_count": 42,
    "total_bytes": 123456,
    "dep_manifests": ["Cargo.toml"]
  },
  "config": {
    "big_file_threshold": 1048576,
    "zombie_branch_days": 90,
    "max_commits": null,
    "history_since": null
  },
  "slices": [
    { "slice": "full_history", "data": { "full_history": [] } },
    {
      "slice": { "file_contents": { "pattern": "all" } },
      "data": {
        "file_contents": [
          { "path": "src/main.rs", "size": 120, "content": "fn main() {}" }
        ]
      }
    }
  ]
}
```

- `snapshot` / `config` 只读；`config` 不含漏洞库索引等宿主内部状态。
- `slices` 按元数据 `plan` 的顺序给出；**未采集 / 未就绪的切片 `data` 为 `null`**，
  插件必须自行防御，不能假设一定存在。
- 文本内容可能因单文件上限、全仓预算、二进制判定或读取失败而为 `null`。

---

## 输出 JSON

`rb_check` 返回一个 `Finding` 数组（可以为空数组 `[]`，表示本插件没有发现问题）：

```json
[
  {
    "id": "todo-marker",
    "severity": "warning",
    "category": "structure",
    "title": "发现 3 处遗留 TODO",
    "evidence": "src/a.rs:12, src/b.rs:4（内容已截断）",
    "suggestion": "在合并前处理或登记为 issue"
  }
]
```

| 字段 | 约束 |
|---|---|
| `id` | 非空，≤256 字符；最终 id 为 `plugin.<插件 id>.<你的 id>` |
| `severity` | `critical` / `warning` / `info` |
| `category` | 必须出现在元数据 `categories` 中 |
| `title` | 非空，≤512 字符 |
| `evidence` | ≤64K 字符；**必须自行掩码敏感内容**（宿主不会替插件复原或二次掩码） |
| `suggestion` | ≤8K 字符，建议可执行 |

宿主会丢弃重复 id（保留第一条）并按 id 排序。返回条数超过上限、字段超长、
维度未声明、JSON 非法都会让本次调用失败。

---

## 资源与失败语义

| 限制 | 默认值 |
|---|---|
| 单次调用燃料 | 50,000,000 条 wasmi 指令 |
| 线性内存上限 | 64 MiB |
| 输入 JSON | 48 MiB |
| 输出 JSON | 8 MiB |
| 单次结论条数 | 1,000 |
| 元数据 JSON | 64 KiB |
| 插件模块文件 | 64 MiB（桌面端导入入口更严格：32 MiB） |

- **加载期失败**（WASM 非法 / 有 import / 元数据非法 / ABI 不匹配）：插件不可用；
  CLI 退出码 1，桌面端扫描启动前报错，设置页显示具体原因。
- **运行期失败**（陷阱 / 燃料耗尽 / 输出非法）：不中断整次扫描；该插件产出一条
  `Info` 结论 `plugin.<id>.host.error`，如实说明「本次未产出结论」，其它检查器照常运行。
  宿主生成的结论统一位于保留的 `host.` 命名空间（插件输出 id 不得以 `host.` 开头），
  且失败的插件不计入任何维度覆盖度，避免污染评分。
- 插件不能读取宿主机时间 / 随机数 / 环境变量；需要时间信息请使用输入中的提交时间等数据。

---

## 构建与调试建议

任何能产出符合上述 ABI 的 `.wasm` 的语言都可以使用（Rust、C、Zig、
AssemblyScript 等）。仓库目前**不内置插件 SDK**，也不要求特定工具链。

推荐流程：

1. 用目标语言实现三个导出函数与线性内存分配器；
2. 构建为 `wasm32` / 无 WASI 的独立模块；
3. `rb plugin your-plugin.wasm` 验证元数据与 ABI；
4. 在演示仓库上运行 `rb scan ./demo-repo --plugin your-plugin.wasm`；
5. 确认结论 id、维度、证据掩码与建议文案后，再导入桌面端或接入 CI。

最小骨架（示意，省略了 JSON 序列化 / 分配器实现）：

```rust
// 无宿主依赖：只使用线性内存与 core
#[no_mangle]
pub extern "C" fn rb_alloc(len: i32) -> i32 {
    // 从自有堆区分配 len 字节，返回指针
    allocate(len as usize) as i32
}

#[no_mangle]
pub extern "C" fn rb_meta() -> i64 {
    // 把 MANIFEST_JSON 写入内存，返回 (ptr << 32) | len
    pack(write_static(MANIFEST_JSON))
}

#[no_mangle]
pub extern "C" fn rb_check(ptr: i32, len: i32) -> i64 {
    let input = read_input(ptr as usize, len as usize);
    let findings = check(&input);
    pack(write_string(&serde_json::to_string(&findings).unwrap_or_else(|_| "[]".into())))
}
```

生产插件应避免 panic / `unwrap`：陷阱会被宿主当作运行期失败，产出一条 Info
结论而不是你期望的检查结果。

---

## 隐私与供应链

- 插件在本机执行，宿主导入为零；不会联网，也不会把仓库内容发送到任何地方。
- 插件文件与启停偏好（`plugin-preferences.json`）只存在于应用数据目录（桌面端）
  或用户显式指定的路径（CLI），不会写入被检查的仓库。
- 沙箱限制的是**能力与资源**，不是恶意代码的语义：请只导入你信任来源的插件，
  并在导入前用 `rb plugin` 校验。

相关文档：[自定义规则](custom-rules.md) · [CI 集成](ci-integration.md) ·
[安全设计](../SECURITY.md)
