//! WASM 检查器插件沙箱：用 wasmi 解释执行第三方检查器，不接触宿主文件系统 / 网络。
//!
//! # 设计口径
//!
//! - **ABI v1 是 JSON 进出**：宿主把只读扫描上下文序列化为 JSON 写入插件线性内存，
//!   插件返回一个 JSON 数组（`Finding` 列表）；元数据同样以 JSON 形式提供。
//! - **无宿主导入**：模块不得声明任何 import（WASI / env / 文件系统 / 网络一律拒绝），
//!   从能力上而不是从约定上保证沙箱边界。
//! - **资源受限**：燃料（指令预算）、线性内存上限、输入 / 输出字节上限与结论条数
//!   上限共同兜底；超限只会让本插件失败，不会拖垮整次扫描。
//! - **失败可见**：插件在 `check` 阶段出错（陷阱 / 燃料耗尽 / 输出非法）时返回一条
//!   `Info` 结论，而不是静默当作「没有问题」。
//!
//! 插件作者文档见仓库根目录 `docs/plugins.md`；CLI 可用 `rb plugin <文件>` 校验元数据。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wasmi::{
    Config, Engine, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
};

use crate::checker::context::SliceData;
use crate::checker::plan::DataSlice;
use crate::checker::{Checker, ScanConfig, ScanContext, ScanPlan};
use crate::model::finding::{Category, Finding, Severity};
use crate::model::snapshot::RepoSnapshot;
use crate::Result;

/// 插件 ABI 版本。破坏性变更时递增；宿主只接受完全相等的版本。
pub const PLUGIN_ABI_VERSION: u32 = 1;

/// 元数据 JSON 的字节上限（插件元数据应远小于此值）。
const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// 插件模块文件体积上限（WASM 字节码本身）。桌面端导入入口另有更严格的
/// 32 MiB 上限，这里兜底 CLI / 嵌入方直接传文件的场景。
const MAX_MODULE_BYTES: usize = 64 * 1024 * 1024;

/// 单次 check 输出 JSON 的字节上限。
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// 单个 Finding 各字段的长度上限（防御性限制，避免插件输出淹没报告）。
const MAX_FINDING_ID_CHARS: usize = 256;
const MAX_FINDING_TITLE_CHARS: usize = 512;
const MAX_FINDING_EVIDENCE_CHARS: usize = 64 * 1024;
const MAX_FINDING_SUGGESTION_CHARS: usize = 8 * 1024;

/// 插件计划允许声明的切片数量上限。
const MAX_PLAN_SLICES: usize = 16;

/// 插件计划允许声明的不同 `file_contents` pattern 数量上限。
///
/// 每个 pattern 会生成独立切片；虽然工作区只读取一次，但多个重叠 pattern
/// 仍会各自持有切片条目，限制数量避免声明式放大。
const MAX_FILE_CONTENTS_PATTERNS: usize = 4;

/// 单个表的元素数量上限（ffi 引用槽位，约 512 KiB 内存）。
///
/// wasmi 的 `StoreLimits` 默认不限制表元素且按表计数，恶意模块可在
/// 实例化时声明数百万元素的表直接让宿主分配巨量内存。
const MAX_TABLE_ELEMENTS: u32 = 65_536;

/// 宿主失败结论的保留 id 前缀：插件自己的 finding id 不得以此开头。
const RESERVED_FINDING_ID_PREFIX: &str = "host.";

/// 插件 id 长度上限（用于注册表 id 与 finding 命名空间）。
const MAX_PLUGIN_ID_CHARS: usize = 64;

/// 插件名 / 版本 / 描述的长度上限。
const MAX_PLUGIN_NAME_CHARS: usize = 128;
const MAX_PLUGIN_VERSION_CHARS: usize = 64;
const MAX_PLUGIN_DESCRIPTION_CHARS: usize = 1024;

/// 沙箱资源限制。默认值已按「扫描一次仓库」的合理上限给出，测试可注入更小值。
#[derive(Debug, Clone, Copy)]
pub struct PluginLimits {
    /// 每次宿主调用的指令燃料上限。
    pub fuel: u64,
    /// 单个线性内存允许增长到的字节上限。
    pub memory_bytes: usize,
    /// 序列化后的输入 JSON 字节上限。
    pub max_input_bytes: usize,
    /// 插件输出 JSON 字节上限。
    pub max_output_bytes: usize,
    /// 单次 check 允许返回的 finding 条数上限。
    pub max_findings: usize,
}

impl Default for PluginLimits {
    fn default() -> Self {
        Self {
            // 50M 条 wasmi 指令足够文本检查，又能在异常插件上快速失败。
            fuel: 50_000_000,
            memory_bytes: 64 * 1024 * 1024,
            // 工作区内容切片全仓预算 32 MiB，序列化后仍留出余量。
            max_input_bytes: 48 * 1024 * 1024,
            max_output_bytes: MAX_OUTPUT_BYTES,
            max_findings: 1_000,
        }
    }
}

/// 插件元数据（由 `rb_meta` 返回的 JSON 解析而来）。
///
/// `plan` 与 [`DataSlice`] 的 serde 表示一致，例如：
/// `["full_history", {"file_contents": {"pattern": "all"}}]`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// ABI 版本，必须等于 [`PLUGIN_ABI_VERSION`]。
    pub abi: u32,
    /// 插件唯一 id（小写字母 / 数字 / 连字符，最长 64 字符）。
    pub id: String,
    /// 人类可读名称。
    pub name: String,
    /// 插件版本（自由文本，建议语义化版本）。
    #[serde(default)]
    pub version: String,
    /// 一句话说明。
    #[serde(default)]
    pub description: String,
    /// 主维度（`Checker::category` 的返回值）。
    pub category: Category,
    /// 覆盖的全部维度；缺省时等价于 `[category]`。
    #[serde(default)]
    pub categories: Vec<Category>,
    /// 声明的数据切片；宿主只采集这些切片并作为输入交给插件。
    #[serde(default)]
    pub plan: Vec<DataSlice>,
}

impl PluginManifest {
    /// 校验 id / 名称 / 维度 / 切片等静态约束。
    ///
    /// 元数据错误必须在加载期快速失败：否则用户会以为插件已生效，实际每次扫描
    /// 都静默跳过。
    pub fn validate(&self) -> Result<()> {
        if self.abi != PLUGIN_ABI_VERSION {
            return Err(invalid(format!(
                "ABI 版本为 {}，宿主仅支持 {PLUGIN_ABI_VERSION}",
                self.abi
            )));
        }
        if !valid_plugin_id(&self.id) {
            return Err(invalid(format!(
                "插件 id `{}` 非法：仅允许小写字母 / 数字 / 连字符，长度 1~{MAX_PLUGIN_ID_CHARS}",
                self.id
            )));
        }
        if self.name.trim().is_empty() {
            return Err(invalid("插件 name 不能为空"));
        }
        if has_disallowed_control(&self.name, false) {
            return Err(invalid("插件 name 不得包含控制字符"));
        }
        if self.name.chars().count() > MAX_PLUGIN_NAME_CHARS {
            return Err(invalid(format!(
                "插件 name 超过 {MAX_PLUGIN_NAME_CHARS} 字符"
            )));
        }
        if self.version.chars().count() > MAX_PLUGIN_VERSION_CHARS {
            return Err(invalid(format!(
                "插件 version 超过 {MAX_PLUGIN_VERSION_CHARS} 字符"
            )));
        }
        if has_disallowed_control(&self.version, false) {
            return Err(invalid("插件 version 不得包含控制字符"));
        }
        if self.description.chars().count() > MAX_PLUGIN_DESCRIPTION_CHARS {
            return Err(invalid(format!(
                "插件 description 超过 {MAX_PLUGIN_DESCRIPTION_CHARS} 字符"
            )));
        }
        if has_disallowed_control(&self.description, true) {
            return Err(invalid("插件 description 不得包含控制字符"));
        }
        // 缺省 `categories` 等价于 `[category]`：直接反序列化后调用 validate
        // 也必须接受省略该字段的合法 manifest（与 read_manifest 口径一致）。
        let categories = self.effective_categories();
        if !categories.contains(&self.category) {
            return Err(invalid(format!(
                "categories {:?} 未包含主维度 {:?}",
                categories, self.category
            )));
        }
        let mut unique = HashSet::new();
        for category in &categories {
            if !unique.insert(*category) {
                return Err(invalid(format!("categories 中维度 {category:?} 重复")));
            }
        }
        if self.plan.len() > MAX_PLAN_SLICES {
            return Err(invalid(format!(
                "plan 声明了 {} 个切片，超过上限 {MAX_PLAN_SLICES}",
                self.plan.len()
            )));
        }
        let mut file_patterns = HashSet::new();
        for slice in &self.plan {
            match slice {
                DataSlice::FileContents { pattern } => {
                    if pattern.trim().is_empty() {
                        return Err(invalid("plan 中的 file_contents.pattern 不能为空"));
                    }
                    if pattern != pattern.trim() {
                        return Err(invalid(format!(
                            "plan 中的 file_contents.pattern `{pattern}` 不能包含首尾空白"
                        )));
                    }
                    file_patterns.insert(pattern.as_str());
                    if file_patterns.len() > MAX_FILE_CONTENTS_PATTERNS {
                        return Err(invalid(format!(
                            "plan 中的 file_contents.pattern 超过 {MAX_FILE_CONTENTS_PATTERNS} 个不同值"
                        )));
                    }
                }
                // 引擎目前没有为 WorkingTree 采集载荷；允许它只会让插件拿到 null，
                // 属于「声明了却永远没数据」的静默陷阱，加载期直接拒绝。
                DataSlice::WorkingTree => {
                    return Err(invalid(
                        "plan 不支持 working_tree；工作要求树文件请使用 file_contents + pattern `all`",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 本插件实际覆盖的维度（缺省为 `[category]`）。
    ///
    /// 调用前应已通过 [`PluginManifest::validate`]。
    pub fn effective_categories(&self) -> Vec<Category> {
        if self.categories.is_empty() {
            vec![self.category]
        } else {
            self.categories.clone()
        }
    }
}

/// 已加载的 WASM 插件：元数据 + 编译后的模块 + 沙箱限制。
///
/// `check` 每次创建新的 `Store` / `Instance`，不复用实例状态——同一扫描内多次
/// 调用互不影响，插件也无法跨仓库累积状态。
pub struct WasmPlugin {
    /// 编译 / 校验一次后复用的模块。
    module: Module,
    /// 执行引擎（wasmi 解释器）。
    engine: Engine,
    /// 已校验的元数据。
    manifest: PluginManifest,
    /// 注册表使用的检查器 id（`plugin.<id>`）。
    checker_id: String,
    /// 沙箱限制。
    limits: PluginLimits,
    /// 插件文件路径（从内存加载时为 None，仅用于诊断展示）。
    source: Option<PathBuf>,
}

impl std::fmt::Debug for WasmPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmPlugin")
            .field("manifest", &self.manifest)
            .field("checker_id", &self.checker_id)
            .field("source", &self.source)
            .field("limits", &self.limits)
            .finish()
    }
}

impl WasmPlugin {
    /// 从 `.wasm` 文件加载插件（默认沙箱限制）。
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path)
            .map_err(|e| invalid(format!("读取插件 {} 失败: {e}", path.display())))?;
        if meta.len() > MAX_MODULE_BYTES as u64 {
            return Err(invalid(format!(
                "插件 {} 体积 {} 字节，超过上限 {MAX_MODULE_BYTES} 字节",
                path.display(),
                meta.len()
            )));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| invalid(format!("读取插件 {} 失败: {e}", path.display())))?;
        Self::from_bytes(&bytes).map(|mut plugin| {
            plugin.source = Some(path.to_path_buf());
            plugin
        })
    }

    /// 从 WASM 字节加载插件（默认沙箱限制）。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_bytes_with_limits(bytes, PluginLimits::default())
    }

    /// 从 WASM 字节加载插件并指定沙箱限制（测试 / 嵌入方使用）。
    pub fn from_bytes_with_limits(bytes: &[u8], limits: PluginLimits) -> Result<Self> {
        if bytes.len() > MAX_MODULE_BYTES {
            return Err(invalid(format!(
                "插件模块 {} 字节，超过上限 {MAX_MODULE_BYTES} 字节",
                bytes.len()
            )));
        }
        // 必须显式开启燃料计量：这是死循环 / 失控插件唯一的强制中止手段。
        // 同时关闭 multi-memory（Rust wasm 目标默认不启用，插件不需要它）：
        // 内存上限按单个线性内存计，允许多内存会成倍放大宿主分配。
        let mut config = Config::default();
        config.consume_fuel(true);
        config.wasm_multi_memory(false);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes)
            .map_err(|e| invalid(format!("WASM 模块编译 / 校验失败: {e}")))?;

        // 能力边界：拒绝一切宿主导入。WASI / env / 文件系统 / 网络都没有入口。
        if let Some(import) = module.imports().next() {
            return Err(invalid(format!(
                "插件不得导入宿主函数：`{}::{}`（ABI v1 要求完全无 import）",
                import.module(),
                import.name()
            )));
        }

        let manifest = read_manifest(&engine, &module, limits)?;
        manifest.validate()?;
        let checker_id = format!("plugin.{}", manifest.id);

        Ok(Self {
            module,
            engine,
            manifest,
            checker_id,
            limits,
            source: None,
        })
    }

    /// 元数据。
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// 注册表 / 进度事件中使用的检查器 id（`plugin.<id>`）。
    pub fn checker_id(&self) -> &str {
        &self.checker_id
    }

    /// 插件来源路径（从字节加载时为 `None`）。
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// 执行一次检查，返回宿主可消费的 findings。
    ///
    /// 失败时返回 `Err`；[`PluginChecker`] 会把错误转成一条 `Info` 结论，
    /// 保证扫描不中断且失败可见。
    pub fn run(&self, ctx: &ScanContext<'_>) -> Result<Vec<Finding>> {
        let input = self.build_input(ctx)?;
        let input_json =
            serde_json::to_vec(&input).map_err(|e| invalid(format!("序列化插件输入失败: {e}")))?;
        if input_json.len() > self.limits.max_input_bytes {
            return Err(invalid(format!(
                "插件输入 {} 字节，超过上限 {} 字节；请缩小 plan 的切片范围",
                input_json.len(),
                self.limits.max_input_bytes
            )));
        }

        let (mut store, instance) = instantiate(&self.engine, &self.module, self.limits)?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| invalid("插件必须导出 `memory`（线性内存）"))?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "rb_alloc")
            .map_err(|e| invalid(format!("缺少可用的 `rb_alloc(len: i32) -> i32`: {e}")))?;
        let check = instance
            .get_typed_func::<(i32, i32), i64>(&store, "rb_check")
            .map_err(|e| {
                invalid(format!(
                    "缺少可用的 `rb_check(ptr: i32, len: i32) -> i64`: {e}"
                ))
            })?;

        // 实例化 / start 函数也消耗燃料；调用前重置，给 check 完整预算。
        store
            .set_fuel(self.limits.fuel)
            .map_err(|e| invalid(format!("设置燃料失败: {e}")))?;

        if input_json.len() > i32::MAX as usize {
            return Err(invalid("插件输入过大（超过 i32 上限）"));
        }
        let ptr = alloc
            .call(&mut store, input_json.len() as i32)
            .map_err(|e| invalid(format!("`rb_alloc` 执行失败: {e}")))?;
        if ptr < 0 {
            return Err(invalid(format!("`rb_alloc` 返回负指针 {ptr}")));
        }
        let ptr = ptr as usize;
        let end = ptr
            .checked_add(input_json.len())
            .ok_or_else(|| invalid("`rb_alloc` 返回的指针 + 长度溢出"))?;
        if end > memory.data_size(&store) {
            return Err(invalid(format!(
                "`rb_alloc` 返回的区间 {ptr}..{end} 超出线性内存大小 {}",
                memory.data_size(&store)
            )));
        }
        memory
            .write(&mut store, ptr, &input_json)
            .map_err(|e| invalid(format!("写入插件输入失败: {e}")))?;

        let packed = check
            .call(&mut store, (ptr as i32, input_json.len() as i32))
            .map_err(|e| invalid(format!("`rb_check` 执行失败: {e}")))?;
        let output = read_packed(
            &memory,
            &store,
            packed,
            self.limits.max_output_bytes,
            "check 输出",
        )?;
        parse_findings(&output, &self.manifest, self.limits.max_findings)
    }

    /// 构造交给插件的 JSON 输入。
    ///
    /// 只包含插件声明的切片；未就绪的切片以 `data: null` 如实呈现，插件应自行
    /// 防御。`vuln_index` 不进入配置序列化（`ScanConfig` 中标记了 `serde(skip)`）。
    fn build_input<'a>(&'a self, ctx: &'a ScanContext<'a>) -> Result<PluginInput<'a>> {
        let mut slices = Vec::with_capacity(self.manifest.plan.len());
        for slice in &self.manifest.plan {
            slices.push(PluginSlice {
                slice,
                data: ctx.slice(slice),
            });
        }
        Ok(PluginInput {
            abi: PLUGIN_ABI_VERSION,
            snapshot: ctx.snapshot(),
            config: ctx.config(),
            slices,
        })
    }
}

/// 交给插件的输入 JSON。
#[derive(Debug, Serialize)]
struct PluginInput<'a> {
    /// ABI 版本（与元数据一致）。
    abi: u32,
    /// 仓库快照（只读元数据）。
    snapshot: &'a RepoSnapshot,
    /// 扫描配置（不含漏洞库索引等宿主内部状态）。
    config: &'a ScanConfig,
    /// 插件声明的切片及其载荷；`data: null` 表示该切片未就绪。
    slices: Vec<PluginSlice<'a>>,
}

/// 单个切片载荷。
#[derive(Debug, Serialize)]
struct PluginSlice<'a> {
    /// 切片标识（与 `DataSlice` 的 serde 表示一致）。
    slice: &'a DataSlice,
    /// 切片数据；`null` 表示未采集 / 未就绪。
    data: Option<&'a SliceData>,
}

/// 适配 [`Checker`] trait 的插件包装。
pub struct PluginChecker {
    plugin: WasmPlugin,
}

impl PluginChecker {
    /// 包装一个已加载的插件。
    pub fn new(plugin: WasmPlugin) -> Self {
        Self { plugin }
    }

    /// 底层插件（供壳层展示元数据）。
    pub fn plugin(&self) -> &WasmPlugin {
        &self.plugin
    }
}

impl Checker for PluginChecker {
    fn id(&self) -> &str {
        self.plugin.checker_id()
    }

    fn category(&self) -> Category {
        self.plugin.manifest.category
    }

    fn categories(&self) -> Vec<Category> {
        self.plugin.manifest.effective_categories()
    }

    fn plan(&self, _ctx: &ScanContext) -> ScanPlan {
        let mut plan = ScanPlan::new();
        for slice in &self.plugin.manifest.plan {
            plan.push(slice.clone());
        }
        plan
    }

    fn check(&self, ctx: &ScanContext) -> Vec<Finding> {
        match self.plugin.run(ctx) {
            Ok(findings) => findings,
            Err(e) => vec![failure_finding(&self.plugin.manifest, &e.to_string())],
        }
    }

    fn covered_categories(&self, findings: &[Finding]) -> Vec<Category> {
        // 运行期失败的插件只产出一条宿主失败结论，未真正检查任何维度：
        // 不能按 manifest 声明的 categories 计分，否则未检查维度会出现假满分。
        if findings.len() == 1 && findings[0].id == failure_finding_id(&self.plugin.manifest) {
            Vec::new()
        } else {
            self.categories()
        }
    }
}

/// 宿主生成的插件失败结论 id（`host.` 为保留命名空间）。
fn failure_finding_id(manifest: &PluginManifest) -> String {
    format!("plugin.{}.{RESERVED_FINDING_ID_PREFIX}error", manifest.id)
}

/// 插件执行失败时产出的可见结论（Info，不阻断扫描）。
fn failure_finding(manifest: &PluginManifest, reason: &str) -> Finding {
    Finding {
        id: failure_finding_id(manifest),
        severity: Severity::Info,
        category: manifest.category,
        title: format!("WASM 插件「{}」执行失败", manifest.name),
        evidence: format!(
            "插件 {} 本次未产出检查结论：{reason}\n本次扫描的其它检查器不受影响。",
            manifest.id
        ),
        suggestion: "运行 `rb plugin <插件文件>` 校验元数据与 ABI；确认插件未超出燃料 / 内存 / 输出上限，或在设置页移除该插件".to_owned(),
    }
}

/// 解析并规范化插件返回的找到列表。
fn parse_findings(
    text: &str,
    manifest: &PluginManifest,
    max_findings: usize,
) -> Result<Vec<Finding>> {
    let mut findings: Vec<Finding> = serde_json::from_str(text)
        .map_err(|e| invalid(format!("插件输出不是合法的 Finding JSON 数组: {e}")))?;
    if findings.len() > max_findings {
        return Err(invalid(format!(
            "插件返回 {} 条结论，超过上限 {max_findings}",
            findings.len()
        )));
    }

    let categories = manifest.effective_categories();
    let mut seen = HashSet::new();
    let mut normalized = Vec::with_capacity(findings.len());
    for mut finding in findings.drain(..) {
        if finding.id.trim().is_empty() {
            return Err(invalid("插件返回了空 id 的结论"));
        }
        if finding.id.starts_with(RESERVED_FINDING_ID_PREFIX) {
            return Err(invalid(format!(
                "插件结论 id 不能以保留前缀 `{RESERVED_FINDING_ID_PREFIX}` 开头"
            )));
        }
        if has_disallowed_control(&finding.id, false) {
            return Err(invalid(format!("结论 {} 的 id 含控制字符", finding.id)));
        }
        if finding.title.trim().is_empty() {
            return Err(invalid(format!("结论 {} 的 title 为空", finding.id)));
        }
        if has_disallowed_control(&finding.title, false) {
            return Err(invalid(format!("结论 {} 的 title 含控制字符", finding.id)));
        }
        if !categories.contains(&finding.category) {
            return Err(invalid(format!(
                "结论 {} 的 category {:?} 不在插件声明的 categories {:?} 中",
                finding.id, finding.category, categories
            )));
        }
        if has_disallowed_control(&finding.evidence, true) {
            return Err(invalid(format!(
                "结论 {} 的 evidence 含控制字符",
                finding.id
            )));
        }
        if has_disallowed_control(&finding.suggestion, true) {
            return Err(invalid(format!(
                "结论 {} 的 suggestion 含控制字符",
                finding.id
            )));
        }
        check_chars(&finding.id, MAX_FINDING_ID_CHARS, "id")?;
        check_chars(&finding.title, MAX_FINDING_TITLE_CHARS, "title")?;
        check_chars(&finding.evidence, MAX_FINDING_EVIDENCE_CHARS, "evidence")?;
        check_chars(
            &finding.suggestion,
            MAX_FINDING_SUGGESTION_CHARS,
            "suggestion",
        )?;

        // 命名空间隔离：插件不能冒充内置检查器，也不能与其它插件撞 id。
        finding.id = format!("plugin.{}.{}", manifest.id, finding.id);
        if seen.insert(finding.id.clone()) {
            normalized.push(finding);
        }
    }
    normalized.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(normalized)
}

fn check_chars(value: &str, limit: usize, field: &str) -> Result<()> {
    if value.chars().count() > limit {
        return Err(invalid(format!("插件结论 {field} 超过 {limit} 字符上限")));
    }
    Ok(())
}

/// 是否含控制字符（C0 / DEL / C1）。
///
/// 允许布局字符时放行 `\n` 与 `\t`（多行证据 / 建议），其余控制字符一律拒绝：
/// 防止 ANSI 转义序列污染终端 / CI 日志或伪造日志行。
fn has_disallowed_control(value: &str, allow_layout: bool) -> bool {
    value.chars().any(|c| {
        if allow_layout && (c == '\n' || c == '\t') {
            false
        } else {
            c.is_control()
        }
    })
}

/// 读取插件元数据：实例化 → 调用 `rb_meta` → 解析 JSON。
fn read_manifest(engine: &Engine, module: &Module, limits: PluginLimits) -> Result<PluginManifest> {
    let (mut store, instance) = instantiate(engine, module, limits)?;
    let memory = instance
        .get_memory(&store, "memory")
        .ok_or_else(|| invalid("插件必须导出 `memory`（线性内存）"))?;
    // ABI 要求三个函数全部导出且签名完全一致。加载期就校验，避免
    // `rb plugin` / 桌面端导入“校验通过”后，扫描时才因缺函数失败。
    instance
        .get_typed_func::<i32, i32>(&store, "rb_alloc")
        .map_err(|e| invalid(format!("缺少可用的 `rb_alloc(len: i32) -> i32`: {e}")))?;
    instance
        .get_typed_func::<(i32, i32), i64>(&store, "rb_check")
        .map_err(|e| {
            invalid(format!(
                "缺少可用的 `rb_check(ptr: i32, len: i32) -> i64`: {e}"
            ))
        })?;
    let meta = instance
        .get_typed_func::<(), i64>(&store, "rb_meta")
        .map_err(|e| invalid(format!("缺少可用的 `rb_meta() -> i64`: {e}")))?;
    store
        .set_fuel(limits.fuel)
        .map_err(|e| invalid(format!("设置燃料失败: {e}")))?;
    let packed = meta
        .call(&mut store, ())
        .map_err(|e| invalid(format!("`rb_meta` 执行失败: {e}")))?;
    let text = read_packed(&memory, &store, packed, MAX_MANIFEST_BYTES, "元数据")?;
    let mut manifest: PluginManifest = serde_json::from_str(&text)
        .map_err(|e| invalid(format!("插件元数据不是合法的 manifest JSON: {e}")))?;
    // 省略 categories 时补成单维度，保证后续校验 / 覆盖度口径统一。
    if manifest.categories.is_empty() {
        manifest.categories = vec![manifest.category];
    }
    Ok(manifest)
}

/// 实例化模块。每次调用都新建 store / instance，插件状态不会跨调用泄漏。
fn instantiate(
    engine: &Engine,
    module: &Module,
    limits: PluginLimits,
) -> Result<(Store<StoreLimits>, Instance)> {
    let store_limits = StoreLimitsBuilder::new()
        .memory_size(limits.memory_bytes)
        .memories(1)
        .instances(1)
        .tables(1)
        .table_elements(MAX_TABLE_ELEMENTS)
        .build();
    let mut store = Store::new(engine, store_limits);
    store.limiter(|limits| limits);
    store
        .set_fuel(limits.fuel)
        .map_err(|e| invalid(format!("设置燃料失败: {e}")))?;
    let linker = Linker::<StoreLimits>::new(engine);
    let instance = linker
        .instantiate(&mut store, module)
        .map_err(|e| invalid(format!("插件实例化失败: {e}")))?
        .start(&mut store)
        .map_err(|e| invalid(format!("插件 start 函数执行失败: {e}")))?;
    Ok((store, instance))
}

/// 读取插件返回的 `(ptr << 32) | len` 打包字节串。
fn read_packed(
    memory: &Memory,
    store: &Store<StoreLimits>,
    packed: i64,
    max_bytes: usize,
    what: &str,
) -> Result<String> {
    let bits = packed as u64;
    let ptr = (bits >> 32) as u32 as usize;
    let len = (bits & 0xFFFF_FFFF) as u32 as usize;
    if len == 0 {
        return Err(invalid(format!("插件{what}为空")));
    }
    if len > max_bytes {
        return Err(invalid(format!(
            "插件{what} {len} 字节，超过上限 {max_bytes} 字节"
        )));
    }
    let end = ptr
        .checked_add(len)
        .ok_or_else(|| invalid(format!("插件{what}指针 + 长度溢出")))?;
    if end > memory.data_size(store) {
        return Err(invalid(format!(
            "插件{what}区间 {ptr}..{end} 超出线性内存大小 {}",
            memory.data_size(store)
        )));
    }
    let mut buf = vec![0u8; len];
    memory
        .read(store, ptr, &mut buf)
        .map_err(|e| invalid(format!("读取插件{what}失败: {e}")))?;
    String::from_utf8(buf).map_err(|e| invalid(format!("插件{what}不是合法 UTF-8: {e}")))
}

/// 插件 id 规则：小写字母 / 数字 / 连字符，首尾必须是字母或数字。
fn valid_plugin_id(id: &str) -> bool {
    let len = id.chars().count();
    if len == 0 || len > MAX_PLUGIN_ID_CHARS {
        return false;
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return false;
    }
    let first = id.chars().next().unwrap_or('-');
    let last = id.chars().next_back().unwrap_or('-');
    first != '-' && last != '-'
}

fn invalid(message: impl Into<String>) -> crate::RbError {
    crate::RbError::Plugin(message.into())
}

// 保证 `Arc<WasmPlugin>` 等用法可跨线程共享；若未来 wasmi 类型失去 Send/Sync，
// 编译期会在这里报错而不是在扫描线程里才发现。
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WasmPlugin>();
    assert_send_sync::<Arc<WasmPlugin>>();
};

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::checker::ScanConfig;
    use crate::model::finding::Category;
    use crate::model::snapshot::RepoSnapshot;

    // ---- 最小 WASM 模块构造器 ------------------------------------------------
    //
    // 测试不依赖 wat / wasm 工具链：直接编码一个最小模块，内存里放两段静态
    // JSON（元数据 / findings），`rb_alloc` 返回固定的输入区，`rb_check` 忽略
    // 输入直接返回静态输出。模块可以切换成「陷阱 / 死循环 / 带 import」等形态。

    fn leb_u32(mut n: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if n == 0 {
                return out;
            }
        }
    }

    fn leb_i64(mut n: i64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            let sign_bit = byte & 0x40 != 0;
            let done = (n == 0 && !sign_bit) || (n == -1 && sign_bit);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                return out;
            }
        }
    }

    fn section(id: u8, payload: Vec<u8>) -> Vec<u8> {
        let mut out = vec![id];
        out.extend(leb_u32(payload.len() as u32));
        out.extend(payload);
        out
    }

    fn vec_of(items: &[Vec<u8>]) -> Vec<u8> {
        let mut out = leb_u32(items.len() as u32);
        for item in items {
            out.extend(item);
        }
        out
    }

    fn name(s: &str) -> Vec<u8> {
        let mut out = leb_u32(s.len() as u32);
        out.extend(s.as_bytes());
        out
    }

    fn functype(params: &[u8], results: &[u8]) -> Vec<u8> {
        let mut out = vec![0x60];
        out.extend(leb_u32(params.len() as u32));
        out.extend(params);
        out.extend(leb_u32(results.len() as u32));
        out.extend(results);
        out
    }

    fn code_body(instrs: Vec<u8>) -> Vec<u8> {
        let mut body = vec![0x00]; // 无局部变量
        body.extend(instrs);
        body.push(0x0b); // end
        let mut out = leb_u32(body.len() as u32);
        out.extend(body);
        out
    }

    fn i32_const(value: i32) -> Vec<u8> {
        let mut out = vec![0x41];
        out.extend(leb_i64(value as i64));
        out
    }

    fn i64_const(value: i64) -> Vec<u8> {
        let mut out = vec![0x42];
        out.extend(leb_i64(value));
        out
    }

    fn packed(ptr: u32, len: usize) -> i64 {
        (((ptr as u64) << 32) | (len as u64 & 0xffff_ffff)) as i64
    }

    #[derive(Clone, Copy, PartialEq)]
    enum CheckBehavior {
        ReturnStatic,
        Trap,
        Spin,
    }

    fn wasm_module(
        meta: &str,
        findings: &str,
        behavior: CheckBehavior,
        with_import: bool,
    ) -> Vec<u8> {
        wasm_module_with_shape(meta, findings, behavior, with_import, 1, 1, None)
    }

    /// 可定制内存数量 / 初始页数 / 表大小的模块构造器（沙箱限制测试用）。
    fn wasm_module_with_shape(
        meta: &str,
        findings: &str,
        behavior: CheckBehavior,
        with_import: bool,
        memory_count: u32,
        memory_pages: u32,
        table_min: Option<u32>,
    ) -> Vec<u8> {
        let meta_offset = 4096u32;
        let output_offset = 8192u32;
        let input_offset = 12288i32;

        let mut out = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

        // type section：0 = (i32)->i32，1 = ()->i64，2 = (i32,i32)->i64
        let types = vec![
            functype(&[0x7f], &[0x7f]),
            functype(&[], &[0x7e]),
            functype(&[0x7f, 0x7f], &[0x7e]),
        ];
        out.extend(section(1, vec_of(&types)));

        if with_import {
            // import "env" "abort"（func type 0）
            let mut imp = leb_u32(1);
            imp.extend(name("env"));
            imp.extend(name("abort"));
            imp.push(0x00);
            imp.extend(leb_u32(0));
            out.extend(section(2, imp));
        }

        // function section：三个本地函数，类型 0/1/2
        out.extend(section(3, vec![3, 0, 1, 2]));

        if let Some(min) = table_min {
            // table section：1 个 funcref 表，limits flag 0 + 最小元素数
            let mut table = vec![0x01, 0x70, 0x00];
            table.extend(leb_u32(min));
            out.extend(section(4, table));
        }

        // memory section：指定数量内存，每个最小 memory_pages 页
        let mut memory = leb_u32(memory_count);
        for _ in 0..memory_count {
            memory.push(0x00);
            memory.extend(leb_u32(memory_pages));
        }
        out.extend(section(5, memory));

        // export section
        let mut exports = leb_u32(4);
        exports.extend(name("memory"));
        exports.push(0x02);
        exports.extend(leb_u32(0));
        exports.extend(name("rb_alloc"));
        exports.push(0x00);
        exports.extend(leb_u32(0));
        exports.extend(name("rb_meta"));
        exports.push(0x00);
        exports.extend(leb_u32(1));
        exports.extend(name("rb_check"));
        exports.push(0x00);
        exports.extend(leb_u32(2));
        out.extend(section(7, exports));

        // code section：输入指针固定 12288，输出指针固定 8192
        let alloc_instrs = i32_const(input_offset);
        let meta_instrs = i64_const(packed(meta_offset, meta.len()));
        let check_instrs = match behavior {
            CheckBehavior::ReturnStatic => i64_const(packed(output_offset, findings.len())),
            CheckBehavior::Trap => vec![0x00], // unreachable
            CheckBehavior::Spin => {
                // loop br 0 end; unreachable
                vec![0x03, 0x40, 0x0c, 0x00, 0x0b, 0x00]
            }
        };
        let bodies = vec![
            code_body(alloc_instrs),
            code_body(meta_instrs),
            code_body(check_instrs),
        ];
        out.extend(section(10, vec_of(&bodies)));

        // data section：两段静态 JSON
        let mut data = leb_u32(2);
        data.push(0x00); // active, memory 0
        data.extend(i32_const(meta_offset as i32));
        data.push(0x0b);
        data.extend(leb_u32(meta.len() as u32));
        data.extend(meta.as_bytes());
        data.push(0x00);
        data.extend(i32_const(output_offset as i32));
        data.push(0x0b);
        data.extend(leb_u32(findings.len() as u32));
        data.extend(findings.as_bytes());
        out.extend(section(11, data));

        out
    }

    fn manifest_json(id: &str, category: &str) -> String {
        format!(r#"{{"abi":1,"id":"{id}","name":"测试插件","category":"{category}","plan":[]}}"#)
    }

    fn finding_json(id: &str, category: &str) -> String {
        format!(
            r#"[{{"id":"{id}","severity":"warning","category":"{category}","title":"测试结论","evidence":"masked","suggestion":"修复"}}]"#
        )
    }

    fn snapshot() -> RepoSnapshot {
        RepoSnapshot {
            path: "/tmp/demo".into(),
            branch_count: 0,
            branches: vec![],
            commit_count: 0,
            recent_commits: vec![],
            file_count: 0,
            total_bytes: 0,
            dep_manifests: vec![],
        }
    }

    fn load(meta: &str, findings: &str) -> WasmPlugin {
        load_with(
            meta,
            findings,
            CheckBehavior::ReturnStatic,
            false,
            PluginLimits::default(),
        )
    }

    fn load_with(
        meta: &str,
        findings: &str,
        behavior: CheckBehavior,
        with_import: bool,
        limits: PluginLimits,
    ) -> WasmPlugin {
        let wasm = wasm_module(meta, findings, behavior, with_import);
        WasmPlugin::from_bytes_with_limits(&wasm, limits).unwrap()
    }

    /// 合法模块：元数据 / plan / 输出 finding 均被接受，id 加上命名空间前缀。
    #[test]
    fn 合法插件_加载元数据并规范化finding() {
        let plugin = load(
            &manifest_json("todo-scan", "structure"),
            &finding_json("todo", "structure"),
        );
        assert_eq!(plugin.checker_id(), "plugin.todo-scan");
        assert_eq!(plugin.manifest().category, Category::Structure);
        assert_eq!(
            plugin.manifest().effective_categories(),
            vec![Category::Structure]
        );

        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        let findings = plugin.run(&ctx).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].id, "plugin.todo-scan.todo");
        assert_eq!(findings[0].severity, Severity::Warning);
    }

    /// 插件声明了 plan 时，Checker::plan 原样转发。
    #[test]
    fn 插件计划_经checker转发() {
        let meta = r#"{"abi":1,"id":"plan-probe","name":"计划探针","category":"history","categories":["history","structure"],"plan":["full_history"]}"#;
        let wasm = wasm_module(meta, "[]", CheckBehavior::ReturnStatic, false);
        let plugin = WasmPlugin::from_bytes(&wasm).unwrap();
        let checker = PluginChecker::new(plugin);
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        assert_eq!(checker.plan(&ctx).slices(), &[DataSlice::FullHistory]);
        assert_eq!(
            checker.categories(),
            vec![Category::History, Category::Structure]
        );
    }

    /// 任何宿主导入都拒绝（文件系统 / 网络 / WASI 的能力入口）。
    #[test]
    fn 拒绝宿主导入() {
        let wasm = wasm_module(
            &manifest_json("imported", "structure"),
            "[]",
            CheckBehavior::ReturnStatic,
            true,
        );
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("不得导入宿主函数"), "{err}");
        assert!(err.contains("env::abort"), "{err}");
    }

    /// ABI 版本不匹配在加载期快速失败。
    #[test]
    fn 拒绝不兼容abi() {
        let meta = r#"{"abi":2,"id":"future","name":"未来插件","category":"structure"}"#;
        let wasm = wasm_module(meta, "[]", CheckBehavior::ReturnStatic, false);
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("ABI 版本"), "{err}");
    }

    /// categories 为空时会自动补成主维度，而不是被误判为零覆盖。
    #[test]
    fn 省略categories_自动补主维度() {
        let meta = r#"{"abi":1,"id":"single","name":"单维插件","category":"security"}"#;
        let wasm = wasm_module(meta, "[]", CheckBehavior::ReturnStatic, false);
        let plugin = WasmPlugin::from_bytes(&wasm).unwrap();
        assert_eq!(
            plugin.manifest().effective_categories(),
            vec![Category::Security]
        );
    }

    /// 输出结论的维度必须在声明范围内，防止插件「声明 A 却给 B 打分」。
    #[test]
    fn 拒绝未声明的输出维度() {
        let plugin = load(
            &manifest_json("cross", "structure"),
            &finding_json("x", "security"),
        );
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        let err = plugin.run(&ctx).unwrap_err().to_string();
        assert!(err.contains("不在插件声明的 categories"), "{err}");
    }

    /// 运行期陷阱不中断扫描：Checker 层把它转成一条 Info 结论。
    #[test]
    fn 运行期陷阱_转成可见info结论() {
        let plugin = load_with(
            &manifest_json("boom", "structure"),
            "[]",
            CheckBehavior::Trap,
            false,
            PluginLimits::default(),
        );
        let checker = PluginChecker::new(plugin);
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        let findings = checker.check(&ctx);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Severity::Info);
        assert_eq!(findings[0].id, "plugin.boom.host.error");
        assert!(findings[0].title.contains("执行失败"));
        assert!(
            checker.covered_categories(&findings).is_empty(),
            "运行期失败不得按 manifest 声明维度计覆盖度"
        );
    }

    /// 插件运行期失败时，其声明的其余维度不得被算成满分。
    #[test]
    fn 插件运行期失败_声明维度不计覆盖度() {
        let meta = r#"{"abi":1,"id":"failing","name":"失败插件","category":"structure","categories":["structure","history"],"plan":[]}"#;
        let plugin = load_with(
            meta,
            "[]",
            CheckBehavior::Trap,
            false,
            PluginLimits::default(),
        );
        let mut registry = crate::checker::CheckerRegistry::new();
        registry
            .register(Box::new(PluginChecker::new(plugin)))
            .unwrap();
        let mut t = crate::testutil::TestRepo::init();
        t.commit(&[("a.txt", b"hi")], "init");
        let report = crate::engine::scan::scan(t.path(), &registry).unwrap();
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].id, "plugin.failing.host.error");
        assert_eq!(report.scores.structure, None);
        assert_eq!(report.scores.history, None);
        assert_eq!(report.scores.total(), None);
    }

    /// 死循环被燃料上限截断，而不是卡死扫描线程。
    #[test]
    fn 死循环_被燃料上限截断() {
        let limits = PluginLimits {
            fuel: 10_000,
            ..PluginLimits::default()
        };
        let plugin = load_with(
            &manifest_json("spin", "structure"),
            "[]",
            CheckBehavior::Spin,
            false,
            limits,
        );
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        let err = plugin.run(&ctx).unwrap_err().to_string();
        // 必须是燃料耗尽错误，而不是其它任何包含 `rb_check` 前缀的失败。
        assert!(
            err.contains("燃料") || err.to_lowercase().contains("fuel"),
            "应为燃料耗尽：{err}"
        );
    }

    /// 输出不是合法 JSON 时同样以错误暴露，而不是静默当作零结论。
    #[test]
    fn 非法输出json_报错() {
        let plugin = load(&manifest_json("bad-json", "structure"), "not-json");
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);
        let err = plugin.run(&ctx).unwrap_err().to_string();
        assert!(err.contains("合法的 Finding JSON"), "{err}");
    }

    /// 插件 id 规则：大写 / 下划线 / 首尾连字符均拒绝。
    #[test]
    fn 插件id规则_拒绝非法字符() {
        for id in ["Upper", "has_underscore", "-leading", "trailing-", ""] {
            let meta = format!(r#"{{"abi":1,"id":"{id}","name":"bad","category":"structure"}}"#);
            let wasm = wasm_module(&meta, "[]", CheckBehavior::ReturnStatic, false);
            assert!(WasmPlugin::from_bytes(&wasm).is_err(), "id {id:?} 应被拒绝");
        }
    }

    /// plan 声明 working_tree 被拒绝：引擎不采集该切片，允许只会拿到 null。
    #[test]
    fn 计划拒绝working_tree() {
        let meta = r#"{"abi":1,"id":"worktree","name":"x","category":"structure","plan":["working_tree"]}"#;
        let wasm = wasm_module(meta, "[]", CheckBehavior::ReturnStatic, false);
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("working_tree"), "{err}");
    }

    /// 缺少 `rb_check` 导出时在加载期即拒绝，而不是等扫描时才失败。
    #[test]
    fn 缺少rb_check导出_加载期拒绝() {
        let mut wasm = wasm_module(
            &manifest_json("missing-check", "structure"),
            "[]",
            CheckBehavior::ReturnStatic,
            false,
        );
        let pos = wasm
            .windows(b"rb_check".len())
            .position(|w| w == b"rb_check")
            .expect("测试模块应包含 rb_check 导出");
        wasm[pos + b"rb_check".len() - 1] = b'x';
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("rb_check"), "{err}");
    }

    /// 超过模块体积上限的文件在读取 / 编译前即被拒绝。
    #[test]
    fn 超大插件文件_读取前拒绝() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.wasm");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_MODULE_BYTES as u64 + 1).unwrap();
        let err = WasmPlugin::from_file(&path).unwrap_err().to_string();
        assert!(err.contains("超过上限"), "{err}");
    }

    // ---- 沙箱资源上限 / 校验 / ABI 形状回归 ---------------------------------

    /// 关闭 multi-memory：声明多个线性内存的模块加载期直接拒绝。
    #[test]
    fn 多线性内存_加载期拒绝() {
        let wasm = wasm_module_with_shape(
            &manifest_json("multi-mem", "structure"),
            "[]",
            CheckBehavior::ReturnStatic,
            false,
            2,
            1,
            None,
        );
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("WASM 模块"), "{err}");
    }

    /// 超大初始内存超过 StoreLimits（每个内存 64 MiB）→ 实例化失败而非分配。
    #[test]
    fn 超大初始内存_实例化拒绝() {
        // 64 MiB = 1024 页；声明 1025 页的最小内存。
        let wasm = wasm_module_with_shape(
            &manifest_json("big-mem", "structure"),
            "[]",
            CheckBehavior::ReturnStatic,
            false,
            1,
            1025,
            None,
        );
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("实例化失败"), "{err}");
    }

    /// 超大初始表超过 StoreLimits.table_elements → 实例化失败，不分配巨量内存。
    #[test]
    fn 超大初始表_实例化拒绝() {
        let wasm = wasm_module_with_shape(
            &manifest_json("big-table", "structure"),
            "[]",
            CheckBehavior::ReturnStatic,
            false,
            1,
            1,
            Some(1_000_000),
        );
        let err = WasmPlugin::from_bytes(&wasm).unwrap_err().to_string();
        assert!(err.contains("实例化失败"), "{err}");
    }

    /// 直接调用 `PluginManifest::validate`：省略 categories 等价于 [category]。
    #[test]
    fn manifest直接校验_省略categories合法() {
        let manifest: PluginManifest = serde_json::from_str(
            r#"{"abi":1,"id":"direct","name":"直接校验","category":"history","plan":[]}"#,
        )
        .unwrap();
        assert!(manifest.validate().is_ok());
        assert_eq!(manifest.effective_categories(), vec![Category::History]);
    }

    /// manifest 校验：pattern 首尾空白 / 不同 file_contents 数量超限 / 控制字符均拒绝。
    #[test]
    fn manifest校验_拒绝空白pattern与超限切片与控制字符() {
        let base = |plan: Vec<DataSlice>, name: &str| PluginManifest {
            abi: PLUGIN_ABI_VERSION,
            id: "probe".into(),
            name: name.into(),
            version: String::new(),
            description: String::new(),
            category: Category::Structure,
            categories: Vec::new(),
            plan,
        };
        // 前导 / 尾随空白 pattern 不会匹配任何文件 → 拒绝
        let mut m = base(Vec::new(), "ok");
        m.plan
            .push(serde_json::from_str(r#"{"file_contents":{"pattern":" *.rs "}}"#).unwrap());
        let err = m.validate().unwrap_err().to_string();
        assert!(err.contains("首尾空白"), "{err}");

        // 超过 4 个不同 pattern → 拒绝
        let mut m = base(Vec::new(), "ok");
        for i in 0..=MAX_FILE_CONTENTS_PATTERNS {
            m.plan.push(DataSlice::FileContents {
                pattern: format!("*.{i}"),
            });
        }
        let err = m.validate().unwrap_err().to_string();
        assert!(err.contains("file_contents.pattern"), "{err}");

        // name / description 控制字符 → 拒绝
        let err = base(Vec::new(), "bad\u{1b}[31m")
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("控制字符"), "{err}");
        let mut m = base(Vec::new(), "ok");
        m.description = "line1\u{7}bad".into();
        assert!(m.validate().is_err());
        m.description = "多行\n说明\t可用".into();
        assert!(m.validate().is_ok(), "description 应允许换行与制表符");
    }

    /// 输入 JSON 的 `slices[].data` 必须是文档约定的 snake_case 键名。
    #[test]
    fn 输入json_slices_data键名与文档一致() {
        let meta = r#"{"abi":1,"id":"shape","name":"形状","category":"structure","plan":["full_history",{"file_contents":{"pattern":"all"}}]}"#;
        let plugin = load(meta, "[]");
        let snap = snapshot();
        let config = ScanConfig::default();
        let mut ctx = ScanContext::base(&snap, &config);
        ctx.insert_slice(DataSlice::FullHistory, SliceData::FullHistory(Vec::new()));
        let file_slice = DataSlice::file_contents("all").unwrap();
        ctx.insert_slice(
            file_slice,
            SliceData::FileContents(vec![crate::model::slice_meta::FileContent {
                path: "src/main.rs".into(),
                size: 2,
                content: Some(std::sync::Arc::from("hi")),
            }]),
        );
        let input = plugin.build_input(&ctx).unwrap();
        let json = serde_json::to_value(&input).unwrap();
        assert_eq!(json["slices"][0]["slice"], "full_history");
        assert!(json["slices"][0]["data"]["full_history"].is_array());
        assert_eq!(
            json["slices"][1]["slice"]["file_contents"]["pattern"],
            "all"
        );
        assert_eq!(
            json["slices"][1]["data"]["file_contents"][0]["content"],
            "hi"
        );
        assert!(
            json["slices"][0]["data"].get("FullHistory").is_none(),
            "不得再出现 PascalCase 键名"
        );
    }

    /// 插件输出的控制字符与保留 `host.` 前缀 id 在解析期被拒绝。
    #[test]
    fn 输出校验_拒绝控制字符与保留前缀() {
        let plugin = load(&manifest_json("output-check", "structure"), "[]");
        let snap = snapshot();
        let config = ScanConfig::default();
        let ctx = ScanContext::base(&snap, &config);

        let manifest = plugin.manifest();
        let control = r#"[{"id":"x","severity":"info","category":"structure","title":"a\u001b[31mb","evidence":"e","suggestion":"s"}]"#;
        let err = parse_findings(control, manifest, 1000)
            .unwrap_err()
            .to_string();
        assert!(err.contains("控制字符"), "{err}");

        let reserved = r#"[{"id":"host.error","severity":"info","category":"structure","title":"t","evidence":"e","suggestion":"s"}]"#;
        let err = parse_findings(reserved, manifest, 1000)
            .unwrap_err()
            .to_string();
        assert!(err.contains("保留前缀"), "{err}");

        // 多行 evidence 合法
        let multiline = r#"[{"id":"ok","severity":"info","category":"structure","title":"t","evidence":"l1\nl2","suggestion":"s"}]"#;
        assert_eq!(parse_findings(multiline, manifest, 1000).unwrap().len(), 1);
        let _ = ctx;
    }

    /// 空 categories 显式数组在 read_manifest 中归一化为 [category]。
    #[test]
    fn 显式空categories_归一化为单维度() {
        let meta = r#"{"abi":1,"id":"empty-cats","name":"空类","category":"deps","categories":[]}"#;
        let wasm = wasm_module(meta, "[]", CheckBehavior::ReturnStatic, false);
        let plugin = WasmPlugin::from_bytes(&wasm).unwrap();
        assert_eq!(plugin.manifest().categories, vec![Category::Deps]);
    }
}
