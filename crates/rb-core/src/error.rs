use thiserror::Error;

/// 统一错误类型。
#[derive(Debug, Error)]
pub enum RbError {
    /// git 仓库打开或读取失败（git2 细节不逃逸出 git 模块，仅保留消息）。
    #[error("git 错误: {0}")]
    Git(String),

    /// 目标路径不存在或不是有效仓库。
    #[error("无效的仓库路径: {0}")]
    InvalidRepo(String),

    /// IO 错误。
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    /// 检查器 id 重复注册（注册表唯一性校验失败，携带冲突 id）。
    #[error("检查器 id 重复注册: {id}")]
    DuplicateChecker { id: String },

    /// 非法的数据切片请求（如 FileContents 空模式）。
    #[error("非法的数据切片请求: {0}")]
    InvalidSlice(String),

    /// 离线漏洞库索引解析失败（携带行号等定位信息）。
    #[error("漏洞库错误: {0}")]
    VulnDb(String),

    /// 自定义规则非法（JSON 结构错误 / 字段缺失 / 正则无法编译 / id 重复）。
    #[error("自定义规则错误: {0}")]
    InvalidRule(String),

    /// WASM 检查器插件非法或执行失败（元数据 / ABI / 沙箱限制 / 输出格式）。
    #[error("插件错误: {0}")]
    Plugin(String),

    /// Report as Code 基线读取 / 校验 / 写入失败。
    #[error("基线错误: {0}")]
    Baseline(String),

    /// 用户取消了扫描（远程克隆等扫描前阶段被中止）。
    #[error("扫描已取消")]
    Cancelled,
}
