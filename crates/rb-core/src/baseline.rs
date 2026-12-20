//! Report as Code 基线（MVP）：把一次扫描的结论按 finding id 固化为仓库内基线，
//! 后续扫描以基线对齐得到「新增 / 已消除 / 既有」三类结果。
//!
//! # 口径
//! - **按 finding id 对齐**：id 是检查器输出的稳定标识（`checker.kind:scope`），
//!   不含行号 / 时间等易变信息；同一 id 视为同一问题，即使证据文字变化也不重复报新增。
//! - **基线只由显式 `--save-baseline` 写入**：CLI 是仓库内除 `.repobalance-ignore`
//!   外的第二种可选写入；写入采用同目录临时文件 + rename 原子替换，失败不破坏旧文件。
//! - **旧格式兼容**：基线文件自身带 `schemaVersion`，读取时校验完全匹配；
//!   省略 `schemaVersion` 时按当前版本兼容读取。
//! - **纯计算 + 显式落盘**：diff 是纯函数，供 CLI / Action / 测试复用；落盘辅助函数
//!   与 `ignore::IgnoreRule::save_to` 同一分层先例。

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::RbError;
use crate::model::finding::{Category, Finding, Severity};
use crate::model::report::ScanReport;

/// 基线文件格式版本。
pub const BASELINE_SCHEMA_VERSION: &str = "1";

/// 约定基线路径（相对被扫描仓库根目录；仅作默认值建议，CLI 不强制路径）。
pub const DEFAULT_BASELINE_REL_PATH: &str = ".repobalance/baseline.json";

fn default_baseline_schema_version() -> String {
    BASELINE_SCHEMA_VERSION.to_owned()
}

fn default_baseline_severity() -> Severity {
    Severity::Warning
}

/// 基线中的一条 finding 元数据（按 id 对齐；severity/title 用于展示已消除项）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineFinding {
    /// finding id（对齐键）。
    pub id: String,
    /// 严重程度；缺省按 Warning 兼容手写 / 未来精简基线。
    #[serde(default = "default_baseline_severity")]
    pub severity: Severity,
    /// 所属维度；旧 / 精简基线可缺省。
    #[serde(default)]
    pub category: Option<Category>,
    /// 标题；缺省为空字符串。
    #[serde(default)]
    pub title: String,
}

impl BaselineFinding {
    fn from_finding(f: &Finding) -> Self {
        Self {
            id: f.id.clone(),
            severity: f.severity,
            category: Some(f.category),
            title: f.title.clone(),
        }
    }
}

/// 仓库内基线文件结构（`schemaVersion` + 扫描时的结论快照）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Baseline {
    /// 基线格式版本（当前 [`BASELINE_SCHEMA_VERSION`]）。
    #[serde(default = "default_baseline_schema_version")]
    pub schema_version: String,
    /// 保存基线时的 Unix 时间戳（秒）。
    #[serde(default)]
    pub created_at: i64,
    /// 保存基线时的仓库标识（仅记录，不参与 diff）。
    #[serde(default)]
    pub repo_path: String,
    /// 保存基线时的 HEAD 提交 SHA（可选；用于 PR 评审追溯基线来源）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// 保存基线时的当前分支名（可选；detached HEAD / 空仓库为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// 保存基线时的总分（全部维度 N/A 时为 `None`）。
    #[serde(default)]
    pub total_score: Option<u8>,
    /// 基线结论（保持报告中的顺序）。
    pub findings: Vec<BaselineFinding>,
}

impl Baseline {
    /// 由扫描报告构造基线。
    pub fn from_report(report: &ScanReport, created_at: i64) -> Self {
        Self {
            schema_version: BASELINE_SCHEMA_VERSION.to_owned(),
            created_at,
            repo_path: report.repo_path.clone(),
            commit: None,
            branch: None,
            total_score: report.scores.total(),
            findings: report
                .findings
                .iter()
                .map(BaselineFinding::from_finding)
                .collect(),
        }
    }

    /// 附加基线来源信息（HEAD 提交 / 分支）；仅记录，不参与 diff。
    pub fn with_provenance(mut self, commit: Option<String>, branch: Option<String>) -> Self {
        self.commit = commit;
        self.branch = branch;
        self
    }

    /// 校验基线格式版本。
    pub fn validate(&self) -> Result<(), RbError> {
        if self.schema_version != BASELINE_SCHEMA_VERSION {
            return Err(RbError::Baseline(format!(
                "基线 schemaVersion 为 `{}`，当前仅支持 `{BASELINE_SCHEMA_VERSION}`",
                self.schema_version
            )));
        }
        Ok(())
    }

    /// 从文件读取并解析基线（不存在 / JSON 非法 / 版本不支持均返回明确错误）。
    pub fn load_from(path: &Path) -> Result<Self, RbError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| RbError::Baseline(format!("读取 {}: {e}", path.display())))?;
        let baseline: Self = serde_json::from_str(&text)
            .map_err(|e| RbError::Baseline(format!("解析 {} 失败: {e}", path.display())))?;
        baseline
            .validate()
            .map_err(|e| RbError::Baseline(format!("{}: {e}", path.display())))?;
        Ok(baseline)
    }

    /// 原子写入基线文件（同目录唯一临时文件 + rename）。
    ///
    /// 父目录不存在时自动创建（如首次写入 `.repobalance/baseline.json`）；
    /// 临时文件写入 / 同步 / rename 任一步失败都会清理临时文件且保留原基线。
    pub fn save_to(&self, path: &Path) -> Result<(), RbError> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| RbError::Baseline(format!("序列化基线失败: {e}")))?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                RbError::Baseline(format!("创建基线目录 {} 失败: {e}", parent.display()))
            })?;
        }
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut tmp = tempfile::Builder::new()
            .prefix(".repobalance-baseline-")
            .suffix(".tmp")
            .tempfile_in(dir)
            .map_err(|e| {
                RbError::Baseline(format!("创建基线临时文件失败（{}）: {e}", dir.display()))
            })?;
        tmp.write_all(json.as_bytes())
            .and_then(|()| tmp.write_all(b"\n"))
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|e| RbError::Baseline(format!("写入基线失败: {e}")))?;
        tmp.persist(path).map_err(|e| {
            RbError::Baseline(format!("保存基线 {} 失败: {}", path.display(), e.error))
        })?;
        Ok(())
    }

    /// 与当前扫描结论按 finding id 对齐。
    pub fn diff(&self, current: &[Finding]) -> BaselineDiff {
        let baseline_ids: HashSet<&str> = self.findings.iter().map(|f| f.id.as_str()).collect();
        let current_ids: HashSet<&str> = current.iter().map(|f| f.id.as_str()).collect();

        let mut new_findings = Vec::new();
        let mut existing_findings = Vec::new();
        for finding in current {
            if baseline_ids.contains(finding.id.as_str()) {
                existing_findings.push(finding.clone());
            } else {
                new_findings.push(finding.clone());
            }
        }
        let resolved_findings: Vec<BaselineFinding> = self
            .findings
            .iter()
            .filter(|f| !current_ids.contains(f.id.as_str()))
            .cloned()
            .collect();

        let count_sev = |sev: Severity| new_findings.iter().filter(|f| f.severity == sev).count();
        BaselineDiff {
            baseline_finding_count: self.findings.len(),
            current_finding_count: current.len(),
            new_critical: count_sev(Severity::Critical),
            new_warning: count_sev(Severity::Warning),
            new_info: count_sev(Severity::Info),
            new_findings,
            resolved_findings,
            existing_findings,
        }
    }

    /// 与另一份基线比较（`self` 为目标分支基线，`head` 为 PR 中的基线）。
    ///
    /// 按 finding id 对齐：`accepted` 是 head 新增到基线的结论（即被本 PR 接受为
    /// 已知问题），`removed` 是 head 不再保留的结论（已整改或 id 变化）。
    /// 用于 PR 评审：接受 Critical 必须被评审者明确看到。
    pub fn diff_baseline(&self, head: &Baseline) -> BaselineChange {
        let base_ids: HashSet<&str> = self.findings.iter().map(|f| f.id.as_str()).collect();
        let head_ids: HashSet<&str> = head.findings.iter().map(|f| f.id.as_str()).collect();

        let accepted: Vec<BaselineFinding> = head
            .findings
            .iter()
            .filter(|f| !base_ids.contains(f.id.as_str()))
            .cloned()
            .collect();
        let removed: Vec<BaselineFinding> = self
            .findings
            .iter()
            .filter(|f| !head_ids.contains(f.id.as_str()))
            .cloned()
            .collect();

        let count_sev = |items: &[BaselineFinding], sev: Severity| {
            items.iter().filter(|f| f.severity == sev).count()
        };
        BaselineChange {
            base_finding_count: self.findings.len(),
            head_finding_count: head.findings.len(),
            accepted_critical: count_sev(&accepted, Severity::Critical),
            accepted_warning: count_sev(&accepted, Severity::Warning),
            accepted_info: count_sev(&accepted, Severity::Info),
            removed_critical: count_sev(&removed, Severity::Critical),
            removed_warning: count_sev(&removed, Severity::Warning),
            removed_info: count_sev(&removed, Severity::Info),
            accepted,
            removed,
        }
    }
}

/// 基线对比结果：新增 / 已消除 / 既有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineDiff {
    /// 基线中的结论数。
    pub baseline_finding_count: usize,
    /// 当前扫描结论数。
    pub current_finding_count: usize,
    /// 新增结论（当前有、基线无；保持当前顺序）。
    pub new_findings: Vec<Finding>,
    /// 已消除结论（基线有、当前无；保持基线顺序）。
    pub resolved_findings: Vec<BaselineFinding>,
    /// 既有结论（两轮都有；保持当前顺序）。
    pub existing_findings: Vec<Finding>,
    /// 新增结论中的 Critical 数（带基线时的门禁口径）。
    pub new_critical: usize,
    /// 新增结论中的 Warning 数。
    pub new_warning: usize,
    /// 新增结论中的 Info 数。
    pub new_info: usize,
}

impl BaselineDiff {
    /// 新增结论总数。
    pub fn new_count(&self) -> usize {
        self.new_findings.len()
    }

    /// 已消除结论总数。
    pub fn resolved_count(&self) -> usize {
        self.resolved_findings.len()
    }

    /// 既有结论总数。
    pub fn existing_count(&self) -> usize {
        self.existing_findings.len()
    }
}

/// 两份基线文件之间的变更（PR 评审口径）。
///
/// 与 [`BaselineDiff`] 的区别：后者是「基线 vs 当前扫描」，本类型是
/// 「目标分支基线 vs PR 基线」，用于评审 PR 把哪些结论**接受**进了基线。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineChange {
    /// 目标分支基线中的结论数。
    pub base_finding_count: usize,
    /// PR 基线中的结论数。
    pub head_finding_count: usize,
    /// 本 PR 接受（新增到基线）的结论，保持 PR 基线顺序。
    pub accepted: Vec<BaselineFinding>,
    /// 本 PR 移除（不再保留在基线）的结论，保持目标基线顺序。
    pub removed: Vec<BaselineFinding>,
    /// 接受结论中的 Critical 数（评审重点）。
    pub accepted_critical: usize,
    /// 接受结论中的 Warning 数。
    pub accepted_warning: usize,
    /// 接受结论中的 Info 数。
    pub accepted_info: usize,
    /// 移除结论中的 Critical 数。
    pub removed_critical: usize,
    /// 移除结论中的 Warning 数。
    pub removed_warning: usize,
    /// 移除结论中的 Info 数。
    pub removed_info: usize,
}

impl BaselineChange {
    /// 接受结论总数。
    pub fn accepted_count(&self) -> usize {
        self.accepted.len()
    }

    /// 移除结论总数。
    pub fn removed_count(&self) -> usize {
        self.removed.len()
    }

    /// 两份基线是否没有 id 级变化（严重度 / 标题变化不算变更）。
    pub fn is_empty(&self) -> bool {
        self.accepted.is_empty() && self.removed.is_empty()
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::model::report::Scores;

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

    /// 基线 diff 三类结果：新增 / 已消除 / 既有按 id 对齐，严重度计数准确。
    #[test]
    fn 基线diff_三类结果与计数() {
        let baseline = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: None,
            branch: None,
            total_score: Some(80),
            findings: vec![
                BaselineFinding {
                    id: "big-files.worktree:a.bin".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "旧警告".into(),
                },
                BaselineFinding {
                    id: "secrets.private-key:old.key".into(),
                    severity: Severity::Critical,
                    category: Some(Category::Security),
                    title: "旧密钥".into(),
                },
            ],
        };
        let current = vec![
            finding("big-files.worktree:a.bin", Severity::Warning), // 既有
            finding("secrets.private-key:new.key", Severity::Critical), // 新增
            finding("conflict-markers.worktree:c.md", Severity::Warning), // 新增
            finding("custom-rules.todo:x", Severity::Info),         // 新增
        ];
        let diff = baseline.diff(&current);
        assert_eq!(diff.baseline_finding_count, 2);
        assert_eq!(diff.current_finding_count, 4);
        assert_eq!(
            diff.new_findings
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "secrets.private-key:new.key",
                "conflict-markers.worktree:c.md",
                "custom-rules.todo:x"
            ]
        );
        assert_eq!(diff.new_critical, 1);
        assert_eq!(diff.new_warning, 1);
        assert_eq!(diff.new_info, 1);
        assert_eq!(
            diff.resolved_findings
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["secrets.private-key:old.key"]
        );
        assert_eq!(
            diff.existing_findings
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["big-files.worktree:a.bin"]
        );
        assert_eq!(diff.new_count(), 3);
        assert_eq!(diff.resolved_count(), 1);
        assert_eq!(diff.existing_count(), 1);
    }

    /// 基线到基线的 PR 评审 diff：接受 / 移除按 id 对齐，严重度计数准确。
    #[test]
    fn 基线变更_接受与移除按id对齐并计数() {
        let base = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: Some("base-sha".into()),
            branch: Some("main".into()),
            total_score: Some(80),
            findings: vec![
                BaselineFinding {
                    id: "keep.warning".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "既有".into(),
                },
                BaselineFinding {
                    id: "removed.critical".into(),
                    severity: Severity::Critical,
                    category: Some(Category::Security),
                    title: "已整改的 Critical".into(),
                },
            ],
        };
        let head = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 2,
            repo_path: "/tmp/demo".into(),
            commit: Some("head-sha".into()),
            branch: Some("fix/baseline".into()),
            total_score: Some(90),
            findings: vec![
                // 同 id 即使 severity / title 变化也不算接受或移除。
                BaselineFinding {
                    id: "keep.warning".into(),
                    severity: Severity::Info,
                    category: Some(Category::Structure),
                    title: "标题可变化".into(),
                },
                BaselineFinding {
                    id: "accepted.critical".into(),
                    severity: Severity::Critical,
                    category: Some(Category::Security),
                    title: "本 PR 接受 Critical".into(),
                },
                BaselineFinding {
                    id: "accepted.warning".into(),
                    severity: Severity::Warning,
                    category: Some(Category::Structure),
                    title: "本 PR 接受 Warning".into(),
                },
            ],
        };

        let change = base.diff_baseline(&head);
        assert_eq!(change.base_finding_count, 2);
        assert_eq!(change.head_finding_count, 3);
        assert_eq!(
            change
                .accepted
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["accepted.critical", "accepted.warning"]
        );
        assert_eq!(
            change
                .removed
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["removed.critical"]
        );
        assert_eq!(change.accepted_count(), 2);
        assert_eq!(change.removed_count(), 1);
        assert_eq!(change.accepted_critical, 1);
        assert_eq!(change.accepted_warning, 1);
        assert_eq!(change.accepted_info, 0);
        assert_eq!(change.removed_critical, 1);
        assert_eq!(change.removed_warning, 0);
        assert_eq!(change.removed_info, 0);
        assert!(!change.is_empty());
    }

    /// 两份基线 id 集合一致时没有变更（即使严重度 / 标题 / 总分不同）。
    #[test]
    fn 基线变更_同id集合无变更() {
        let base = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/tmp/demo".into(),
            commit: None,
            branch: None,
            total_score: Some(80),
            findings: vec![BaselineFinding {
                id: "same.id".into(),
                severity: Severity::Warning,
                category: None,
                title: "旧标题".into(),
            }],
        };
        let head = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 2,
            repo_path: "/tmp/other".into(),
            commit: None,
            branch: None,
            total_score: Some(60),
            findings: vec![BaselineFinding {
                id: "same.id".into(),
                severity: Severity::Critical,
                category: Some(Category::Security),
                title: "新标题".into(),
            }],
        };
        let change = base.diff_baseline(&head);
        assert!(change.is_empty());
        assert_eq!(change.accepted_count(), 0);
        assert_eq!(change.removed_count(), 0);
        assert_eq!(change.accepted_critical, 0);
        assert_eq!(change.removed_warning, 0);
    }

    /// 基线记录来源：with_provenance 落盘 / 读回保留；旧基线缺字段为 None。
    #[test]
    fn 基线来源_可选字段兼容旧文件() {
        let baseline = Baseline::from_report(
            &ScanReport {
                schema_version: crate::model::report::REPORT_SCHEMA_VERSION.into(),
                repo_path: "/tmp/demo".into(),
                findings: Vec::new(),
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
            },
            1,
        )
        .with_provenance(Some("abc123".into()), Some("main".into()));
        let json = serde_json::to_string(&baseline).unwrap();
        assert!(json.contains("\"commit\":\"abc123\""));
        assert!(json.contains("\"branch\":\"main\""));

        let legacy: Baseline = serde_json::from_str(r#"{"findings":[]}"#).unwrap();
        assert_eq!(legacy.commit, None);
        assert_eq!(legacy.branch, None);
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        assert!(!legacy_json.contains("\"commit\""), "{legacy_json}");
    }

    /// 旧报告缺少 schemaVersion 按兼容处理；基线文件本身也兼容缺省 schemaVersion。
    #[test]
    fn 旧格式兼容_缺schemaVersion按当前版本() {
        let report_json = r#"{
            "repo_path": "/tmp/demo",
            "findings": [],
            "scores": {"structure": 100, "history": null, "branches": null, "deps": null, "security": null},
            "started_at": 1,
            "duration_ms": 2,
            "checker_timings": [],
            "engine_version": "0.5.0"
        }"#;
        let report: ScanReport = serde_json::from_str(report_json).unwrap();
        assert_eq!(report.schema_version, "1");

        let baseline: Baseline =
            serde_json::from_str(r#"{"findings":[{"id":"legacy.id"}]}"#).unwrap();
        assert_eq!(baseline.schema_version, "1");
        assert_eq!(baseline.commit, None);
        assert_eq!(baseline.branch, None);
        assert_eq!(baseline.findings[0].severity, Severity::Warning);
        assert_eq!(baseline.findings[0].title, "");
        baseline.validate().unwrap();

        let bad: Baseline =
            serde_json::from_str(r#"{"schemaVersion":"99","findings":[]}"#).unwrap();
        assert!(bad.validate().unwrap_err().to_string().contains("99"));
    }

    /// 保存 → 读回等价；父目录不存在时自动创建；不残留临时文件。
    #[test]
    fn 保存并读回基线_自动建目录且等价() {
        let dir = tempfile::tempdir().unwrap();
        let report = ScanReport {
            schema_version: crate::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: vec![finding("big-files.worktree:a.bin", Severity::Warning)],
            scores: Scores {
                structure: Some(92),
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
        };
        let baseline = Baseline::from_report(&report, 123);
        assert_eq!(baseline.total_score, Some(92));
        let path = dir.path().join(".repobalance/baseline.json");
        baseline.save_to(&path).unwrap();
        let loaded = Baseline::load_from(&path).unwrap();
        assert_eq!(loaded, baseline);
        let entries: Vec<_> = std::fs::read_dir(dir.path().join(".repobalance"))
            .unwrap()
            .collect();
        assert_eq!(entries.len(), 1, "不应残留临时文件");
    }

    /// 读取失败：文件不存在 / JSON 损坏 / 版本不匹配均返回明确错误。
    #[test]
    fn 读取基线_缺失损坏或版本不符报错() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert!(Baseline::load_from(&missing)
            .unwrap_err()
            .to_string()
            .contains("读取"));

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{not-json").unwrap();
        assert!(Baseline::load_from(&corrupt)
            .unwrap_err()
            .to_string()
            .contains("解析"));

        let future = dir.path().join("future.json");
        std::fs::write(&future, r#"{"schemaVersion":"99","findings":[]}"#).unwrap();
        assert!(Baseline::load_from(&future)
            .unwrap_err()
            .to_string()
            .contains("99"));
    }

    /// 写入失败不破坏原文件（Unix：只读目录导致无法创建临时文件）。
    #[cfg(unix)]
    #[test]
    fn 基线写入失败_不破坏原文件() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline.json");
        let original = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/old".into(),
            commit: None,
            branch: None,
            total_score: Some(50),
            findings: vec![BaselineFinding {
                id: "old.id".into(),
                severity: Severity::Warning,
                category: None,
                title: "old".into(),
            }],
        };
        original.save_to(&path).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        // 目录改为只读：同目录临时文件无法创建，写入失败但旧文件原样保留。
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let replacement = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 2,
            repo_path: "/new".into(),
            commit: None,
            branch: None,
            total_score: None,
            findings: Vec::new(),
        };
        let err = replacement.save_to(&path).unwrap_err();
        assert!(err.to_string().contains("基线"), "{err}");
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(before, after, "写入失败不得破坏原基线文件");

        // 恢复权限以便 tempdir 清理。
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// 目标路径是目录时 persist 失败，原目录不受影响，错误可读。
    #[test]
    fn 基线保存目标为目录_返回错误() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("baseline.json");
        std::fs::create_dir(&target).unwrap();
        let baseline = Baseline {
            schema_version: BASELINE_SCHEMA_VERSION.into(),
            created_at: 1,
            repo_path: "/old".into(),
            commit: None,
            branch: None,
            total_score: None,
            findings: Vec::new(),
        };
        let err = baseline.save_to(&target).unwrap_err();
        assert!(err.to_string().contains("保存基线"), "{err}");
        assert!(target.is_dir());
    }
}
