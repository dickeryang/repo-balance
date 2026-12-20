//! DTO 镜像层：rb-core 模型 → camelCase 前端传输对象。
//!
//! 所有类型 `#[serde(rename_all = "camelCase")]`，rb-core 既有模型零改动。
//! Severity/Category 复用 rb-core 原枚举（snake_case 序列化值不变）。

use serde::{Deserialize, Serialize};

use rb_core::checker::ScanConfig;
use rb_core::ignore::IgnoreLint;
use rb_core::model::finding::{Category, Finding, Severity};
use rb_core::model::report::{ScanReport, Scores};
use rb_core::model::scale::{ScaleEstimate, ScaleLevel};
use rb_core::model::snapshot::{CommitSummary, RepoSnapshot};
use rb_core::rules::CustomRule;

/// 仓库快照 DTO（camelCase）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoSnapshotDto {
    pub path: String,
    pub branch_count: usize,
    pub branches: Vec<String>,
    pub commit_count: usize,
    pub recent_commits: Vec<CommitSummaryDto>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub dep_manifests: Vec<String>,
}

/// 提交摘要 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitSummaryDto {
    pub id: String,
    pub summary: String,
    pub author: String,
    pub time: i64,
}

/// 单条检查结论 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingDto {
    pub id: String,
    pub severity: Severity,
    pub category: Category,
    pub title: String,
    pub evidence: String,
    pub suggestion: String,
}

/// 五维评分 DTO（None = N/A 维）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoresDto {
    pub structure: Option<u8>,
    pub history: Option<u8>,
    pub branches: Option<u8>,
    pub deps: Option<u8>,
    pub security: Option<u8>,
}

/// 内容读取跳过统计 DTO（camelCase 镜像 `ContentSkipStats`）。
///
/// 字段全部 `#[serde(default)]`：旧持久化报告 / 旧前端报告缺字段时按 0 处理。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSkipStatsDto {
    #[serde(default)]
    pub oversized: usize,
    #[serde(default)]
    pub budget_exhausted: usize,
    #[serde(default)]
    pub binary: usize,
    #[serde(default)]
    pub read_error: usize,
}

impl From<rb_core::model::slice_meta::ContentSkipStats> for ContentSkipStatsDto {
    fn from(s: rb_core::model::slice_meta::ContentSkipStats) -> Self {
        Self {
            oversized: s.oversized,
            budget_exhausted: s.budget_exhausted,
            binary: s.binary,
            read_error: s.read_error,
        }
    }
}

/// 雷达图单维数据点 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadarPointDto {
    pub key: String,
    pub name: String,
    pub score: Option<u8>,
    pub finding_count: usize,
}

/// 单条自定义规则 DTO（camelCase 镜像 [`CustomRule`]，字段语义见 `docs/custom-rules.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomRuleDto {
    /// 稳定唯一标识（`[A-Za-z0-9._-]`）。
    pub id: String,
    /// 结论标题。
    pub title: String,
    /// 严重程度。
    pub severity: Severity,
    /// 所属维度。
    pub category: Category,
    /// 匹配用正则。
    pub pattern: String,
    /// 路径 glob 限定；`null` = 不限路径。
    #[serde(default)]
    pub path_glob: Option<String>,
    /// 是否忽略大小写。
    #[serde(default)]
    pub ignore_case: bool,
    /// 可执行的中文改进建议。
    pub suggestion: String,
}

impl From<CustomRuleDto> for CustomRule {
    fn from(d: CustomRuleDto) -> Self {
        Self {
            id: d.id,
            title: d.title,
            severity: d.severity,
            category: d.category,
            pattern: d.pattern,
            path_glob: d.path_glob.filter(|g| !g.trim().is_empty()),
            ignore_case: d.ignore_case,
            suggestion: d.suggestion,
        }
    }
}

impl From<CustomRule> for CustomRuleDto {
    fn from(r: CustomRule) -> Self {
        Self {
            id: r.id,
            title: r.title,
            severity: r.severity,
            category: r.category,
            pattern: r.pattern,
            path_glob: r.path_glob,
            ignore_case: r.ignore_case,
            suggestion: r.suggestion,
        }
    }
}

/// 扫描配置 DTO（camelCase）：用户可调整阈值、历史范围、启用检查器集合与自定义规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanConfigDto {
    /// 大文件判定阈值（字节），默认 1 MiB。
    pub big_file_threshold: u64,
    /// 僵尸分支「超 N 天未活跃」阈值（天），默认 90。
    #[serde(default = "default_zombie_branch_days")]
    pub zombie_branch_days: u64,
    /// 启用的检查器 id 列表（空表示全部启用）。
    pub enabled_checkers: Vec<String>,
    /// 历史遍历提交数上限（保留最新的若干个）；`null` 表示不限。
    #[serde(default)]
    pub max_commits: Option<usize>,
    /// 历史时间窗（天，仅遍历最近 N 天的提交）；`null` 表示不限。
    ///
    /// DTO 用「天数」而非 Unix 秒：GUI 更易理解，秒级换算在命令层完成。
    #[serde(default)]
    pub since_days: Option<u64>,
    /// 自定义规则（空列表 = 不启用自定义规则检查器）。
    #[serde(default)]
    pub custom_rules: Vec<CustomRuleDto>,
}

/// 规模档位 DTO（与 [`ScaleLevel`] 一一对应，序列化值 snake_case）。
pub type ScaleLevelDto = ScaleLevel;

/// 扫描规模预估 DTO（camelCase 镜像 [`ScaleEstimate`]）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaleEstimateDto {
    pub commit_count: usize,
    pub file_count: usize,
    pub total_bytes: u64,
    pub avg_objects_per_commit: f64,
    pub estimated_objects: u64,
    pub estimated_seconds: u32,
    pub level: ScaleLevelDto,
    pub suggested_max_commits: Option<usize>,
    pub suggested_since_days: Option<u64>,
}

impl From<ScaleEstimate> for ScaleEstimateDto {
    fn from(e: ScaleEstimate) -> Self {
        Self {
            commit_count: e.commit_count,
            file_count: e.file_count,
            total_bytes: e.total_bytes,
            avg_objects_per_commit: e.avg_objects_per_commit,
            estimated_objects: e.estimated_objects,
            estimated_seconds: e.estimated_seconds,
            level: e.level,
            suggested_max_commits: e.suggested_max_commits,
            suggested_since_days: e.suggested_since_days,
        }
    }
}

/// [`ScanConfigDto::zombie_branch_days`] 的 serde 缺省值（90 天）。
fn default_zombie_branch_days() -> u64 {
    90
}

impl Default for ScanConfigDto {
    fn default() -> Self {
        Self {
            big_file_threshold: 1_048_576,
            zombie_branch_days: default_zombie_branch_days(),
            enabled_checkers: ALL_CHECKER_IDS.iter().map(|s| s.to_string()).collect(),
            max_commits: None,
            since_days: None,
            custom_rules: Vec::new(),
        }
    }
}

/// 一天的秒数（`since_days` → `history_since` 换算用）。
const SECS_PER_DAY: i64 = 86_400;

impl ScanConfigDto {
    /// 转换为 rb-core 配置：`since_days` 按 `now`（Unix 秒）换算为绝对时间戳。
    ///
    /// 0 值按「不限」处理——GUI 输入框清空或误填 0 不应导致扫描出空历史。
    pub fn to_core_config(&self, now: i64) -> ScanConfig {
        ScanConfig {
            // 0 值归一化为默认 1 MiB：清空输入框会让 `size >= 0` 对所有文件
            // 成立，全仓每个文件变成「大文件」，报告被淹没（与下面 max_commits
            // / since_days 的 0 值口径一致）。
            big_file_threshold: if self.big_file_threshold == 0 {
                1_048_576
            } else {
                self.big_file_threshold
            },
            // 0 值归一化为默认 90 天：阈值为 0 会让所有早于最新提交的非当前
            // 分支都被判成僵尸分支（与 big_file_threshold / 时间窗的 0 值口径一致）。
            zombie_branch_days: if self.zombie_branch_days == 0 {
                default_zombie_branch_days()
            } else {
                self.zombie_branch_days
            },
            max_commits: self.max_commits.filter(|n| *n > 0),
            // 漏洞库由壳层在命令层注入（见 commands.rs），DTO 不参与传输。
            vuln_index: None,
            history_since: self
                .since_days
                .filter(|d| *d > 0)
                .map(|d| now - d as i64 * SECS_PER_DAY),
        }
    }
}

/// WASM 检查器插件信息 DTO（camelCase）。
///
/// `error` 为 `Some` 时表示该文件存在但无法加载：设置页照常列出它并显示原因，
/// 扫描启动前会再次校验并快速失败（不静默跳过）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfoDto {
    /// 插件 id（加载失败时为文件名主干，仅用于展示）。
    pub id: String,
    /// 人类可读名称（加载失败时回退文件名）。
    pub name: String,
    /// 插件版本（加载失败时为空）。
    pub version: String,
    /// 一句话说明。
    pub description: String,
    /// 声明的维度（加载失败时为空）。
    pub categories: Vec<Category>,
    /// 应用数据目录内的文件名（移除时按它定位，避免路径穿越）。
    pub file_name: String,
    /// 文件体积（字节）。
    pub bytes: u64,
    /// 加载 / 校验失败原因；`None` 表示可用。
    pub error: Option<String>,
    /// 本机偏好：是否参与扫描（停用插件不加载、不校验、不计入维度覆盖度）。
    #[serde(default = "default_plugin_enabled")]
    pub enabled: bool,
}

/// 旧数据缺 `enabled` 时按启用兼容（插件默认参与扫描）。
fn default_plugin_enabled() -> bool {
    true
}

/// 离线漏洞库索引状态 DTO（camelCase）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VulnIndexInfoDto {
    /// 公告条数（按非空非注释行统计，与 load_index 的解析口径一致）。
    pub entries: usize,
    /// 最后更新时间（Unix 秒）；文件系统不支持时为 null。
    #[serde(default)]
    pub updated_at: Option<u64>,
    /// 索引文件体积（字节）。
    pub bytes: u64,
    /// 索引来源：`user`（用户导入覆盖）或 `builtin`（随安装包内置基线）。
    #[serde(default)]
    pub source: String,
    /// 索引头部元数据版本（旧索引 / 用户自建可缺省为空串）。
    #[serde(default)]
    pub version: String,
}

/// 忽略规则静态检查结论（直接复用 rb-core 类型，字段均为单词、无需重命名）。
pub type IgnoreLintDto = IgnoreLint;

/// 忽略规则试算结果 DTO（编辑器「试算」按钮的返回值）。
///
/// 全部字段都是**精确值**（工作区文件遍历而来，非采样外推）：试算的意义就在于
/// 「保存前看清规则到底忽略了多少文件」，含糊的数字不如不给。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoreCheckDto {
    /// 工作区文件总数。
    pub total_files: usize,
    /// 被忽略的文件数。
    pub ignored_count: usize,
    /// 被忽略文件的字节总数。
    pub ignored_bytes: u64,
    /// 被忽略路径样本（最多 20 个，见 `commands::IGNORE_SAMPLE_LIMIT`）。
    pub samples: Vec<String>,
    /// 样本是否因超出上限被截断。
    pub truncated: bool,
    /// 规则静态检查结论（行号升序）。
    pub lints: Vec<IgnoreLintDto>,
}

/// 全部内置检查器 id（与 rb-core 注册顺序一致）。
///
/// 自定义规则检查器 `custom-rules` **不在本表**：它由「是否有规则」驱动启用，
/// 不提供独立开关（无规则时注册它会让无规则的维度假满分）。
pub const ALL_CHECKER_IDS: [&str; 6] = [
    "big-files",
    "secrets",
    "conflict-markers",
    "zombie-branches",
    "commit-habits",
    "deps-health",
];

/// 旧报告缺 `schemaVersion` 时的兼容缺省值（与 rb-core 同源）。
fn default_report_schema_version() -> String {
    rb_core::model::report::default_report_schema_version()
}

/// 完整扫描报告 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReportDto {
    /// 报告 JSON 结构版本（Report as Code）；旧报告缺字段时按当前版本兼容读取。
    #[serde(default = "default_report_schema_version")]
    pub schema_version: String,
    pub repo_path: String,
    pub findings: Vec<FindingDto>,
    pub scores: ScoresDto,
    pub radar_points: Vec<RadarPointDto>,
    pub started_at: i64,
    pub duration_ms: u64,
    pub engine_version: String,
    /// 取消的扫描推送 `cancelled=true` 的部分报告，前端照常渲染「部分结果」。
    ///
    /// 字段演进纪律：后加字段必须有 `#[serde(default)]`，否则旧版持久化数据
    /// 经 IPC 反序列化会报 missing field 直接失败。
    #[serde(default)]
    pub cancelled: bool,
    /// 历史范围受限时的告知文案；全量扫描为 `None`。
    ///
    /// 由命令层按当次扫描配置生成，报告页与各格式导出（MD / HTML / PDF / JSON）
    /// 均需如实标注，避免「受限结论」被误读为「全量结论」。
    #[serde(default)]
    pub scope_note: Option<String>,
    /// 内容读取受限而未参与文本检查的文件（分原因），避免「未扫描」静默。
    #[serde(default)]
    pub content_skipped: ContentSkipStatsDto,
}

// ===== From 转换（rb-core 模型 → DTO）=====

impl From<CommitSummary> for CommitSummaryDto {
    fn from(c: CommitSummary) -> Self {
        Self {
            id: c.id,
            summary: c.summary,
            author: c.author,
            time: c.time,
        }
    }
}

impl From<RepoSnapshot> for RepoSnapshotDto {
    fn from(s: RepoSnapshot) -> Self {
        Self {
            path: s.path,
            branch_count: s.branch_count,
            branches: s.branches,
            commit_count: s.commit_count,
            recent_commits: s.recent_commits.into_iter().map(Into::into).collect(),
            file_count: s.file_count,
            total_bytes: s.total_bytes,
            dep_manifests: s.dep_manifests,
        }
    }
}

impl From<Finding> for FindingDto {
    fn from(f: Finding) -> Self {
        Self {
            id: f.id,
            severity: f.severity,
            category: f.category,
            title: f.title,
            evidence: f.evidence,
            suggestion: f.suggestion,
        }
    }
}

impl From<Scores> for ScoresDto {
    fn from(s: Scores) -> Self {
        Self {
            structure: s.structure,
            history: s.history,
            branches: s.branches,
            deps: s.deps,
            security: s.security,
        }
    }
}

/// 维度中文文名表。
const DIM_NAMES: [(Category, &str, &str); 5] = [
    (Category::Structure, "structure", "结构"),
    (Category::History, "history", "历史"),
    (Category::Branches, "branches", "分支"),
    (Category::Deps, "deps", "依赖"),
    (Category::Security, "security", "安全"),
];

/// 从 Scores + findings 组装雷达图数据点。
fn build_radar_points(scores: &Scores, findings: &[Finding]) -> Vec<RadarPointDto> {
    DIM_NAMES
        .iter()
        .map(|(cat, key, name)| {
            let score = match cat {
                Category::Structure => scores.structure,
                Category::History => scores.history,
                Category::Branches => scores.branches,
                Category::Deps => scores.deps,
                Category::Security => scores.security,
            };
            let finding_count = findings.iter().filter(|f| f.category == *cat).count();
            RadarPointDto {
                key: key.to_string(),
                name: name.to_string(),
                score,
                finding_count,
            }
        })
        .collect()
}

impl From<ScanReport> for ScanReportDto {
    fn from(r: ScanReport) -> Self {
        let radar_points = build_radar_points(&r.scores, &r.findings);
        Self {
            schema_version: r.schema_version,
            repo_path: r.repo_path,
            findings: r.findings.into_iter().map(Into::into).collect(),
            scores: r.scores.into(),
            radar_points,
            started_at: r.started_at,
            duration_ms: r.duration_ms,
            engine_version: r.engine_version,
            cancelled: false,
            scope_note: None,
            content_skipped: r.content_skipped.into(),
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_dto_字段为_camel_case() {
        let snap = RepoSnapshot {
            path: "/tmp/demo".into(),
            branch_count: 2,
            branches: vec!["main".into()],
            commit_count: 10,
            recent_commits: vec![],
            file_count: 5,
            total_bytes: 1024,
            dep_manifests: vec!["package.json".into()],
        };
        let json = serde_json::to_string(&RepoSnapshotDto::from(snap)).unwrap();
        assert!(json.contains("\"branchCount\""), "{json}");
        assert!(json.contains("\"commitCount\""), "{json}");
        assert!(json.contains("\"fileCount\""), "{json}");
        assert!(json.contains("\"totalBytes\""), "{json}");
        assert!(json.contains("\"depManifests\""), "{json}");
        assert!(json.contains("\"recentCommits\""), "{json}");
    }

    #[test]
    fn scan_report_dto_含_radar_points_与_cancelled() {
        let report = ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: vec![Finding {
                id: "big-files.worktree:a.bin".into(),
                severity: Severity::Warning,
                category: Category::Structure,
                title: "大文件".into(),
                evidence: "5MB".into(),
                suggestion: "加入 gitignore".into(),
            }],
            scores: Scores {
                structure: Some(80),
                history: Some(100),
                branches: Some(100),
                deps: Some(100),
                security: Some(100),
            },
            started_at: 1,
            duration_ms: 100,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        };
        let dto = ScanReportDto::from(report);
        assert_eq!(dto.radar_points.len(), 5);
        assert!(!dto.cancelled);
        let structure_point = dto
            .radar_points
            .iter()
            .find(|p| p.key == "structure")
            .unwrap();
        assert_eq!(structure_point.score, Some(80));
        assert_eq!(structure_point.finding_count, 1);
        let history_point = dto
            .radar_points
            .iter()
            .find(|p| p.key == "history")
            .unwrap();
        assert_eq!(history_point.finding_count, 0);
    }

    #[test]
    fn scan_report_dto_内容跳过统计_camelCase且旧报告缺字段按0() {
        use rb_core::model::slice_meta::{ContentSkipReason, ContentSkipStats};
        let mut stats = ContentSkipStats::default();
        stats.add(ContentSkipReason::Oversized);
        stats.add(ContentSkipReason::BudgetExhausted);
        let report = ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: vec![],
            scores: Scores {
                structure: Some(100),
                history: None,
                branches: None,
                deps: None,
                security: None,
            },
            started_at: 1,
            duration_ms: 2,
            checker_timings: vec![],
            content_skipped: stats,
            engine_version: "0.1.0".into(),
        };
        let json = serde_json::to_string(&ScanReportDto::from(report)).unwrap();
        assert!(json.contains("\"contentSkipped\""), "{json}");
        assert!(json.contains("\"budgetExhausted\":1"), "{json}");

        // 字段演进纪律：旧持久化报告缺该字段时按 0 处理，不得反序列化失败。
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("contentSkipped");
        let back: ScanReportDto = serde_json::from_value(value).unwrap();
        assert_eq!(back.content_skipped.oversized, 0);
    }

    /// 未覆盖维度（None）在雷达点上保持 N/A 而非 0。
    #[test]
    fn scan_report_dto_未覆盖维度为None() {
        let report = ScanReport {
            schema_version: rb_core::model::report::REPORT_SCHEMA_VERSION.into(),
            repo_path: "/tmp/demo".into(),
            findings: vec![],
            scores: Scores {
                structure: Some(80),
                history: None,
                branches: None,
                deps: None,
                security: None,
            },
            started_at: 1,
            duration_ms: 100,
            checker_timings: Vec::new(),
            content_skipped: Default::default(),
            engine_version: "0.1.0".into(),
        };
        let dto = ScanReportDto::from(report);
        let history_point = dto
            .radar_points
            .iter()
            .find(|p| p.key == "history")
            .unwrap();
        assert_eq!(history_point.score, None);
        assert_eq!(dto.scores.history, None);
        assert_eq!(dto.scores.structure, Some(80));
    }

    /// 大文件阈值 0 归一化为默认 1 MiB：清空输入框不应让全仓文件都成「大文件」。
    #[test]
    fn to_core_config_大文件阈值0回退默认() {
        let zero = ScanConfigDto {
            big_file_threshold: 0,
            ..ScanConfigDto::default()
        };
        assert_eq!(zero.to_core_config(0).big_file_threshold, 1_048_576);
        let custom = ScanConfigDto {
            big_file_threshold: 2_048,
            ..ScanConfigDto::default()
        };
        assert_eq!(custom.to_core_config(0).big_file_threshold, 2_048);
    }

    /// 僵尸分支阈值 0 归一化为默认 90 天（0 会把所有旧分支判成僵尸）。
    #[test]
    fn to_core_config_僵尸分支阈值0回退默认() {
        let zero = ScanConfigDto {
            zombie_branch_days: 0,
            ..ScanConfigDto::default()
        };
        assert_eq!(zero.to_core_config(0).zombie_branch_days, 90);
        let custom = ScanConfigDto {
            zombie_branch_days: 30,
            ..ScanConfigDto::default()
        };
        assert_eq!(custom.to_core_config(0).zombie_branch_days, 30);
    }

    /// ScanConfigDto 默认启用全部六个检查器、僵尸分支阈值 90 天、历史不限。
    #[test]
    fn scan_config_dto_默认启用全部检查器() {
        let cfg = ScanConfigDto::default();
        assert_eq!(cfg.big_file_threshold, 1_048_576);
        assert_eq!(cfg.zombie_branch_days, 90);
        assert_eq!(cfg.enabled_checkers.len(), ALL_CHECKER_IDS.len());
        assert_eq!(cfg.max_commits, None, "默认不限历史提交数");
        assert_eq!(cfg.since_days, None, "默认不限历史时间窗");
        for id in ALL_CHECKER_IDS {
            assert!(
                cfg.enabled_checkers.contains(&id.to_owned()),
                "缺少检查器 {id}"
            );
        }
    }

    /// ScanConfigDto 反序列化缺省 zombieBranchDays 时回退 90。
    #[test]
    fn scan_config_dto_反序列化缺省回退() {
        let cfg: ScanConfigDto =
            serde_json::from_str(r#"{"bigFileThreshold":2048,"enabledCheckers":["big-files"]}"#)
                .unwrap();
        assert_eq!(cfg.big_file_threshold, 2048);
        assert_eq!(cfg.zombie_branch_days, 90);
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"zombieBranchDays\""), "{json}");
    }

    /// 历史范围字段为 camelCase（maxCommits / sinceDays）。
    #[test]
    fn scan_config_dto_历史范围字段为_camel_case() {
        let cfg = ScanConfigDto {
            max_commits: Some(500),
            since_days: Some(365),
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"maxCommits\":500"), "{json}");
        assert!(json.contains("\"sinceDays\":365"), "{json}");
    }

    /// 旧配置（无历史范围字段）反序列化回退为不限。
    #[test]
    fn scan_config_dto_旧配置缺省历史范围() {
        let cfg: ScanConfigDto =
            serde_json::from_str(r#"{"bigFileThreshold":1,"enabledCheckers":[]}"#).unwrap();
        assert_eq!(cfg.max_commits, None);
        assert_eq!(cfg.since_days, None);
    }

    /// `since_days` 按 now 换算为绝对时间戳；0 与 None 均为「不限」。
    #[test]
    fn to_core_config_时间窗换算与零值归一化() {
        let base = ScanConfigDto::default();
        assert_eq!(base.to_core_config(1_700_000_000).history_since, None);
        assert_eq!(base.to_core_config(1_700_000_000).max_commits, None);

        let limited = ScanConfigDto {
            max_commits: Some(500),
            since_days: Some(10),
            ..Default::default()
        };
        let core = limited.to_core_config(1_700_000_000);
        assert_eq!(core.max_commits, Some(500));
        assert_eq!(core.history_since, Some(1_700_000_000 - 10 * 86_400));

        let zero = ScanConfigDto {
            max_commits: Some(0),
            since_days: Some(0),
            ..Default::default()
        };
        let core = zero.to_core_config(1_700_000_000);
        assert_eq!(core.max_commits, None, "0 按不限处理");
        assert_eq!(core.history_since, None, "0 按不限处理");
    }

    /// 自定义规则字段为 camelCase（pathGlob / ignoreCase），枚举沿用 snake_case。
    #[test]
    fn 自定义规则dto_字段为_camel_case() {
        let dto = CustomRuleDto {
            id: "no-console".into(),
            title: "禁用 console.log".into(),
            severity: Severity::Warning,
            category: Category::Structure,
            pattern: r"console\.log".into(),
            path_glob: Some("src/*.ts".into()),
            ignore_case: true,
            suggestion: "改用统一日志封装".into(),
        };
        let json = serde_json::to_string(&dto).unwrap();
        assert!(json.contains("\"pathGlob\":\"src/*.ts\""), "{json}");
        assert!(json.contains("\"ignoreCase\":true"), "{json}");
        assert!(json.contains("\"severity\":\"warning\""), "{json}");
        assert!(json.contains("\"category\":\"structure\""), "{json}");
        let back: CustomRuleDto = serde_json::from_str(&json).unwrap();
        assert_eq!(back, dto);
    }

    /// 规则 DTO ↔ 核心规则往返等价；空白 pathGlob 归一化为「不限路径」。
    #[test]
    fn 自定义规则dto_转换核心规则() {
        let dto = CustomRuleDto {
            id: "a".into(),
            title: "t".into(),
            severity: Severity::Critical,
            category: Category::Security,
            pattern: "x".into(),
            path_glob: Some("   ".into()),
            ignore_case: false,
            suggestion: "s".into(),
        };
        let core: rb_core::rules::CustomRule = dto.clone().into();
        assert_eq!(core.path_glob, None, "空白路径限定按不限处理");
        assert_eq!(core.severity, Severity::Critical);
        let back: CustomRuleDto = core.into();
        assert_eq!(
            back,
            CustomRuleDto {
                path_glob: None,
                ..dto
            }
        );
    }

    /// ScanConfigDto 默认无自定义规则（不注册 custom-rules 检查器）；旧配置缺省亦为空。
    #[test]
    fn scan_config_dto_默认无自定义规则() {
        assert!(ScanConfigDto::default().custom_rules.is_empty());
        let cfg: ScanConfigDto =
            serde_json::from_str(r#"{"bigFileThreshold":1,"enabledCheckers":[]}"#).unwrap();
        assert!(cfg.custom_rules.is_empty(), "旧配置缺省回退空规则集");
    }

    /// ScaleEstimateDto 字段为 camelCase，档位为 snake_case。
    #[test]
    fn scale_estimate_dto_字段为_camel_case() {
        let est = ScaleEstimate {
            commit_count: 12,
            file_count: 3,
            total_bytes: 42,
            avg_objects_per_commit: 2.5,
            estimated_objects: 30,
            estimated_seconds: 2,
            level: ScaleLevel::Small,
            suggested_max_commits: None,
            suggested_since_days: None,
        };
        let json = serde_json::to_string(&ScaleEstimateDto::from(est)).unwrap();
        for key in [
            "\"commitCount\"",
            "\"fileCount\"",
            "\"totalBytes\"",
            "\"avgObjectsPerCommit\"",
            "\"estimatedObjects\"",
            "\"estimatedSeconds\"",
            "\"suggestedMaxCommits\"",
            "\"suggestedSinceDays\"",
            "\"level\":\"small\"",
        ] {
            assert!(json.contains(key), "缺少字段 {key}: {json}");
        }
    }

    /// 忽略规则试算 DTO 字段为 camelCase，lint 类别沿用 snake_case。
    #[test]
    fn ignore_check_dto_字段为_camel_case且lint可往返() {
        let dto = IgnoreCheckDto {
            total_files: 10,
            ignored_count: 3,
            ignored_bytes: 42,
            samples: vec!["target/debug/rb".into()],
            truncated: false,
            lints: vec![IgnoreLint {
                line: 2,
                pattern: "src\\dist".into(),
                kind: rb_core::ignore::IgnoreLintKind::Backslash,
            }],
        };
        let json = serde_json::to_string(&dto).unwrap();
        for key in [
            "\"totalFiles\"",
            "\"ignoredCount\"",
            "\"ignoredBytes\"",
            "\"samples\"",
            "\"truncated\"",
            "\"lints\"",
            "\"kind\":\"backslash\"",
        ] {
            assert!(json.contains(key), "缺少字段 {key}: {json}");
        }
        let back: IgnoreCheckDto = serde_json::from_str(&json).unwrap();
        assert_eq!(back.ignored_count, 3);
        assert_eq!(back.lints.len(), 1);
        assert_eq!(
            back.lints[0].kind,
            rb_core::ignore::IgnoreLintKind::Backslash
        );
    }
}
