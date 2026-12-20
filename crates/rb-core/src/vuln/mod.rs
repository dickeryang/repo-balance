//! 离线依赖漏洞检测：把 OSV 风格公告索引与仓库依赖清单做版本匹配。
//!
//! 设计要点：
//! - **纯计算、无 I/O**：索引由壳层（rb-app）读取后注入，清单文本由 `git` 模块采集，
//!   rb-core 自身不碰文件系统（分层纪律）；
//! - **无索引即退化**：索引为空时匹配结果为空，依赖维度回到「仅结构检查」；
//! - **保守优先**：公告缺严重程度按 Warning 处理，宁可提示也不漏报。

pub mod manifest;
pub mod version;

use std::io::Read;

use crate::error::RbError;
use crate::model::vuln::{Advisory, VulnIndex};

pub use manifest::{parse_dep_file, ParsedDep};

/// 漏洞库索引体积上限（解压后 / 明文均适用）：防止压缩炸弹或误选超大文件耗尽内存。
pub const MAX_INDEX_BYTES: usize = 512 * 1024 * 1024;

/// 索引元数据注释行前缀（由 `scripts/build-vuln-index.sh` 写入首行）。
pub const INDEX_METADATA_PREFIX: &str = "# repobalance-vuln-index";

/// 索引头部元数据（全部可选：手工构造 / 旧索引可缺省）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexMetadata {
    /// 索引版本（如 `v0.6.0` 或 `dev`）。
    pub version: Option<String>,
    /// 索引更新时间（如 `2026-12-20` 或 Unix 秒字符串）。
    pub updated: Option<String>,
    /// 裁剪保留的生态短名列表（`npm` / `pypi` / `go` / `cargo` / `maven`）。
    pub ecosystems: Vec<String>,
}

/// 解析索引头部 `# repobalance-vuln-index ...` 元数据注释。
///
/// 只扫描文件开头的连续注释 / 空行块；遇到第一条数据行即停止，
/// 避免把正文中恰好以注释前缀开头的内容误当元数据。
pub fn parse_index_metadata(jsonl: &str) -> IndexMetadata {
    let mut meta = IndexMetadata::default();
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('#') {
            break;
        }
        let Some(rest) = line.strip_prefix(INDEX_METADATA_PREFIX) else {
            continue;
        };
        if !rest.chars().next().is_none_or(|c| c.is_whitespace()) {
            continue;
        }
        for token in rest.split_whitespace() {
            if let Some(value) = token.strip_prefix("version=") {
                if !value.is_empty() {
                    meta.version = Some(value.to_owned());
                }
            } else if let Some(value) = token.strip_prefix("updated=") {
                if !value.is_empty() && value != "unknown" {
                    meta.updated = Some(value.to_owned());
                }
            } else if let Some(value) = token.strip_prefix("ecosystems=") {
                meta.ecosystems = value
                    .split(',')
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
        }
    }
    meta
}

/// 把索引文件字节解码为 UTF-8 JSONL 文本：自动识别 gzip（magic `1f 8b`）并解压。
///
/// 仅做内存内解码，不触碰文件系统 / 网络；解压后与明文均受
/// [`MAX_INDEX_BYTES`] 上限约束（防压缩炸弹）。
pub fn decode_index_bytes(bytes: &[u8]) -> Result<String, RbError> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut limited =
            flate2::read::GzDecoder::new(bytes).take((MAX_INDEX_BYTES as u64).saturating_add(1));
        let mut out = Vec::new();
        limited
            .read_to_end(&mut out)
            .map_err(|e| RbError::VulnDb(format!("解压 gzip 索引失败: {e}")))?;
        if out.len() > MAX_INDEX_BYTES {
            return Err(RbError::VulnDb(format!(
                "解压后索引超过上限 {MAX_INDEX_BYTES} 字节"
            )));
        }
        String::from_utf8(out)
            .map_err(|_| RbError::VulnDb("漏洞库索引不是合法的 UTF-8 文本".to_owned()))
    } else {
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(RbError::VulnDb(format!(
                "漏洞库索引超过上限 {MAX_INDEX_BYTES} 字节"
            )));
        }
        String::from_utf8(bytes.to_vec())
            .map_err(|_| RbError::VulnDb("漏洞库索引不是合法的 UTF-8 文本".to_owned()))
    }
}

/// 从文件字节加载离线漏洞库索引（支持明文 JSONL 与 `.jsonl.gz`）。
pub fn load_index_bytes(bytes: &[u8]) -> Result<VulnIndex, RbError> {
    let text = decode_index_bytes(bytes)?;
    load_index(&text)
}

/// 索引文件格式：每行一个 JSON 对象（JSONL），字段见 [`Advisory`]。
///
/// 选 JSONL 而非单个 JSON 数组：可流式追加、便于转换脚本增量生成，
/// 也便于用户用文本工具检视。
pub fn load_index(jsonl: &str) -> Result<VulnIndex, RbError> {
    let mut entries = Vec::new();
    let mut bad_lines = 0usize;
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // 坏行跳过而非整库失败：一行手改坏不该废掉整个漏洞库（那样依赖维度
        // 会静默退化为「不查漏洞」，而状态页仍显示「已载入」）；全坏才报错。
        match serde_json::from_str::<Advisory>(line) {
            Ok(advisory) => entries.push(advisory),
            Err(_) => bad_lines += 1,
        }
    }
    if entries.is_empty() {
        return Err(RbError::VulnDb(if bad_lines > 0 {
            format!("漏洞库索引无有效条目（{bad_lines} 行均无法解析）")
        } else {
            "漏洞库索引为空（无有效条目）".to_owned()
        }));
    }
    Ok(VulnIndex::new(entries))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::model::vuln::VulnEcosystem;

    /// 正常加载：跳过空行与注释行。
    #[test]
    fn 加载索引_跳过空行与注释() {
        let jsonl = concat!(
            "# generated at 2026-10-14\n",
            "\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n",
            r#"{"id":"RUSTSEC-1","eco":"cargo","pkg":"serde","ranges":[{"introduced":"1.0.0","fixed":"1.0.100"}],"sev":"critical"}"#,
            "\n"
        );
        let idx = load_index(jsonl).unwrap();
        assert_eq!(idx.len(), 2);
        assert_eq!(
            idx.entries()[1].severity(),
            crate::model::finding::Severity::Critical,
            "sev 字段应被解析为 Critical"
        );
        // 缺省 sev 的公告回落 Warning
        assert_eq!(
            idx.entries()[0].severity(),
            crate::model::finding::Severity::Warning
        );
        assert!(idx.matches(VulnEcosystem::Npm, "lodash", "4.17.20").len() == 1);
        assert!(idx
            .matches(VulnEcosystem::Npm, "lodash", "4.17.21")
            .is_empty());
    }

    /// 坏行跳过而非整库失效（一行手改坏不该废掉整个漏洞库）；全部无效才报错。
    #[test]
    fn 加载索引_坏行跳过_全坏报错() {
        // 1 好行 + 1 坏行：好行保留，漏洞匹配能力不因单行损坏丢失
        let index = load_index("{\"id\":\"GHSA-1\",\"eco\":\"npm\",\"pkg\":\"a\"}\nnot-json\n")
            .expect("含坏行的库不应整体失败");
        assert!(!index.is_empty(), "好行应被保留");

        // 全部无效：报错（先验后写据此拒绝导入）
        let err = load_index("garbage\nalso-bad\n").unwrap_err();
        assert!(err.to_string().contains("2 行"), "{err}");

        // 空库：报错
        assert!(load_index("\n# 注释\n").is_err());
    }

    /// 空输入报错而非空索引：调用方（壳层）对「文件不存在」与「文件为空」
    /// 的处理都是不接入漏洞库，无需用空索引区分。
    #[test]
    fn 加载索引_空输入报错() {
        assert!(load_index("").is_err());
    }

    /// gzip 索引自动识别并解压加载；明文与压缩两种形态结果一致。
    #[test]
    fn 加载索引_支持gzip字节() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let jsonl = concat!(
            "# repobalance-vuln-index version=v0.6.0 updated=2026-12-20 ecosystems=npm,cargo\n",
            r#"{"id":"GHSA-1","eco":"npm","pkg":"lodash","ranges":[{"introduced":"0","fixed":"4.17.21"}]}"#,
            "\n"
        );
        let plain = load_index_bytes(jsonl.as_bytes()).unwrap();
        assert_eq!(plain.len(), 1);

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(jsonl.as_bytes()).unwrap();
        let gz = encoder.finish().unwrap();
        assert!(gz.starts_with(&[0x1f, 0x8b]));
        let decoded = load_index_bytes(&gz).unwrap();
        assert_eq!(decoded.len(), 1);
        assert!(
            decoded
                .matches(VulnEcosystem::Npm, "lodash", "4.17.20")
                .len()
                == 1
        );

        // 编码器输出固定 mtime 的 gzip 与运行时解压兼容（脚本侧用 mtime=0 实现确定性）。
        let mut header = gz.clone();
        header[4] = 0;
        header[5] = 0;
        header[6] = 0;
        header[7] = 0;
        assert_eq!(load_index_bytes(&header).unwrap().len(), 1);
    }

    /// 损坏 gzip / 非 UTF-8 字节返回明确的 VulnDb 错误，不 panic。
    #[test]
    fn 加载索引_损坏压缩或非UTF8报错() {
        let err = load_index_bytes(&[0x1f, 0x8b, 0x00, 0x01]).unwrap_err();
        assert!(err.to_string().contains("漏洞库"), "{err}");
        let err = load_index_bytes(&[0xff, 0xfe, 0x00]).unwrap_err();
        assert!(err.to_string().contains("UTF-8"), "{err}");
    }

    /// 元数据注释解析 version / updated / ecosystems；缺省与旧索引返回空字段。
    #[test]
    fn 解析索引元数据_版本时间与生态() {
        let head = concat!(
            "# 普通注释\n",
            "# repobalance-vuln-index version=v0.6.0 updated=2026-12-20 ecosystems=npm,cargo\n",
            r#"{"id":"A","eco":"npm","pkg":"a"}"#,
            "\n",
            "# repobalance-vuln-index version=ignored\n"
        );
        let meta = parse_index_metadata(head);
        assert_eq!(meta.version.as_deref(), Some("v0.6.0"));
        assert_eq!(meta.updated.as_deref(), Some("2026-12-20"));
        assert_eq!(meta.ecosystems, vec!["npm", "cargo"]);
        assert_eq!(parse_index_metadata(""), IndexMetadata::default());
        assert_eq!(
            parse_index_metadata("# repobalance-vuln-index updated=unknown\n"),
            IndexMetadata::default()
        );
    }
}
