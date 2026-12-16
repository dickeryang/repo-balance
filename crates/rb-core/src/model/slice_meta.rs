use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::snapshot::CommitSummary;

/// 内容切片中某个文件未被读取文本的原因。
///
/// 报告据此如实标注「未扫描」范围，而不是把 `content = None` 当成扫描通过。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentSkipReason {
    /// 单文件超过内容读取上限。
    Oversized,
    /// 全仓内容预算耗尽，后续文件不再读取。
    BudgetExhausted,
    /// 探测为二进制（前 8 KiB 含 NUL），不做文本检查。
    Binary,
    /// 读取失败（权限 / 文件消失 / blob 缺失）。
    ReadError,
}

/// 一条内容读取跳过记录；保留路径以便编排层按忽略规则复筛后再计数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentSkip {
    /// 相对仓库根的路径。
    pub path: String,
    /// 跳过原因。
    pub reason: ContentSkipReason,
}

/// 内容读取跳过统计（分原因），随报告透传到四格式导出与界面。
///
/// 所有字段 `#[serde(default)]`：旧持久化报告 / 旧前端报告缺字段时按 0 处理。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentSkipStats {
    #[serde(default)]
    pub oversized: usize,
    #[serde(default)]
    pub budget_exhausted: usize,
    #[serde(default)]
    pub binary: usize,
    #[serde(default)]
    pub read_error: usize,
}

impl ContentSkipStats {
    /// 累加一条跳过记录的原因。
    pub fn add(&mut self, reason: ContentSkipReason) {
        match reason {
            ContentSkipReason::Oversized => self.oversized += 1,
            ContentSkipReason::BudgetExhausted => self.budget_exhausted += 1,
            ContentSkipReason::Binary => self.binary += 1,
            ContentSkipReason::ReadError => self.read_error += 1,
        }
    }

    /// 按忽略规则复筛后的条目整体累加。
    pub fn extend(&mut self, skips: &[ContentSkip]) {
        for s in skips {
            self.add(s.reason);
        }
    }

    /// 按路径去重后累加：同一文件可能同时出现在多个内容切片（例如锁定文件
    /// 既属于工作区内容也属于依赖内容），报告只应计一次。
    pub fn extend_unique(&mut self, skips: &[ContentSkip], seen: &mut HashSet<String>) {
        for s in skips {
            if seen.insert(s.path.clone()) {
                self.add(s.reason);
            }
        }
    }

    /// 跳过总数。
    pub fn total(&self) -> usize {
        self.oversized + self.budget_exhausted + self.binary + self.read_error
    }

    /// 是否没有任何跳过。
    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// 工作区文件元数据：路径 + 字节大小（不含内容字节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// 文件字节大小。
    pub size: u64,
}

/// 工作区文件内容视图：路径 + 字节大小 + 文本内容（可选）。
///
/// 内容读取受编排层预算约束（单文件上限 + 全仓总预算），超限或二进制
/// 文件 `content` 为 `None`（`size` 始终来自元数据，与内容是否读取无关）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// 文件字节大小（元数据，零内容读取也可获得）。
    pub size: u64,
    /// 文件文本内容；超预算 / 二进制 / 读取失败时为 `None`。
    ///
    /// 用 `Arc<str>` 共享文本：同一工作区采集结果可能按不同 `pattern` 生成
    /// 多个 `FileContents` 切片，重叠文件的内容只占一份内存。
    pub content: Option<Arc<str>>,
}

/// 历史 blob 元数据：路径 + 字节大小 + 首次引入提交摘要（不含内容字节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMeta {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// blob 字节大小（取自对象头，零内容读取）。
    pub size: u64,
    /// 该 blob 首次引入时的提交摘要。
    pub first_commit: CommitSummary,
}

/// 历史 blob 内容视图：路径 + 字节大小 + 首次引入提交 + 文本内容（可选）。
///
/// 内容读取受编排层预算约束（单文件上限 + 全仓总预算），超限或二进制
/// 文件 `content` 为 `None`；同一 (路径, blob) 去重后仅保留首次引入提交。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryFileContent {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// blob 字节大小（取自对象头）。
    pub size: u64,
    /// 该 blob 首次引入时的提交摘要。
    pub first_commit: CommitSummary,
    /// 文本内容；超预算 / 二进制 / 读取失败时为 `None`。
    pub content: Option<String>,
}

/// 本地分支拓扑元数据（`git2` 类型不外泄，见 [`crate::git`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchMeta {
    /// 分支名（不含 `refs/heads/` 前缀）。
    pub name: String,
    /// 分支 tip 提交摘要（含 hash / 说明 / 作者 / 时间）。
    pub tip_commit: CommitSummary,
    /// 是否已合并进当前 HEAD（merge_base(tip, HEAD) == tip）。
    pub is_merged: bool,
    /// 是否配置了远端追踪分支（branch.*.remote 存在）。
    pub has_upstream: bool,
    /// 是否为当前检出的 HEAD 分支。
    pub is_current: bool,
}

/// 依赖生态（按清单/锁定文件识别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ecosystem {
    /// Rust（Cargo.toml / Cargo.lock）。
    Rust,
    /// JavaScript/TypeScript（package.json / package-lock.json / yarn.lock / pnpm-lock.yaml）。
    JavaScript,
    /// Python（pyproject.toml / requirements.txt / poetry.lock / uv.lock / Pipfile）。
    Python,
    /// Go（go.mod / go.sum）。
    Go,
    /// Ruby（Gemfile / Gemfile.lock）。
    Ruby,
    /// PHP（composer.json / composer.lock）。
    Php,
    /// Java/Kotlin（pom.xml / build.gradle，无强制锁定文件）。
    Java,
}

impl Ecosystem {
    /// 全部生态（封闭集）。
    pub const ALL: [Ecosystem; 7] = [
        Ecosystem::Rust,
        Ecosystem::JavaScript,
        Ecosystem::Python,
        Ecosystem::Go,
        Ecosystem::Ruby,
        Ecosystem::Php,
        Ecosystem::Java,
    ];
}

/// 依赖清单文件在依赖体系中的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepFileKind {
    /// 清单文件（声明依赖）。
    Manifest,
    /// 锁定文件（固定版本）。
    Lock,
}

/// 依赖清单/锁定文件的内容视图（DependencyFileContents 请求的采集结果）。
///
/// 与 [`DepFileMeta`] 的区别：携带文件内容，供依赖维度做版本解析与漏洞匹配；
/// 仅包含工作区实际存在的文件（无法读取内容的文件不在结果内）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepFileContent {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// 所属生态。
    pub ecosystem: Ecosystem,
    /// 清单或锁定文件。
    pub kind: DepFileKind,
    /// 文本内容；`None` 表示未读取（超单文件上限 / 二进制 / 全仓预算耗尽）。
    pub content: Option<String>,
}

/// 依赖清单/锁定文件元数据（工作区存在性与 git 跟踪状态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepFileMeta {
    /// 相对仓库根的路径（统一正斜杠）。
    pub path: String,
    /// 所属生态。
    pub ecosystem: Ecosystem,
    /// 清单或锁定文件。
    pub kind: DepFileKind,
    /// 是否被 git 跟踪（存在于 index）。
    pub tracked: bool,
    /// 是否存在于工作区。
    pub in_workdir: bool,
}
