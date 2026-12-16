//! git 模块：`git2` 的唯一使用点。`git2` 类型不得逃逸出本模块。

mod clone;
mod repo;

pub use clone::{clone_shallow, clone_shallow_with_cancel, DEFAULT_CLONE_DEPTH};
pub use repo::{GitRepo, HistoryLimit};
