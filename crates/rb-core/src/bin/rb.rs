//! CLI 入口：
//! `rb scan <path> [--ci|--json|--quiet] [--max-commits N] [--since-days N] [--vuln-db FILE] [--rules FILE] [--plugin FILE]… [--baseline FILE] [--save-baseline FILE]`
//! `rb plugin <file>` 校验 WASM 检查器插件元数据与 ABI。
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rb_core::baseline::{
    Baseline, BaselineChange, BaselineDiff, BaselineFinding, BASELINE_SCHEMA_VERSION,
};
use rb_core::checker::{
    BigFilesChecker, CheckerRegistry, CommitHabitsChecker, ConflictMarkersChecker,
    CustomRulesChecker, DepsHealthChecker, SecretsChecker, ZombieBranchesChecker,
};
use rb_core::engine::scan::scan_with_progress;
use rb_core::git::GitRepo;
use rb_core::model::finding::Finding;
use rb_core::model::finding::Severity;
use rb_core::plugin::{PluginChecker, WasmPlugin};
use rb_core::rules::load_rules_json;
use rb_core::{RbError, Result};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return usage();
    };
    if cmd == "--help" || cmd == "-h" {
        return usage();
    }
    if cmd == "ignore" {
        let Some(p) = args.next() else {
            eprintln!("缺少 <path> 参数");
            return usage();
        };
        return cmd_ignore(Path::new(&p));
    }
    if cmd == "plugin" {
        let Some(p) = args.next() else {
            eprintln!("缺少 <file> 参数");
            return usage();
        };
        return cmd_plugin(Path::new(&p));
    }
    if cmd == "baseline" {
        return cmd_baseline(args.collect());
    }
    if cmd != "scan" && cmd != "scan-url" {
        eprintln!("未知命令: {cmd}");
        return usage();
    }
    let is_remote = cmd == "scan-url";
    let Some(p) = args.next() else {
        eprintln!("缺少 <path|url> 参数");
        return usage();
    };
    let path = PathBuf::from(p);
    // scan-url 的报告 / 摘要以 URL 为仓库标识（临时克隆目录是实现细节）。
    let remote_label = is_remote.then(|| path.to_string_lossy().into_owned());

    let mut ci = false;
    let mut json = false;
    let mut quiet = false;
    // 大仓库性能闸门：`--max-commits N` 只遍历最新 N 个提交；
    // `--since-days N` 只遍历最近 N 天的提交。两者可叠加（取交集）。
    let mut max_commits: Option<usize> = None;
    let mut since_days: Option<u64> = None;
    // 离线漏洞库索引路径（JSONL）；不指定时不做漏洞匹配。
    let mut vuln_db: Option<PathBuf> = None;
    // 自定义规则文件（JSON 数组）；不指定时不启用自定义规则检查器。
    let mut rules_file: Option<PathBuf> = None;
    // WASM 检查器插件（可重复）；加载失败快速失败，不静默跳过。
    let mut plugins: Vec<PathBuf> = Vec::new();
    // Report as Code 基线：显式指定才读取 / 写入（写入是仓库内第二种可选写入）。
    let mut baseline: Option<PathBuf> = None;
    let mut save_baseline: Option<PathBuf> = None;
    // 远程体检浅克隆深度（仅 scan-url 生效）。
    let mut depth: i32 = rb_core::git::DEFAULT_CLONE_DEPTH;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--ci" => ci = true,
            "--json" => json = true,
            "--quiet" => quiet = true,
            "--depth" => {
                let Some(raw) = args.next() else {
                    eprintln!("--depth 需要数字参数");
                    return usage();
                };
                match raw.parse::<i32>() {
                    Ok(0) => {
                        eprintln!("--depth 必须大于 0");
                        return usage();
                    }
                    Ok(n) => depth = n,
                    Err(_) => {
                        eprintln!("--depth 参数非法: {raw}");
                        return usage();
                    }
                }
            }
            "--max-commits" => {
                let Some(raw) = args.next() else {
                    eprintln!("--max-commits 需要数字参数");
                    return usage();
                };
                match raw.parse::<usize>() {
                    Ok(0) => {
                        eprintln!("--max-commits 必须大于 0");
                        return usage();
                    }
                    Ok(n) => max_commits = Some(n),
                    Err(_) => {
                        eprintln!("--max-commits 参数非法: {raw}");
                        return usage();
                    }
                }
            }
            "--since-days" => {
                let Some(raw) = args.next() else {
                    eprintln!("--since-days 需要数字参数");
                    return usage();
                };
                match raw.parse::<u64>() {
                    Ok(0) => {
                        eprintln!("--since-days 必须大于 0");
                        return usage();
                    }
                    // 上限防溢出：天文数字在「天数 → 秒」换算时会回绕出错误
                    // 时间窗（release 静默产出空结论报告）
                    Ok(n) if n > 365_000 => {
                        eprintln!("--since-days 数值过大（上限 365000 天，约 1000 年）");
                        return usage();
                    }
                    Ok(n) => since_days = Some(n),
                    Err(_) => {
                        eprintln!("--since-days 参数非法: {raw}");
                        return usage();
                    }
                }
            }
            "--vuln-db" => {
                let Some(raw) = args.next() else {
                    eprintln!("--vuln-db 需要文件路径参数");
                    return usage();
                };
                vuln_db = Some(PathBuf::from(raw));
            }
            "--rules" => {
                let Some(raw) = args.next() else {
                    eprintln!("--rules 需要文件路径参数");
                    return usage();
                };
                rules_file = Some(PathBuf::from(raw));
            }
            "--plugin" => {
                let Some(raw) = args.next() else {
                    eprintln!("--plugin 需要 .wasm 文件路径参数");
                    return usage();
                };
                plugins.push(PathBuf::from(raw));
            }
            "--baseline" => {
                let Some(raw) = args.next() else {
                    eprintln!("--baseline 需要基线文件路径参数");
                    return usage();
                };
                baseline = Some(PathBuf::from(raw));
            }
            "--save-baseline" => {
                let Some(raw) = args.next() else {
                    eprintln!("--save-baseline 需要基线文件路径参数");
                    return usage();
                };
                save_baseline = Some(PathBuf::from(raw));
            }
            other => {
                eprintln!("未知选项: {other}");
                return usage();
            }
        }
    }

    let options = ScanOptions {
        ci,
        json,
        quiet,
        max_commits,
        since_days,
        vuln_db,
        rules_file,
        plugins,
        baseline,
        save_baseline,
    };
    let outcome = if is_remote {
        // 远程体检：浅克隆到临时目录后复用本地扫描管线；TempDir RAII
        // 保证扫描结束（含出错路径）后清理克隆产物，不落盘残留。
        match tempfile::tempdir() {
            Ok(tmp) => {
                eprintln!("浅克隆 {} (depth={depth}) …", path.display());
                match rb_core::git::clone_shallow(
                    path.to_string_lossy().as_ref(),
                    tmp.path(),
                    depth,
                ) {
                    Ok(()) => {
                        eprintln!("克隆完成，开始扫描（临时目录退出后自动清理）");
                        run_scan(tmp.path(), &options, remote_label.as_deref())
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(rb_core::RbError::Io(e)),
        }
    } else {
        run_scan(&path, &options, None)
    };
    match outcome {
        Ok(has_critical) => {
            if has_critical {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::from(1)
        }
    }
}

/// 命令行扫描选项（聚成结构体，避免参数列表随选项增加而膨胀）。
struct ScanOptions {
    /// CI 模式：简洁输出。
    ci: bool,
    /// JSON 模式：单行机器可读输出。
    json: bool,
    /// 静默模式：不输出详情，仅以退出码反映结果。
    quiet: bool,
    /// 大仓库性能闸门：只遍历最新 N 个提交；None 表示不限。
    max_commits: Option<usize>,
    /// 大仓库性能闸门：只遍历最近 N 天的提交；None 表示不限。
    since_days: Option<u64>,
    /// 离线漏洞库索引（JSONL / .jsonl.gz）路径；None 时自动发现内置索引，
    /// 找不到 / 损坏则告警并退回仅结构检查。
    vuln_db: Option<PathBuf>,
    /// 自定义规则（JSON 数组）路径；None 时不注册自定义规则检查器。
    rules_file: Option<PathBuf>,
    /// WASM 检查器插件文件；空表示不加载插件。
    plugins: Vec<PathBuf>,
    /// 已有基线文件（可选）；按 finding id 输出新增 / 已消除 / 既有。
    baseline: Option<PathBuf>,
    /// 保存本次扫描为基线文件（可选）；仅显式指定时写入。
    save_baseline: Option<PathBuf>,
}

/// 返回 `Ok(true)` 表示存在 Critical finding（CI 应以退出码 2 标记）。
///
/// `repo_label` 非空时覆盖报告与摘要里的仓库标识（`scan-url` 传 URL，
/// 而不是临时克隆目录路径）。
fn run_scan(path: &Path, options: &ScanOptions, repo_label: Option<&str>) -> Result<bool> {
    let ScanOptions {
        ci,
        json,
        quiet,
        max_commits,
        since_days,
        vuln_db,
        rules_file,
        plugins,
        baseline,
        save_baseline,
    } = options;
    let (ci, json, quiet) = (*ci, *json, *quiet);
    let (max_commits, since_days) = (*max_commits, *since_days);
    let repo = GitRepo::open(path)?;
    let mut snap = repo.snapshot()?;
    let provenance = repo.head_provenance()?;
    if let Some(label) = repo_label {
        snap.path = label.to_owned();
    }
    let mut registry = CheckerRegistry::new();
    registry.register(Box::new(BigFilesChecker))?;
    registry.register(Box::new(SecretsChecker))?;
    registry.register(Box::new(ConflictMarkersChecker))?;
    registry.register(Box::new(ZombieBranchesChecker))?;
    registry.register(Box::new(CommitHabitsChecker))?;
    registry.register(Box::new(DepsHealthChecker))?;

    // 自定义规则：文件读取失败 / JSON 非法 / 正则无法编译一律快速失败——
    // 规则是用户显式配置，静默降级会让人误以为规则已生效。
    let custom_rules = match rules_file {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .map_err(|e| RbError::InvalidRule(format!("读取 {}: {e}", p.display())))?;
            load_rules_json(&text)?
        }
        None => Vec::new(),
    };
    // 无规则不注册：否则会把「没有任何规则的维度」错误标记为已覆盖（假满分）。
    let rules_count = custom_rules.len();
    if !custom_rules.is_empty() {
        registry.register(Box::new(CustomRulesChecker::new(custom_rules)?))?;
    }

    // WASM 插件：显式指定的文件必须全部加载成功——加载失败时静默跳过会让
    // 用户误以为检查已生效。插件 id 与内置 / 其它插件冲突同样快速失败。
    let mut plugin_names = Vec::with_capacity(plugins.len());
    for file in plugins {
        let plugin = WasmPlugin::from_file(file)?;
        let manifest = plugin.manifest();
        plugin_names.push(format!("{} ({})", manifest.name, manifest.id));
        registry.register(Box::new(PluginChecker::new(plugin)))?;
    }

    // 基线显式指定：读取 / 解析失败快速失败（退出码 1），不静默当成空基线。
    let baseline = match baseline {
        Some(p) => Some(Baseline::load_from(p)?),
        None => None,
    };

    let history_since = since_days.map(|d| now_secs() - d as i64 * 86_400);
    // 漏洞库是可选增强：显式 --vuln-db 失败快速报错（退出码 1）；未指定时自动
    // 发现可执行文件旁 / 约定资源位置的索引，缺失或损坏仅告警并退回结构检查。
    let vuln_index = match vuln_db {
        Some(p) => {
            let bytes = std::fs::read(p)
                .map_err(|e| rb_core::RbError::VulnDb(format!("读取 {}: {e}", p.display())))?;
            Some(std::sync::Arc::new(rb_core::vuln::load_index_bytes(
                &bytes,
            )?))
        }
        None => load_discovered_vuln_db(&vuln_db_candidate_dirs()),
    };
    let config = rb_core::checker::ScanConfig {
        max_commits,
        history_since,
        vuln_index,
        ..Default::default()
    };
    let mut report = scan_with_progress(path, &registry, None, None, &config)?;
    if let Some(label) = repo_label {
        report.repo_path = label.to_owned();
    }

    let baseline_diff = baseline.as_ref().map(|b| b.diff(&report.findings));
    if let Some(p) = save_baseline {
        let mut saved = Baseline::from_report(&report, now_secs());
        if let Some((commit, branch)) = provenance {
            saved = saved.with_provenance(Some(commit), branch);
        }
        saved.save_to(p)?;
        // 确认信息走 stderr，避免污染 --json 的单行 JSON 输出。
        eprintln!("已保存基线: {}", p.display());
    }

    let critical_count = report
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Critical)
        .count();
    let warning_count = report
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Warning)
        .count();
    let info_count = report
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Info)
        .count();

    // 带基线时门禁只看新增 Critical；未带基线保持既有「任一 Critical」口径。
    let gate_critical = gate_critical_count(critical_count, baseline_diff.as_ref());

    // 限流必须显式告知：否则受限结论会被误读为全量结论。
    let scope = scope_note(max_commits, since_days);

    if json {
        print_json(
            &snap,
            &report,
            critical_count,
            warning_count,
            info_count,
            scope.as_deref(),
            plugin_names.len(),
            baseline_diff.as_ref(),
        );
        return Ok(gate_critical > 0);
    }

    if ci {
        print_ci(
            &snap,
            &report,
            critical_count,
            warning_count,
            info_count,
            scope.as_deref(),
            baseline_diff.as_ref(),
        );
        return Ok(gate_critical > 0);
    }

    if !quiet {
        print_human(
            &snap,
            &report,
            scope.as_deref(),
            rules_count,
            &plugin_names,
            baseline_diff.as_ref(),
        );
    }

    Ok(gate_critical > 0)
}

/// CI 门禁判定的 Critical 数：带基线时为新增 Critical，否则为当前全部 Critical。
fn gate_critical_count(critical_count: usize, diff: Option<&BaselineDiff>) -> usize {
    diff.map(|d| d.new_critical).unwrap_or(critical_count)
}

/// 随包漏洞库索引的约定文件名（明文与 gzip 两种形态）。
const VULN_DB_FILE_NAMES: [&str; 2] = ["vuln-index.jsonl", "vuln-index.jsonl.gz"];

/// 自动发现索引的候选目录（按优先级）：
/// 1. 可执行文件所在目录（三平台 CLI 产物随附索引与服务端同目录）
/// 2. 可执行文件旁 `resources/`（与桌面端资源布局一致的打包约定）
/// 3. `../share/repobalance/`（系统包管理器的约定数据目录）
fn vuln_db_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("resources"));
            if let Some(prefix) = dir.parent() {
                dirs.push(prefix.join("share").join("repobalance"));
            }
        }
    }
    dirs
}

/// 在候选目录中查找第一个存在的约定索引文件（纯路径判断，便于单测）。
fn discover_vuln_db(dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        for name in VULN_DB_FILE_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 加载自动发现的漏洞库索引：缺失 / 损坏告警并返回 `None`，绝不阻断扫描。
fn load_discovered_vuln_db(
    dirs: &[PathBuf],
) -> Option<std::sync::Arc<rb_core::model::vuln::VulnIndex>> {
    let Some(path) = discover_vuln_db(dirs) else {
        eprintln!(
            "警告: 未找到内置漏洞库索引（vuln-index.jsonl / vuln-index.jsonl.gz），跳过漏洞匹配（依赖维度仅做结构检查）"
        );
        return None;
    };
    let loaded = std::fs::read(&path)
        .map_err(|e| format!("读取 {}: {e}", path.display()))
        .and_then(|bytes| rb_core::vuln::load_index_bytes(&bytes).map_err(|e| e.to_string()));
    match loaded {
        Ok(index) => {
            eprintln!(
                "已自动载入漏洞库: {} 条公告（{}）",
                index.len(),
                path.display()
            );
            Some(std::sync::Arc::new(index))
        }
        Err(e) => {
            eprintln!(
                "警告: 内置漏洞库索引不可用（{}），跳过漏洞匹配: {e}",
                path.display()
            );
            None
        }
    }
}

/// 历史范围受限时的告知文案；未限流返回 `None`。
fn scope_note(max_commits: Option<usize>, since_days: Option<u64>) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(n) = max_commits {
        parts.push(format!("最新 {n} 个提交"));
    }
    if let Some(d) = since_days {
        parts.push(format!("最近 {d} 天"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "历史范围: {}（更老的历史未参与本次结论）",
        parts.join(" · ")
    ))
}

fn print_human(
    snap: &rb_core::model::snapshot::RepoSnapshot,
    report: &rb_core::model::report::ScanReport,
    scope: Option<&str>,
    rules_count: usize,
    plugin_names: &[String],
    baseline: Option<&BaselineDiff>,
) {
    if let Some(s) = scope {
        println!("  ⚠ {s}");
    }
    println!("仓衡 (rb) 仓库摘要: {}", snap.path);
    if rules_count > 0 {
        println!("  自定义规则: {rules_count} 条已启用");
    }
    if !plugin_names.is_empty() {
        println!(
            "  WASM 插件: {} 个（{}）",
            plugin_names.len(),
            plugin_names.join("、")
        );
    }
    println!("  提交数: {}", snap.commit_count);
    println!(
        "  分支数: {} ({})",
        snap.branch_count,
        snap.branches.join(", ")
    );
    println!("  文件数: {}", snap.file_count);
    println!("  总大小: {} bytes", snap.total_bytes);
    if !snap.dep_manifests.is_empty() {
        println!("  依赖清单:");
        for m in &snap.dep_manifests {
            println!("    - {m}");
        }
    }

    if report.findings.is_empty() {
        println!("  体检结论: 未发现需要关注的问题");
    } else {
        println!("  体检结论: 共 {} 条 finding", report.findings.len());
        for f in &report.findings {
            let tag = match f.severity {
                Severity::Critical => "[Critical]",
                Severity::Warning => "[Warning] ",
                Severity::Info => "[Info]    ",
            };
            println!("  {tag} {} — {}", f.id, f.title);
            for line in f.evidence.lines() {
                println!("        {line}");
            }
            println!("        建议: {}", f.suggestion);
        }
    }
    if let Some(diff) = baseline {
        println!(
            "  基线对比: 新增 {} 条（Critical {} / Warning {} / Info {}）· 已消除 {} 条 · 既有 {} 条",
            diff.new_count(),
            diff.new_critical,
            diff.new_warning,
            diff.new_info,
            diff.resolved_count(),
            diff.existing_count()
        );
        for f in &diff.new_findings {
            println!("    + [新增] {} — {}", f.id, f.title);
        }
        for f in &diff.resolved_findings {
            println!("    - [已消除] {} — {}", f.id, f.title);
        }
    }
}

fn severity_upper(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "CRITICAL",
        Severity::Warning => "WARNING",
        Severity::Info => "INFO",
    }
}

fn print_ci(
    snap: &rb_core::model::snapshot::RepoSnapshot,
    report: &rb_core::model::report::ScanReport,
    critical: usize,
    warning: usize,
    info: usize,
    scope: Option<&str>,
    baseline: Option<&BaselineDiff>,
) {
    let total_score = report
        .scores
        .total()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "N/A".to_owned());
    println!("== 仓衡 RepoBalance CI 报告 ==");
    println!("仓库: {}", snap.path);
    if let Some(s) = scope {
        println!("范围: {s}");
    }
    println!("总分: {total_score}/100（已覆盖维度平均）");
    println!(
        "发现: {} 条 (Critical={critical}, Warning={warning}, Info={info})",
        report.findings.len()
    );
    if let Some(diff) = baseline {
        println!(
            "基线对比: 新增 {} 条 (Critical={}, Warning={}, Info={}), 已消除 {} 条, 既有 {} 条",
            diff.new_count(),
            diff.new_critical,
            diff.new_warning,
            diff.new_info,
            diff.resolved_count(),
            diff.existing_count()
        );
        if !diff.new_findings.is_empty() {
            println!("--- 新增结论 ---");
            for f in &diff.new_findings {
                let tag = severity_upper(f.severity);
                println!("[NEW][{tag}] {f_id}: {title}", f_id = f.id, title = f.title);
            }
        }
        if !diff.resolved_findings.is_empty() {
            println!("--- 已消除结论 ---");
            for f in &diff.resolved_findings {
                let tag = severity_upper(f.severity);
                println!(
                    "[RESOLVED][{tag}] {f_id}: {title}",
                    f_id = f.id,
                    title = f.title
                );
            }
        }
        if !diff.existing_findings.is_empty() {
            println!("--- 既有结论 ---");
            for f in &diff.existing_findings {
                let tag = severity_upper(f.severity);
                println!(
                    "[EXISTING][{tag}] {f_id}: {title}",
                    f_id = f.id,
                    title = f.title
                );
            }
        }
    } else if !report.findings.is_empty() {
        println!("---");
        for f in &report.findings {
            let tag = severity_upper(f.severity);
            println!("[{tag}] {f_id}: {title}", f_id = f.id, title = f.title);
        }
    }
    if let Some(diff) = baseline {
        if diff.new_critical > 0 {
            eprintln!(
                "CI FAIL: 存在 {} 条新增 Critical 问题（基线对比）",
                diff.new_critical
            );
        } else if critical > 0 {
            println!(
                "CI PASS: 无新增 Critical 问题（基线对比；当前 {critical} 条 Critical 均已在基线中）"
            );
        } else {
            println!("CI PASS: 无新增 Critical 问题（基线对比）");
        }
    } else if critical > 0 {
        eprintln!("CI FAIL: 存在 {critical} 条 Critical 问题");
    } else {
        println!("CI PASS: 无 Critical 问题");
    }
}

fn severity_lower(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

fn finding_brief(f: &Finding) -> serde_json::Value {
    serde_json::json!({
        "id": f.id,
        "severity": severity_lower(f.severity),
        "title": f.title,
    })
}

fn baseline_finding_brief(f: &rb_core::baseline::BaselineFinding) -> serde_json::Value {
    serde_json::json!({
        "id": f.id,
        "severity": severity_lower(f.severity),
        "title": f.title,
    })
}

#[allow(clippy::too_many_arguments)]
fn print_json(
    snap: &rb_core::model::snapshot::RepoSnapshot,
    report: &rb_core::model::report::ScanReport,
    critical: usize,
    warning: usize,
    info: usize,
    scope: Option<&str>,
    plugin_count: usize,
    baseline: Option<&BaselineDiff>,
) {
    println!(
        "{}",
        json_report(
            snap,
            report,
            critical,
            warning,
            info,
            scope,
            plugin_count,
            baseline
        )
    );
}

/// 构造 `--json` 的单行报告 JSON（独立函数便于单测 schemaVersion / 基线字段）。
#[allow(clippy::too_many_arguments)]
fn json_report(
    snap: &rb_core::model::snapshot::RepoSnapshot,
    report: &rb_core::model::report::ScanReport,
    critical: usize,
    warning: usize,
    info: usize,
    scope: Option<&str>,
    plugin_count: usize,
    baseline: Option<&BaselineDiff>,
) -> String {
    let total_score = report.scores.total().map(serde_json::Value::from);
    let findings: Vec<serde_json::Value> = report.findings.iter().map(finding_brief).collect();
    let timings: Vec<serde_json::Value> = report
        .checker_timings
        .iter()
        .map(|t| {
            serde_json::json!({
                "checkerId": t.checker_id,
                "durationMs": t.duration_ms,
            })
        })
        .collect();
    let skipped = &report.content_skipped;
    let baseline_json = match baseline {
        Some(diff) => serde_json::json!({
            "baselineFindingCount": diff.baseline_finding_count,
            "currentFindingCount": diff.current_finding_count,
            "newCount": diff.new_count(),
            "resolvedCount": diff.resolved_count(),
            "existingCount": diff.existing_count(),
            "newCriticalCount": diff.new_critical,
            "newWarningCount": diff.new_warning,
            "newInfoCount": diff.new_info,
            "new": diff.new_findings.iter().map(finding_brief).collect::<Vec<_>>(),
            "resolved": diff.resolved_findings.iter().map(baseline_finding_brief).collect::<Vec<_>>(),
            "existing": diff.existing_findings.iter().map(finding_brief).collect::<Vec<_>>(),
        }),
        None => serde_json::Value::Null,
    };
    let schema_version = if report.schema_version.is_empty() {
        rb_core::model::report::REPORT_SCHEMA_VERSION
    } else {
        report.schema_version.as_str()
    };
    let report_json = serde_json::json!({
        "schemaVersion": schema_version,
        "repo": snap.path,
        "totalScore": total_score.unwrap_or(serde_json::Value::Null),
        "findingCount": report.findings.len(),
        "critical": critical,
        "warning": warning,
        "info": info,
        "scope": scope,
        "pluginCount": plugin_count,
        "checkerTimings": timings,
        "contentSkipped": {
            "oversized": skipped.oversized,
            "budgetExhausted": skipped.budget_exhausted,
            "binary": skipped.binary,
            "readError": skipped.read_error,
        },
        "baseline": baseline_json,
        "findings": findings,
    });
    serde_json::to_string(&report_json).unwrap_or_else(|_| "{}".to_owned())
}

/// 当前 Unix 秒（系统调用失败时回退 0——仅用于时间窗换算，不参与结论）。
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// 用法提示路径统一为非零退出码。
/// `rb ignore <path>`：只读校验仓库根的忽略规则（不写入、不改动仓库）。
///
/// 与 GUI 编辑器「试算」的静态检查同一口径：把「写了却不会生效」的规则
/// 在进入版本库之前暴露出来（这类规则不会报错，只会静默失效）。
fn cmd_ignore(path: &Path) -> ExitCode {
    let file = path.join(rb_core::ignore::IGNORE_FILE_NAME);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "{} 未找到：当前仅 {} 条内置默认忽略生效",
                rb_core::ignore::IGNORE_FILE_NAME,
                rb_core::ignore::default_patterns().len()
            );
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("读取 {} 失败: {e}", rb_core::ignore::IGNORE_FILE_NAME);
            return ExitCode::FAILURE;
        }
    };

    let user_rules = text
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .count();
    println!(
        "{}：{} 条用户规则 + {} 条内置默认忽略",
        file.display(),
        user_rules,
        rb_core::ignore::default_patterns().len()
    );

    let lints = rb_core::ignore::lint(&text);
    if lints.is_empty() {
        println!("规则检查通过：没有「写了却不会生效」的规则");
        return ExitCode::SUCCESS;
    }
    for l in &lints {
        let why = match l.kind {
            rb_core::ignore::IgnoreLintKind::EmptyPattern => "不含有效路径段，永不匹配任何文件",
            rb_core::ignore::IgnoreLintKind::Backslash => "使用反斜杠分隔，请改用正斜杠 /",
            rb_core::ignore::IgnoreLintKind::Duplicate => "与前面某条规则重复，前面那条无实际效果",
            rb_core::ignore::IgnoreLintKind::EmptySegment => {
                "含空路径段（如 a//b），永不匹配任何文件"
            }
        };
        eprintln!("第 {} 行 `{}`：{why}", l.line, l.pattern);
    }
    eprintln!("共 {} 处可疑规则", lints.len());
    ExitCode::FAILURE
}

/// `rb plugin <file>`：只读校验 WASM 检查器插件。
///
/// 加载语义与扫描时完全一致（无宿主导入、ABI 版本、元数据约束），
/// 便于插件作者在提交前自检，也便于 CI 对插件产物做门禁。
fn cmd_plugin(file: &Path) -> ExitCode {
    match WasmPlugin::from_file(file) {
        Ok(plugin) => {
            let manifest = plugin.manifest();
            let version = if manifest.version.is_empty() {
                "—"
            } else {
                manifest.version.as_str()
            };
            println!("插件: {} ({}) v{version}", manifest.name, manifest.id);
            println!("ABI: v{}", manifest.abi);
            println!("注册 id: {}", plugin.checker_id());
            println!("主维度: {:?}", manifest.category);
            println!("覆盖维度: {:?}", manifest.effective_categories());
            if !manifest.description.is_empty() {
                println!("说明: {}", manifest.description);
            }
            let plan = serde_json::to_string(&manifest.plan).unwrap_or_else(|_| "[]".to_owned());
            println!("切片计划: {plan}");
            println!(
                "校验通过：可在 `rb scan <path> --plugin {}` 中使用",
                file.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("插件校验失败: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `rb baseline diff`：比较两份基线文件（目标分支 vs PR），用于 PR 评审。
///
/// 只读：不写任何文件、不扫描仓库。`accepted` 是 PR 新纳入基线的结论，
/// `removed` 是 PR 不再保留的结论；退出码只反映参数 / 读取 / 解析是否成功，
/// 是否接受 Critical 由评审者决定（Action 会单独输出 accepted Critical 计数）。
fn cmd_baseline(args: Vec<String>) -> ExitCode {
    let Some(sub) = args.first() else {
        baseline_usage();
        return ExitCode::from(1);
    };
    if sub == "--help" || sub == "-h" {
        baseline_usage();
        return ExitCode::from(1);
    }
    if sub != "diff" {
        eprintln!("未知 baseline 子命令: {sub}");
        baseline_usage();
        return ExitCode::from(1);
    }
    let parsed = match parse_baseline_diff_args(&args[1..]) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("{e}");
            baseline_usage();
            return ExitCode::from(1);
        }
    };
    let base = match Baseline::load_from(&parsed.base) {
        Ok(baseline) => baseline,
        Err(e) => {
            eprintln!("错误: {e}");
            return ExitCode::from(1);
        }
    };
    let head = match Baseline::load_from(&parsed.head) {
        Ok(baseline) => baseline,
        Err(e) => {
            eprintln!("错误: {e}");
            return ExitCode::from(1);
        }
    };
    let change = base.diff_baseline(&head);
    if parsed.json {
        println!(
            "{}",
            baseline_change_json(&base, &head, &parsed.base, &parsed.head, &change)
        );
    } else if parsed.markdown {
        print!("{}", baseline_change_markdown(&base, &head, &change));
    } else {
        print_baseline_change_human(&change);
    }
    ExitCode::SUCCESS
}

#[derive(Debug)]
struct BaselineDiffArgs {
    base: PathBuf,
    head: PathBuf,
    json: bool,
    markdown: bool,
}

fn parse_baseline_diff_args(args: &[String]) -> std::result::Result<BaselineDiffArgs, String> {
    let mut base = None;
    let mut head = None;
    let mut json = false;
    let mut markdown = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--base" => {
                i += 1;
                let Some(raw) = args.get(i) else {
                    return Err("--base 需要基线文件路径参数".to_owned());
                };
                base = Some(PathBuf::from(raw));
            }
            "--head" => {
                i += 1;
                let Some(raw) = args.get(i) else {
                    return Err("--head 需要基线文件路径参数".to_owned());
                };
                head = Some(PathBuf::from(raw));
            }
            "--json" => json = true,
            "--markdown" => markdown = true,
            other => return Err(format!("未知选项: {other}")),
        }
        i += 1;
    }
    let Some(base) = base else {
        return Err("缺少 --base <目标分支基线>".to_owned());
    };
    let Some(head) = head else {
        return Err("缺少 --head <PR 基线>".to_owned());
    };
    if json && markdown {
        return Err("--json 与 --markdown 不能同时使用".to_owned());
    }
    Ok(BaselineDiffArgs {
        base,
        head,
        json,
        markdown,
    })
}

fn baseline_usage() {
    eprintln!("用法: rb baseline diff --base <base.json> --head <head.json> [--json|--markdown]");
    eprintln!();
    eprintln!("  --base FILE      目标分支基线（如 git show origin/main:.repobalance/baseline.json > base.json）");
    eprintln!("  --head FILE      PR 中的基线（如 .repobalance/baseline.json）");
    eprintln!("  --json           单行 JSON 输出（供 CI / Action 解析）");
    eprintln!("  --markdown       Markdown 输出（可直接贴到 PR 评论）");
    eprintln!();
    eprintln!("退出码: 0 成功（无变更也返回 0）；1 参数 / 读取 / 解析失败");
}

fn print_baseline_change_human(change: &BaselineChange) {
    println!(
        "基线变更: 接受 {} 条（Critical {} / Warning {} / Info {}）· 移除 {} 条（Critical {} / Warning {} / Info {}）",
        change.accepted_count(),
        change.accepted_critical,
        change.accepted_warning,
        change.accepted_info,
        change.removed_count(),
        change.removed_critical,
        change.removed_warning,
        change.removed_info
    );
    if change.is_empty() {
        println!("  （两份基线没有 id 级变化）");
        return;
    }
    for f in &change.accepted {
        println!(
            "  + [ACCEPTED][{}] {} — {}",
            severity_upper(f.severity),
            f.id,
            f.title
        );
    }
    for f in &change.removed {
        println!(
            "  - [REMOVED][{}] {} — {}",
            severity_upper(f.severity),
            f.id,
            f.title
        );
    }
}

fn baseline_meta_json(baseline: &Baseline, path: &Path) -> serde_json::Value {
    serde_json::json!({
        "path": path.display().to_string(),
        "repoPath": &baseline.repo_path,
        "createdAt": baseline.created_at,
        "totalScore": baseline.total_score,
        "commit": &baseline.commit,
        "branch": &baseline.branch,
        "findingCount": baseline.findings.len(),
    })
}

fn baseline_change_json(
    base: &Baseline,
    head: &Baseline,
    base_path: &Path,
    head_path: &Path,
    change: &BaselineChange,
) -> String {
    let value = serde_json::json!({
        "schemaVersion": BASELINE_SCHEMA_VERSION,
        "base": baseline_meta_json(base, base_path),
        "head": baseline_meta_json(head, head_path),
        "acceptedCount": change.accepted_count(),
        "removedCount": change.removed_count(),
        "acceptedCriticalCount": change.accepted_critical,
        "acceptedWarningCount": change.accepted_warning,
        "acceptedInfoCount": change.accepted_info,
        "removedCriticalCount": change.removed_critical,
        "removedWarningCount": change.removed_warning,
        "removedInfoCount": change.removed_info,
        "accepted": change.accepted.iter().map(baseline_finding_brief).collect::<Vec<_>>(),
        "removed": change.removed.iter().map(baseline_finding_brief).collect::<Vec<_>>(),
    });
    serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned())
}

fn baseline_change_markdown(base: &Baseline, head: &Baseline, change: &BaselineChange) -> String {
    let mut lines = vec![
        "## 🔄 仓衡基线变更".to_owned(),
        String::new(),
        format!(
            "- 目标基线：{} 条结论{}",
            base.findings.len(),
            baseline_origin_note(base)
        ),
        format!(
            "- PR 基线：{} 条结论{}",
            head.findings.len(),
            baseline_origin_note(head)
        ),
        format!(
            "- 接受 {} 条（Critical {} / Warning {} / Info {}）",
            change.accepted_count(),
            change.accepted_critical,
            change.accepted_warning,
            change.accepted_info
        ),
        format!(
            "- 移除 {} 条（Critical {} / Warning {} / Info {}）",
            change.removed_count(),
            change.removed_critical,
            change.removed_warning,
            change.removed_info
        ),
    ];
    if change.accepted_critical > 0 {
        lines.push(String::new());
        lines.push(format!(
            "> ⚠ 本 PR 将 {} 条 Critical 纳入基线，请评审确认这是有意接受。",
            change.accepted_critical
        ));
    }
    lines.push(String::new());
    if change.is_empty() {
        lines.push("两份基线没有 id 级变化。".to_owned());
    } else {
        push_baseline_table(&mut lines, "### ✅ 接受（新增到基线）", &change.accepted);
        push_baseline_table(&mut lines, "### 🗑 移除（不再保留在基线）", &change.removed);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn baseline_origin_note(baseline: &Baseline) -> String {
    let mut parts = Vec::new();
    if let Some(commit) = &baseline.commit {
        let short: String = commit.chars().take(7).collect();
        parts.push(format!("commit `{}`", md_cell(&short)));
    }
    if let Some(branch) = &baseline.branch {
        parts.push(format!("分支 `{}`", md_cell(branch)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("（{}）", parts.join(" · "))
    }
}

fn push_baseline_table(lines: &mut Vec<String>, title: &str, items: &[BaselineFinding]) {
    lines.push(format!("{title}：{} 条", items.len()));
    lines.push(String::new());
    if items.is_empty() {
        lines.push("无。".to_owned());
        lines.push(String::new());
        return;
    }
    lines.push("| 严重度 | 问题 |".to_owned());
    lines.push("|---|---|".to_owned());
    for f in items {
        lines.push(format!(
            "| {} {} | `{}` {} |",
            severity_icon(f.severity),
            severity_lower(f.severity),
            md_cell(&f.id),
            md_cell(&f.title)
        ));
    }
    lines.push(String::new());
}

fn severity_icon(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "🔴",
        Severity::Warning => "🟠",
        Severity::Info => "🔵",
    }
}

fn md_cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace(['\r', '\n'], " ")
        .replace('`', "'")
}

fn usage() -> ExitCode {
    eprintln!("用法: rb scan <path> [选项]");
    eprintln!("      rb scan-url <url> [选项]");
    eprintln!("      rb ignore <path>");
    eprintln!("      rb plugin <file.wasm>");
    eprintln!("      rb baseline diff --base <base.json> --head <head.json> [--json|--markdown]");
    eprintln!();
    eprintln!("选项:");
    eprintln!("  --ci              CI 模式：简洁输出，Critical 存在时退出码 2");
    eprintln!("  --json            JSON 模式：单行 JSON 输出");
    eprintln!("  --quiet           静默模式：不输出详情，仅按退出码反映结果");
    eprintln!("  --max-commits N   只遍历最新 N 个提交（大仓库提速，默认不限）");
    eprintln!("  --since-days N    只遍历最近 N 天的提交（大仓库提速，默认不限）");
    eprintln!("  --vuln-db FILE    离线漏洞库索引（JSONL / .jsonl.gz）；不指定则自动发现内置索引");
    eprintln!("  --rules FILE      自定义规则（JSON 数组）；不指定则不启用自定义规则");
    eprintln!("  --plugin FILE     WASM 检查器插件（可重复）；加载失败即退出码 1");
    eprintln!("  --baseline FILE   基线文件：按 finding id 对比输出新增 / 已消除 / 既有");
    eprintln!("  --save-baseline FILE");
    eprintln!("                    将本次扫描结论原子写入基线文件（显式触发；约定路径 .repobalance/baseline.json）");
    eprintln!();
    eprintln!("scan-url 专用:");
    eprintln!("  --depth N         浅克隆深度（默认 1，即只取最新一次提交）");
    eprintln!();
    eprintln!("退出码（scan / scan-url）:");
    eprintln!("  0  无 Critical 问题（带 --baseline 时为无新增 Critical）");
    eprintln!("  1  运行错误");
    eprintln!("  2  存在 Critical 问题（带 --baseline 时为存在新增 Critical）");
    eprintln!();
    eprintln!("退出码（rb ignore）:");
    eprintln!("  0  规则检查通过（或仓库未配置忽略规则）");
    eprintln!("  1  存在「写了却不会生效」的可疑规则 / 读取失败");
    eprintln!();
    eprintln!("退出码（rb plugin）:");
    eprintln!("  0  插件校验通过");
    eprintln!("  1  WASM / 元数据 / ABI 校验失败");
    eprintln!();
    eprintln!("退出码（rb baseline diff）:");
    eprintln!("  0  比较成功（无变更也返回 0）");
    eprintln!("  1  参数 / 基线读取 / 解析失败");
    ExitCode::from(1)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use rb_core::baseline::{BaselineFinding, BASELINE_SCHEMA_VERSION};
    use rb_core::model::finding::Category;
    use rb_core::model::report::{ScanReport, Scores};
    use rb_core::model::snapshot::RepoSnapshot;

    fn finding(id: &str, severity: Severity) -> Finding {
        Finding {
            id: id.into(),
            severity,
            category: Category::Structure,
            title: format!("title {id}"),
            evidence: "evidence".into(),
            suggestion: "suggestion".into(),
        }
    }

    fn snapshot(path: &str) -> RepoSnapshot {
        RepoSnapshot {
            path: path.into(),
            branch_count: 1,
            branches: vec!["main".into()],
            commit_count: 1,
            recent_commits: Vec::new(),
            file_count: 1,
            total_bytes: 1,
            dep_manifests: Vec::new(),
        }
    }

    fn report(findings: Vec<Finding>) -> ScanReport {
        ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings,
            scores: Scores {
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
            engine_version: "0.5.0".into(),
        }
    }

    /// 带基线时门禁只按新增 Critical 判定；未带基线保持任一 Critical 口径。
    #[test]
    fn 门禁口径_带基线仅看新增Critical() {
        let baseline = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: Some("base-sha".into()),
            branch: Some("main".into()),
            total_score: Some(85),
            findings: vec![BaselineFinding {
                id: "old.critical".into(),
                severity: Severity::Critical,
                category: Some(Category::Security),
                title: "old".into(),
            }],
        };
        let existing_only = baseline.diff(&[finding("old.critical", Severity::Critical)]);
        assert_eq!(existing_only.new_critical, 0);
        assert_eq!(
            gate_critical_count(1, Some(&existing_only)),
            0,
            "既有 Critical 在带基线时不应失败"
        );
        assert_eq!(
            gate_critical_count(1, None),
            1,
            "未带基线时任一 Critical 都应失败"
        );

        let with_new = baseline.diff(&[
            finding("old.critical", Severity::Critical),
            finding("new.critical", Severity::Critical),
            finding("new.warning", Severity::Warning),
        ]);
        assert_eq!(gate_critical_count(2, Some(&with_new)), 1);
    }

    /// `--json` 顶层含 schemaVersion；无基线时 baseline 为 null，有基线时携带三类 diff。
    #[test]
    fn json报告_含schemaVersion与基线字段() {
        let snap = snapshot("/tmp/demo");
        let rep = report(vec![
            finding("old.critical", Severity::Critical),
            finding("new.warning", Severity::Warning),
        ]);
        let no_baseline = json_report(&snap, &rep, 1, 1, 0, None, 0, None);
        let value: serde_json::Value = serde_json::from_str(&no_baseline).unwrap();
        assert_eq!(value["schemaVersion"], "1");
        assert!(value["baseline"].is_null());
        assert_eq!(value["findings"][0]["id"], "old.critical");

        let baseline = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: Some("base-sha".into()),
            branch: Some("main".into()),
            total_score: Some(85),
            findings: vec![
                BaselineFinding {
                    id: "old.critical".into(),
                    severity: Severity::Critical,
                    category: Some(Category::Security),
                    title: "old".into(),
                },
                BaselineFinding {
                    id: "resolved.info".into(),
                    severity: Severity::Info,
                    category: Some(Category::Structure),
                    title: "resolved".into(),
                },
            ],
        };
        let diff = baseline.diff(&rep.findings);
        let with_baseline = json_report(&snap, &rep, 1, 1, 0, None, 0, Some(&diff));
        let value: serde_json::Value = serde_json::from_str(&with_baseline).unwrap();
        let base = &value["baseline"];
        assert_eq!(base["baselineFindingCount"], 2);
        assert_eq!(base["currentFindingCount"], 2);
        assert_eq!(base["newCount"], 1);
        assert_eq!(base["resolvedCount"], 1);
        assert_eq!(base["existingCount"], 1);
        assert_eq!(base["newCriticalCount"], 0);
        assert_eq!(base["new"][0]["id"], "new.warning");
        assert_eq!(base["resolved"][0]["id"], "resolved.info");
        assert_eq!(base["existing"][0]["id"], "old.critical");
    }

    fn baseline_for_diff(findings: Vec<BaselineFinding>, commit: &str) -> Baseline {
        Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: Some(commit.into()),
            branch: Some("main".into()),
            total_score: Some(80),
            findings,
        }
    }

    /// `rb baseline diff` 的 JSON / Markdown 输出：接受 / 移除计数与表格转义。
    #[test]
    fn 基线diff_JSON与Markdown输出() {
        let base = baseline_for_diff(
            vec![
                BaselineFinding {
                    id: "keep.id".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "既有".into(),
                },
                BaselineFinding {
                    id: "removed.id".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "已整改".into(),
                },
            ],
            "base-sha-1234567",
        );
        let head = baseline_for_diff(
            vec![
                BaselineFinding {
                    id: "keep.id".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "既有".into(),
                },
                BaselineFinding {
                    id: "accepted|id".into(),
                    severity: Severity::Critical,
                    category: Some(Category::Security),
                    title: "接受 | 换行\n标题".into(),
                },
            ],
            "head-sha-7654321",
        );
        let change = base.diff_baseline(&head);
        let json = baseline_change_json(
            &base,
            &head,
            Path::new("base.json"),
            Path::new("head.json"),
            &change,
        );
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["schemaVersion"], "1");
        assert_eq!(value["base"]["findingCount"], 2);
        assert_eq!(value["base"]["commit"], "base-sha-1234567");
        assert_eq!(value["head"]["branch"], "main");
        assert_eq!(value["acceptedCount"], 1);
        assert_eq!(value["removedCount"], 1);
        assert_eq!(value["acceptedCriticalCount"], 1);
        assert_eq!(value["removedWarningCount"], 1);
        assert_eq!(value["accepted"][0]["id"], "accepted|id");
        assert_eq!(value["removed"][0]["id"], "removed.id");

        let markdown = baseline_change_markdown(&base, &head, &change);
        assert!(markdown.contains("## 🔄 仓衡基线变更"), "{markdown}");
        assert!(markdown.contains("接受 1 条（Critical 1"), "{markdown}");
        assert!(markdown.contains("移除 1 条"), "{markdown}");
        assert!(
            markdown.contains("### ✅ 接受（新增到基线）：1 条"),
            "{markdown}"
        );
        assert!(
            markdown.contains("### 🗑 移除（不再保留在基线）：1 条"),
            "{markdown}"
        );
        assert!(
            markdown.contains("本 PR 将 1 条 Critical 纳入基线"),
            "{markdown}"
        );
        assert!(markdown.contains("commit `base-sh`"), "{markdown}");
        // 表格单元格转义：竖线 / 换行 / 反引号不得破坏 Markdown 结构。
        assert!(markdown.contains("accepted\\|id"), "{markdown}");
        assert!(markdown.contains("接受 \\| 换行 标题"), "{markdown}");
        assert!(!markdown.contains("接受 | 换行\n标题"), "{markdown}");
    }

    /// 基线来源字段（commit / branch）同样不得以反引号 / 换行 / 竖线破坏 Markdown。
    #[test]
    fn 基线来源字段转义防破坏Markdown() {
        let mut base = baseline_for_diff(vec![], "abc`def1234567");
        base.branch = Some("feat/`x`\n|y".into());
        let head = baseline_for_diff(vec![], "head-sha-7654321");
        let change = base.diff_baseline(&head);
        let markdown = baseline_change_markdown(&base, &head, &change);
        assert!(markdown.contains("commit `abc'def`"), "{markdown}");
        assert!(markdown.contains("分支 `feat/'x' \\|y`"), "{markdown}");
        assert!(!markdown.contains("feat/`x`\n|y"), "{markdown}");
    }

    /// `rb baseline diff` 参数解析：必填项、互斥输出与未知选项。
    #[test]
    fn 基线diff_参数解析() {
        let ok = parse_baseline_diff_args(&[
            "--base".into(),
            "base.json".into(),
            "--head".into(),
            "head.json".into(),
            "--json".into(),
        ])
        .unwrap();
        assert_eq!(ok.base, PathBuf::from("base.json"));
        assert_eq!(ok.head, PathBuf::from("head.json"));
        assert!(ok.json);
        assert!(!ok.markdown);

        assert!(
            parse_baseline_diff_args(&["--base".into(), "b.json".into()])
                .unwrap_err()
                .contains("--head")
        );
        assert!(
            parse_baseline_diff_args(&["--head".into(), "h.json".into()])
                .unwrap_err()
                .contains("--base")
        );
        assert!(parse_baseline_diff_args(&[
            "--base".into(),
            "b.json".into(),
            "--head".into(),
            "h.json".into(),
            "--json".into(),
            "--markdown".into(),
        ])
        .unwrap_err()
        .contains("不能同时"));
        assert!(parse_baseline_diff_args(&["--unknown".into()])
            .unwrap_err()
            .contains("未知选项"));
    }

    /// 最小 git 仓库夹具：初始化并提交一个文件。
    fn init_repo(dir: &Path, files: &[(&str, &[u8])], msg: &str) {
        let repo = git2::Repository::init(dir).unwrap();
        let mut index = repo.index().unwrap();
        for (path, content) in files {
            let full = dir.join(path);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&full, content).unwrap();
            index.add_path(Path::new(path)).unwrap();
        }
        let tree_id = index.write_tree().unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::new(
            "fixture",
            "fixture@test.local",
            &git2::Time::new(1_700_000_000, 0),
        )
        .unwrap();
        let parent = match repo.head() {
            Ok(head) => Some(repo.find_commit(head.target().unwrap()).unwrap()),
            Err(_) => None,
        };
        let parents: Vec<_> = parent.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &parents)
            .unwrap();
    }

    fn commit_change(dir: &Path, files: &[(&str, &[u8])], remove: Option<&str>, msg: &str) {
        let repo = git2::Repository::open(dir).unwrap();
        let mut index = repo.index().unwrap();
        for (path, content) in files {
            let full = dir.join(path);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&full, content).unwrap();
            index.add_path(Path::new(path)).unwrap();
        }
        if let Some(path) = remove {
            std::fs::remove_file(dir.join(path)).unwrap();
            index.remove_path(Path::new(path)).unwrap();
        }
        let tree_id = index.write_tree().unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::new(
            "fixture",
            "fixture@test.local",
            &git2::Time::new(1_700_000_060, 0),
        )
        .unwrap();
        let parent = repo
            .find_commit(repo.head().unwrap().target().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &[&parent])
            .unwrap();
    }

    fn options_for(baseline: Option<PathBuf>, save_baseline: Option<PathBuf>) -> ScanOptions {
        ScanOptions {
            ci: true,
            json: false,
            quiet: false,
            max_commits: None,
            since_days: None,
            vuln_db: None,
            rules_file: None,
            plugins: Vec::new(),
            baseline,
            save_baseline,
        }
    }

    /// 端到端：显式保存基线 → 仓库新增 Critical → 带基线按新增判定；
    /// 基线更新后同一 Critical 不再导致失败（退出码口径）。
    #[test]
    fn 基线端到端_保存后仅新增Critical导致失败() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo, &[("README.md", b"hello")], "init");
        let baseline_path = dir.path().join(".repobalance/baseline.json");

        // 1) 空结论基线：保存成功、无 Critical。
        let ok = run_scan(&repo, &options_for(None, Some(baseline_path.clone())), None).unwrap();
        assert!(!ok);
        assert!(baseline_path.is_file());

        // 2) 引入历史大文件（工作区已删除 → Critical）但尚未更新基线：新增 Critical → 失败。
        let big = vec![b'x'; 1_100_000];
        commit_change(&repo, &[("big.bin", &big)], None, "add big file");
        commit_change(&repo, &[], Some("big.bin"), "remove big file");
        let failed =
            run_scan(&repo, &options_for(Some(baseline_path.clone()), None), None).unwrap();
        assert!(failed, "新增 Critical 应导致退出码 2");

        // 3) 重新保存基线（无 --baseline 时仍按任一 Critical 口径失败，但基线落盘）。
        let failed_save =
            run_scan(&repo, &options_for(None, Some(baseline_path.clone())), None).unwrap();
        assert!(failed_save);
        let saved = Baseline::load_from(&baseline_path).unwrap();
        assert!(saved
            .findings
            .iter()
            .any(|f| f.id == "big-files.history:big.bin"));
        assert!(saved.commit.is_some(), "基线应记录 HEAD 提交");
        assert!(saved.branch.is_some(), "基线应记录当前分支");

        // 4) 同一 Critical 已在基线中：带基线不再失败。
        let passed =
            run_scan(&repo, &options_for(Some(baseline_path.clone()), None), None).unwrap();
        assert!(!passed, "既有 Critical 在带基线时不应失败");
    }

    /// 显式 --baseline 文件不存在时快速失败（main 映射退出码 1）。
    #[test]
    fn 基线缺失_返回错误() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo, &[("README.md", b"hello")], "init");
        let err = run_scan(
            &repo,
            &options_for(Some(dir.path().join("missing.json")), None),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("基线"), "{err}");
    }

    /// 自动发现：按候选目录优先级查找约定文件名；缺失返回 None。
    #[test]
    fn 自动发现漏洞库_按目录优先级查找() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("bin");
        let second = root.path().join("bin/resources");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        assert!(discover_vuln_db(&[first.clone(), second.clone()]).is_none());

        std::fs::write(second.join("vuln-index.jsonl.gz"), b"gz").unwrap();
        assert_eq!(
            discover_vuln_db(&[first.clone(), second.clone()]),
            Some(second.join("vuln-index.jsonl.gz"))
        );
        // 同目录明文优先于 gz，前序目录优先于后序目录。
        std::fs::write(second.join("vuln-index.jsonl"), b"jsonl").unwrap();
        assert_eq!(
            discover_vuln_db(&[first.clone(), second.clone()]),
            Some(second.join("vuln-index.jsonl"))
        );
        std::fs::write(first.join("vuln-index.jsonl.gz"), b"gz").unwrap();
        assert_eq!(
            discover_vuln_db(&[first.clone(), second]),
            Some(first.join("vuln-index.jsonl.gz"))
        );
    }

    /// 自动发现索引：gzip / 明文均可载入；损坏或缺失告警并返回 None（不中断扫描）。
    #[test]
    fn 自动发现漏洞库_支持gz且损坏不阻断() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("cli");
        std::fs::create_dir_all(&dir).unwrap();
        let jsonl = concat!(
            "# repobalance-vuln-index version=v0.6.0 updated=2026-12-20 ecosystems=npm\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n"
        );
        let gz_path = dir.join("vuln-index.jsonl.gz");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(jsonl.as_bytes()).unwrap();
        std::fs::write(&gz_path, encoder.finish().unwrap()).unwrap();
        let loaded = load_discovered_vuln_db(std::slice::from_ref(&dir)).unwrap();
        assert_eq!(loaded.len(), 1);

        // 损坏的 gz：告警并退回无索引，不 panic、不返回 Some。
        std::fs::remove_file(&gz_path).unwrap();
        std::fs::write(dir.join("vuln-index.jsonl.gz"), b"not gzip at all").unwrap();
        assert!(load_discovered_vuln_db(std::slice::from_ref(&dir)).is_none());

        // 目录里没有索引：返回 None。
        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(load_discovered_vuln_db(&[empty]).is_none());
    }
}
