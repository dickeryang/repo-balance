//! 最小 WASM 检查器插件示例（ABI v1，零宿主导入）。
//!
//! 能力：读取工作区文件内容切片，统计 `TODO` / `FIXME` 标记并输出一条
//! Warning 结论（含最多 6 个文件样本）。整个插件 `#![no_std]`、无外部依赖，
//! 只使用线性内存与 core——这既是 ABI 沙箱约束的示范，也避免把序列化 / 正则
//! 依赖带进沙箱。
//!
//! 构建与校验：
//! ```bash
//! rustup target add wasm32-unknown-unknown
//! bash scripts/build-example-plugin.sh
//! ```
//!
//! 说明：本示例刻意采用最朴素的手写扫描（不引入 serde / alloc），演示
//! 「零宿主导入 + 自有内存 + JSON 进出」的最小实现；生产插件可复用成熟
//! 解析器，但仍需自行遵守 ABI 的输出长度 / 控制字符 / 掩码约束。

#![no_std]

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering};

/// 线性内存中的输入区（宿主通过 `rb_alloc` 写入本次输入 JSON）。
/// 8 MiB 足够覆盖默认文件内容读取预算；超出时直接陷阱失败（不污染内存）。
const HEAP_SIZE: usize = 8 * 1024 * 1024;
/// 输出区上限：单条结论 + 最多 6 个路径样本远小于此值。
const OUT_CAP: usize = 8192;
/// 结论中最多展示的文件样本数。
const MAX_SAMPLES: usize = 6;
/// 单个路径样本的最大字节数（超出则省略，避免截断 JSON 转义 / UTF-8）。
const MAX_PATH_BYTES: usize = 96;

static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];
static HEAP_OFFSET: AtomicUsize = AtomicUsize::new(0);
static mut OUT: [u8; OUT_CAP] = [0; OUT_CAP];

/// 元数据 JSON：声明 ABI v1、结构维度与工作区文件内容切片。
const META: &[u8] = r#"{"abi":1,"id":"todo-scan","name":"遗留标记扫描","version":"0.1.0","description":"统计工作区文件内容中的 TODO / FIXME 标记","category":"structure","categories":["structure"],"plan":[{"file_contents":{"pattern":"all"}}]}"#.as_bytes();

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    trap()
}

/// 以 wasm `unreachable` 终止本次调用：宿主将其记为运行期失败（产出 Info 结论），
/// 不会带着半截状态继续。
fn trap() -> ! {
    #[cfg(target_arch = "wasm32")]
    core::arch::wasm32::unreachable();
    #[cfg(not(target_arch = "wasm32"))]
    loop {}
}

/// 打包返回值：高 32 位指针、低 32 位长度（均为无符号语义）。
fn pack(ptr: *const u8, len: usize) -> i64 {
    (((ptr as usize as u32) as i64) << 32) | ((len as u32) as i64)
}

/// 在 `HEAP` 中分配至少 `len` 字节，返回起始指针（ABI v1）。
///
/// 宿主每次调用都会新建实例，因此这里用只增不减的 bump 指针即可；
/// 分配失败 / 长度非法直接陷阱，不返回 0 指针对齐到模块数据区。
#[no_mangle]
pub extern "C" fn rb_alloc(len: i32) -> i32 {
    if len < 0 {
        trap();
    }
    let len = len as usize;
    let offset = HEAP_OFFSET.load(Ordering::Relaxed);
    let Some(end) = offset.checked_add(len) else {
        trap();
    };
    if end > HEAP_SIZE {
        trap();
    }
    HEAP_OFFSET.store(end, Ordering::Relaxed);
    let base = core::ptr::addr_of_mut!(HEAP) as *mut u8;
    // SAFETY: `end <= HEAP_SIZE`，返回的区间完全落在 HEAP 的线性内存内。
    unsafe { base.add(offset) as i32 }
}

/// 返回元数据 JSON（ABI v1）。
#[no_mangle]
pub extern "C" fn rb_meta() -> i64 {
    pack(META.as_ptr(), META.len())
}

/// 检查入口：解析输入中的工作区文件内容，返回 Finding JSON 数组（ABI v1）。
#[no_mangle]
pub extern "C" fn rb_check(ptr: i32, len: i32) -> i64 {
    if ptr < 0 || len <= 0 {
        return empty_output();
    }
    let len = len as usize;
    // SAFETY: 宿主保证 `ptr..ptr+len` 是本次 rb_alloc 分配并写入的有效区间。
    let input = unsafe { core::slice::from_raw_parts(ptr as usize as *const u8, len) };
    let result = scan_input(input);

    let out = core::ptr::addr_of_mut!(OUT) as *mut u8;
    let mut writer = Writer::new(out);
    if result.total == 0 {
        writer.push(b"[]");
    } else {
        writer.push(
            b"[{\"id\":\"todo-fixme-markers\",\"severity\":\"warning\",\"category\":\"structure\",\"title\":\"",
        );
        writer.push("发现 ".as_bytes());
        writer.push_usize(result.total);
        writer.push(" 处遗留 TODO/FIXME 标记".as_bytes());
        writer.push(b"\",\"evidence\":\"");
        for idx in 0..result.shown {
            if idx > 0 {
                writer.push(b", ");
            }
            let path = result.paths[idx];
            if path.len() <= MAX_PATH_BYTES && !path.contains(&b'\\') {
                writer.push(path);
            } else {
                writer.push("(路径已省略)".as_bytes());
            }
            writer.push(b":");
            writer.push_usize(result.lines[idx]);
            writer.push("（".as_bytes());
            writer.push_usize(result.per_file[idx]);
            writer.push(" 处）".as_bytes());
        }
        if result.truncated {
            writer.push(" …（其余文件已截断）".as_bytes());
        }
        writer.push(
            "\",\"suggestion\":\"在合并前处理或登记为 issue，并清理遗留标记\"}]".as_bytes(),
        );
    }
    pack(out as *const u8, writer.len)
}

fn empty_output() -> i64 {
    let out = core::ptr::addr_of_mut!(OUT) as *mut u8;
    // SAFETY: OUT 容量足够容纳 2 字节；写入 `[]`。
    unsafe {
        *out = b'[';
        *out.add(1) = b']';
    }
    pack(out as *const u8, 2)
}

/// 固定容量字节写入器；调用方已按上限约束样本数，溢出时静默截断保留合法前缀
/// 由调用方保证不会发生（OUT_CAP 远大于最大输出）。
struct Writer {
    out: *mut u8,
    len: usize,
}

impl Writer {
    fn new(out: *mut u8) -> Self {
        Self { out, len: 0 }
    }

    fn push(&mut self, bytes: &[u8]) {
        // 保守截断：容量不足时停止追加；样本路径长度已限制，正常不会触发。
        if self.len + bytes.len() > OUT_CAP {
            return;
        }
        // SAFETY: len + bytes.len() <= OUT_CAP，out 指向 OUT 起始地址。
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.out.add(self.len), bytes.len());
        }
        self.len += bytes.len();
    }

    fn push_usize(&mut self, mut value: usize) {
        let mut buf = [0u8; 20];
        let mut pos = buf.len();
        loop {
            pos -= 1;
            buf[pos] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.push(&buf[pos..]);
    }
}

/// 扫描结果（只保存少量样本，避免在沙箱里做动态分配）。
struct ScanResult<'a> {
    total: usize,
    shown: usize,
    truncated: bool,
    paths: [&'a [u8]; MAX_SAMPLES],
    lines: [usize; MAX_SAMPLES],
    per_file: [usize; MAX_SAMPLES],
}

const EMPTY_SLICE: &[u8] = b"";

fn scan_input(input: &[u8]) -> ScanResult<'_> {
    let mut result = ScanResult {
        total: 0,
        shown: 0,
        truncated: false,
        paths: [EMPTY_SLICE; MAX_SAMPLES],
        lines: [0; MAX_SAMPLES],
        per_file: [0; MAX_SAMPLES],
    };
    let Some(array_start) = find_bytes(input, b"\"file_contents\":[", 0) else {
        return result;
    };
    let mut pos = array_start + b"\"file_contents\":[".len();
    pos = skip_ws(input, pos);
    if input.get(pos) == Some(&b']') {
        return result;
    }
    loop {
        pos = skip_ws(input, pos);
        if input.get(pos) != Some(&b'{') {
            break;
        }
        let Some(obj_end) = object_end(input, pos) else {
            break;
        };
        let obj = &input[pos..obj_end];
        if let Some((path, Some(content))) = parse_file_object(obj) {
            let (count, first_line) = scan_content(content);
            if count > 0 {
                result.total += count;
                if result.shown < MAX_SAMPLES {
                    let idx = result.shown;
                    result.paths[idx] = path;
                    result.lines[idx] = first_line;
                    result.per_file[idx] = count;
                    result.shown += 1;
                } else {
                    result.truncated = true;
                }
            }
        }
        pos = skip_ws(input, obj_end);
        match input.get(pos) {
            Some(&b',') => pos += 1,
            Some(&b']') => break,
            _ => break,
        }
    }
    result
}

/// 解析 `{"path":"…","size":n,"content":"…"}` 对象，返回路径与内容原始 JSON 字符串内层。
fn parse_file_object(obj: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let mut path: Option<&[u8]> = None;
    let mut content: Option<&[u8]> = None;
    let mut pos = 1; // 跳过 `{`
    loop {
        pos = skip_ws(obj, pos);
        while obj.get(pos) == Some(&b',') {
            pos = skip_ws(obj, pos + 1);
        }
        if pos + 1 >= obj.len() || obj.get(pos) == Some(&b'}') {
            break;
        }
        if obj.get(pos) != Some(&b'"') {
            break;
        }
        let (key, next) = parse_string(obj, pos)?;
        pos = skip_ws(obj, next);
        if obj.get(pos) != Some(&b':') {
            break;
        }
        pos = skip_ws(obj, pos + 1);
        if key == b"path" {
            let (value, next) = parse_string(obj, pos)?;
            path = Some(value);
            pos = next;
        } else if key == b"content" {
            if obj.get(pos) == Some(&b'"') {
                let (value, next) = parse_string(obj, pos)?;
                content = Some(value);
                pos = next;
            } else {
                content = None;
                pos = skip_value(obj, pos);
            }
        } else {
            pos = skip_value(obj, pos);
        }
    }
    Some((path?, content))
}

/// 解析 JSON 字符串，返回引号内原始字节与结束位置（跳过转义字符）。
fn parse_string(buf: &[u8], start: usize) -> Option<(&[u8], usize)> {
    if buf.get(start) != Some(&b'"') {
        return None;
    }
    let mut pos = start + 1;
    while pos < buf.len() {
        match buf[pos] {
            b'\\' => pos += 2,
            b'"' => return Some((&buf[start + 1..pos], pos + 1)),
            _ => pos += 1,
        }
    }
    None
}

/// 在对象内跳过任意 JSON 值（字符串 / 嵌套容器 / 数字等）。
fn skip_value(buf: &[u8], start: usize) -> usize {
    match buf.get(start) {
        Some(&b'"') => parse_string(buf, start).map_or(buf.len(), |(_, next)| next),
        Some(&b'{') | Some(&b'[') => {
            let open = buf[start];
            let close = if open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            let mut pos = start;
            while pos < buf.len() {
                match buf[pos] {
                    b'"' => {
                        pos = parse_string(buf, pos).map_or(buf.len(), |(_, next)| next);
                        continue;
                    }
                    b if b == open => depth += 1,
                    b if b == close => {
                        depth -= 1;
                        if depth == 0 {
                            return pos + 1;
                        }
                    }
                    _ => {}
                }
                pos += 1;
            }
            buf.len()
        }
        _ => {
            let mut pos = start;
            while pos < buf.len() {
                match buf[pos] {
                    b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t' => break,
                    _ => pos += 1,
                }
            }
            pos
        }
    }
}

/// 找到与 `start` 处 `{` 匹配的 `}` 之后的位置（跳过字符串内的括号）。
fn object_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut pos = start;
    while pos < buf.len() {
        match buf[pos] {
            b'"' => {
                pos = parse_string(buf, pos).map_or(buf.len(), |(_, next)| next);
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + 1);
                }
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

/// 在原始 JSON 字符串内层扫描 TODO / FIXME 标记：
/// `\n` 转义计为换行；反斜杠转义后的内容不参与匹配。
fn scan_content(raw: &[u8]) -> (usize, usize) {
    let mut count = 0usize;
    let mut first_line = 0usize;
    let mut line = 1usize;
    let mut pos = 0usize;
    while pos < raw.len() {
        match raw[pos] {
            b'\\' => {
                if raw.get(pos + 1) == Some(&b'n') {
                    line += 1;
                }
                pos += 2;
            }
            b'\n' => {
                line += 1;
                pos += 1;
            }
            _ => {
                let marker_len = if starts_with(raw, pos, b"TODO") {
                    Some(4)
                } else if starts_with(raw, pos, b"FIXME") {
                    Some(5)
                } else {
                    None
                };
                if let Some(len) = marker_len {
                    let before_ok = pos == 0 || !is_word(raw[pos - 1]);
                    let after_ok = raw.get(pos + len).map_or(true, |&b| !is_word(b));
                    if before_ok && after_ok {
                        count += 1;
                        if first_line == 0 {
                            first_line = line;
                        }
                        pos += len;
                        continue;
                    }
                }
                pos += 1;
            }
        }
    }
    (count, first_line)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn starts_with(haystack: &[u8], pos: usize, needle: &[u8]) -> bool {
    haystack
        .get(pos..pos.saturating_add(needle.len()))
        .map_or(false, |slice| slice == needle)
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

fn skip_ws(buf: &[u8], mut pos: usize) -> usize {
    while pos < buf.len() && matches!(buf[pos], b' ' | b'\n' | b'\r' | b'\t') {
        pos += 1;
    }
    pos
}
