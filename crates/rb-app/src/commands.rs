//! IPC 命令层：桥接前端与 rb-core。
//!
//! start_scan 异步包装同步 engine::scan，完成后 emit scan-done
//! （取消的扫描推送 cancelled=true 的部分报告，同样经 scan-done）；
//! 失败 emit scan-error；三类扫描事件均携带后端代际号供前端过滤旧轮迟到事件。
//!
//! 本模块不含业务逻辑：阈值换算、规则校验、漏洞库校验等口径都在 rb-core
//! 或纯函数中（便于单测），命令层只做「取参数 → 调内核 → 回结果」。

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tauri::{Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::dto::{
    CustomRuleDto, IgnoreCheckDto, PluginInfoDto, RepoSnapshotDto, ScaleEstimateDto, ScanReportDto,
    VulnIndexInfoDto,
};
use crate::error::map_error;
use crate::state::ScanState;
use rb_core::model::slice_meta::FileMeta;
use rb_core::model::vuln::VulnIndex;
use rb_core::plugin::{PluginChecker, WasmPlugin};
use rb_core::rules::{self, CustomRule};

/// 扫描历史文件名（存放于应用数据目录）。
const HISTORY_FILE_NAME: &str = "scan-history.json";

/// 离线漏洞库索引文件名（存放于应用数据目录；用户导入覆盖内置基线）。
const VULN_INDEX_FILE_NAME: &str = "vuln-index.jsonl";

/// 随安装包分发的内置基线索引文件名（bundle resources，只读、不联网）。
const BUILTIN_VULN_INDEX_FILE_NAME: &str = "vuln-index.jsonl.gz";

/// WASM 插件存放目录（应用数据目录下的子目录）。
const PLUGIN_DIR_NAME: &str = "plugins";

/// 插件启停偏好文件名（应用数据目录；仅记录启停，不删除插件文件）。
const PLUGIN_PREFS_FILE_NAME: &str = "plugin-preferences.json";

/// 单个插件文件的体积上限：WASM 检查器应远小于此值；超限直接拒绝，
/// 避免把超大模块读入内存后再交给 wasmparser 编译。
const MAX_PLUGIN_BYTES: u64 = 32 * 1024 * 1024;

/// 忽略规则文件名（位于**被检查仓库**根目录，与 rb-core 同源定义）。
const IGNORE_FILE_NAME: &str = rb_core::ignore::IGNORE_FILE_NAME;

/// 忽略规则试算的样本上限（超出只回传前 N 个，并以 `truncated` 如实标注）。
pub const IGNORE_SAMPLE_LIMIT: usize = 20;

/// 当前 Unix 秒（系统调用失败时回退 0——仅用于时间窗换算）。
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// 打开系统目录选择对话框，返回选中路径（用户取消返回 None）。
#[tauri::command]
pub async fn select_directory(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog().file().pick_folder(move |path| {
        let _ = tx.send(path);
    });
    let result = rx.await.map_err(|e| e.to_string())?;
    Ok(result.and_then(|p| p.as_path().map(|p| p.to_string_lossy().to_string())))
}

/// 批量选择仓库目录（多选）：返回所选目录；用户取消返回空列表。
///
/// 这里只负责选目录，**不预先校验**每个目录是否为 git 仓库——批量队列由前端
/// 逐条串行扫描，单条失败只在队列里标红，不影响其余仓库（批量场景下「一个坏
/// 目录中断整批」是不可接受的）。
#[tauri::command]
pub async fn select_directories(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog().file().pick_folders(move |paths| {
        let _ = tx.send(paths);
    });
    let result = rx.await.map_err(|e| e.to_string())?;
    Ok(result
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.as_path().map(|p| p.to_string_lossy().to_string()))
        .collect())
}

/// 获取仓库快照信息（提交数/分支数/文件数等）。
///
/// 异步命令：快照需全量遍历提交与文件树，大仓库耗时明显，
/// 放入 spawn_blocking 执行，避免同步命令阻塞主线程冻结 UI。
#[tauri::command]
pub async fn repo_info(path: String) -> Result<RepoSnapshotDto, String> {
    let path_buf = PathBuf::from(&path);
    let snap = tauri::async_runtime::spawn_blocking(move || {
        let repo = rb_core::git::GitRepo::open(&path_buf).map_err(map_error)?;
        repo.snapshot().map_err(map_error)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(RepoSnapshotDto::from(snap))
}

/// 将引擎阶段事件映射为前端进度事件 payload。
///
/// `stage` 传递原始阶段标识（snapshot/workdir/history/check/done），
/// 由前端按当前 locale 翻译；`check` 阶段携带 `checkerId`（进入时）与
/// `findingCount`（完成时）；字段与前端 `ProgressEvent` 类型
/// 一一对应（camelCase：stage/checkerId/done/total/percent）。
/// 附带后端代际号 `generation`，供前端丢弃被新扫描取代的旧轮迟到事件。
fn progress_payload(p: rb_core::engine::scan::ScanProgress, generation: u64) -> serde_json::Value {
    let percent = estimate_percent(p.stage, p.done, p.total);
    serde_json::json!({
        "generation": generation,
        "stage": p.stage,
        "checkerId": p.checker_id,
        "done": p.done,
        "total": p.total,
        "percent": percent,
        "findingCount": p.finding_count,
    })
}

/// 按阶段将 (done, total) 映射为 0-100 的估算百分比。
///
/// 分段：初始化 0-5 → 工作区采集 5-10 → 历史采集 10-90（按提交比例线性）→
/// 检查 90-99 → 完成 100。
fn estimate_percent(stage: &str, done: usize, total: usize) -> u8 {
    match stage {
        "snapshot" => 5,
        "workdir" => 10,
        "history" => {
            if total == 0 {
                10
            } else {
                let ratio = (done as f64 / total as f64).min(1.0);
                (10.0 + 80.0 * ratio).round() as u8
            }
        }
        "check" => {
            if total == 0 {
                90
            } else {
                (90.0 + 9.0 * (done as f64 / total as f64)).round() as u8
            }
        }
        _ => 100,
    }
}

/// 扫描来源：本地路径，或远程 URL（浅克隆到临时目录后扫描）。
pub enum ScanSource {
    /// 本地磁盘上的仓库路径。
    Local(PathBuf),
    /// 远程仓库 URL 与浅克隆深度。
    Remote { url: String, depth: i32 },
}

/// 启动扫描：异步包装同步 scan（spawn_blocking 避免占死 tokio worker），
/// 完成后 emit scan-done；失败 emit scan-error（含取消因失败中止的路径）。
/// `config` 为 `None` 时使用默认配置（大文件阈值 1 MiB、启用 big-files）。
#[tauri::command]
pub async fn start_scan(
    app: tauri::AppHandle,
    state: State<'_, ScanState>,
    path: String,
    config: Option<crate::dto::ScanConfigDto>,
) -> Result<u64, String> {
    let path_buf = PathBuf::from(&path);
    rb_core::git::GitRepo::open(&path_buf).map_err(map_error)?;
    launch_scan(app, state, ScanSource::Local(path_buf), config).await
}

/// 远程仓库体检：URL 浅克隆到临时目录 → 完整扫描 → 临时目录自动清理。
///
/// 报告内的 `repo_path` 以 URL 为准——临时目录是实现细节，不应出现在
/// 报告页与扫描历史中。
#[tauri::command]
pub async fn start_remote_scan(
    app: tauri::AppHandle,
    state: State<'_, ScanState>,
    url: String,
    depth: Option<i32>,
    config: Option<crate::dto::ScanConfigDto>,
) -> Result<u64, String> {
    let url = url.trim().to_owned();
    if url.is_empty() {
        return Err("仓库 URL 不能为空".to_owned());
    }
    launch_scan(
        app,
        state,
        ScanSource::Remote {
            url,
            depth: depth.unwrap_or(1),
        },
        config,
    )
    .await
}

/// 本地与远程扫描共用的启动流程：规则校验 → CAS 领取扫描权 →
/// spawn_blocking 内解析来源（远程先浅克隆）→ 引擎扫描 → 事件推送。
async fn launch_scan(
    app: tauri::AppHandle,
    state: State<'_, ScanState>,
    source: ScanSource,
    config: Option<crate::dto::ScanConfigDto>,
) -> Result<u64, String> {
    let cfg = config.unwrap_or_default();
    // 自定义规则：先整体校验编译再启动扫描。GUI 侧已做同样校验，这里是兜底；
    // 规则是用户显式配置，非法就快速失败，绝不静默降级成「规则已生效」的假象。
    let compiled_rules: Vec<rules::CompiledRule> = if cfg.custom_rules.is_empty() {
        Vec::new()
    } else {
        let rules: Vec<CustomRule> = cfg.custom_rules.iter().cloned().map(Into::into).collect();
        rules::compile_rules(&rules).map_err(|e| e.to_string())?
    };

    // 插件与内置检查器在启动扫描前一次性装配：任何插件无法加载（文件损坏 /
    // 元数据非法 / id 冲突）都快速失败，而不是让用户以为它已参与体检。
    // 装配会编译 / 校验 WASM 模块，放入 spawn_blocking 避免占死 tokio worker。
    let plugin_dir = plugins_dir(&app)?;
    let prefs_path = plugin_prefs_path(&plugin_dir);
    let disabled = load_disabled_plugins(&prefs_path);
    let cfg_for_registry = cfg.clone();
    let registry = tauri::async_runtime::spawn_blocking(move || {
        build_registry(&plugin_dir, &cfg_for_registry, compiled_rules, &disabled)
    })
    .await
    .map_err(|e| e.to_string())??;

    // 领取扫描权：拿到本代代际号与专属取消标志，拒绝并发扫描。
    // 代际号回传给前端，后续取消必须带上它，避免旧代取消误伤下一轮。
    let (generation, cancel_flag) = state.begin_scan()?;

    let app_handle = app.clone();
    let cancel_flag_arc = Arc::clone(&cancel_flag);
    // 受限扫描的范围说明随报告一起推送，前端与导出据此如实标注。
    let scope_note = scope_note_of(&cfg);

    tauri::async_runtime::spawn(async move {
        let app_for_blocking = app_handle.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            // 进度事件由引擎阶段回调统一驱动（快照 → 工作区采集 →
            // 历史采集批次级细粒度进度 → 检查器逐个完成 → 完成）。
            let app_for_progress = app_for_blocking.clone();
            let progress_cb = move |p: rb_core::engine::scan::ScanProgress| {
                let _ = app_for_progress.emit("scan-progress", progress_payload(p, generation));
            };
            let mut core_config = cfg.to_core_config(now_secs());
            // 漏洞库在壳层载入（rb-core 不做文件 I/O）；缺失/损坏时静默降级为
            // 「不做漏洞匹配」，不因可选增强失败而中断扫描。
            core_config.vuln_index = load_vuln_index(&app);
            match &source {
                ScanSource::Local(path_buf) => rb_core::engine::scan::scan_with_progress(
                    path_buf,
                    &registry,
                    Some(cancel_flag_arc.as_ref()),
                    Some(&progress_cb as &dyn Fn(rb_core::engine::scan::ScanProgress)),
                    &core_config,
                ),
                ScanSource::Remote { url, depth } => {
                    // 远程来源：临时目录 RAII 保证扫描结束（含出错路径）后
                    // 清理克隆产物；报告内 repo_path 覆写为 URL——临时目录
                    // 是实现细节，不应出现在报告页与扫描历史里。
                    let tmp = tempfile::tempdir().map_err(rb_core::RbError::Io)?;
                    eprintln!("浅克隆 {url} (depth={depth}) …");
                    // 克隆同样响应取消：切换仓库 / 取消批量时不必等网络传输自然结束。
                    rb_core::git::clone_shallow_with_cancel(
                        url,
                        tmp.path(),
                        *depth,
                        Some(cancel_flag_arc.as_ref()),
                    )?;
                    let mut report = rb_core::engine::scan::scan_with_progress(
                        tmp.path(),
                        &registry,
                        Some(cancel_flag_arc.as_ref()),
                        Some(&progress_cb as &dyn Fn(rb_core::engine::scan::ScanProgress)),
                        &core_config,
                    )?;
                    report.repo_path = url.clone();
                    Ok(report)
                }
            }
        })
        .await;

        let state = app_handle.state::<ScanState>();
        // 收尾与取消同属本代：finish_scan 只在代际匹配时清理，并把本轮的
        // 取消结论读出来，不污染可能已经开始的新一轮。
        let was_cancelled = state.finish_scan(generation);

        match result {
            Ok(Ok(report)) => {
                // 取消时引擎返回的是已采集的部分报告：置 cancelled 标记后
                // 仍经 scan-done 推送，前端照常渲染「部分结果」报告页。
                let mut dto = ScanReportDto::from(report);
                if was_cancelled {
                    dto.cancelled = true;
                }
                dto.scope_note = scope_note;
                // 事件统一携带后端代际号，前端据此过滤被新扫描取代的旧轮迟到事件。
                let _ = app_handle.emit(
                    "scan-done",
                    serde_json::json!({ "generation": generation, "report": dto }),
                );
            }
            Ok(Err(e)) => {
                let _ = app_handle.emit(
                    "scan-error",
                    serde_json::json!({ "generation": generation, "error": map_error(e) }),
                );
            }
            Err(e) => {
                let _ = app_handle.emit(
                    "scan-error",
                    serde_json::json!({ "generation": generation, "error": e.to_string() }),
                );
            }
        }
    });
    Ok(generation)
}

/// 装配本次扫描的检查器注册表。
///
/// 内置检查器按前端启用列表注册（空列表 = 全部启用）；自定义规则由
/// 「是否有规则」驱动；WASM 插件只要存在于插件目录且未被用户停用就参与——
/// 启用中的插件无法加载时直接返回错误，扫描不会带着「看起来启用了、实际没跑」
/// 的状态开始；停用的插件不加载、不校验、不注册，也不计入维度覆盖度。
fn build_registry(
    plugins_dir: &Path,
    cfg: &crate::dto::ScanConfigDto,
    compiled_rules: Vec<rules::CompiledRule>,
    disabled_plugins: &BTreeSet<String>,
) -> Result<rb_core::checker::CheckerRegistry, String> {
    use rb_core::checker::{
        BigFilesChecker, CheckerRegistry, CommitHabitsChecker, ConflictMarkersChecker,
        CustomRulesChecker, DepsHealthChecker, SecretsChecker, ZombieBranchesChecker,
    };

    let mut registry = CheckerRegistry::new();
    let enable_all = cfg.enabled_checkers.is_empty();
    let enabled = |id: &str| enable_all || cfg.enabled_checkers.iter().any(|e| e == id);

    if enabled("big-files") {
        registry
            .register(Box::new(BigFilesChecker))
            .map_err(|e| e.to_string())?;
    }
    if enabled("secrets") {
        registry
            .register(Box::new(SecretsChecker))
            .map_err(|e| e.to_string())?;
    }
    if enabled("conflict-markers") {
        registry
            .register(Box::new(ConflictMarkersChecker))
            .map_err(|e| e.to_string())?;
    }
    if enabled("zombie-branches") {
        registry
            .register(Box::new(ZombieBranchesChecker))
            .map_err(|e| e.to_string())?;
    }
    if enabled("commit-habits") {
        registry
            .register(Box::new(CommitHabitsChecker))
            .map_err(|e| e.to_string())?;
    }
    if enabled("deps-health") {
        registry
            .register(Box::new(DepsHealthChecker))
            .map_err(|e| e.to_string())?;
    }
    // 无规则不注册：否则会把「没有任何规则的维度」错误标记为已覆盖（假满分）。
    if !compiled_rules.is_empty() {
        registry
            .register(Box::new(CustomRulesChecker::from_compiled(compiled_rules)))
            .map_err(|e| e.to_string())?;
    }

    // WASM 插件：启用中的插件任何加载失败都快速失败；停用的跳过加载与校验。
    for file in plugin_files(plugins_dir)? {
        if disabled_plugins.contains(&plugin_label(&file)) {
            continue;
        }
        let plugin = load_plugin_file(&file)?;
        registry
            .register(Box::new(PluginChecker::new(plugin)))
            .map_err(|e| format!("注册插件 {} 失败: {e}", plugin_label(&file)))?;
    }

    Ok(registry)
}

/// 插件目录（应用数据目录下 `plugins/`）；不存在时创建。
fn plugins_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法定位应用数据目录: {e}"))?
        .join(PLUGIN_DIR_NAME);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建插件目录失败: {e}"))?;
    Ok(dir)
}

/// 插件偏好文件路径：与 `plugins/` 同级的应用数据目录文件。
fn plugin_prefs_path(plugin_dir: &Path) -> PathBuf {
    plugin_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(PLUGIN_PREFS_FILE_NAME)
}

/// 读取停用插件集合（文件缺失返回空集合；损坏时告警并按全部启用处理，不阻断扫描）。
fn load_disabled_plugins(prefs_path: &Path) -> BTreeSet<String> {
    let text = match std::fs::read_to_string(prefs_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeSet::new(),
        Err(e) => {
            eprintln!("警告: 读取插件偏好失败，按全部启用处理: {e}");
            return BTreeSet::new();
        }
    };
    match serde_json::from_str::<PluginPreferences>(&text) {
        Ok(prefs) => prefs
            .disabled
            .into_iter()
            .filter(|name| valid_plugin_file_name(name))
            .collect(),
        Err(e) => {
            eprintln!("警告: 解析插件偏好失败，按全部启用处理: {e}");
            BTreeSet::new()
        }
    }
}

/// 原子写入停用插件偏好（同目录唯一临时文件 + rename）。
fn save_disabled_plugins(prefs_path: &Path, disabled: &BTreeSet<String>) -> Result<(), String> {
    use std::io::Write;
    let prefs = PluginPreferences {
        disabled: disabled.clone(),
    };
    let json =
        serde_json::to_string_pretty(&prefs).map_err(|e| format!("序列化插件偏好失败: {e}"))?;
    let dir = prefs_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("创建应用数据目录失败: {e}"))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".plugin-prefs-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| format!("写入插件偏好失败: {e}"))?;
    tmp.write_all(json.as_bytes())
        .map_err(|e| format!("写入插件偏好失败: {e}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("写入插件偏好失败: {e}"))?;
    match tmp.persist(prefs_path) {
        Ok(_) => Ok(()),
        Err(persist_err) => {
            // Windows 不允许 rename 覆盖已存在文件：显式替换后重试。
            if prefs_path.exists() {
                std::fs::remove_file(prefs_path).map_err(|e| format!("替换插件偏好失败: {e}"))?;
                persist_err
                    .file
                    .persist(prefs_path)
                    .map(|_| ())
                    .map_err(|e| format!("保存插件偏好失败: {}", e.error))
            } else {
                Err(format!("保存插件偏好失败: {}", persist_err.error))
            }
        }
    }
}

/// 插件偏好文件结构（仅记录停用文件名；启用即从集合移除）。
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct PluginPreferences {
    #[serde(default)]
    disabled: BTreeSet<String>,
}

/// 设置单个插件启用 / 停用（同步、可单测）：校验文件名 → 确认插件存在 → 更新偏好。
fn set_plugin_enabled_in(
    plugins_dir: &Path,
    prefs_path: &Path,
    file_name: &str,
    enabled: bool,
) -> Result<(), String> {
    if !valid_plugin_file_name(file_name) {
        return Err("非法的插件文件名".to_owned());
    }
    let exists = plugin_files(plugins_dir)?
        .iter()
        .any(|path| plugin_label(path) == file_name);
    if !exists {
        return Err(format!("插件 {file_name} 不存在"));
    }
    let mut disabled = load_disabled_plugins(prefs_path);
    if enabled {
        disabled.remove(file_name);
    } else {
        disabled.insert(file_name.to_owned());
    }
    save_disabled_plugins(prefs_path, &disabled)
}

/// 插件展示用标签：只保留文件名，错误消息不回显本机绝对路径。
fn plugin_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("插件文件")
        .to_owned()
}

/// 列出插件目录内的 `.wasm` 普通文件（按文件名排序，保证展示与注册顺序稳定）。
///
/// 与 `remove_plugin` 白名单同口径：隐藏文件（`.` 开头）不列出，因此列表里
/// 的每一项都可移除；符号链接既不跟随也不列出，避免把目录外文件当插件加载。
fn plugin_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("读取插件目录失败: {e}")),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取插件目录失败: {e}"))?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if Path::new(name).extension().and_then(|s| s.to_str()) != Some("wasm") {
            continue;
        }
        // entry.file_type() 不跟随符号链接：只接受普通文件。
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// 读取并校验单个插件文件（体积上限在读入前判定，路径只以文件名回显）。
fn load_plugin_file(path: &Path) -> Result<WasmPlugin, String> {
    let label = plugin_label(path);
    let meta =
        std::fs::symlink_metadata(path).map_err(|e| format!("读取插件 {label} 失败: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("插件 {label} 不是普通文件"));
    }
    if meta.len() > MAX_PLUGIN_BYTES {
        return Err(format!(
            "插件 {label} 体积 {} 字节，超过上限 {MAX_PLUGIN_BYTES} 字节",
            meta.len()
        ));
    }
    // 有限读取（metadata 与读取之间文件可能增长）：最多读上限 + 1 字节判定超限。
    let file = std::fs::File::open(path).map_err(|e| format!("读取插件 {label} 失败: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_PLUGIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取插件 {label} 失败: {e}"))?;
    if bytes.len() as u64 > MAX_PLUGIN_BYTES {
        return Err(format!("插件 {label} 体积超过上限 {MAX_PLUGIN_BYTES} 字节"));
    }
    WasmPlugin::from_bytes(&bytes).map_err(|e| match e {
        rb_core::RbError::Plugin(msg) => format!("插件 {label}: {msg}"),
        other => map_error(other),
    })
}

/// 构造插件展示信息：加载失败同样返回条目，由设置页显示原因。
fn plugin_info(path: &Path, enabled: bool) -> PluginInfoDto {
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .to_owned();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .to_owned();
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    match load_plugin_file(path) {
        Ok(plugin) => {
            let manifest = plugin.manifest();
            PluginInfoDto {
                id: manifest.id.clone(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                description: manifest.description.clone(),
                categories: manifest.effective_categories(),
                file_name,
                bytes,
                error: None,
                enabled,
            }
        }
        Err(error) => PluginInfoDto {
            id: stem.clone(),
            name: stem,
            version: String::new(),
            description: String::new(),
            categories: Vec::new(),
            file_name,
            bytes,
            error: Some(error),
            enabled,
        },
    }
}

/// 列出已导入的检查器插件（含加载失败的文件与原因）。
#[tauri::command]
pub async fn list_plugins(app: tauri::AppHandle) -> Result<Vec<PluginInfoDto>, String> {
    let dir = plugins_dir(&app)?;
    let disabled = load_disabled_plugins(&plugin_prefs_path(&dir));
    // 逐个编译 / 校验 WASM 可能耗时，放到阻塞线程池避免卡住 tokio worker。
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<PluginInfoDto>, String> {
        let files = plugin_files(&dir)?;
        Ok(files
            .iter()
            .map(|path| {
                let enabled = !disabled.contains(&plugin_label(path));
                plugin_info(path, enabled)
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 导入插件：文件对话框选 `.wasm` → 校验 ABI / 元数据 → 原子写入插件目录。
///
/// 文件名统一规范为 `<插件 id>.wasm`：同一 id 重复导入即覆盖，避免目录里
/// 出现多份同 id 插件导致注册冲突。用户取消返回 `None`。
#[tauri::command]
pub async fn import_plugin(app: tauri::AppHandle) -> Result<Option<PluginInfoDto>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("WASM", &["wasm"])
        .pick_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    let Some(path) = result else {
        return Ok(None); // 用户取消
    };
    let source = path
        .as_path()
        .ok_or_else(|| "无效的插件文件路径".to_owned())?
        .to_path_buf();

    let dir = plugins_dir(&app)?;
    // 读取 + 编译校验 + 原子写盘都在阻塞线程池执行，不占死 tokio worker。
    tauri::async_runtime::spawn_blocking(move || import_plugin_file(&source, &dir))
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
}

/// 导入一个插件文件到插件目录（同步、可单测；对话框与异步调度在命令层）。
fn import_plugin_file(source: &Path, dir: &Path) -> Result<PluginInfoDto, String> {
    let meta = std::fs::metadata(source).map_err(|e| format!("读取插件文件失败: {e}"))?;
    if meta.len() > MAX_PLUGIN_BYTES {
        return Err(format!(
            "插件体积 {} 字节，超过上限 {MAX_PLUGIN_BYTES} 字节",
            meta.len()
        ));
    }
    // 有限读取：不信任 metadata 与读取之间文件未变化，最多读上限 + 1 字节。
    let file = std::fs::File::open(source).map_err(|e| format!("读取插件文件失败: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_PLUGIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取插件文件失败: {e}"))?;
    if bytes.len() as u64 > MAX_PLUGIN_BYTES {
        return Err(format!("插件体积超过上限 {MAX_PLUGIN_BYTES} 字节"));
    }
    let plugin = WasmPlugin::from_bytes(&bytes).map_err(|e| e.to_string())?;
    let id = plugin.manifest().id.clone();
    let target = dir.join(format!("{id}.wasm"));
    write_plugin_atomic(dir, &target, &bytes)?;
    let disabled = load_disabled_plugins(&plugin_prefs_path(dir));
    let enabled = !disabled.contains(&format!("{id}.wasm"));
    Ok(plugin_info(&target, enabled))
}

/// 原子写入插件文件：目录内唯一临时文件 + rename，避免半截 WASM 落盘，
/// 也避免固定临时文件名在并发导入时互相覆盖。
fn write_plugin_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut tmp = tempfile::Builder::new()
        .prefix(".plugin-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| format!("写入插件失败: {e}"))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("写入插件失败: {e}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("写入插件失败: {e}"))?;
    match tmp.persist(target) {
        Ok(_) => Ok(()),
        Err(persist_err) => {
            // Windows 不允许 rename 覆盖已存在文件：显式替换后重试。
            if target.exists() {
                std::fs::remove_file(target).map_err(|e| format!("替换旧插件失败: {e}"))?;
                persist_err
                    .file
                    .persist(target)
                    .map(|_| ())
                    .map_err(|e| format!("保存插件失败: {}", e.error))
            } else {
                Err(format!("保存插件失败: {}", persist_err.error))
            }
        }
    }
}

/// 移除已导入的插件（按插件目录内的文件名定位），并清理其启停偏好。
#[tauri::command]
pub async fn remove_plugin(app: tauri::AppHandle, file_name: String) -> Result<(), String> {
    if !valid_plugin_file_name(&file_name) {
        return Err("非法的插件文件名".to_owned());
    }
    let dir = plugins_dir(&app)?;
    let prefs_path = plugin_prefs_path(&dir);
    remove_plugin_in(&dir, &prefs_path, &file_name)
}

/// 移除插件文件并清理偏好（同步、可单测）。
fn remove_plugin_in(plugins_dir: &Path, prefs_path: &Path, file_name: &str) -> Result<(), String> {
    let target = plugins_dir.join(file_name);
    match std::fs::remove_file(&target) {
        Ok(()) => {
            let mut disabled = load_disabled_plugins(prefs_path);
            if disabled.remove(file_name) {
                save_disabled_plugins(prefs_path, &disabled)?;
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("插件 {file_name} 不存在"))
        }
        Err(e) => Err(format!("移除插件失败: {e}")),
    }
}

/// 启用 / 停用单个插件（本机偏好，不删除插件文件）。
#[tauri::command]
pub async fn set_plugin_enabled(
    app: tauri::AppHandle,
    file_name: String,
    enabled: bool,
) -> Result<(), String> {
    if !valid_plugin_file_name(&file_name) {
        return Err("非法的插件文件名".to_owned());
    }
    let dir = plugins_dir(&app)?;
    let prefs_path = plugin_prefs_path(&dir);
    tauri::async_runtime::spawn_blocking(move || {
        set_plugin_enabled_in(&dir, &prefs_path, &file_name, enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 插件文件名校验：只接受单个路径段 + `.wasm` 扩展名。
///
/// 前端回传的是列表里的文件名，这里仍按不可信输入处理，拒绝 `../x.wasm`、
/// 绝对路径、隐藏文件等穿越 / 误删形态。
fn valid_plugin_file_name(file_name: &str) -> bool {
    let path = Path::new(file_name);
    path.components().count() == 1
        && path.extension().and_then(|s| s.to_str()) == Some("wasm")
        && !file_name.starts_with('.')
}

/// 应用数据目录下的用户导入索引路径（若可定位）。
fn user_vuln_index_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join(VULN_INDEX_FILE_NAME))
}

/// 随包内置基线索引候选路径（同时兼容资源映射到根与保留 `resources/` 子目录两种布局）。
fn builtin_vuln_index_candidates(app: &tauri::AppHandle) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        paths.push(resource_dir.join(BUILTIN_VULN_INDEX_FILE_NAME));
        paths.push(
            resource_dir
                .join("resources")
                .join(BUILTIN_VULN_INDEX_FILE_NAME),
        );
    }
    paths
}

/// 读取并解析单个索引文件（支持明文 JSONL 与 gzip）。
fn load_vuln_index_file(path: &Path) -> Result<VulnIndex, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取失败: {e}"))?;
    rb_core::vuln::load_index_bytes(&bytes).map_err(|e| e.to_string())
}

/// 按优先级载入漏洞库：用户导入（应用数据目录）> 内置基线（bundle resources）。
///
/// 缺失 / 损坏一律告警并退回仅结构检查（可选增强不应让扫描失败）；
/// 用户导入损坏时继续尝试内置基线。纯路径集合参数便于单测。
fn load_vuln_index_from_paths(
    user_path: Option<&Path>,
    builtin_paths: &[PathBuf],
) -> Option<Arc<VulnIndex>> {
    let mut found_any = false;
    if let Some(path) = user_path {
        if path.is_file() {
            found_any = true;
            match load_vuln_index_file(path) {
                Ok(index) => {
                    eprintln!("已载入漏洞库（用户导入）: {} 条公告", index.len());
                    return Some(Arc::new(index));
                }
                Err(e) => {
                    eprintln!("警告: 用户导入的漏洞库不可用，尝试内置基线: {e}");
                }
            }
        }
    }
    for path in builtin_paths {
        if !path.is_file() {
            continue;
        }
        found_any = true;
        match load_vuln_index_file(path) {
            Ok(index) => {
                eprintln!("已载入漏洞库（内置基线）: {} 条公告", index.len());
                return Some(Arc::new(index));
            }
            Err(e) => {
                eprintln!("警告: 内置漏洞库基线不可用，跳过漏洞匹配: {e}");
            }
        }
    }
    if !found_any {
        eprintln!("警告: 未找到漏洞库索引（内置基线缺失），依赖维度仅做结构检查");
    }
    None
}

/// 载入离线漏洞库索引（用户导入覆盖 > 随包内置基线）。
///
/// 缺失 / 损坏 / 读取失败一律返回 `None`：漏洞检测是**可选增强**，
/// 不应让扫描失败——未接入时依赖维度照常做结构检查。
pub(crate) fn load_vuln_index(app: &tauri::AppHandle) -> Option<std::sync::Arc<VulnIndex>> {
    let user = user_vuln_index_path(app);
    let builtin = builtin_vuln_index_candidates(app);
    load_vuln_index_from_paths(user.as_deref(), &builtin)
}

/// 校验漏洞库索引字节（支持 gzip / 明文）并返回 `(条目数, 解码后的 JSONL 文本)`。
///
/// 导入前**先验后写**：空库（无任何有效条目）一律拒绝落盘，避免空索引覆盖
/// 既有可用库（那样依赖维度会从「能查漏洞」静默退化为「不查」）；个别坏行
/// 跳过（与 `load_index` 宽容语义一致，好行保留即部分可用）。
/// 单独抽函数以便单测——对话框部分依赖运行时，无法在测试中驱动。
fn validate_vuln_index(bytes: &[u8]) -> std::result::Result<(usize, String), String> {
    let text =
        rb_core::vuln::decode_index_bytes(bytes).map_err(|e| format!("漏洞库索引解析失败: {e}"))?;
    let index = rb_core::vuln::load_index(&text).map_err(|e| format!("漏洞库索引解析失败: {e}"))?;
    let count = index.len();
    if count == 0 {
        return Err("漏洞库索引为空（0 条公告），未写入".to_owned());
    }
    Ok((count, text))
}

/// 原子写入用户导入的漏洞库文本（同目录唯一临时文件 + rename）。
fn write_vuln_index_atomic(dir: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let target = dir.join(VULN_INDEX_FILE_NAME);
    let mut tmp = tempfile::Builder::new()
        .prefix(".vuln-index-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| format!("写入漏洞库失败: {e}"))?;
    tmp.write_all(text.as_bytes())
        .map_err(|e| format!("写入漏洞库失败: {e}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("写入漏洞库失败: {e}"))?;
    match tmp.persist(&target) {
        Ok(_) => Ok(()),
        Err(persist_err) => {
            // Windows 不允许 rename 覆盖已存在文件：显式替换后重试。
            if target.exists() {
                std::fs::remove_file(&target).map_err(|e| format!("替换旧漏洞库失败: {e}"))?;
                persist_err
                    .file
                    .persist(&target)
                    .map(|_| ())
                    .map_err(|e| format!("保存漏洞库失败: {}", e.error))
            } else {
                Err(format!("保存漏洞库失败: {}", persist_err.error))
            }
        }
    }
}

/// 导入离线漏洞库索引：文件对话框选 JSONL / .jsonl.gz → 校验 → 原子写入应用数据目录。
///
/// **纯离线**：不做任何网络请求（与「默认零网络」定位一致）；压缩输入会先解压
/// 再验证，落盘统一存为明文 `vuln-index.jsonl`（下次扫描无需重复解压）。
/// 用户取消返回 `Ok(None)`，导入成功返回公告条数。
#[tauri::command]
pub async fn import_vuln_index(app: tauri::AppHandle) -> Result<Option<usize>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("JSONL / gzip", &["jsonl", "gz"])
        .pick_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    let Some(path) = result else {
        return Ok(None); // 用户取消
    };
    let file_path = path
        .as_path()
        .ok_or_else(|| "无效的索引文件路径".to_owned())?
        .to_path_buf();

    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法定位应用数据目录: {e}"))?;

    tauri::async_runtime::spawn_blocking(move || -> Result<usize, String> {
        let bytes = std::fs::read(&file_path).map_err(|e| format!("读取文件失败: {e}"))?;
        let (count, text) = validate_vuln_index(&bytes)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建应用数据目录失败: {e}"))?;
        write_vuln_index_atomic(&dir, &text)?;
        Ok(count)
    })
    .await
    .map_err(|e| e.to_string())?
    .map(Some)
}

/// 单个索引文件的状态信息（条目数近似统计，不整体反序列化）。
struct VulnIndexFileInfo {
    entries: usize,
    version: String,
    updated_at: Option<u64>,
    bytes: u64,
}

/// 公历某月的天数（含闰年规则）。
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// 把 `YYYY-MM-DD`（UTC）或 Unix 秒字符串解析为 Unix 时间戳。
fn parse_updated_timestamp(raw: &str) -> Option<u64> {
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    let mut parts = raw.split('-');
    let year_raw = parts.next()?;
    let month_raw = parts.next()?;
    let day_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    // 只接受严格的 YYYY-MM-DD，并校验真实日历日期（拒绝 2024-02-31 这类非法日期）。
    if year_raw.len() != 4
        || month_raw.len() != 2
        || day_raw.len() != 2
        || !year_raw.bytes().all(|b| b.is_ascii_digit())
        || !month_raw.bytes().all(|b| b.is_ascii_digit())
        || !day_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let year: i64 = year_raw.parse().ok()?;
    let month: u32 = month_raw.parse().ok()?;
    let day: u32 = day_raw.parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    u64::try_from(days).ok().map(|d| d * 86_400)
}

/// 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 算法）。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = ((month as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 检查单个索引文件：gzip 自动解压 + 统计非空非注释行 + 解析头部元数据。
fn inspect_vuln_index_file(path: &Path) -> Result<VulnIndexFileInfo, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取漏洞库失败: {e}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读取漏洞库失败: {e}"))?;
    let text = rb_core::vuln::decode_index_bytes(&bytes)
        .map_err(|e| format!("漏洞库索引解析失败: {e}"))?;
    let mut entries = 0usize;
    let mut has_valid_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        entries += 1;
        if !has_valid_entry && serde_json::from_str::<rb_core::model::vuln::Advisory>(line).is_ok()
        {
            has_valid_entry = true;
        }
    }
    if entries == 0 {
        return Err("漏洞库索引为空（0 条公告）".to_owned());
    }
    if !has_valid_entry {
        return Err("漏洞库索引解析失败: 无有效条目".to_owned());
    }
    let header = rb_core::vuln::parse_index_metadata(&text);
    let updated_at = header
        .updated
        .as_deref()
        .and_then(parse_updated_timestamp)
        .or_else(|| {
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
        });
    Ok(VulnIndexFileInfo {
        entries,
        version: header.version.unwrap_or_default(),
        updated_at,
        bytes: meta.len(),
    })
}

/// 查询索引状态（纯路径集合，便于单测）：用户导入 > 内置基线，均不可用返回 `None`。
///
/// 条目数按「非空非注释行」近似统计（不整体反序列化——状态展示不值得为此
/// 解析全库）；`load_index` 会跳过解析失败的行，故坏行存在时该数字略大于
/// 实际可用条数。真实可用性由扫描时的载入逻辑判断。
fn inspect_vuln_index_sources(
    user_path: Option<&Path>,
    builtin_paths: &[PathBuf],
) -> Option<VulnIndexInfoDto> {
    if let Some(path) = user_path {
        if path.is_file() {
            match inspect_vuln_index_file(path) {
                Ok(info) => {
                    return Some(VulnIndexInfoDto {
                        entries: info.entries,
                        updated_at: info.updated_at,
                        bytes: info.bytes,
                        source: "user".to_owned(),
                        version: info.version,
                    });
                }
                Err(e) => eprintln!("警告: 用户导入的漏洞库不可用，尝试内置基线: {e}"),
            }
        }
    }
    for path in builtin_paths {
        if !path.is_file() {
            continue;
        }
        match inspect_vuln_index_file(path) {
            Ok(info) => {
                return Some(VulnIndexInfoDto {
                    entries: info.entries,
                    updated_at: info.updated_at,
                    bytes: info.bytes,
                    source: "builtin".to_owned(),
                    version: info.version,
                });
            }
            Err(e) => eprintln!("警告: 内置漏洞库基线不可用（{}）: {e}", path.display()),
        }
    }
    None
}

/// 查询离线漏洞库状态：用户导入 > 内置基线；均不可用时返回 `None`。
#[tauri::command]
pub async fn vuln_index_info(app: tauri::AppHandle) -> Result<Option<VulnIndexInfoDto>, String> {
    let user = user_vuln_index_path(&app);
    let builtin = builtin_vuln_index_candidates(&app);
    tauri::async_runtime::spawn_blocking(move || {
        inspect_vuln_index_sources(user.as_deref(), &builtin)
    })
    .await
    .map_err(|e| e.to_string())
}

/// 读取仓库根的 `.repobalance-ignore`；文件不存在返回 `Ok(None)`（仓库尚未配置忽略规则）。
#[tauri::command]
pub async fn read_ignore_rules(path: String) -> Result<Option<String>, String> {
    let file = PathBuf::from(&path).join(IGNORE_FILE_NAME);
    match std::fs::read_to_string(&file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("读取 {IGNORE_FILE_NAME} 失败: {e}")),
    }
}

/// 保存忽略规则到仓库根（原子写）。
///
/// 注意这是**写被检查仓库**的唯一入口：忽略规则必须随仓库走（.gitignore 同理），
/// 否则换台机器、换个同事就失效了。内容不落盘校验——lint 提示在试算时已给出，
/// 用户有权保存带注释、带待定条目的中间态。
#[tauri::command]
pub async fn write_ignore_rules(path: String, content: String) -> Result<(), String> {
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err("目标仓库目录不存在或不可访问".to_owned());
    }
    rb_core::ignore::IgnoreRule::save_to(&dir, &content)
        .map_err(|e| format!("保存 {IGNORE_FILE_NAME} 失败: {e}"))
}

/// 内置默认忽略模式（只读展示：让用户知道哪些目录已被默认忽略、可用 `!` 否定）。
#[tauri::command]
pub async fn ignore_defaults() -> Result<Vec<String>, String> {
    Ok(rb_core::ignore::default_patterns()
        .iter()
        .map(|p| (*p).to_owned())
        .collect())
}

/// 忽略规则试算：**不落盘**，按「保存后的真实口径」统计影响面并做静态检查。
///
/// 口径与扫描完全一致（内置默认 + 用户规则，最后匹配胜出），否则试算说忽略、
/// 扫描照旧报警，比没有试算更糟。遍历工作区文件树，故放入 spawn_blocking。
#[tauri::command]
pub async fn check_ignore_rules(path: String, content: String) -> Result<IgnoreCheckDto, String> {
    let path_buf = PathBuf::from(&path);
    tauri::async_runtime::spawn_blocking(move || {
        let repo = rb_core::git::GitRepo::open(&path_buf).map_err(map_error)?;
        let files = repo.workdir_file_metas().map_err(map_error)?;
        Ok(summarize_ignore(&files, &content))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 忽略规则试算的统计部分（纯函数，便于单测）。
///
/// 与扫描共用 [`rb_core::ignore::IgnoreRule::parse_with_defaults`]：内置默认 +
/// 用户规则、最后匹配胜出；样本超出上限时用 `truncated` 如实标注，
/// 不假装列表是完整的。
fn summarize_ignore(files: &[FileMeta], content: &str) -> IgnoreCheckDto {
    let rule = rb_core::ignore::IgnoreRule::parse_with_defaults(content);
    let mut ignored_count = 0usize;
    let mut ignored_bytes = 0u64;
    let mut samples = Vec::new();
    for f in files {
        if !rule.is_ignored(&f.path) {
            continue;
        }
        ignored_count += 1;
        ignored_bytes += f.size;
        if samples.len() < IGNORE_SAMPLE_LIMIT {
            samples.push(f.path.clone());
        }
    }
    IgnoreCheckDto {
        total_files: files.len(),
        ignored_count,
        ignored_bytes,
        truncated: ignored_count > samples.len(),
        samples,
        lints: rb_core::ignore::lint(content),
    }
}

/// 历史范围受限时的告知文案；未限流（两项均空/0）返回 `None`。
///
/// 受限结论必须与全量结论区分，否则「没扫到的老历史」会被误读为「没有问题」。
fn scope_note_of(cfg: &crate::dto::ScanConfigDto) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(n) = cfg.max_commits.filter(|n| *n > 0) {
        parts.push(format!("最新 {n} 个提交"));
    }
    if let Some(d) = cfg.since_days.filter(|d| *d > 0) {
        parts.push(format!("最近 {d} 天"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "历史范围: {}（更老的提交未参与本次结论）",
        parts.join(" · ")
    ))
}

/// 扫描前的规模预估：提交数/文件数为精确值，历史对象数与耗时为采样外推的粗估。
///
/// 异步命令：与快照同量级的 I/O（revwalk + 目录遍历），放入 spawn_blocking。
#[tauri::command]
pub async fn scan_estimate(path: String) -> Result<ScaleEstimateDto, String> {
    let path_buf = PathBuf::from(&path);
    let est = tauri::async_runtime::spawn_blocking(move || {
        let repo = rb_core::git::GitRepo::open(&path_buf).map_err(map_error)?;
        repo.scale_estimate().map_err(map_error)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(ScaleEstimateDto::from(est))
}

/// 扫描历史文件路径（应用数据目录下 `scan-history.json`）。
///
/// 目录不存在时自动创建；解析失败返回用户可读的中文错误（不泄露内部细节）。
fn history_file(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法定位应用数据目录".to_owned())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建应用数据目录失败: {e}"))?;
    Ok(dir.join(HISTORY_FILE_NAME))
}

/// 读取扫描历史（JSON 数组字符串）；文件不存在时返回 `[]`。
///
/// 历史持久化从 localStorage 迁至应用数据目录：突破 5MB 上限、不随浏览器
/// 缓存清理丢失、可被用户直接备份。数据形状由前端定义，此处按不透明字符串搬运。
#[tauri::command]
pub async fn load_scan_history(app: tauri::AppHandle) -> Result<String, String> {
    let path = history_file(&app)?;
    match std::fs::read_to_string(&path) {
        Ok(content) if !content.trim().is_empty() => {
            // 顶层数组校验：半截 / 被手改坏的文件若静默当空列表，前端解除
            // 「暂停写入」后下一次写盘就会把既有历史覆盖丢失。报错让前端走
            // 「载入失败 → 暂停写入」保护路径，宁可让用户手工修复也不丢数据。
            match serde_json::from_str::<serde_json::Value>(&content) {
                Ok(v) if v.is_array() => Ok(content),
                _ => Err(
                    "扫描历史文件已损坏（不是合法的 JSON 数组），已暂停写入以保护数据；\
                     请手工备份 scan-history.json 后修复或删除它"
                        .to_owned(),
                ),
            }
        }
        Ok(_) => Ok("[]".to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("[]".to_owned()),
        Err(e) => Err(format!("读取扫描历史失败: {e}")),
    }
}

/// 写入扫描历史（覆盖写，先落临时文件再 rename，避免半截写入损坏历史）。
#[tauri::command]
pub async fn save_scan_history(app: tauri::AppHandle, data: String) -> Result<(), String> {
    let path = history_file(&app)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).map_err(|e| format!("写入扫描历史失败: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("保存扫描历史失败: {e}"))
}

/// 导入扫描历史：文件对话框选 JSON → 校验为数组 → 返回内容交给前端合并。
///
/// 在此校验「顶层必须是 JSON 数组」，避免把任意文件塞进历史把既有数据弄坏。
#[tauri::command]
pub async fn import_scan_history(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("JSON", &["json"])
        .pick_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    let Some(path) = result else {
        return Ok(None); // 用户取消
    };
    let file_path = path
        .as_path()
        .ok_or_else(|| "无效的文件路径".to_owned())?
        .to_path_buf();

    let content = std::fs::read_to_string(&file_path).map_err(|e| format!("读取文件失败: {e}"))?;
    validate_history_json(&content)?;
    Ok(Some(content))
}

/// 校验导入内容顶层为 JSON 数组；非数组或非法 JSON 均给出可读错误。
///
/// 单独抽函数便于单测——对话框本身依赖运行时，无法在测试中驱动。
fn validate_history_json(content: &str) -> Result<(), String> {
    match serde_json::from_str::<serde_json::Value>(content) {
        Ok(v) if v.is_array() => Ok(()),
        Ok(_) => Err("导入失败：文件顶层不是 JSON 数组".to_owned()),
        Err(e) => Err(format!("导入失败：不是合法的 JSON（{e}）")),
    }
}

/// 导出扫描历史：保存对话框选路径 → 写盘 → 返回实际路径（用户取消时为 `None`）。
#[tauri::command]
pub async fn export_scan_history(
    app: tauri::AppHandle,
    data: String,
) -> Result<Option<String>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("JSON", &["json"])
        .set_file_name("repo-balance-history.json")
        .save_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    match result {
        Some(path) => {
            let file_path = path
                .as_path()
                .ok_or_else(|| "无效的保存路径".to_owned())?
                .to_path_buf();
            std::fs::write(&file_path, data).map_err(|e| format!("导出失败: {e}"))?;
            Ok(Some(file_path.to_string_lossy().to_string()))
        }
        None => Ok(None),
    }
}

/// 导入自定义规则：文件对话框选 JSON → 整体校验（结构 / 正则 / id 唯一）→ 返回规则列表。
///
/// 校验在 rb-core 侧统一完成（`load_rules_json`）：**要么全部生效、要么明确报错**，
/// 不存在「一半规则静默生效」的中间态。
#[tauri::command]
pub async fn import_custom_rules(
    app: tauri::AppHandle,
) -> Result<Option<Vec<CustomRuleDto>>, String> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("JSON", &["json"])
        .pick_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    let Some(path) = result else {
        return Ok(None); // 用户取消
    };
    let file_path = path
        .as_path()
        .ok_or_else(|| "无效的文件路径".to_owned())?
        .to_path_buf();

    let content = std::fs::read_to_string(&file_path).map_err(|e| format!("读取文件失败: {e}"))?;
    let rules = rules::load_rules_json(&content).map_err(|e| e.to_string())?;
    Ok(Some(rules.into_iter().map(CustomRuleDto::from).collect()))
}

/// 导出自定义规则：先校验（不导出不可用的规则集）→ 保存对话框 → 写盘 → 返回实际路径。
#[tauri::command]
pub async fn export_custom_rules(
    app: tauri::AppHandle,
    rules: Vec<CustomRuleDto>,
) -> Result<Option<String>, String> {
    let content = custom_rules_json(&rules)?;

    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("JSON", &["json"])
        .set_file_name("repo-balance-rules.json")
        .save_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    match result {
        Some(path) => {
            let file_path = path
                .as_path()
                .ok_or_else(|| "无效的保存路径".to_owned())?
                .to_path_buf();
            std::fs::write(&file_path, content).map_err(|e| format!("导出失败: {e}"))?;
            Ok(Some(file_path.to_string_lossy().to_string()))
        }
        None => Ok(None),
    }
}

/// 校验并序列化规则集为 JSON 文本（导出前统一走这里，保证导出内容可用）。
///
/// 单独抽函数便于单测——对话框本身依赖运行时，无法在测试中驱动。
fn custom_rules_json(rules: &[CustomRuleDto]) -> Result<String, String> {
    let core: Vec<CustomRule> = rules.iter().cloned().map(Into::into).collect();
    rules::compile_rules(&core).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(rules).map_err(|e| e.to_string())
}

/// 取消指定代际的扫描（置位该代专属的 AtomicBool 取消标志）。
///
/// 代际号来自 start_scan / start_remote_scan 的返回值。校验代际与置位在
/// ScanState 的同一临界区内完成：上一轮迟到的取消不会落到新一轮。
/// engine::scan 在批次边界轮询标志，中止后已采集部分经 scan-done 推送
/// （cancelled=true）。
#[tauri::command]
pub fn cancel_scan(state: State<'_, ScanState>, generation: u64) -> Result<(), String> {
    state.cancel_scan(generation)
}

/// 导出报告（Rust 侧写盘，evidence 保持掩码）。
#[tauri::command]
pub async fn export_report(
    app: tauri::AppHandle,
    format: String,
    report: ScanReportDto,
) -> Result<Option<String>, String> {
    let (content, ext, filter_name): (Vec<u8>, &str, &str) = match format.as_str() {
        "json" => (report_json(&report)?, "json", "JSON"),
        "md" => (report_to_markdown(&report).into_bytes(), "md", "Markdown"),
        "html" => (report_to_html(&report).into_bytes(), "html", "HTML"),
        // PDF 由 typst 本地排版生成：字体取自系统（不随包分发），缺失时报明确错误
        "pdf" => (crate::report_pdf::report_to_pdf(&report)?, "pdf", "PDF"),
        _ => return Err("不支持的导出格式，仅支持 pdf、md、json 或 html".to_owned()),
    };

    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter(filter_name, &[ext])
        .save_file(move |path| {
            let _ = tx.send(path);
        });

    let result = rx.await.map_err(|e| e.to_string())?;
    match result {
        Some(path) => {
            let file_path = path
                .as_path()
                .ok_or_else(|| "无效的保存路径".to_owned())?
                .to_path_buf();
            std::fs::write(&file_path, content).map_err(|e| e.to_string())?;
            Ok(Some(file_path.to_string_lossy().to_string()))
        }
        None => Ok(None),
    }
}

/// 将扫描报告格式化为 Markdown 文本。
///
/// 仓库路径 / 标题等动态字段走行内转义；证据 / 建议放入按内容自适应长度的
/// 围栏代码块（原样保留且无法闭合围栏注入 Markdown / HTML）。
fn report_to_markdown(report: &ScanReportDto) -> String {
    let mut md = String::new();
    md.push_str("# 仓衡扫描报告\n\n");
    md.push_str(&format!(
        "**仓库**: {}\n",
        md_escape_inline(&report.repo_path)
    ));
    // HTML / PDF 均有生成时间，Markdown 补齐同口径（UTC 标注），归档可追溯。
    md.push_str(&format!(
        "**生成时间**: {}\n",
        format_time_utc(report.started_at)
    ));
    md.push_str(&format!(
        "**引擎版本**: {}\n",
        md_escape_inline(&report.engine_version)
    ));
    md.push_str(&format!("**耗时**: {}ms\n\n", report.duration_ms));
    // 受限 / 取消 / 未扫描如实标注，避免部分结论被读成完整结论（与 HTML / PDF 同口径）。
    if report.cancelled {
        md.push_str("**⚠ 扫描已取消（显示已完成部分）**\n\n");
    }
    if let Some(scope) = &report.scope_note {
        md.push_str(&format!("**⚠ {}**\n\n", md_escape_inline(scope)));
    }
    if let Some(note) = content_skip_note(&report.content_skipped) {
        md.push_str(&format!("**⚠ {}**\n\n", md_escape_inline(&note)));
    }

    let total_text = crate::report_pdf::total_score(report)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "N/A（无覆盖维度）".to_owned());
    md.push_str(&format!("**总分**: {total_text} / 100\n\n"));

    md.push_str("## 五维评分\n\n");
    for point in &report.radar_points {
        let score = point
            .score
            .map(|s| s.to_string())
            .unwrap_or_else(|| "N/A".to_string());
        md.push_str(&format!(
            "- **{}**: {}（{} 条问题）\n",
            md_escape_inline(&point.name),
            score,
            point.finding_count
        ));
    }

    md.push_str("\n## 发现的问题\n\n");
    if report.findings.is_empty() {
        md.push_str("未发现问题，仓库健康 ✓\n");
    } else {
        for f in &report.findings {
            md.push_str(&format!(
                "### [{}] {}\n\n",
                severity_cn(&f.severity),
                md_escape_inline(&f.title)
            ));
            md.push_str(&format!("- **编号**: {}\n", md_inline_code(&f.id)));
            md.push_str(&format!("- **类别**: {}\n", category_cn(&f.category)));
            md.push_str("- **证据**:\n\n");
            md.push_str(&md_fence(&f.evidence));
            md.push_str("\n\n");
            md.push_str("- **建议**:\n\n");
            md.push_str(&md_fence(&f.suggestion));
            md.push_str("\n\n");
        }
    }
    md
}

/// Markdown 行内转义：转义可改变结构 / 注入 HTML 的字符，换行转 `<br>`。
fn md_escape_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '~' => {
                out.push('\\');
                out.push(c);
            }
            '\r' => {}
            '\n' => out.push_str("<br>"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// 行内代码片段：围栏长度按内容中最长反引号串自适应，换行替换为空格。
fn md_inline_code(s: &str) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let longest = longest_backtick_run(&flat);
    let fence = "`".repeat(longest + 1);
    if flat.starts_with('`') || flat.ends_with('`') {
        format!("{fence} {flat} {fence}")
    } else {
        format!("{fence}{flat}{fence}")
    }
}

/// 围栏代码块：围栏长度大于内容中最长反引号串（至少 3），内容无法提前闭合围栏。
fn md_fence(text: &str) -> String {
    let fence = "`".repeat((longest_backtick_run(text) + 1).max(3));
    format!("{fence}text\n{text}\n{fence}")
}

/// 文本中最长的连续反引号数量。
fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0usize;
    let mut current = 0usize;
    for c in text.chars() {
        if c == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// 导出 JSON：在 `ScanReportDto` 字段之外补 `totalScore`（与 CLI `--json` 同口径，
/// 全部维度 N/A 时为 `null`），不改变持久化 / IPC 的 DTO 形状。
fn report_json(report: &ScanReportDto) -> Result<Vec<u8>, String> {
    let mut value = serde_json::to_value(report).map_err(|e| e.to_string())?;
    if let Some(obj) = value.as_object_mut() {
        let total = match crate::report_pdf::total_score(report) {
            Some(score) => serde_json::Value::from(score),
            None => serde_json::Value::Null,
        };
        obj.insert("totalScore".to_owned(), total);
    }
    serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())
}

/// 内容读取跳过的人类可读告知；没有跳过时返回 `None`（报告不出现噪音）。
///
/// 四格式导出与前端共用同一文案口径，避免「未扫描」在不同导出里说法不一。
pub(crate) fn content_skip_note(stats: &crate::dto::ContentSkipStatsDto) -> Option<String> {
    if stats.oversized == 0
        && stats.budget_exhausted == 0
        && stats.binary == 0
        && stats.read_error == 0
    {
        return None;
    }
    Some(format!(
        "内容读取受限：超大文件 {} 个 / 预算耗尽 {} 个 / 二进制 {} 个 / 读取失败 {} 个未参与文本检查",
        stats.oversized, stats.budget_exhausted, stats.binary, stats.read_error
    ))
}

/// 严重程度的中文文案（与前端展示口径一致）。
pub(crate) fn severity_cn(severity: &rb_core::model::finding::Severity) -> &'static str {
    use rb_core::model::finding::Severity;
    match severity {
        Severity::Critical => "严重",
        Severity::Warning => "警告",
        Severity::Info => "提示",
    }
}

/// 严重程度的英文键（模板字典键，与前端 CSS 语义一致）。
pub(crate) fn severity_key(severity: &rb_core::model::finding::Severity) -> &'static str {
    use rb_core::model::finding::Severity;
    match severity {
        Severity::Critical => "critical",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

/// 检查维度的中文文案（与前端展示口径一致）。
pub(crate) fn category_cn(category: &rb_core::model::finding::Category) -> &'static str {
    use rb_core::model::finding::Category;
    match category {
        Category::Structure => "结构",
        Category::History => "历史",
        Category::Branches => "分支",
        Category::Deps => "依赖",
        Category::Security => "安全",
    }
}

/// 严重程度对应的主题色（与前端 --critical/--warning/--info 一致）。
fn severity_color(severity: &rb_core::model::finding::Severity) -> &'static str {
    use rb_core::model::finding::Severity;
    match severity {
        Severity::Critical => "#ff5c6c",
        Severity::Warning => "#ffb44d",
        Severity::Info => "#58c4a3",
    }
}

/// HTML 文本转义：& < > " → 实体，避免证据/建议破坏 HTML 结构。
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Unix 时间戳（秒）→ "YYYY-MM-DD HH:MM:SS UTC"（Howard Hinnant civil_from_days）。
fn format_time_utc(epoch: i64) -> String {
    if epoch < 0 {
        return format!("Unix 时间戳: {epoch}");
    }
    let secs = epoch as u64;
    let days = (secs / 86400) as i64;
    let sod = secs % 86400;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        year, m, d, hour, min, sec
    )
}

/// 生成内联 SVG 雷达图（复刻前端 RadarChart.vue 几何，含网格/轴线/评分多边形/标签）。
fn radar_svg(points: &[crate::dto::RadarPointDto]) -> String {
    const CX: f64 = 150.0;
    const CY: f64 = 150.0;
    const R: f64 = 105.0;
    const PI: f64 = std::f64::consts::PI;
    let angle = |i: usize| -> f64 { -PI / 2.0 + (i as f64) * 2.0 * PI / 5.0 };
    let vertex = |i: usize, r: f64| -> (f64, f64) {
        let a = angle(i);
        (CX + r * a.cos(), CY + r * a.sin())
    };

    let mut svg = String::from(
        "<svg width=\"300\" height=\"300\" viewBox=\"0 0 300 300\" xmlns=\"http://www.w3.org/2000/svg\">",
    );

    for &ratio in &[0.25_f64, 0.5, 0.75, 1.0] {
        let pts: Vec<String> = (0..5)
            .map(|i| {
                let (x, y) = vertex(i, R * ratio);
                format!("{:.1},{:.1}", x, y)
            })
            .collect();
        svg.push_str(&format!(
            "<polygon points=\"{}\" fill=\"none\" stroke=\"#2a3550\" stroke-width=\"1\"/>",
            pts.join(" ")
        ));
    }
    for i in 0..5 {
        let (x, y) = vertex(i, R);
        svg.push_str(&format!(
            "<line x1=\"{CX:.1}\" y1=\"{CY:.1}\" x2=\"{x:.1}\" y2=\"{y:.1}\" stroke=\"#2a3550\" stroke-width=\"1\"/>"
        ));
    }

    if !points.is_empty() {
        let score_pts: Vec<String> = points
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let r = (p.score.unwrap_or(0) as f64 / 100.0) * R;
                let (x, y) = vertex(i, r);
                format!("{:.1},{:.1}", x, y)
            })
            .collect();
        svg.push_str(&format!(
            "<polygon points=\"{}\" fill=\"rgba(79,140,255,0.25)\" stroke=\"#4f8cff\" stroke-width=\"2\"/>",
            score_pts.join(" ")
        ));
        for (i, p) in points.iter().enumerate() {
            let r = (p.score.unwrap_or(0) as f64 / 100.0) * R;
            let (x, y) = vertex(i, r);
            svg.push_str(&format!(
                "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"3\" fill=\"#4f8cff\"/>"
            ));
            let (lx, ly) = vertex(i, R + 18.0);
            let score_text = p
                .score
                .map(|s| s.to_string())
                .unwrap_or_else(|| "N/A".to_string());
            svg.push_str(&format!(
                "<text x=\"{lx:.1}\" y=\"{ly:.1}\" text-anchor=\"middle\" dominant-baseline=\"middle\" fill=\"#8b95ab\" font-size=\"11\">{} {}</text>",
                html_escape(&p.name),
                score_text
            ));
        }
    }
    svg.push_str("</svg>");
    svg
}

/// 将扫描报告格式化为自包含 HTML（暗色主题 + 内联 SVG 雷达图快照）。
///
/// 无外部依赖、无外链资源，可独立分享；evidence 经 HTML 转义保持掩码。
fn report_to_html(report: &ScanReportDto) -> String {
    // 总分口径与界面 / PDF 导出一致（共用 report_pdf::total_score）：
    // 已覆盖维度平均、四舍五入；全 N/A 显示 N/A 而非 0——「未覆盖」与
    // 「零分」是两个结论，把前者画成后者会误导读者（评分口径修复的初衷）。
    let total = crate::report_pdf::total_score(report);
    let total_class = match total {
        Some(s) if s >= 80 => "good",
        Some(s) if s >= 60 => "mid",
        Some(_) => "bad",
        None => "na",
    };
    let total_text = total
        .map(|s| s.to_string())
        .unwrap_or_else(|| "N/A".to_owned());

    let mut dim_bars = String::new();
    for p in &report.radar_points {
        let pct = p.score.unwrap_or(0);
        let bar_color = if pct >= 80 {
            "#4fd07a"
        } else if pct >= 60 {
            "#ffb44d"
        } else {
            "#ff5c6c"
        };
        let score_text = p
            .score
            .map(|s| s.to_string())
            .unwrap_or_else(|| "N/A".to_string());
        dim_bars.push_str(&format!(
            "<div class=\"dim-row\"><span>{}</span><div class=\"bar\"><i style=\"width:{}%;background:{}\"></i></div><span class=\"sc\">{}</span><span class=\"fc\">{} 条</span></div>",
            html_escape(&p.name),
            pct,
            bar_color,
            score_text,
            p.finding_count
        ));
    }

    let mut findings_html = String::new();
    if report.findings.is_empty() {
        findings_html.push_str("<p class=\"healthy\">未发现问题，仓库健康 ✓</p>");
    } else {
        for f in &report.findings {
            findings_html.push_str(&format!(
                "<div class=\"finding\"><div class=\"finding-head\"><span class=\"sev-tag\" style=\"color:{};background:rgba(0,0,0,0.2)\">[{}]</span><span class=\"cat-tag\">{}</span><span class=\"finding-title\">{}</span></div><div class=\"finding-body\"><div class=\"detail-box\"><div class=\"lbl\">证据（🔒 掩码展示）</div><div class=\"evidence\">{}</div></div><div class=\"detail-box\"><div class=\"lbl\">修复建议</div><div class=\"suggestion\">{}</div></div></div></div>",
                severity_color(&f.severity),
                severity_cn(&f.severity),
                category_cn(&f.category),
                html_escape(&f.title),
                html_escape(&f.evidence),
                html_escape(&f.suggestion),
            ));
        }
    }

    format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="UTF-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1.0"/>
<title>仓衡扫描报告 · {}</title>
<style>
* {{ margin:0; padding:0; box-sizing:border-box; }}
body {{ background:#0f1420; color:#e6ebf5; font-family:-apple-system,"PingFang SC","Microsoft YaHei",sans-serif; padding:32px; }}
.container {{ max-width:960px; margin:0 auto; }}
h1 {{ font-size:24px; margin-bottom:8px; }}
h2 {{ font-size:18px; margin:24px 0 12px; }}
.meta {{ color:#8b95ab; font-size:13px; margin-bottom:20px; word-break:break-all; }}
.report-head {{ display:flex; gap:20px; margin-bottom:24px; }}
.score-card {{ background:#171e2e; border:1px solid #2a3550; border-radius:12px; padding:22px; width:240px; text-align:center; flex-shrink:0; }}
.score-big {{ font-size:64px; font-weight:800; line-height:1.1; }}
.score-big.good {{ color:#4fd07a; }} .score-big.mid {{ color:#ffb44d; }} .score-big.bad {{ color:#ff5c6c; }} .score-big.na {{ color:#8b95ab; }}
.score-label {{ color:#8b95ab; font-size:12px; margin-top:4px; }}
.radar-panel {{ background:#171e2e; border:1px solid #2a3550; border-radius:12px; padding:22px; flex:1; display:flex; gap:16px; align-items:center; }}
.radar-wrap {{ width:300px; height:300px; flex-shrink:0; }}
.dim-legend {{ flex:1; display:flex; flex-direction:column; gap:8px; }}
.dim-row {{ display:flex; align-items:center; gap:10px; background:#1c2438; border:1px solid #2a3550; border-radius:8px; padding:9px 14px; font-size:13px; }}
.bar {{ flex:1; height:6px; border-radius:999px; background:#2a3550; overflow:hidden; }}
.bar i {{ display:block; height:100%; border-radius:999px; }}
.sc {{ width:34px; text-align:right; font-weight:700; }}
.fc {{ font-size:11px; color:#8b95ab; width:52px; text-align:right; }}
.card {{ background:#171e2e; border:1px solid #2a3550; border-radius:12px; padding:22px; }}
.finding {{ background:#171e2e; border:1px solid #2a3550; border-radius:10px; margin-bottom:10px; overflow:hidden; }}
.finding-head {{ display:flex; align-items:center; gap:12px; padding:13px 16px; }}
.sev-tag {{ font-size:11px; font-weight:700; padding:2px 8px; border-radius:5px; }}
.cat-tag {{ font-size:11px; color:#8b95ab; border:1px solid #2a3550; padding:2px 8px; border-radius:5px; }}
.finding-title {{ font-weight:600; font-size:13px; flex:1; }}
.finding-body {{ padding:4px 16px 16px; border-top:1px solid #2a3550; display:grid; grid-template-columns:1fr 1fr; gap:14px; margin-top:12px; }}
.detail-box {{ background:#1c2438; border-radius:8px; padding:12px 14px; }}
.lbl {{ font-size:11px; color:#8b95ab; margin-bottom:6px; }}
.evidence {{ font-family:"SF Mono",Menlo,monospace; font-size:12px; color:#ffd9dd; word-break:break-all; line-height:1.7; white-space:pre-wrap; }}
.suggestion {{ font-size:13px; line-height:1.7; border-left:3px solid #4f8cff; background:rgba(79,140,255,0.15); padding:10px 14px; border-radius:0 8px 8px 0; }}
.healthy {{ color:#4fd07a; text-align:center; padding:16px; }}
.scope-note {{ background:rgba(255,176,32,0.12); border:1px solid rgba(255,176,32,0.4); color:#ffd08a; border-radius:8px; padding:10px 14px; font-size:12px; margin-bottom:20px; }}
footer {{ color:#8b95ab; font-size:12px; text-align:center; margin-top:32px; }}
</style>
</head>
<body>
<div class="container">
<h1>仓衡 · Git 仓库健康度体检报告</h1>
<div class="meta">仓库：{} · 引擎版本 {} · 扫描时间 {} · 耗时 {}ms{}</div>
{}{}
<div class="report-head">
<div class="score-card">
<div class="score-big {}">{}</div>
<div class="score-label">五维平均分（0~100）</div>
</div>
<div class="radar-panel">
<div class="radar-wrap">{}</div>
<div class="dim-legend">{}</div>
</div>
</div>
<h2>发现的问题（{} 条）</h2>
<div class="card">{}</div>
<footer>由仓衡 RepoBalance 生成 · evidence 已掩码 · 报告自包含可离线分享</footer>
</div>
</body>
</html>"#,
        html_escape(&report.repo_path),
        html_escape(&report.repo_path),
        html_escape(&report.engine_version),
        format_time_utc(report.started_at),
        report.duration_ms,
        if report.cancelled {
            " · 扫描已取消（显示已完成部分）"
        } else {
            ""
        },
        // 历史范围受限提示（全量扫描为空串，不占位）。
        report
            .scope_note
            .as_deref()
            .map(|s| format!("<div class=\"scope-note\">⚠ {}</div>", html_escape(s)))
            .unwrap_or_default(),
        content_skip_note(&report.content_skipped)
            .map(|s| format!("<div class=\"scope-note\">⚠ {}</div>", html_escape(&s)))
            .unwrap_or_default(),
        total_class,
        total_text,
        radar_svg(&report.radar_points),
        dim_bars,
        report.findings.len(),
        findings_html,
    )
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::{
        build_registry, custom_rules_json, import_plugin_file, inspect_vuln_index_sources,
        load_disabled_plugins, load_vuln_index_from_paths, parse_updated_timestamp, plugin_files,
        plugin_info, plugin_prefs_path, remove_plugin_in, scope_note_of, set_plugin_enabled_in,
        summarize_ignore, valid_plugin_file_name, validate_history_json, validate_vuln_index,
        write_vuln_index_atomic, IGNORE_SAMPLE_LIMIT, MAX_PLUGIN_BYTES,
    };
    use crate::dto::{CustomRuleDto, ScanConfigDto};
    use rb_core::model::finding::{Category, Severity};
    use rb_core::model::slice_meta::FileMeta;

    // ---- 最小合法插件 WASM 构造器（导入成功路径用例） ---------------------

    fn wasm_leb_u32(mut n: u32) -> Vec<u8> {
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

    fn wasm_leb_i64(mut n: i64) -> Vec<u8> {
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

    fn wasm_section(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![id];
        out.extend(wasm_leb_u32(payload.len() as u32));
        out.extend_from_slice(payload);
        out
    }

    fn wasm_vec(items: &[Vec<u8>]) -> Vec<u8> {
        let mut out = wasm_leb_u32(items.len() as u32);
        for item in items {
            out.extend_from_slice(item);
        }
        out
    }

    fn wasm_name(s: &str) -> Vec<u8> {
        let mut out = wasm_leb_u32(s.len() as u32);
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn wasm_functype(params: &[u8], results: &[u8]) -> Vec<u8> {
        let mut out = vec![0x60];
        out.extend(wasm_leb_u32(params.len() as u32));
        out.extend_from_slice(params);
        out.extend(wasm_leb_u32(results.len() as u32));
        out.extend_from_slice(results);
        out
    }

    fn wasm_code_body(instrs: Vec<u8>) -> Vec<u8> {
        let mut body = vec![0x00];
        body.extend(instrs);
        body.push(0x0b);
        let mut out = wasm_leb_u32(body.len() as u32);
        out.extend(body);
        out
    }

    fn wasm_i32_const(value: i32) -> Vec<u8> {
        let mut out = vec![0x41];
        out.extend(wasm_leb_i64(value as i64));
        out
    }

    fn wasm_i64_const(value: i64) -> Vec<u8> {
        let mut out = vec![0x42];
        out.extend(wasm_leb_i64(value));
        out
    }

    /// 生成一个 ABI v1 合法插件模块：元数据声明 `id`，`rb_check` 返回空数组。
    fn valid_plugin_wasm(id: &str) -> Vec<u8> {
        const META_OFFSET: u32 = 4096;
        const OUTPUT_OFFSET: u32 = 8192;
        const INPUT_OFFSET: i32 = 12288;
        let meta = format!(
            r#"{{"abi":1,"id":"{id}","name":"测试插件","category":"structure","plan":[]}}"#
        );
        let findings = "[]";
        let packed = |ptr: u32, len: usize| -> i64 {
            (((ptr as u64) << 32) | (len as u64 & 0xffff_ffff)) as i64
        };

        let mut out = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        let types = [
            wasm_functype(&[0x7f], &[0x7f]),
            wasm_functype(&[], &[0x7e]),
            wasm_functype(&[0x7f, 0x7f], &[0x7e]),
        ];
        out.extend(wasm_section(1, &wasm_vec(&types)));
        out.extend(wasm_section(
            3,
            &wasm_vec(&[wasm_leb_u32(0), wasm_leb_u32(1), wasm_leb_u32(2)]),
        ));
        out.extend(wasm_section(5, &[0x01, 0x00, 0x01]));
        let mut exports = wasm_leb_u32(4);
        for (name, kind, index) in [
            ("memory", 0x02u8, 0u32),
            ("rb_alloc", 0x00, 0),
            ("rb_meta", 0x00, 1),
            ("rb_check", 0x00, 2),
        ] {
            exports.extend(wasm_name(name));
            exports.push(kind);
            exports.extend(wasm_leb_u32(index));
        }
        out.extend(wasm_section(7, &exports));
        let bodies = [
            wasm_code_body(wasm_i32_const(INPUT_OFFSET)),
            wasm_code_body(wasm_i64_const(packed(META_OFFSET, meta.len()))),
            wasm_code_body(wasm_i64_const(packed(OUTPUT_OFFSET, findings.len()))),
        ];
        out.extend(wasm_section(10, &wasm_vec(&bodies)));
        let mut data = wasm_leb_u32(2);
        for (offset, bytes) in [
            (META_OFFSET, meta.as_bytes()),
            (OUTPUT_OFFSET, findings.as_bytes()),
        ] {
            data.push(0x00);
            data.extend(wasm_i32_const(offset as i32));
            data.push(0x0b);
            data.extend(wasm_leb_u32(bytes.len() as u32));
            data.extend_from_slice(bytes);
        }
        out.extend(wasm_section(11, &data));
        out
    }

    /// 构造一条工作区文件元数据（试算的输入单元）。
    fn file_meta(path: &str, size: u64) -> FileMeta {
        FileMeta {
            path: path.into(),
            size,
        }
    }

    /// 构造一条最小可用规则的 DTO。
    fn rule_dto(id: &str) -> CustomRuleDto {
        CustomRuleDto {
            id: id.into(),
            title: "禁用 console.log".into(),
            severity: Severity::Warning,
            category: Category::Structure,
            pattern: r"console\.log".into(),
            path_glob: None,
            ignore_case: false,
            suggestion: "改用统一日志封装".into(),
        }
    }

    /// 导出前校验：合法规则集序列化为顶层数组 JSON。
    #[test]
    fn 规则导出_合法规则集序列化为数组() {
        let json = custom_rules_json(&[rule_dto("no-console")]).unwrap();
        assert!(json.trim_start().starts_with('['), "{json}");
        assert!(json.contains("\"pathGlob\""), "{json}");
        assert!(json.contains("no-console"), "{json}");
    }

    /// 导出前校验：非法正则 / 重复 id 的规则集被拒绝（不产出不可用文件）。
    #[test]
    fn 规则导出_非法规则集被拒绝() {
        let mut bad_regex = rule_dto("bad");
        bad_regex.pattern = "([".into();
        let err = custom_rules_json(&[bad_regex]).unwrap_err();
        assert!(err.contains("正则无法编译"), "{err}");

        let err = custom_rules_json(&[rule_dto("dup"), rule_dto("dup")]).unwrap_err();
        assert!(err.contains("dup"), "{err}");
    }

    /// 空规则集可导出为空数组（清空规则的备份语义）。
    #[test]
    fn 规则导出_空规则集合法() {
        assert_eq!(custom_rules_json(&[]).unwrap(), "[]");
    }

    /// 漏洞库校验：合法索引返回条目数（跳过空行与注释行）。
    #[test]
    fn 漏洞库校验_合法索引返回条目数() {
        let text = concat!(
            "# generated\n",
            "\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n",
            r#"{"id":"RUSTSEC-1","eco":"cargo","pkg":"serde","ranges":[{"introduced":"1.0.0","fixed":"1.0.100"}]}"#,
            "\n"
        );
        assert_eq!(validate_vuln_index(text.as_bytes()).unwrap().0, 2);
    }

    /// 漏洞库校验：空库被拒绝（不覆盖既有可用索引）；坏行跳过（与
    /// load_index 的宽容语义一致），好行保留、全坏才拒绝。
    #[test]
    fn 漏洞库校验_空库被拒绝_坏行跳过() {
        assert!(validate_vuln_index(b"").unwrap_err().contains("为空"));
        assert!(validate_vuln_index(b"# only comment\n")
            .unwrap_err()
            .contains("为空"));
        let err = validate_vuln_index(b"not-json\n").unwrap_err();
        assert!(err.contains("无有效条目"), "{err}");
        // 1 好行 + 1 坏行：好行保留（返回有效条目数 1）
        let text = concat!(
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\nnot-json\n"
        );
        assert_eq!(validate_vuln_index(text.as_bytes()).unwrap().0, 1);
    }

    /// 未限流（全部为空）不产出范围说明。
    #[test]
    fn 范围说明_未限流时为None() {
        assert_eq!(scope_note_of(&ScanConfigDto::default()), None);
    }

    /// 0 值按「不限」处理，与 dto 换算口径一致。
    #[test]
    fn 范围说明_零值按不限处理() {
        let cfg = ScanConfigDto {
            max_commits: Some(0),
            since_days: Some(0),
            ..Default::default()
        };
        assert_eq!(scope_note_of(&cfg), None);
    }

    /// 单项限流：只标注该项。
    #[test]
    fn 范围说明_单项限流() {
        let cfg = ScanConfigDto {
            max_commits: Some(500),
            ..Default::default()
        };
        let note = scope_note_of(&cfg).unwrap();
        assert!(note.contains("最新 500 个提交"), "{note}");
        assert!(!note.contains("最近"), "{note}");
    }

    /// 双项限流：以「·」连接两项。
    #[test]
    fn 范围说明_双项限流() {
        let cfg = ScanConfigDto {
            max_commits: Some(500),
            since_days: Some(365),
            ..Default::default()
        };
        let note = scope_note_of(&cfg).unwrap();
        assert!(note.contains("最新 500 个提交"), "{note}");
        assert!(note.contains("最近 365 天"), "{note}");
        assert!(note.contains("·"), "{note}");
    }

    /// 导入校验：顶层数组（含空数组）通过。
    #[test]
    fn 导入校验_顶层数组通过() {
        assert!(validate_history_json("[]").is_ok());
        assert!(validate_history_json(r#"[{"id":"a"}]"#).is_ok());
    }

    /// 导入校验：非数组（对象 / 标量）与非法 JSON 均拒绝，避免脏数据覆盖历史。
    #[test]
    fn 导入校验_非数组与非法JSON被拒绝() {
        for bad in [
            r#"{"id":"a"}"#,
            "null",
            "\"str\"",
            "123",
            "",
            "[{]",
            "not json",
        ] {
            let err = validate_history_json(bad).unwrap_err();
            assert!(!err.is_empty(), "应给出错误: {bad}");
        }
    }

    /// Markdown 导出携带范围说明（受限结论不可被当成全量结论）。
    #[test]
    fn 导出_markdown携带范围说明() {
        let mut report = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: Some(100),
                history: Some(100),
                branches: Some(100),
                deps: Some(100),
                security: Some(100),
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });
        report.scope_note = scope_note_of(&ScanConfigDto {
            since_days: Some(30),
            ..Default::default()
        });
        let md = super::report_to_markdown(&report);
        assert!(md.contains("⚠ 历史范围"), "{md}");
        assert!(md.contains("最近 30 天"), "{md}");
        assert!(md.contains("未参与本次结论"), "{md}");
        // 与 HTML / PDF 同口径：Markdown 也携带生成时间（归档可追溯）
        assert!(md.contains("**生成时间**: "), "{md}");
    }

    /// Markdown 导出与 HTML / PDF / JSON 同口径：携带总分，取消扫描如实标注，
    /// 仓库路径 / 标题等动态字段转义，证据围栏可抵御反引号闭合注入。
    #[test]
    fn 导出_markdown补总分取消标记并转义注入() {
        use rb_core::model::finding::{Category, Severity};
        let report = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/a*b_[x]\n#heading".into(),
            findings: vec![rb_core::model::finding::Finding {
                id: "rule`id".into(),
                severity: Severity::Warning,
                category: Category::Structure,
                title: "标题 *粗* #tag".into(),
                evidence: "```\n<script>alert(1)</script>".into(),
                suggestion: "- [x](javascript:alert(1))".into(),
            }],
            scores: rb_core::model::report::Scores {
                structure: Some(100),
                history: Some(100),
                branches: Some(100),
                deps: Some(100),
                security: Some(100),
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.5.0".into(),
        });
        let mut report = report;
        report.cancelled = true;
        let md = super::report_to_markdown(&report);
        assert!(md.contains("**总分**: 100 / 100"), "{md}");
        assert!(md.contains("扫描已取消（显示已完成部分）"), "{md}");
        assert!(md.contains("a\\*b\\_\\[x\\]<br>\\#heading"), "{md}");
        assert!(md.contains("标题 \\*粗\\* \\#tag"), "{md}");
        assert!(md.contains("- **编号**: ``rule`id``"), "{md}");
        // 证据含 3 个反引号：围栏自动加长到 4，内容无法提前闭合。
        assert!(md.contains("````text\n```\n<script>"), "{md}");

        // JSON 导出补齐 totalScore（与 CLI --json 同口径）。
        let json: serde_json::Value =
            serde_json::from_slice(&super::report_json(&report).unwrap()).unwrap();
        assert_eq!(json.get("totalScore").and_then(|v| v.as_u64()), Some(100));
        assert_eq!(json.get("cancelled").and_then(|v| v.as_bool()), Some(true));
    }

    #[test]
    fn 导出_md与html_如实标注内容跳过() {
        use crate::dto::ContentSkipStatsDto;
        let mut report = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: Some(100),
                history: None,
                branches: None,
                deps: None,
                security: None,
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });
        report.content_skipped = ContentSkipStatsDto {
            oversized: 2,
            budget_exhausted: 1,
            binary: 3,
            read_error: 0,
        };
        let md = super::report_to_markdown(&report);
        assert!(md.contains("内容读取受限"), "{md}");
        assert!(md.contains("超大文件 2 个"), "{md}");
        assert!(md.contains("预算耗尽 1 个"), "{md}");

        let html = super::report_to_html(&report);
        assert!(html.contains("内容读取受限"), "{html}");
        assert!(html.contains("超大文件 2 个"), "{html}");
    }

    /// HTML 导出总分与界面 / PDF 同口径：全 N/A 显示 N/A（中性灰样式）而非 0，
    /// 平均分四舍五入而非整数截断。
    #[test]
    fn 导出_html_总分na与四舍五入口径() {
        let all_na = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: None,
                history: None,
                branches: None,
                deps: None,
                security: None,
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });
        let html = super::report_to_html(&all_na);
        assert!(html.contains("score-big na"), "{html}");
        assert!(html.contains(">N/A</div>"), "{html}");

        // (90 + 61) / 2 = 75.5 → 四舍五入 76（整数截断实现会得 75）
        let half = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: Some(90),
                history: Some(61),
                branches: None,
                deps: None,
                security: None,
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });
        let html = super::report_to_html(&half);
        assert!(html.contains("score-big mid"), "{html}");
        assert!(html.contains(">76</div>"), "{html}");
    }

    /// HTML 导出携带范围说明（自包含报告同样如实标注）。
    #[test]
    fn 导出_html携带范围说明() {
        let mut report = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: Some(100),
                history: Some(100),
                branches: Some(100),
                deps: Some(100),
                security: Some(100),
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });
        report.scope_note = scope_note_of(&ScanConfigDto {
            max_commits: Some(10),
            ..Default::default()
        });
        let html = super::report_to_html(&report);
        assert!(html.contains("class=\"scope-note\""), "缺少范围提示块");
        assert!(html.contains("最新 10 个提交"), "缺少范围文案");
    }

    /// 远程体检报告导出：`repo_path` 为 URL（临时目录是实现细节），
    /// Markdown / HTML 导出必须原样呈现 URL 并保持 HTML 转义。
    #[test]
    fn 导出_远程_url仓库_路径以url呈现且转义正确() {
        let report = crate::dto::ScanReportDto::from(rb_core::model::report::ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "https://example.com/dickeryang/repo.git?token=abc&ref=main".into(),
            findings: Vec::new(),
            scores: rb_core::model::report::Scores {
                structure: Some(100),
                history: Some(100),
                branches: Some(100),
                deps: Some(100),
                security: Some(100),
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        });

        let md = super::report_to_markdown(&report);
        assert!(
            md.contains("https://example.com/dickeryang/repo.git?token=abc&ref=main"),
            "{md}"
        );

        let html = super::report_to_html(&report);
        // & 必须转义为实体，query 串不得破坏 HTML 结构；URL 本体完整保留
        assert!(
            html.contains("https://example.com/dickeryang/repo.git?token=abc&amp;ref=main"),
            "{html}"
        );
        assert!(!html.contains("?token=abc&ref=main</"), "存在未转义的 &");
    }

    /// 试算：内置默认与用户规则共同决定结果，字节数同步统计。
    #[test]
    fn 忽略试算_默认与用户规则共同生效() {
        let files = vec![
            file_meta("src/main.rs", 10),
            file_meta("target/debug/rb", 100),
            file_meta("assets/a.bin", 200),
        ];
        let dto = summarize_ignore(&files, "*.bin\n");
        assert_eq!(dto.total_files, 3);
        assert_eq!(dto.ignored_count, 2, "target/ 走默认忽略、*.bin 走用户规则");
        assert_eq!(dto.ignored_bytes, 300);
        assert_eq!(
            dto.samples,
            vec!["target/debug/rb".to_owned(), "assets/a.bin".to_owned()]
        );
        assert!(!dto.truncated);
        assert!(dto.lints.is_empty());
    }

    /// 试算：被忽略文件数超过样本上限时 `truncated=true` 且样本数封顶（不假装完整）。
    #[test]
    fn 忽略试算_样本超出上限时如实标注() {
        let files: Vec<FileMeta> = (0..IGNORE_SAMPLE_LIMIT + 5)
            .map(|i| file_meta(&format!("dist/{i}.o"), 1))
            .collect();
        let dto = summarize_ignore(&files, "");
        assert_eq!(dto.ignored_count, IGNORE_SAMPLE_LIMIT + 5);
        assert_eq!(dto.samples.len(), IGNORE_SAMPLE_LIMIT);
        assert!(dto.truncated, "超上限必须标注截断");
    }

    /// 试算同时返回静态检查结论（与 CLI `rb ignore` 的 lint 同一口径）。
    #[test]
    fn 忽略试算_附带静态检查结论() {
        let dto = summarize_ignore(&[file_meta("src/main.rs", 1)], "src\\dist\n");
        assert_eq!(dto.lints.len(), 1);
        assert_eq!(
            dto.lints[0].kind,
            rb_core::ignore::IgnoreLintKind::Backslash
        );
        assert_eq!(dto.ignored_count, 0, "反斜杠规则不匹配任何文件");
    }

    /// 插件目录只收 `.wasm` 普通文件，且返回顺序稳定（按路径排序）。
    #[test]
    fn 插件目录_只列wasm并按文件名排序() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.wasm"), b"x").unwrap();
        std::fs::write(dir.path().join("a.wasm"), b"x").unwrap();
        std::fs::write(dir.path().join("readme.txt"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("nested.wasm")).unwrap();
        let files = plugin_files(dir.path()).unwrap();
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.wasm", "b.wasm"]);
    }

    /// 非法 WASM 仍以条目形式返回，并携带可展示的错误原因（不静默消失）。
    #[test]
    fn 插件信息_非法wasm返回错误原因() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.wasm");
        std::fs::write(&path, b"not a wasm module").unwrap();
        let info = plugin_info(&path, true);
        assert_eq!(info.id, "broken");
        assert_eq!(info.name, "broken");
        assert_eq!(info.file_name, "broken.wasm");
        assert!(info.error.is_some(), "非法插件必须暴露错误");
    }

    /// 超过体积上限的插件在解析前即被拒绝（避免把超大文件读入内存）。
    #[test]
    fn 插件信息_超大文件在解析前拒绝() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.wasm");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_PLUGIN_BYTES + 1).unwrap();
        let info = plugin_info(&path, true);
        let error = info.error.unwrap_or_default();
        assert!(error.contains("超过上限"), "{error}");
    }

    /// 隐藏文件与符号链接都不列入（也不可被移除/加载），避免目录外文件混入。
    #[test]
    fn 插件目录_忽略隐藏文件与符号链接() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.wasm"), b"x").unwrap();
        std::fs::write(dir.path().join(".hidden.wasm"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("a.wasm"), dir.path().join("link.wasm"))
            .unwrap();
        let files = plugin_files(dir.path()).unwrap();
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.wasm"]);
    }

    /// 插件加载错误只回显文件名，不泄露本机绝对路径。
    #[test]
    fn 插件信息_错误不回显绝对路径() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.wasm");
        std::fs::write(&path, b"not a wasm module").unwrap();
        let error = plugin_info(&path, true).error.unwrap_or_default();
        assert!(!error.is_empty());
        let dir_text = dir.path().to_string_lossy();
        assert!(!error.contains(dir_text.as_ref()), "{error}");
    }

    /// 符号链接插件即使指向合法 WASM 也拒绝加载。
    #[test]
    fn 插件信息_符号链接拒绝加载() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real.wasm");
            std::fs::write(&real, valid_plugin_wasm("linked-plugin")).unwrap();
            let link = dir.path().join("link.wasm");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let info = plugin_info(&link, true);
            let error = info.error.unwrap_or_default();
            assert!(error.contains("不是普通文件"), "{error}");
        }
    }

    /// 导入：校验通过后写入 `<id>.wasm`，无临时文件残留，重复导入覆盖同一文件。
    #[test]
    fn 导入插件_成功写入规范化文件名并返回信息() {
        let source_dir = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("picked-name.wasm");
        std::fs::write(&source, valid_plugin_wasm("fixture-plugin")).unwrap();

        let info = import_plugin_file(&source, dir.path()).unwrap();
        assert_eq!(info.id, "fixture-plugin");
        assert_eq!(info.file_name, "fixture-plugin.wasm");
        assert!(info.error.is_none());
        assert_eq!(info.categories, vec![Category::Structure]);
        let target = dir.path().join("fixture-plugin.wasm");
        assert!(target.is_file());

        let again = import_plugin_file(&source, dir.path()).unwrap();
        assert_eq!(again.file_name, "fixture-plugin.wasm");
        let entries: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["fixture-plugin.wasm"], "不应残留临时文件");
    }

    /// 导入失败（非法 WASM）不落盘、不残留临时文件，且错误不回显源绝对路径。
    #[test]
    fn 导入插件_校验失败不落盘且不泄露路径() {
        let source_dir = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("broken.wasm");
        std::fs::write(&source, b"not a wasm module").unwrap();

        let error = import_plugin_file(&source, dir.path()).unwrap_err();
        assert!(!error.is_empty());
        let source_dir_text = source_dir.path().to_string_lossy();
        assert!(!error.contains(source_dir_text.as_ref()), "{error}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// 导入超过体积上限的文件在读取前即被拒绝。
    #[test]
    fn 导入插件_超大文件在读取前拒绝() {
        let source_dir = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("huge.wasm");
        let file = std::fs::File::create(&source).unwrap();
        file.set_len(MAX_PLUGIN_BYTES + 1).unwrap();

        let error = import_plugin_file(&source, dir.path()).unwrap_err();
        assert!(error.contains("超过上限"), "{error}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// 移除接口只接受单段 `.wasm` 文件名，拒绝路径穿越与隐藏文件。
    #[test]
    fn 插件文件名_拒绝路径穿越() {
        for valid in ["demo.wasm", "todo-scan.wasm"] {
            assert!(valid_plugin_file_name(valid), "{valid} 应被接受");
        }
        for invalid in [
            "../demo.wasm",
            "a/b.wasm",
            "/tmp/demo.wasm",
            ".hidden.wasm",
            "demo.txt",
            "demo",
            "",
        ] {
            assert!(!valid_plugin_file_name(invalid), "{invalid} 应被拒绝");
        }
    }

    /// 插件启停偏好：持久化到同目录偏好文件、不删除插件文件；非法 / 不存在的文件名被拒绝。
    #[test]
    fn 插件启停_偏好持久化且非法文件名被拒绝() {
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("demo.wasm"), valid_plugin_wasm("demo")).unwrap();
        let prefs = plugin_prefs_path(&plugins);
        assert_eq!(prefs, root.path().join("plugin-preferences.json"));

        set_plugin_enabled_in(&plugins, &prefs, "demo.wasm", false).unwrap();
        assert!(plugins.join("demo.wasm").is_file(), "停用不得删除插件文件");
        let disabled = load_disabled_plugins(&prefs);
        assert!(disabled.contains("demo.wasm"));
        assert!(!plugin_info(&plugins.join("demo.wasm"), false).enabled);

        // 重新读取偏好文件（模拟重启）仍然是停用状态。
        let reloaded = load_disabled_plugins(&prefs);
        assert!(reloaded.contains("demo.wasm"));
        let text = std::fs::read_to_string(&prefs).unwrap();
        assert!(text.contains("demo.wasm"), "{text}");
        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries.iter().all(|n| !n.ends_with(".tmp")),
            "不应残留临时文件: {entries:?}"
        );

        // 重新启用：从停用集合移除（偏好文件保留空集合）。
        set_plugin_enabled_in(&plugins, &prefs, "demo.wasm", true).unwrap();
        assert!(load_disabled_plugins(&prefs).is_empty());

        // 非法文件名 / 不存在的插件被拒绝，偏好不变。
        set_plugin_enabled_in(&plugins, &prefs, "demo.wasm", false).unwrap();
        for bad in ["../demo.wasm", "a/b.wasm", ".hidden.wasm", "demo.txt", ""] {
            let err = set_plugin_enabled_in(&plugins, &prefs, bad, true).unwrap_err();
            assert!(err.contains("非法"), "{bad}: {err}");
        }
        let err = set_plugin_enabled_in(&plugins, &prefs, "missing.wasm", true).unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        assert!(load_disabled_plugins(&prefs).contains("demo.wasm"));

        // 移除插件时清理其偏好条目。
        remove_plugin_in(&plugins, &prefs, "demo.wasm").unwrap();
        assert!(!plugins.join("demo.wasm").exists());
        assert!(load_disabled_plugins(&prefs).is_empty());
    }

    /// 停用插件不参与注册、不加载也不校验 WASM；启用中的损坏插件仍快速失败。
    #[test]
    fn 停用插件_不注册且跳过损坏校验() {
        use std::collections::BTreeSet;
        let root = tempfile::tempdir().unwrap();
        let plugins = root.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("demo.wasm"), valid_plugin_wasm("demo")).unwrap();
        std::fs::write(plugins.join("broken.wasm"), b"not a wasm module").unwrap();
        let cfg = crate::dto::ScanConfigDto::default();

        // 未停用：损坏插件让扫描前装配快速失败。
        let err = build_registry(&plugins, &cfg, Vec::new(), &BTreeSet::new()).unwrap_err();
        assert!(err.contains("broken.wasm"), "{err}");

        // 停用损坏插件：不加载 / 校验它，其余插件照常注册。
        let mut disabled = BTreeSet::new();
        disabled.insert("broken.wasm".to_owned());
        let registry = build_registry(&plugins, &cfg, Vec::new(), &disabled).unwrap();
        let ids: Vec<&str> = registry.list().iter().map(|c| c.id()).collect();
        assert!(ids.contains(&"plugin.demo"), "{ids:?}");
        assert!(!ids.iter().any(|id| id.contains("broken")), "{ids:?}");

        // 停用全部插件：注册表中不再有任何插件检查器（不计入维度覆盖度）。
        disabled.insert("demo.wasm".to_owned());
        let registry = build_registry(&plugins, &cfg, Vec::new(), &disabled).unwrap();
        assert!(
            !registry
                .list()
                .iter()
                .any(|c| c.id().starts_with("plugin.")),
            "停用后不应有插件检查器"
        );
    }

    /// gzip 索引校验：解压后校验并返回解码文本（用于落盘明文）；损坏 gzip 被拒绝。
    #[test]
    fn 漏洞库校验_支持gzip并返回解码文本() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let text = concat!(
            "# repobalance-vuln-index version=v0.6.0 updated=2026-12-20 ecosystems=npm\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n"
        );
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        let gz = encoder.finish().unwrap();
        let (count, decoded) = validate_vuln_index(&gz).unwrap();
        assert_eq!(count, 1);
        assert_eq!(decoded, text);

        let err = validate_vuln_index(&[0x1f, 0x8b, 0x00, 0x01]).unwrap_err();
        assert!(err.contains("解析失败"), "{err}");
    }

    /// 索引状态：用户导入优先于内置基线；四类信息（来源 / 版本 / 条目 / 更新时间）齐全；
    /// 用户文件损坏回退内置基线；全部不可用返回 None。
    #[test]
    fn 漏洞库状态_用户优先内置回退并解析元数据() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let root = tempfile::tempdir().unwrap();
        let user_path = root.path().join("vuln-index.jsonl");
        let builtin_path = root.path().join("vuln-index.jsonl.gz");
        let jsonl = concat!(
            "# repobalance-vuln-index version=v0.6.0 updated=2026-12-20 ecosystems=npm\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n",
            r#"{"id":"GHSA-2","eco":"npm","pkg":"a","ranges":[{"introduced":"0","fixed":"1.0.0"}]}"#,
            "\n"
        );

        // 只有内置基线（gzip）：source=builtin，元数据版本 / 更新时间来自头部注释。
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(jsonl.as_bytes()).unwrap();
        let gz = encoder.finish().unwrap();
        std::fs::write(&builtin_path, &gz).unwrap();
        let info =
            inspect_vuln_index_sources(Some(&user_path), std::slice::from_ref(&builtin_path))
                .unwrap();
        assert_eq!(info.source, "builtin");
        assert_eq!(info.version, "v0.6.0");
        assert_eq!(info.entries, 2);
        assert_eq!(info.bytes, gz.len() as u64);
        let expected = parse_updated_timestamp("2026-12-20").unwrap();
        assert_eq!(info.updated_at, Some(expected));

        // 用户导入明文覆盖：source=user，旧索引无需元数据（updatedAt 回退 mtime）。
        std::fs::write(&user_path, r#"{"id":"GHSA-9","eco":"npm","pkg":"x"}"#).unwrap();
        let info =
            inspect_vuln_index_sources(Some(&user_path), std::slice::from_ref(&builtin_path))
                .unwrap();
        assert_eq!(info.source, "user");
        assert_eq!(info.version, "");
        assert_eq!(info.entries, 1);
        assert!(info.updated_at.is_some());
        assert_eq!(info.bytes, 37);

        // 用户文件损坏：回退内置基线。
        std::fs::write(&user_path, "{bad").unwrap();
        let info =
            inspect_vuln_index_sources(Some(&user_path), std::slice::from_ref(&builtin_path))
                .unwrap();
        assert_eq!(info.source, "builtin");

        // 内置文件也损坏 / 缺失：返回 None。
        std::fs::write(&builtin_path, b"garbage").unwrap();
        assert!(inspect_vuln_index_sources(Some(&user_path), &[builtin_path]).is_none());
        assert!(
            inspect_vuln_index_sources(None, &[root.path().join("missing.jsonl.gz")]).is_none()
        );

        // 日期时间戳换算（UTC）。
        assert_eq!(parse_updated_timestamp("1970-01-01"), Some(0));
        assert_eq!(parse_updated_timestamp("1700000000"), Some(1_700_000_000));
        assert_eq!(parse_updated_timestamp("not-a-date"), None);
        // 真实日历校验：非法日期 / 非严格格式一律拒绝。
        let leap = parse_updated_timestamp("2024-02-29").unwrap();
        assert_eq!(
            parse_updated_timestamp("2024-03-01").unwrap() - leap,
            86_400
        );
        for bad in [
            "2024-02-31",
            "2023-02-29",
            "2024-04-31",
            "2024-13-01",
            "2024-00-10",
            "2024-01-00",
            "2024-1-01",
            "24-01-01",
            "+2024-01-01",
            "2024-01-01-1",
        ] {
            assert_eq!(parse_updated_timestamp(bad), None, "{bad}");
        }
    }

    /// 扫描载入优先级：用户导入有效时覆盖内置；损坏用户文件回退内置；均坏返回 None。
    #[test]
    fn 漏洞库载入_用户损坏回退内置且支持gz() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let root = tempfile::tempdir().unwrap();
        let user_path = root.path().join("vuln-index.jsonl");
        let builtin_path = root.path().join("vuln-index.jsonl.gz");
        let a = r#"{"id":"GHSA-A","eco":"npm","pkg":"a"}"#;
        let b = r#"{"id":"GHSA-B","eco":"npm","pkg":"b"}"#;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(a.as_bytes()).unwrap();
        std::fs::write(&builtin_path, encoder.finish().unwrap()).unwrap();
        std::fs::write(&user_path, b).unwrap();

        let loaded =
            load_vuln_index_from_paths(Some(&user_path), std::slice::from_ref(&builtin_path))
                .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.entries()[0].id, "GHSA-B", "用户导入优先");

        std::fs::write(&user_path, "not-json").unwrap();
        let loaded =
            load_vuln_index_from_paths(Some(&user_path), std::slice::from_ref(&builtin_path))
                .unwrap();
        assert_eq!(loaded.entries()[0].id, "GHSA-A", "用户损坏回退内置基线");

        std::fs::remove_file(&builtin_path).unwrap();
        assert!(load_vuln_index_from_paths(Some(&user_path), &[builtin_path]).is_none());
    }

    /// 漏洞库原子写：覆盖旧文件、不残留临时文件；目标为目录时报错且不破坏。
    #[test]
    fn 漏洞库导入原子写_覆盖旧文件且不残留临时文件() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("vuln-index.jsonl");
        std::fs::write(&target, "old").unwrap();
        write_vuln_index_atomic(root.path(), "new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["vuln-index.jsonl"], "不应残留临时文件");

        // 目标名为目录：写入失败返回错误，目录保持原样。
        let root2 = tempfile::tempdir().unwrap();
        std::fs::create_dir(root2.path().join("vuln-index.jsonl")).unwrap();
        assert!(write_vuln_index_atomic(root2.path(), "x").is_err());
    }
}
