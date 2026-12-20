use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::scale::{ScaleEstimate, ScaleLevel};
use crate::model::slice_meta::{
    BlobMeta, BranchMeta, ContentSkip, ContentSkipReason, DepFileContent, DepFileKind, DepFileMeta,
    Ecosystem, FileContent, FileMeta, HistoryFileContent,
};
use crate::model::snapshot::{CommitSummary, RepoSnapshot};
use crate::{error::RbError, Result};

/// 历史遍历范围限制（大仓库性能保护）。
///
/// 两个条件为「与」关系：同时指定时取交集。全部为 `None` 表示遍历全量历史。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryLimit {
    /// 最多遍历多少个提交（保留时间最新的若干个）；`None` 表示不限。
    pub max_commits: Option<usize>,
    /// 仅遍历该 Unix 秒之后（含）的提交；`None` 表示不限。
    pub since: Option<i64>,
}

impl HistoryLimit {
    /// 是否启用了任一限制（决定是否需要做窗口边界的「已存在 blob」排除）。
    pub fn is_limited(&self) -> bool {
        self.max_commits.is_some() || self.since.is_some()
    }
}

/// 规模预估的采样提交数。
const SCALE_SAMPLE_COMMITS: usize = 8;

/// 规模档位阈值（按提交数）。
const MEDIUM_COMMITS: usize = 2_000;
const LARGE_COMMITS: usize = 20_000;
const HUGE_COMMITS: usize = 100_000;

/// `git2::Repository` 的只读门面。外界不接触任何 `git2` 类型。
pub struct GitRepo {
    repo: git2::Repository,
}

/// 工作目录遍历结果（内部类型，不外泄）。
struct WorkdirFile {
    /// 相对仓库根的路径（统一正斜杠）。
    rel: String,
    /// 绝对路径。
    abs: std::path::PathBuf,
    /// 字节大小。
    size: u64,
}

/// 二进制判定：前 8 KiB 含 NUL 字节即视为二进制（与 git 的探测口径一致）。
fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

/// 按文件名识别依赖清单/锁定文件及其生态；非依赖文件返回 None。
fn classify_dep_file(file_name: &str) -> Option<(Ecosystem, DepFileKind)> {
    Some(match file_name {
        "Cargo.toml" => (Ecosystem::Rust, DepFileKind::Manifest),
        "Cargo.lock" => (Ecosystem::Rust, DepFileKind::Lock),
        "package.json" => (Ecosystem::JavaScript, DepFileKind::Manifest),
        "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" => {
            (Ecosystem::JavaScript, DepFileKind::Lock)
        }
        "pyproject.toml" | "requirements.txt" | "Pipfile" => {
            (Ecosystem::Python, DepFileKind::Manifest)
        }
        "poetry.lock" | "uv.lock" | "Pipfile.lock" => (Ecosystem::Python, DepFileKind::Lock),
        "go.mod" => (Ecosystem::Go, DepFileKind::Manifest),
        "go.sum" => (Ecosystem::Go, DepFileKind::Lock),
        "Gemfile" => (Ecosystem::Ruby, DepFileKind::Manifest),
        "Gemfile.lock" => (Ecosystem::Ruby, DepFileKind::Lock),
        "composer.json" => (Ecosystem::Php, DepFileKind::Manifest),
        "composer.lock" => (Ecosystem::Php, DepFileKind::Lock),
        "pom.xml" | "build.gradle" | "build.gradle.kts" => (Ecosystem::Java, DepFileKind::Manifest),
        "gradle.lockfile" => (Ecosystem::Java, DepFileKind::Lock),
        _ => return None,
    })
}

impl GitRepo {
    /// 打开磁盘上的仓库。
    pub fn open(path: &Path) -> Result<Self> {
        let repo = git2::Repository::discover(path)
            .map_err(|e| RbError::InvalidRepo(format!("{} ({e})", path.display())))?;
        Ok(Self { repo })
    }

    /// 当前 HEAD 的提交 SHA 与分支名（空仓库 / 无提交返回 `None`）。
    ///
    /// 仅用于 Report as Code 基线记录生成来源（PR 评审追溯），不参与扫描结论；
    /// detached HEAD 时分支名为 `None`。
    pub fn head_provenance(&self) -> Result<Option<(String, Option<String>)>> {
        let head = match self.repo.head() {
            Ok(head) => head,
            Err(e)
                if matches!(
                    e.code(),
                    git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
                ) =>
            {
                return Ok(None)
            }
            Err(e) => return Err(RbError::Git(e.to_string())),
        };
        let Some(oid) = head.target() else {
            return Ok(None);
        };
        let branch = if head.is_branch() {
            head.shorthand().ok().map(str::to_owned)
        } else {
            None
        };
        Ok(Some((oid.to_string(), branch)))
    }

    /// 构建只读快照：分支、提交摘要、文件清单、大小与依赖清单文件。
    pub fn snapshot(&self) -> Result<RepoSnapshot> {
        let workdir = self
            .repo
            .workdir()
            .ok_or_else(|| RbError::InvalidRepo("bare 仓库暂不支持".into()))?
            .to_path_buf();

        let branches = self.collect_branches()?;
        let commit_count = self.count_commits()?;
        let recent_commits = self.collect_recent_commits()?;
        let (files, total_bytes) = collect_files(&workdir);
        let dep_manifests = collect_dep_manifests(&files);

        Ok(RepoSnapshot {
            path: workdir.display().to_string(),
            branch_count: branches.len(),
            branches,
            commit_count,
            recent_commits,
            file_count: files.len(),
            total_bytes,
            dep_manifests,
        })
    }

    fn collect_branches(&self) -> Result<Vec<String>> {
        let mut branches = Vec::new();
        let branch_iter = self
            .repo
            .branches(Some(git2::BranchType::Local))
            .map_err(|e| RbError::Git(e.to_string()))?;
        for item in branch_iter {
            let (b, _) = item.map_err(|e| RbError::Git(e.to_string()))?;
            branches.push(
                b.name()
                    .map_err(|e| RbError::Git(e.to_string()))?
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        branches.sort();
        Ok(branches)
    }

    /// HEAD 可达提交总数：全量遍历仅对 oid 计数，不物化提交对象。
    fn count_commits(&self) -> Result<usize> {
        let Some(revwalk) = self.revwalk_head()? else {
            return Ok(0);
        };
        let mut count = 0usize;
        for oid in revwalk {
            oid.map_err(|e| RbError::Git(e.to_string()))?;
            count += 1;
        }
        Ok(count)
    }

    /// 最近提交摘要：按时间由新到旧，固定最多 20 条。
    fn collect_recent_commits(&self) -> Result<Vec<CommitSummary>> {
        let Some(mut revwalk) = self.revwalk_head()? else {
            return Ok(Vec::new());
        };
        revwalk
            .set_sorting(git2::Sort::TIME)
            .map_err(|e| RbError::Git(e.to_string()))?;

        let mut commits = Vec::new();
        for oid in revwalk.take(20) {
            let oid = oid.map_err(|e| RbError::Git(e.to_string()))?;
            let commit = self
                .repo
                .find_commit(oid)
                .map_err(|e| RbError::Git(e.to_string()))?;
            commits.push(CommitSummary {
                id: commit.id().to_string(),
                summary: commit_summary(&commit),
                author: commit.author().name().unwrap_or_default().to_owned(),
                time: commit.time().seconds(),
                time_offset: commit.time().offset_minutes(),
            });
        }
        Ok(commits)
    }

    /// 建立以 HEAD 为起点的 revwalk。
    /// HEAD 未出生或无任何提交时按空仓库处理（返回 `None`，spec 5.2.3.3），
    /// 其余失败仍上报 [`RbError::Git`]。
    fn revwalk_head(&self) -> Result<Option<git2::Revwalk<'_>>> {
        let mut revwalk = self
            .repo
            .revwalk()
            .map_err(|e| RbError::Git(e.to_string()))?;
        if let Err(e) = revwalk.push_head() {
            return match e.code() {
                git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound => Ok(None),
                _ => Err(RbError::Git(e.to_string())),
            };
        }
        Ok(Some(revwalk))
    }

    /// 采集工作区文件元数据：路径（正斜杠、相对仓库根、字典序）+ 字节大小。
    ///
    /// 覆盖 tracked 与未跟踪文件、跳过 `.git` 目录；仅读取元数据，
    /// 全程不读取任何文件内容（spec 4.1.2）。
    pub fn workdir_file_metas(&self) -> Result<Vec<FileMeta>> {
        let files = self.walk_workdir_files()?;
        Ok(files
            .into_iter()
            .map(|f| FileMeta {
                path: f.rel,
                size: f.size,
            })
            .collect())
    }

    /// 采集工作区文件内容视图：路径 + 大小 + 文本内容（受预算约束）。
    ///
    /// 预算口径（编排层传入，防 pathological 仓库读爆内存/耗时）：
    /// - 单文件超过 `per_file_cap` 字节 → `content = None`（仅元数据）；
    /// - 全仓累计读取达到 `total_budget` 字节 → 后续文件 `content = None`；
    /// - 前 8 KiB 含 NUL 字节判定为二进制 → `content = None`；
    /// - UTF-8 解码失败按 lossy 处理（替换字符），不阻断扫描。
    pub fn workdir_file_contents(
        &self,
        per_file_cap: u64,
        total_budget: u64,
    ) -> Result<Vec<FileContent>> {
        let mut skipped = Vec::new();
        self.workdir_file_contents_with_skips(per_file_cap, total_budget, &mut skipped)
    }

    /// 与 [`Self::workdir_file_contents`] 同口径，另把每个未读到文本的文件
    /// （含原因）写入 `skipped`，供编排层按忽略规则复筛后在报告中如实标注。
    pub fn workdir_file_contents_with_skips(
        &self,
        per_file_cap: u64,
        total_budget: u64,
        skipped: &mut Vec<ContentSkip>,
    ) -> Result<Vec<FileContent>> {
        self.workdir_file_contents_with_skips_filtered(per_file_cap, total_budget, skipped, |_| {
            true
        })
    }

    /// 与 [`Self::workdir_file_contents_with_skips`] 同口径，`include` 为路径
    /// 预筛（忽略规则 / `FileContents` pattern 并集）。
    ///
    /// 预筛在读文件内容 **之前** 执行：不匹配请求模式的文件既不读盘，也不
    /// 消耗总预算，避免窄 pattern 被无关文件耗尽预算而静默拿不到内容。
    pub fn workdir_file_contents_with_skips_filtered<F>(
        &self,
        per_file_cap: u64,
        total_budget: u64,
        skipped: &mut Vec<ContentSkip>,
        include: F,
    ) -> Result<Vec<FileContent>>
    where
        F: Fn(&str) -> bool,
    {
        let files = self.walk_workdir_files()?;
        let mut spent = 0u64;
        let mut out = Vec::with_capacity(files.len());
        for f in files {
            if !include(&f.rel) {
                continue;
            }
            let mut content = None;
            let mut skip_reason = None;
            if f.size > per_file_cap {
                skip_reason = Some(ContentSkipReason::Oversized);
            } else if spent >= total_budget {
                skip_reason = Some(ContentSkipReason::BudgetExhausted);
            } else {
                // f.size 取自 lstat（不跟随符号链接，等于链接本身长度），而
                // std::fs::read 会跟随链接读目标——指向大文件的链接可绕过单
                // 文件上限把整份目标读进内存。读取前用跟随链接的 metadata 复核。
                let real_size = std::fs::metadata(&f.abs).map(|m| m.len()).unwrap_or(f.size);
                if real_size > per_file_cap {
                    skip_reason = Some(ContentSkipReason::Oversized);
                } else {
                    match std::fs::read(&f.abs) {
                        Ok(bytes) if is_binary(&bytes) => {
                            skip_reason = Some(ContentSkipReason::Binary);
                        }
                        Ok(bytes) => {
                            content = Some(String::from_utf8_lossy(&bytes).into_owned().into());
                            spent += bytes.len() as u64;
                        }
                        Err(_) => skip_reason = Some(ContentSkipReason::ReadError),
                    }
                }
            }
            if let Some(reason) = skip_reason {
                skipped.push(ContentSkip {
                    path: f.rel.clone(),
                    reason,
                });
            }
            out.push(FileContent {
                path: f.rel,
                size: f.size,
                content,
            });
        }
        Ok(out)
    }

    /// 采集依赖清单/锁定文件的**内容视图**（受预算约束）。
    ///
    /// 与 [`Self::dependency_files`] 的差别：只保留工作区实际存在的文件并附带文本
    /// 内容，供依赖维度做版本解析与漏洞匹配。预算口径同
    /// [`Self::workdir_file_contents`]（超单文件上限 / 二进制 / 预算耗尽 → `None`）。
    pub fn dependency_file_contents(
        &self,
        per_file_cap: u64,
        total_budget: u64,
    ) -> Result<Vec<DepFileContent>> {
        let mut skipped = Vec::new();
        self.dependency_file_contents_with_skips(per_file_cap, total_budget, &mut skipped)
    }

    /// 与 [`Self::dependency_file_contents`] 同口径，另记录每个未读到文本的
    /// 依赖文件（含原因），供报告如实标注「未参与漏洞匹配」的范围。
    pub fn dependency_file_contents_with_skips(
        &self,
        per_file_cap: u64,
        total_budget: u64,
        skipped: &mut Vec<ContentSkip>,
    ) -> Result<Vec<DepFileContent>> {
        self.dependency_file_contents_with_skips_filtered(
            per_file_cap,
            total_budget,
            skipped,
            |_| true,
        )
    }

    /// 与 [`Self::dependency_file_contents_with_skips`] 同口径，`include` 为路径
    /// 预筛（忽略规则）。
    ///
    /// 预筛在读盘、计预算与记录跳过 **之前** 执行：被忽略的依赖清单既不读入
    /// 内存，也不消耗 64 MiB 预算、不进入 `content_skipped` 统计。
    pub fn dependency_file_contents_with_skips_filtered<F>(
        &self,
        per_file_cap: u64,
        total_budget: u64,
        skipped: &mut Vec<ContentSkip>,
        include: F,
    ) -> Result<Vec<DepFileContent>>
    where
        F: Fn(&str) -> bool,
    {
        let workdir = self.workdir_path()?;
        let mut spent = 0u64;
        let mut out = Vec::new();
        for d in self.dependency_files()? {
            if !include(&d.path) {
                continue;
            }
            // 仅被 git 跟踪但工作区缺失的文件读不到内容，不产出条目。
            if !d.in_workdir {
                skipped.push(ContentSkip {
                    path: d.path.clone(),
                    reason: ContentSkipReason::ReadError,
                });
                continue;
            }
            let abs = workdir.join(&d.path);
            let mut content = None;
            let mut skip_reason = match std::fs::metadata(&abs) {
                Ok(meta) if meta.len() > per_file_cap => Some(ContentSkipReason::Oversized),
                Err(_) => Some(ContentSkipReason::ReadError),
                Ok(_) if spent >= total_budget => Some(ContentSkipReason::BudgetExhausted),
                Ok(_) => None,
            };
            if skip_reason.is_none() {
                match std::fs::read(&abs) {
                    Ok(bytes) if is_binary(&bytes) => {
                        skip_reason = Some(ContentSkipReason::Binary);
                    }
                    Ok(bytes) => {
                        content = Some(String::from_utf8_lossy(&bytes).into_owned());
                        spent += bytes.len() as u64;
                    }
                    Err(_) => skip_reason = Some(ContentSkipReason::ReadError),
                }
            }
            if let Some(reason) = skip_reason {
                skipped.push(ContentSkip {
                    path: d.path.clone(),
                    reason,
                });
            }
            out.push(DepFileContent {
                path: d.path,
                ecosystem: d.ecosystem,
                kind: d.kind,
                content,
            });
        }
        Ok(out)
    }

    /// 遍历工作目录（跳过 .git），返回（相对路径, 绝对路径, 字节数）。
    fn walk_workdir_files(&self) -> Result<Vec<WorkdirFile>> {
        let workdir = self.workdir_path()?;
        let mut files = Vec::new();
        let mut stack = vec![workdir.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name == ".git" {
                    continue;
                }
                // file_type() 不跟随符号链接：指向目录的符号链接被当作文件处理，
                // 避免 ln -s . 之类的循环导致死循环。
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_dir {
                    stack.push(path);
                } else if let Ok(meta) = entry.metadata() {
                    if let Ok(rel) = path.strip_prefix(&workdir) {
                        files.push(WorkdirFile {
                            rel: rel.to_string_lossy().replace('\\', "/"),
                            abs: path,
                            size: meta.len(),
                        });
                    }
                }
            }
        }
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(files)
    }

    /// 采集本地分支拓扑：tip 提交摘要 + 合并可达性 + 远端追踪 + 是否当前分支。
    ///
    /// HEAD 不存在（空仓库）时 `is_merged` 全部为 false（无合并基准）。
    pub fn branch_graph(&self) -> Result<Vec<BranchMeta>> {
        let head_oid = self
            .repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|c| c.id());
        let branch_iter = self
            .repo
            .branches(Some(git2::BranchType::Local))
            .map_err(|e| RbError::Git(e.to_string()))?;
        let mut out = Vec::new();
        for item in branch_iter {
            let (branch, _) = item.map_err(|e| RbError::Git(e.to_string()))?;
            let Some(name) = branch
                .name()
                .map_err(|e| RbError::Git(e.to_string()))?
                .map(str::to_owned)
            else {
                continue;
            };
            let Some(tip_oid) = branch.get().target() else {
                continue;
            };
            let tip_commit = match self.repo.find_commit(tip_oid) {
                Ok(c) => CommitSummary {
                    id: c.id().to_string(),
                    summary: commit_summary(&c),
                    author: c.author().name().unwrap_or_default().to_owned(),
                    time: c.time().seconds(),
                    time_offset: c.time().offset_minutes(),
                },
                Err(_) => continue,
            };
            // 已合并判定：tip 与 HEAD 的 merge_base 即 tip 本身。
            let is_merged = match head_oid {
                Some(head) if head != tip_oid => self
                    .repo
                    .merge_base(tip_oid, head)
                    .map(|base| base == tip_oid)
                    .unwrap_or(false),
                _ => false,
            };
            let has_upstream = branch.upstream().is_ok();
            let is_current = branch.is_head();
            out.push(BranchMeta {
                name,
                tip_commit,
                is_merged,
                has_upstream,
                is_current,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 采集依赖清单/锁定文件元数据：生态识别 + git 跟踪状态 + 工作区存在性。
    ///
    /// 覆盖工作区内全部已知清单/锁定文件，外加「已跟踪但工作区缺失」的
    /// 锁定文件（如被误删的 Cargo.lock），供依赖健康检查器结构判定。
    pub fn dependency_files(&self) -> Result<Vec<DepFileMeta>> {
        let tracked: std::collections::HashSet<String> = self
            .repo
            .index()
            .map(|idx| {
                idx.iter()
                    .filter_map(|e| std::str::from_utf8(&e.path).ok().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let workdir: std::collections::HashSet<String> = self
            .walk_workdir_files()?
            .into_iter()
            .map(|f| f.rel)
            .collect();

        let mut out: Vec<DepFileMeta> = Vec::new();
        for path in tracked.iter().chain(workdir.iter()) {
            let Some(file_name) = std::path::Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
            else {
                continue;
            };
            let Some((ecosystem, kind)) = classify_dep_file(file_name) else {
                continue;
            };
            if out.iter().any(|d| d.path == *path) {
                continue;
            }
            out.push(DepFileMeta {
                path: path.clone(),
                ecosystem,
                kind,
                tracked: tracked.contains(path),
                in_workdir: workdir.contains(path),
            });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// 采集全部本地分支可达的历史 blob 元数据（spec 5.1.1.3）。
    ///
    /// 以 `refs/heads/*` 为多起点 revwalk、时间正序（TIME | REVERSE），
    /// 提交按 `batch_size` 分批、顺序处理（每批独立
    /// `Repository::open` 同一 workdir——`Repository` 是 Send 非 Sync，
    /// 不可跨线程共享句柄）；批内仅读对象头 `size()`，绝不读取内容；
    /// 单对象解析失败跳过继续（对象级容错），revwalk 建立失败透传
    /// [`RbError::Git`]（整仓级）。主线程按时间正序归并，同一路径同一
    /// blob 保留最早提交为「首次引入」语义；`batch_size` 为 0 时按 1 处理。
    /// `cancel_flag` 为 `Some` 时在每批完成后检查，用户取消则提前返回已采集部分。
    /// `on_progress` 为 `Some` 时在历史采集开始与每批完成后回调
    /// `(已完成提交数, 提交总数)`，供编排层上报细粒度进度（总数为**限流后**的提交数）。
    /// `limit` 限定历史遍历范围（提交数上限 / 时间窗），`&HistoryLimit::default()` 表示全量。
    pub fn history_blob_metas(
        &self,
        batch_size: usize,
        cancel_flag: Option<&AtomicBool>,
        on_progress: Option<&dyn Fn(usize, usize)>,
        limit: &HistoryLimit,
    ) -> Result<Vec<BlobMeta>> {
        let workdir = self.workdir_path()?;
        let commit_oids = self.limited_commit_oids(limit)?;
        let total_commits = commit_oids.len();

        // 分批处理：每批独立开仓（Repository Send 非 Sync 硬约束）。
        // 改为顺序处理以在批次边界检查取消标志（大仓库场景下批次少，
        // 取消响应延迟可接受；后续可恢复并行 + 批间检查）。
        let width = batch_size.max(1);
        if let Some(cb) = on_progress {
            cb(0, total_commits);
        }
        // 限流时窗口最旧提交的父树落在窗口之外：其中已存在的 blob 不能把
        // 「首次引入」记在该边界提交上，否则会凭空制造「超大提交」等假阳性。
        // 浅克隆边界提交同样没有本地父树，按同一口径保守排除。
        let mut preexisting = self.preexisting_blob_keys(commit_oids.first(), limit);
        preexisting.extend(self.shallow_preexisting_blob_keys());

        let mut processed_commits = 0usize;
        let mut batch_results: Vec<Vec<(String, String, u64, CommitSummary)>> = Vec::new();
        for batch in commit_oids.chunks(width) {
            if let Some(flag) = cancel_flag {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
            }
            batch_results.push(process_batch(&workdir, batch));
            processed_commits += batch.len();
            if let Some(cb) = on_progress {
                cb(processed_commits, total_commits);
            }
        }

        // 主线程按批序（时间正序）归并：同 (路径, blob) 保留最早提交。
        let mut seen: HashMap<(String, String), BlobMeta> = HashMap::new();
        for batch in batch_results {
            for (path, blob_id, size, first_commit) in batch {
                let key = (path.clone(), blob_id);
                if preexisting.contains(&key) {
                    continue;
                }
                seen.entry(key).or_insert(BlobMeta {
                    path,
                    size,
                    first_commit,
                });
            }
        }
        let mut metas: Vec<BlobMeta> = seen.into_values().collect();
        metas.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then(a.first_commit.time.cmp(&b.first_commit.time))
                .then(a.first_commit.id.cmp(&b.first_commit.id))
        });
        Ok(metas)
    }

    /// 采集历史 blob **内容视图**（受预算约束，供历史口径的文本内容检查）。
    ///
    /// 与 [`Self::history_blob_metas`] 的差别：对去重后的每个 (路径, blob)
    /// 读取文本内容。预算口径（编排层传入，防 pathological 仓库读爆内存/耗时）：
    /// - 单 blob 超过 `per_file_cap` 字节 → `content = None`（仅元数据）；
    /// - 累计读取达到 `total_budget` 字节 → 后续 blob `content = None`；
    /// - 前 8 KiB 含 NUL 字节判定为二进制 → `content = None`；
    /// - UTF-8 解码失败按 lossy 处理（替换字符），不阻断扫描。
    ///
    /// 其余语义（多起点 revwalk、限流、窗口边界排除、按 (路径, blob) 去重保留
    /// 最早提交、批次边界取消、进度回调）与 [`Self::history_blob_metas`] 一致。
    #[allow(clippy::too_many_arguments)]
    pub fn history_file_contents(
        &self,
        batch_size: usize,
        per_file_cap: u64,
        total_budget: u64,
        cancel_flag: Option<&AtomicBool>,
        on_progress: Option<&dyn Fn(usize, usize)>,
        limit: &HistoryLimit,
    ) -> Result<Vec<HistoryFileContent>> {
        let mut skipped = Vec::new();
        self.history_file_contents_with_skips(
            batch_size,
            per_file_cap,
            total_budget,
            cancel_flag,
            on_progress,
            limit,
            &mut skipped,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn history_file_contents_with_skips(
        &self,
        batch_size: usize,
        per_file_cap: u64,
        total_budget: u64,
        cancel_flag: Option<&AtomicBool>,
        on_progress: Option<&dyn Fn(usize, usize)>,
        limit: &HistoryLimit,
        skipped: &mut Vec<ContentSkip>,
    ) -> Result<Vec<HistoryFileContent>> {
        self.history_file_contents_with_skips_filtered(
            batch_size,
            per_file_cap,
            total_budget,
            cancel_flag,
            on_progress,
            limit,
            skipped,
            |_| true,
        )
    }

    /// 与 [`Self::history_file_contents_with_skips`] 同口径，`include` 为路径
    /// 预筛（忽略规则）。
    ///
    /// 预筛在读取 blob 内容、计预算与记录跳过 **之前** 执行：被忽略的历史
    /// 路径不占用 64 MiB 内容预算，也不出现在 `content_skipped` 里。
    #[allow(clippy::too_many_arguments)]
    pub fn history_file_contents_with_skips_filtered<F>(
        &self,
        batch_size: usize,
        per_file_cap: u64,
        total_budget: u64,
        cancel_flag: Option<&AtomicBool>,
        on_progress: Option<&dyn Fn(usize, usize)>,
        limit: &HistoryLimit,
        skipped: &mut Vec<ContentSkip>,
        include: F,
    ) -> Result<Vec<HistoryFileContent>>
    where
        F: Fn(&str) -> bool,
    {
        let workdir = self.workdir_path()?;
        let commit_oids = self.limited_commit_oids(limit)?;
        let total_commits = commit_oids.len();

        let width = batch_size.max(1);
        if let Some(cb) = on_progress {
            cb(0, total_commits);
        }
        let mut preexisting = self.preexisting_blob_keys(commit_oids.first(), limit);
        preexisting.extend(self.shallow_preexisting_blob_keys());

        let mut processed_commits = 0usize;
        // 已见 (路径, blob) 集合：时间正序遍历，首见即「首次引入」。
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut out: Vec<HistoryFileContent> = Vec::new();
        let mut spent: u64 = 0;
        for batch in commit_oids.chunks(width) {
            if let Some(flag) = cancel_flag {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
            }
            process_batch_with_content(
                &workdir,
                batch,
                &preexisting,
                &mut seen,
                &mut out,
                &mut spent,
                skipped,
                per_file_cap,
                total_budget,
                &include,
            );
            processed_commits += batch.len();
            if let Some(cb) = on_progress {
                cb(processed_commits, total_commits);
            }
        }
        out.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then(a.first_commit.time.cmp(&b.first_commit.time))
                .then(a.first_commit.id.cmp(&b.first_commit.id))
        });
        Ok(out)
    }

    /// 多起点 revwalk 收集全部本地分支可达提交 oid，应用限流后返回
    /// 时间正序（最旧在前）列表；供历史采集的元数据 / 内容两种口径复用。
    fn limited_commit_oids(&self, limit: &HistoryLimit) -> Result<Vec<git2::Oid>> {
        // 多起点 revwalk：全部本地分支 tip（覆盖未合并分支对象）。
        let branch_iter = self
            .repo
            .branches(Some(git2::BranchType::Local))
            .map_err(|e| RbError::Git(e.to_string()))?;
        let mut tips = Vec::new();
        for item in branch_iter {
            let (branch, _) = item.map_err(|e| RbError::Git(e.to_string()))?;
            if let Some(oid) = branch.get().target() {
                tips.push(oid);
            }
        }
        if tips.is_empty() {
            return Ok(Vec::new());
        }

        let mut revwalk = self
            .repo
            .revwalk()
            .map_err(|e| RbError::Git(e.to_string()))?;
        for tip in tips {
            if let Err(e) = revwalk.push(tip) {
                return Err(RbError::Git(e.to_string()));
            }
        }
        // 时间倒序（最新在前）：限流只保留「最新 N 个」提交，时间窗也只需从
        // 最新端扫到首个越界提交即可截断，无需遍历全量。
        revwalk
            .set_sorting(git2::Sort::TIME)
            .map_err(|e| RbError::Git(e.to_string()))?;

        // 主线程单遍收集可达提交 oid，单对象解析失败跳过。
        let mut commit_oids = Vec::new();
        for oid in revwalk.flatten() {
            commit_oids.push(oid);
        }
        let mut commit_oids = self.apply_history_limit(commit_oids, limit);
        // 翻转为时间正序（最旧在前）后处理，保证「首次引入」语义与限流前一致。
        commit_oids.reverse();
        Ok(commit_oids)
    }

    /// 按 [`HistoryLimit`] 裁剪提交列表（输入为时间倒序，输出仍为时间倒序）。
    ///
    /// 提交数上限：只保留最新的 N 个；时间窗：从最新端扫描，遇到首个早于
    /// `since` 的提交即截断其后全部（更旧的提交）。对象解析失败按容错保留，
    /// 不因个别坏对象误截断整段历史。
    fn apply_history_limit(
        &self,
        mut oids: Vec<git2::Oid>,
        limit: &HistoryLimit,
    ) -> Vec<git2::Oid> {
        if let Some(max) = limit.max_commits {
            oids.truncate(max);
        }
        let Some(since) = limit.since else {
            return oids;
        };
        let mut keep = 0usize;
        for oid in &oids {
            match self.repo.find_commit(*oid) {
                Ok(c) if c.time().seconds() >= since => keep += 1,
                Ok(_) => break,
                Err(_) => keep += 1,
            }
        }
        oids.truncate(keep);
        oids
    }

    /// 窗口最旧提交的父树中已存在的 (路径, blob) 集合。
    ///
    /// 仅限流时计算：不限流时窗口最旧提交即仓库根提交，无父树可查。
    fn preexisting_blob_keys(
        &self,
        oldest: Option<&git2::Oid>,
        limit: &HistoryLimit,
    ) -> HashSet<(String, String)> {
        if !limit.is_limited() {
            return HashSet::new();
        }
        let Some(commit) = oldest.and_then(|oid| self.repo.find_commit(*oid).ok()) else {
            return HashSet::new();
        };
        let mut keys = HashSet::new();
        for parent in commit.parents() {
            if let Ok(tree) = parent.tree() {
                collect_tree_blob_keys(&self.repo, tree.id(), "", &mut keys);
            }
        }
        keys
    }

    /// 浅克隆边界提交的整棵树 blob 集合（同为「窗口前已存在」口径）。
    ///
    /// 浅克隆（如 CI 默认 `fetch-depth: 1`、远程体检 `--depth`）只保留有限
    /// 深度，边界提交的父对象不在本地，无法像限流窗口那样读取父树来排除
    /// 窗口外已存在的 blob。若把边界提交的整棵树都记为首次引入，会把仓库
    /// 全部文件归到边界提交上，凭空制造「超大提交」等 Critical 假阳性。
    /// 因此把 `.git/shallow` 列出的边界提交整棵树视为已存在（保守排除）。
    fn shallow_preexisting_blob_keys(&self) -> HashSet<(String, String)> {
        let mut keys = HashSet::new();
        if !self.repo.is_shallow() {
            return keys;
        }
        let Ok(content) = std::fs::read_to_string(self.repo.commondir().join("shallow")) else {
            return keys;
        };
        for line in content.lines() {
            let Ok(oid) = git2::Oid::from_str(line.trim()) else {
                continue;
            };
            let Ok(commit) = self.repo.find_commit(oid) else {
                continue;
            };
            let Ok(tree) = commit.tree() else {
                continue;
            };
            collect_tree_blob_keys(&self.repo, tree.id(), "", &mut keys);
        }
        keys
    }

    /// 采集最近 `n` 个提交的 oid（时间倒序），供规模预估采样。
    fn sample_recent_commits(&self, n: usize) -> Result<Vec<git2::Oid>> {
        let Some(mut revwalk) = self.revwalk_head()? else {
            return Ok(Vec::new());
        };
        revwalk
            .set_sorting(git2::Sort::TIME)
            .map_err(|e| RbError::Git(e.to_string()))?;
        // 不能用 `Result::ok`：本 crate 的 `Result` 别名是 `Result<T, RbError>`，
        // 与 revwalk 的 `Result<Oid, git2::Error>` 不匹配。
        Ok(revwalk.take(n).filter_map(|r| r.ok()).collect())
    }

    /// 扫描规模预估：提交数 / 文件数为精确值，历史对象数与耗时为采样外推的粗估。
    ///
    /// 代价与一次快照相当（revwalk oid 计数 + 工作区目录遍历 + 最多
    /// [`SCALE_SAMPLE_COMMITS`] 个提交的树计数），远低于一次完整历史采集。
    pub fn scale_estimate(&self) -> Result<ScaleEstimate> {
        let commit_count = self.count_commits()?;
        let workdir = self.workdir_path()?;
        let (files, total_bytes) = collect_files(&workdir);

        let sample = self.sample_recent_commits(SCALE_SAMPLE_COMMITS)?;
        let (sampled, objects) = sample_objects_per_commit(&workdir, &sample);
        let avg = if sampled == 0 {
            0.0
        } else {
            objects as f64 / sampled as f64
        };
        let estimated_objects = (avg * commit_count as f64).round() as u64;

        let level = scale_level_of(commit_count);

        // 粗估耗时：树对象解析为主成本（约 2 万对象/秒），叠加每提交固定开销。
        let raw_seconds = estimated_objects as f64 / 20_000.0 + commit_count as f64 / 4_000.0;
        let estimated_seconds = raw_seconds.round().clamp(1.0, u32::MAX as f64) as u32;

        let (suggested_max_commits, suggested_since_days) = suggested_limits(level);

        Ok(ScaleEstimate {
            commit_count,
            file_count: files.len(),
            total_bytes,
            avg_objects_per_commit: avg,
            estimated_objects,
            estimated_seconds,
            level,
            suggested_max_commits,
            suggested_since_days,
        })
    }

    /// 仓库工作目录路径（bare 仓库暂不支持）。
    fn workdir_path(&self) -> Result<std::path::PathBuf> {
        self.repo
            .workdir()
            .map(Path::to_path_buf)
            .ok_or_else(|| RbError::InvalidRepo("bare 仓库暂不支持".into()))
    }
}

/// 处理一批提交：解析每棵提交树并收集 blob 的（路径、oid、大小、所属提交摘要）。
///
/// 提交摘要（容错取值）。
///
/// git2 0.21 起 `Commit::summary()` 返回 `Result<Option<&str>, Error>`
/// （0.19 为 `Option<&str>`）：摘要可能缺失，也可能不是合法 UTF-8。
/// 二者均回退为空串，保持与升级前一致的宽容语义——摘要仅用于展示，
/// 不应因个别异常提交而中断整次扫描。
fn commit_summary(commit: &git2::Commit<'_>) -> String {
    commit
        .summary()
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_owned()
}

/// 单对象解析失败跳过继续（对象级容错）；仅读对象头 `size()`，零内容读取。
fn process_batch(workdir: &Path, batch: &[git2::Oid]) -> Vec<(String, String, u64, CommitSummary)> {
    let mut out = Vec::new();
    let Ok(repo) = git2::Repository::open(workdir) else {
        return out;
    };
    for oid in batch {
        let Ok(commit) = repo.find_commit(*oid) else {
            continue;
        };
        let summary = CommitSummary {
            id: commit.id().to_string(),
            summary: commit_summary(&commit),
            author: commit.author().name().unwrap_or_default().to_owned(),
            time: commit.time().seconds(),
            time_offset: commit.time().offset_minutes(),
        };
        let Ok(tree) = commit.tree() else {
            continue;
        };
        collect_tree_blobs(&repo, tree.id(), "", &mut out, &summary);
    }
    out
}

/// [`process_batch`] 的内容版：收集去重后的 (路径, blob) 并按预算读取文本内容。
///
/// 调用方约定：`batch` 按时间正序、跨批共享 `seen` / `out` / `spent`，
/// 首次出现的 (路径, blob) 即「首次引入」语义。预算口径见
/// [`GitRepo::history_file_contents`]（单文件上限 / 总预算 / 二进制判定）。
#[allow(clippy::too_many_arguments)]
fn process_batch_with_content(
    workdir: &Path,
    batch: &[git2::Oid],
    preexisting: &HashSet<(String, String)>,
    seen: &mut HashSet<(String, String)>,
    out: &mut Vec<HistoryFileContent>,
    spent: &mut u64,
    skipped: &mut Vec<ContentSkip>,
    per_file_cap: u64,
    total_budget: u64,
    include: &dyn Fn(&str) -> bool,
) {
    let Ok(repo) = git2::Repository::open(workdir) else {
        return;
    };
    for oid in batch {
        let Ok(commit) = repo.find_commit(*oid) else {
            continue;
        };
        let summary = CommitSummary {
            id: commit.id().to_string(),
            summary: commit_summary(&commit),
            author: commit.author().name().unwrap_or_default().to_owned(),
            time: commit.time().seconds(),
            time_offset: commit.time().offset_minutes(),
        };
        let Ok(tree) = commit.tree() else {
            continue;
        };
        collect_tree_blobs_with_content(
            &repo,
            tree.id(),
            "",
            &summary,
            preexisting,
            seen,
            out,
            spent,
            skipped,
            per_file_cap,
            total_budget,
            include,
        );
    }
}

/// 递归收集树中 blob 的 (路径, oid) + 元数据，去重后按预算读取文本内容。
#[allow(clippy::too_many_arguments)]
fn collect_tree_blobs_with_content(
    repo: &git2::Repository,
    tree_id: git2::Oid,
    prefix: &str,
    summary: &CommitSummary,
    preexisting: &HashSet<(String, String)>,
    seen: &mut HashSet<(String, String)>,
    out: &mut Vec<HistoryFileContent>,
    spent: &mut u64,
    skipped: &mut Vec<ContentSkip>,
    per_file_cap: u64,
    total_budget: u64,
    include: &dyn Fn(&str) -> bool,
) {
    let Ok(tree) = repo.find_tree(tree_id) else {
        return;
    };
    for entry in tree.iter() {
        // git2 0.21 起 name() 返回 Result（非 UTF-8 名报错）；与旧版一致跳过
        let Ok(name) = entry.name() else {
            continue;
        };
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        match entry.kind() {
            Some(git2::ObjectType::Tree) => collect_tree_blobs_with_content(
                repo,
                entry.id(),
                &path,
                summary,
                preexisting,
                seen,
                out,
                spent,
                skipped,
                per_file_cap,
                total_budget,
                include,
            ),
            Some(git2::ObjectType::Blob) => {
                // 忽略规则在内容读取与预算扣除之前生效：被忽略路径不占预算。
                if !include(&path) {
                    continue;
                }
                let key = (path, entry.id().to_string());
                if preexisting.contains(&key) || seen.contains(&key) {
                    continue;
                }
                let size = repo
                    .find_blob(entry.id())
                    .map(|b| b.size() as u64)
                    .unwrap_or(0);
                let mut content = None;
                let mut skip_reason = if size > per_file_cap {
                    Some(ContentSkipReason::Oversized)
                } else if *spent >= total_budget {
                    Some(ContentSkipReason::BudgetExhausted)
                } else {
                    None
                };
                if skip_reason.is_none() {
                    match repo.find_blob(entry.id()) {
                        Ok(blob) if is_binary(blob.content()) => {
                            skip_reason = Some(ContentSkipReason::Binary);
                        }
                        Ok(blob) => {
                            let bytes = blob.content();
                            content = Some(String::from_utf8_lossy(bytes).into_owned());
                            *spent += bytes.len() as u64;
                        }
                        Err(_) => skip_reason = Some(ContentSkipReason::ReadError),
                    }
                }
                if let Some(reason) = skip_reason {
                    skipped.push(ContentSkip {
                        path: key.0.clone(),
                        reason,
                    });
                }
                seen.insert(key.clone());
                out.push(HistoryFileContent {
                    path: key.0,
                    size,
                    first_commit: summary.clone(),
                    content,
                });
            }
            _ => {}
        }
    }
}

/// 递归收集树中全部 blob 的（路径、oid、大小）+ 所属提交摘要。
fn collect_tree_blobs(
    repo: &git2::Repository,
    tree_id: git2::Oid,
    prefix: &str,
    out: &mut Vec<(String, String, u64, CommitSummary)>,
    summary: &CommitSummary,
) {
    let Ok(tree) = repo.find_tree(tree_id) else {
        return;
    };
    for entry in tree.iter() {
        // git2 0.21 起 name() 返回 Result（非 UTF-8 名报错）；与旧版一致跳过
        let Ok(name) = entry.name() else {
            continue;
        };
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        match entry.kind() {
            Some(git2::ObjectType::Tree) => {
                collect_tree_blobs(repo, entry.id(), &path, out, summary);
            }
            Some(git2::ObjectType::Blob) => {
                let Ok(blob) = repo.find_blob(entry.id()) else {
                    continue;
                };
                out.push((
                    path,
                    entry.id().to_string(),
                    blob.size() as u64,
                    summary.clone(),
                ));
            }
            _ => {}
        }
    }
}

/// 按提交数划分规模档位（闭区间下界：`MEDIUM_COMMITS` 起为 Medium）。
fn scale_level_of(commit_count: usize) -> ScaleLevel {
    if commit_count >= HUGE_COMMITS {
        ScaleLevel::Huge
    } else if commit_count >= LARGE_COMMITS {
        ScaleLevel::Large
    } else if commit_count >= MEDIUM_COMMITS {
        ScaleLevel::Medium
    } else {
        ScaleLevel::Small
    }
}

/// 按档位给出建议的历史限制（提交数上限, 时间窗天数）。
///
/// 小/中型仓库不限制——全量扫描本就在秒级，限制只会让结论失真；
/// 大型限制提交数；超大型同时建议一年时间窗（历史考古价值低、成本极高）。
fn suggested_limits(level: ScaleLevel) -> (Option<usize>, Option<u64>) {
    match level {
        ScaleLevel::Small | ScaleLevel::Medium => (None, None),
        ScaleLevel::Large => (Some(LARGE_COMMITS), None),
        ScaleLevel::Huge => (Some(HUGE_COMMITS / 20), Some(365)),
    }
}

/// 递归收集一棵树及其子树中全部 blob 的 (路径, oid)（用于窗口边界排除）。
fn collect_tree_blob_keys(
    repo: &git2::Repository,
    tree_id: git2::Oid,
    prefix: &str,
    out: &mut HashSet<(String, String)>,
) {
    let Ok(tree) = repo.find_tree(tree_id) else {
        return;
    };
    for entry in tree.iter() {
        // git2 0.21 起 name() 返回 Result（非 UTF-8 名报错）；与旧版一致跳过
        let Ok(name) = entry.name() else {
            continue;
        };
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        match entry.kind() {
            Some(git2::ObjectType::Tree) => collect_tree_blob_keys(repo, entry.id(), &path, out),
            Some(git2::ObjectType::Blob) => {
                out.insert((path, entry.id().to_string()));
            }
            _ => {}
        }
    }
}

/// 采样一批提交的树对象总数，返回（成功计数的提交数, 对象总数）。
///
/// 与 `process_batch` 一样独立开仓（`Repository` 是 Send 非 Sync）；
/// 对象级容错：个别提交/树解析失败跳过，不影响其余采样。
fn sample_objects_per_commit(workdir: &Path, oids: &[git2::Oid]) -> (usize, u64) {
    let Ok(repo) = git2::Repository::open(workdir) else {
        return (0, 0);
    };
    let mut counted = 0usize;
    let mut total = 0u64;
    for oid in oids {
        let Ok(commit) = repo.find_commit(*oid) else {
            continue;
        };
        let Ok(tree) = commit.tree() else {
            continue;
        };
        total += count_tree_entries(&repo, tree.id());
        counted += 1;
    }
    (counted, total)
}

/// 递归统计一棵树及其子树中的全部条目数（blob + tree）。
fn count_tree_entries(repo: &git2::Repository, tree_id: git2::Oid) -> u64 {
    let Ok(tree) = repo.find_tree(tree_id) else {
        return 0;
    };
    let mut n = 0u64;
    for entry in tree.iter() {
        n += 1;
        if matches!(entry.kind(), Some(git2::ObjectType::Tree)) {
            n += count_tree_entries(repo, entry.id());
        }
    }
    n
}

/// 遍历工作目录（跳过 .git），返回文件相对路径清单与总字节数。
fn collect_files(workdir: &Path) -> (Vec<String>, u64) {
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut stack = vec![workdir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".git" {
                continue;
            }
            // file_type() 不跟随符号链接，避免循环链接死循环。
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                stack.push(path);
            } else {
                if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
                if let Ok(rel) = path.strip_prefix(workdir) {
                    files.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    files.sort();
    (files, total)
}

/// 常见依赖清单文件名。
const DEP_MANIFEST_NAMES: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "requirements.txt",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "Gemfile",
    "composer.json",
];

/// 从文件清单中筛出依赖清单，直接复用已归一化（相对 workdir、正斜杠）的
/// 相对路径；输入已按字典序排序，输出保持序稳定。
fn collect_dep_manifests(files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|f| {
            DEP_MANIFEST_NAMES
                .iter()
                .any(|n| Path::new(f).file_name().is_some_and(|b| b == *n))
        })
        .cloned()
        .collect()
}
#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::{scale_level_of, suggested_limits, GitRepo, HistoryLimit};
    use crate::model::scale::ScaleLevel;
    use crate::model::slice_meta::ContentSkipReason;
    use crate::testutil::TestRepo;

    /// HEAD 来源：提交 SHA 与当前分支名；空仓库返回 None。
    #[test]
    fn 基线来源_HEAD提交与分支() {
        let mut t = TestRepo::init();
        t.commit(&[("a.txt", b"hi")], "init");
        let git = GitRepo::open(t.path()).unwrap();
        let (commit, branch) = git.head_provenance().unwrap().unwrap();
        assert_eq!(commit.len(), 40);
        assert_eq!(branch.as_deref(), Some("main"));

        let empty = TestRepo::init();
        let git = GitRepo::open(empty.path()).unwrap();
        assert_eq!(git.head_provenance().unwrap(), None);
    }

    /// ⑪ 工作区采集：覆盖 tracked 与未跟踪文件，路径正斜杠。
    #[test]
    fn 工作区采集_含未跟踪文件且路径正斜杠() {
        let mut t = TestRepo::init();
        t.commit(&[("tracked.txt", b"hi")], "init");
        std::fs::write(t.path().join("untracked.txt"), b"x").unwrap();
        std::fs::create_dir_all(t.path().join("sub")).unwrap();
        std::fs::write(t.path().join("sub/deep.txt"), b"y").unwrap();
        let git = GitRepo::open(t.path()).unwrap();
        let metas = git.workdir_file_metas().unwrap();
        let paths: Vec<&str> = metas.iter().map(|m| m.path.as_str()).collect();
        assert!(paths.contains(&"tracked.txt"));
        assert!(paths.contains(&"untracked.txt"));
        assert!(paths.contains(&"sub/deep.txt"));
    }

    /// ⑫ 历史采集：同一大文件两次提交（改大后重提），最早提交的 first_commit 指向第一次。
    #[test]
    fn 历史采集_首次引入提交为最早提交() {
        let mut t = TestRepo::init();
        t.commit(&[("big.bin", &vec![0u8; 200_000])], "first");
        t.commit(&[("big.bin", &vec![0u8; 300_000])], "second");
        let git = GitRepo::open(t.path()).unwrap();
        let blobs = git
            .history_blob_metas(64, None, None, &HistoryLimit::default())
            .unwrap();
        let big_blobs: Vec<_> = blobs.iter().filter(|b| b.path == "big.bin").collect();
        assert_eq!(big_blobs.len(), 2);
        let earliest = big_blobs
            .iter()
            .min_by_key(|b| b.first_commit.time)
            .unwrap();
        assert_eq!(earliest.first_commit.summary, "first");
    }

    /// ⑫b 浅克隆边界提交：整棵树按「窗口前已存在」排除，不把全部文件归给边界提交。
    #[test]
    fn 历史采集_浅克隆边界提交不误归因整棵树() {
        let mut t = TestRepo::init();
        let boundary = t.commit(&[("a.txt", b"1"), ("b.txt", b"1")], "boundary");
        let child = t.commit(&[("a.txt", b"2"), ("c.txt", b"1")], "child");
        std::fs::write(t.path().join(".git/shallow"), format!("{boundary}\n")).unwrap();
        let git = GitRepo::open(t.path()).unwrap();

        let blobs = git
            .history_blob_metas(64, None, None, &HistoryLimit::default())
            .unwrap();
        assert!(!blobs.is_empty(), "子提交新增/变更的 blob 仍应采集");
        assert!(
            blobs.iter().all(|b| b.first_commit.id == child.to_string()),
            "边界提交整棵树不应记为首见: {blobs:?}"
        );
        let mut paths: Vec<&str> = blobs.iter().map(|b| b.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, vec!["a.txt", "c.txt"]);

        // 内容视图与元数据视图同口径
        let contents = git
            .history_file_contents(64, 1024, 1024, None, None, &HistoryLimit::default())
            .unwrap();
        let mut cpaths: Vec<&str> = contents.iter().map(|f| f.path.as_str()).collect();
        cpaths.sort();
        assert_eq!(cpaths, vec!["a.txt", "c.txt"]);
    }

    /// ⑬ 历史采集：batch_size=1 注入，结果与整批一致（并行分批无丢失无重复）。
    #[test]
    fn 历史采集_小批次并行路径正确性() {
        let mut t = TestRepo::init();
        t.commit(&[("a.txt", b"hi")], "c1");
        t.commit(&[("b.txt", b"hi")], "c2");
        t.commit(&[("c.txt", b"hi")], "c3");
        let git = GitRepo::open(t.path()).unwrap();
        let full = git
            .history_blob_metas(64, None, None, &HistoryLimit::default())
            .unwrap();
        let batched = git
            .history_blob_metas(1, None, None, &HistoryLimit::default())
            .unwrap();
        let mut full_pairs: Vec<_> = full.iter().map(|b| (b.path.clone(), b.size)).collect();
        let mut batched_pairs: Vec<_> = batched.iter().map(|b| (b.path.clone(), b.size)).collect();
        full_pairs.sort();
        batched_pairs.sort();
        assert_eq!(full_pairs, batched_pairs);
    }

    /// ⑭ 历史采集：old-branch 上提交大文件（未合并），history_blob_metas 产出该 blob。
    #[test]
    fn 历史采集_多分支对象覆盖() {
        let mut t = TestRepo::init();
        t.commit(&[("small.txt", b"hi")], "init");
        t.branch("old");
        t.checkout("old");
        t.commit(&[("big_old.bin", &vec![0u8; 200_000])], "big on old");
        let git = GitRepo::open(t.path()).unwrap();
        let blobs = git
            .history_blob_metas(64, None, None, &HistoryLimit::default())
            .unwrap();
        assert!(blobs.iter().any(|b| b.path == "big_old.bin"));
    }

    /// 分支拓扑：当前分支标记 is_current；祖先分支已合并；有新提交的分支未合并；
    /// 无远端配置时 has_upstream 均为 false。
    #[test]
    fn 分支拓扑_合并状态与当前分支标记() {
        use crate::model::slice_meta::BranchMeta;
        let mut t = TestRepo::init();
        t.commit(&[("a.txt", b"hi")], "c1");
        t.branch("feature"); // tip = c1，之后 main 前进 → 已合并
        t.commit(&[("b.txt", b"hi")], "c2 on main");
        t.branch("old");
        t.checkout("old");
        t.commit(&[("c.txt", b"hi")], "c3 on old"); // 未合并
        t.checkout("main");
        let git = GitRepo::open(t.path()).unwrap();
        let branches = git.branch_graph().unwrap();
        let by_name = |name: &str| -> BranchMeta {
            branches.iter().find(|b| b.name == name).cloned().unwrap()
        };
        assert_eq!(branches.len(), 3);
        assert!(by_name("main").is_current);
        assert!(!by_name("feature").is_current);
        assert!(by_name("feature").is_merged, "祖先分支应判定为已合并");
        assert!(
            !by_name("old").is_merged,
            "含未合并提交的分支不应判定已合并"
        );
        for b in &branches {
            assert!(!b.has_upstream, "夹具无远端配置，均无远端追踪");
            assert_eq!(b.tip_commit.id.len(), 40);
        }
    }

    /// 工作区内容采集：文本文件有内容；二进制（含 NUL）与超单文件上限为 None，
    /// 但 size 元数据始终齐全。
    #[test]
    fn 工作区内容采集_文本有内容_二进制与超限为None() {
        use crate::model::slice_meta::FileContent;
        let mut t = TestRepo::init();
        t.commit(&[("text.txt", b"hello")], "init");
        let mut bin = vec![0u8; 32];
        bin[0] = b'O';
        bin[1] = 0;
        t.commit(&[("blob.bin", &bin)], "add binary");
        t.commit(&[("big.txt", &[b'x'; 64])], "add big");
        let git = GitRepo::open(t.path()).unwrap();
        let mut skipped = Vec::new();
        let files = git
            .workdir_file_contents_with_skips(32, 1_048_576, &mut skipped)
            .unwrap();
        let by_path =
            |name: &str| -> FileContent { files.iter().find(|f| f.path == name).cloned().unwrap() };
        assert_eq!(by_path("text.txt").content.as_deref(), Some("hello"));
        assert_eq!(by_path("blob.bin").content, None, "二进制文件不读取内容");
        assert_eq!(by_path("blob.bin").size, 32, "二进制文件 size 仍记录");
        assert_eq!(by_path("big.txt").content, None, "超单文件上限不读取内容");
        assert_eq!(by_path("big.txt").size, 64, "超限文件 size 仍记录");
        // 跳过必须带原因，杜绝「未扫描」静默
        let reason = |name: &str| skipped.iter().find(|s| s.path == name).map(|s| s.reason);
        assert_eq!(reason("blob.bin"), Some(ContentSkipReason::Binary));
        assert_eq!(reason("big.txt"), Some(ContentSkipReason::Oversized));
    }

    /// 工作区内容采集：全仓总预算耗尽后后续文件 content 为 None（预算保护）。
    #[test]
    fn 工作区内容采集_总预算耗尽后不再读取() {
        let mut t = TestRepo::init();
        t.commit(&[("a.txt", &[b'a'; 16])], "c1");
        t.commit(&[("b.txt", &[b'b'; 16])], "c2");
        let git = GitRepo::open(t.path()).unwrap();
        let mut skipped = Vec::new();
        let files = git
            .workdir_file_contents_with_skips(1024, 16, &mut skipped)
            .unwrap();
        let read = files.iter().filter(|f| f.content.is_some()).count();
        assert!(read <= 2, "预算内最多读满即止");
        let total_read: usize = files
            .iter()
            .filter_map(|f| f.content.as_ref().map(|c| c.len()))
            .sum();
        assert!(total_read <= 16, "累计读取不得超过总预算");
        assert!(
            skipped
                .iter()
                .any(|s| s.reason == ContentSkipReason::BudgetExhausted),
            "预算耗尽必须产出带原因的跳过记录"
        );
    }

    /// 工作区内容预筛（忽略规则）先于读取与预算扣除：被忽略文件不占预算、
    /// 不进 skipped，后续文件仍能拿到内容。
    #[test]
    fn 工作区内容采集_预筛路径不占预算() {
        let mut t = TestRepo::init();
        t.commit(
            &[("ignored/big.txt", &[b'x'; 64]), ("keep.txt", b"ok")],
            "init",
        );
        let git = GitRepo::open(t.path()).unwrap();
        let mut skipped = Vec::new();
        let files = git
            .workdir_file_contents_with_skips_filtered(1024, 2, &mut skipped, |p| {
                !p.starts_with("ignored/")
            })
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "keep.txt");
        assert_eq!(files[0].content.as_deref(), Some("ok"));
        assert!(skipped.is_empty(), "被忽略路径不应进入跳过统计");
    }

    /// 依赖内容采集的预筛同样先于读取与预算：被忽略的锁定文件不占预算。
    #[test]
    fn 依赖内容采集_预筛路径不占预算() {
        let mut t = TestRepo::init();
        let lock = vec![b'x'; 64];
        t.commit(
            &[("Cargo.lock", &lock), ("package.json", b"{\"name\":\"x\"}")],
            "init",
        );
        let git = GitRepo::open(t.path()).unwrap();
        let mut skipped = Vec::new();
        let files = git
            .dependency_file_contents_with_skips_filtered(1024, 16, &mut skipped, |p| {
                !p.starts_with("Cargo.")
            })
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "package.json");
        assert_eq!(files[0].content.as_deref(), Some("{\"name\":\"x\"}"));
        assert!(skipped.is_empty());
    }

    /// 历史内容采集的预筛同样先于读取与预算：被忽略的历史大文件不占预算。
    #[test]
    fn 历史内容采集_预筛路径不占预算() {
        let mut t = TestRepo::init();
        t.commit(
            &[("ignored/big.txt", &[b'x'; 64]), ("keep.txt", b"ok")],
            "init",
        );
        let git = GitRepo::open(t.path()).unwrap();
        let mut skipped = Vec::new();
        let files = git
            .history_file_contents_with_skips_filtered(
                64,
                1024,
                2,
                None,
                None,
                &HistoryLimit::default(),
                &mut skipped,
                |p| !p.starts_with("ignored/"),
            )
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "keep.txt");
        assert_eq!(files[0].content.as_deref(), Some("ok"));
        assert!(skipped.is_empty());
    }

    /// 依赖文件采集：识别生态与角色；git 跟踪状态与工作区存在性分开标记；
    /// 覆盖「已跟踪但工作区缺失」的锁定文件。
    #[test]
    fn 依赖文件采集_生态角色与跟踪状态() {
        use crate::model::slice_meta::{DepFileKind, Ecosystem};
        let mut t = TestRepo::init();
        t.commit(
            &[
                ("Cargo.toml", b"[package]\nname=\"x\"\n"),
                ("Cargo.lock", b"# lock\n"),
            ],
            "init",
        );
        std::fs::write(t.path().join("package.json"), b"{}").unwrap(); // 未跟踪
        let git = GitRepo::open(t.path()).unwrap();
        let deps = git.dependency_files().unwrap();
        let by_path = |name: &str| deps.iter().find(|d| d.path == name).cloned().unwrap();
        let lock = by_path("Cargo.lock");
        assert_eq!(lock.ecosystem, Ecosystem::Rust);
        assert_eq!(lock.kind, DepFileKind::Lock);
        assert!(lock.tracked && lock.in_workdir);
        let pkg = by_path("package.json");
        assert_eq!(pkg.ecosystem, Ecosystem::JavaScript);
        assert!(!pkg.tracked, "未加入 index 的文件 tracked 为 false");
        assert!(pkg.in_workdir);

        // 已跟踪但工作区缺失的锁定文件（未 staged 的物理删除）仍被采集。
        std::fs::remove_file(t.path().join("Cargo.lock")).unwrap();
        let git = GitRepo::open(t.path()).unwrap();
        let deps = git.dependency_files().unwrap();
        let lock = deps.iter().find(|d| d.path == "Cargo.lock").unwrap();
        assert!(lock.tracked, "仍在 index 中，tracked 应为 true");
        assert!(!lock.in_workdir, "工作区已删除，in_workdir 应为 false");
    }

    /// 三提交夹具：时间戳 1_700_000_000 / +60 / +120，依次引入 a/b/c.txt。
    fn three_commits() -> TestRepo {
        let mut t = TestRepo::init();
        t.commit(&[("a.txt", b"a")], "c1");
        t.commit(&[("b.txt", b"b")], "c2");
        t.commit(&[("c.txt", b"c")], "c3");
        t
    }

    /// 历史限流（命中）：`max_commits=1` 只保留最新提交；a.txt / b.txt 在窗口
    /// 边界提交的父树中已存在，不得把「首次引入」记在 c3 上——只剩 c.txt。
    #[test]
    fn 历史限流_提交数上限只保留最新提交() {
        let t = three_commits();
        let git = GitRepo::open(t.path()).unwrap();
        let limit = HistoryLimit {
            max_commits: Some(1),
            since: None,
        };
        let blobs = git.history_blob_metas(64, None, None, &limit).unwrap();
        assert_eq!(blobs.len(), 1, "仅 c.txt 是窗口内真正引入的 blob");
        assert_eq!(blobs[0].path, "c.txt");
        assert_eq!(blobs[0].first_commit.summary, "c3");
    }

    /// 历史限流（不命中）：默认限制（全量）下 a.txt 的首次引入仍是 c1。
    #[test]
    fn 历史限流_默认不限制时首次引入仍为最早提交() {
        let t = three_commits();
        let git = GitRepo::open(t.path()).unwrap();
        let blobs = git
            .history_blob_metas(64, None, None, &HistoryLimit::default())
            .unwrap();
        let a = blobs.iter().find(|b| b.path == "a.txt").unwrap();
        assert_eq!(a.first_commit.summary, "c1");
    }

    /// 历史限流（边界阈值）：时间窗下界含边界提交本身；窗口外已存在的 blob
    /// 不回退记到边界提交上。
    #[test]
    fn 历史限流_时间窗按提交时间截断() {
        let t = three_commits();
        let git = GitRepo::open(t.path()).unwrap();
        let paths_at = |since: i64| -> Vec<String> {
            let limit = HistoryLimit {
                max_commits: None,
                since: Some(since),
            };
            let mut v: Vec<String> = git
                .history_blob_metas(64, None, None, &limit)
                .unwrap()
                .into_iter()
                .map(|b| b.path)
                .collect();
            v.sort();
            v
        };
        assert_eq!(
            paths_at(1_700_000_000),
            vec!["a.txt", "b.txt", "c.txt"],
            "窗口覆盖全部提交"
        );
        assert_eq!(
            paths_at(1_700_000_000 + 60),
            vec!["b.txt", "c.txt"],
            "窗口自 c2 起：a.txt 已存在于父树，排除"
        );
        assert_eq!(paths_at(1_700_000_000 + 120), vec!["c.txt"], "窗口只含 c3");
        assert!(
            paths_at(1_700_000_000 + 180).is_empty(),
            "窗口越界则无提交保留"
        );
    }

    /// 限流不得制造假阳性：窗口边界提交不会因「整棵树都算它引入」而被判为超大提交。
    #[test]
    fn 历史限流_边界提交不继承父树已有blob() {
        let t = three_commits();
        let git = GitRepo::open(t.path()).unwrap();
        let limit = HistoryLimit {
            max_commits: Some(2),
            since: None,
        };
        let blobs = git.history_blob_metas(64, None, None, &limit).unwrap();
        let mut paths: Vec<String> = blobs.iter().map(|b| b.path.clone()).collect();
        paths.sort();
        assert_eq!(paths, vec!["b.txt", "c.txt"], "a.txt 属窗口外，不应计入");
        let by_path = |name: &str| -> String {
            blobs
                .iter()
                .find(|b| b.path == name)
                .map(|b| b.first_commit.summary.clone())
                .unwrap_or_default()
        };
        assert_eq!(by_path("b.txt"), "c2", "b.txt 由 c2 引入");
        assert_eq!(by_path("c.txt"), "c3", "c.txt 由 c3 引入");
    }

    /// `is_limited`：任一限制非零即为受限，默认（全 None）为不限。
    #[test]
    fn 历史限制_是否受限判定() {
        assert!(!HistoryLimit::default().is_limited());
        assert!(HistoryLimit {
            max_commits: Some(1),
            since: None
        }
        .is_limited());
        assert!(HistoryLimit {
            max_commits: None,
            since: Some(0)
        }
        .is_limited());
    }

    /// 历史内容采集：去重保留首次引入提交；二进制 blob 内容为 None；
    /// 总预算耗尽后仅采元数据。
    #[test]
    fn 历史内容采集_去重与预算与二进制() {
        let mut t = TestRepo::init();
        t.commit(
            &[("a.txt", b"<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> feat\n")],
            "conflict",
        );
        t.commit(&[("a.txt", b"fixed\n")], "fix");
        t.commit(&[("blob.bin", &[0u8, 1, 0, 2])], "add binary");
        let git = GitRepo::open(t.path()).unwrap();

        let files = git
            .history_file_contents(
                64,
                1_048_576,
                64 * 1_048_576,
                None,
                None,
                &HistoryLimit::default(),
            )
            .unwrap();
        let conflicted = files
            .iter()
            .find(|f| f.path == "a.txt" && f.content.as_deref().unwrap_or("").contains("<<<<<<<"))
            .expect("冲突 blob 应在历史内容中");
        assert_eq!(conflicted.first_commit.summary, "conflict");
        let fixed = files
            .iter()
            .find(|f| f.path == "a.txt" && f.content.as_deref() == Some("fixed\n"))
            .expect("修复版 blob 应在历史内容中");
        assert_eq!(fixed.first_commit.summary, "fix");
        let bin = files.iter().find(|f| f.path == "blob.bin").unwrap();
        assert_eq!(bin.content, None, "二进制 blob 内容应为 None");

        // 总预算为 0：全部仅元数据（content = None），条目不丢。
        let files = git
            .history_file_contents(64, 1_048_576, 0, None, None, &HistoryLimit::default())
            .unwrap();
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|f| f.content.is_none()));
    }

    /// 历史内容采集限流：窗口外提交引入的 blob（父树已存在）不产出条目。
    #[test]
    fn 历史内容采集_限流窗口外不产出() {
        let mut t = TestRepo::init();
        t.commit(
            &[("a.txt", b"<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> feat\n")],
            "conflict",
        );
        t.commit(&[("a.txt", b"fixed\n")], "fix");
        let git = GitRepo::open(t.path()).unwrap();
        let limit = HistoryLimit {
            max_commits: Some(1),
            since: None,
        };
        let files = git
            .history_file_contents(64, 1_048_576, 64 * 1_048_576, None, None, &limit)
            .unwrap();
        assert!(
            files
                .iter()
                .all(|f| !f.content.as_deref().unwrap_or("").contains("<<<<<<<")),
            "冲突 blob 属窗口外（父树已存在），不应产出: {:?}",
            files
                .iter()
                .map(|f| (&f.path, &f.content))
                .collect::<Vec<_>>()
        );
        assert!(
            files
                .iter()
                .any(|f| f.path == "a.txt" && f.content.as_deref() == Some("fixed\n")),
            "窗口内引入的修复版 blob 仍在"
        );
    }

    /// 规模档位边界：`MEDIUM/LARGE/HUGE` 为闭区间下界，其前一值为上一档。
    #[test]
    fn 规模档位_阈值边界() {
        assert_eq!(scale_level_of(0), ScaleLevel::Small);
        assert_eq!(scale_level_of(1_999), ScaleLevel::Small);
        assert_eq!(scale_level_of(2_000), ScaleLevel::Medium);
        assert_eq!(scale_level_of(19_999), ScaleLevel::Medium);
        assert_eq!(scale_level_of(20_000), ScaleLevel::Large);
        assert_eq!(scale_level_of(99_999), ScaleLevel::Large);
        assert_eq!(scale_level_of(100_000), ScaleLevel::Huge);
    }

    /// 建议限制：小/中型不限制；大型限制提交数；超大型追加一年时间窗。
    #[test]
    fn 规模建议_按档位给出限制() {
        assert_eq!(suggested_limits(ScaleLevel::Small), (None, None));
        assert_eq!(suggested_limits(ScaleLevel::Medium), (None, None));
        assert_eq!(suggested_limits(ScaleLevel::Large), (Some(20_000), None));
        assert_eq!(suggested_limits(ScaleLevel::Huge), (Some(5_000), Some(365)));
    }

    /// 规模预估：小型仓库提交数/文件数为精确值，采样外推对象数，不给出限制建议。
    #[test]
    fn 规模预估_小型仓库为精确值且无建议限制() {
        let t = three_commits();
        let git = GitRepo::open(t.path()).unwrap();
        let est = git.scale_estimate().unwrap();
        assert_eq!(est.commit_count, 3);
        assert_eq!(est.file_count, 3);
        assert_eq!(est.total_bytes, 3);
        assert_eq!(est.level, ScaleLevel::Small);
        assert!(est.suggested_max_commits.is_none());
        assert!(est.suggested_since_days.is_none());
        assert!(est.avg_objects_per_commit >= 1.0, "采样到树对象");
        assert!(est.estimated_objects >= 3, "外推对象数不少于文件数");
        assert!(est.estimated_seconds >= 1, "耗时至少 1 秒");
    }
}
