#!/usr/bin/env bash
# 构建并校验最小 Rust 示例插件（examples/plugins/todo-scan）。
#
# 用法：
#   bash scripts/build-example-plugin.sh [输出 .wasm 路径]
# 产物默认写入 target/example-plugins/todo-scan.wasm，并用 `rb plugin` 做
# 只读 ABI 校验（WASM 结构 / 零 import / 元数据 / 版本）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET="wasm32-unknown-unknown"
OUT="${1:-target/example-plugins/todo-scan.wasm}"
BUILD_DIR="target/example-plugin-build"

if ! command -v cargo >/dev/null 2>&1; then
  echo "错误: 未找到 cargo，请先安装 Rust 工具链" >&2
  exit 1
fi

if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
  echo "错误: 未安装目标 ${TARGET}；请先运行: rustup target add $TARGET" >&2
  exit 1
fi

cargo build \
  --release \
  --target "$TARGET" \
  --target-dir "$BUILD_DIR" \
  --manifest-path examples/plugins/todo-scan/Cargo.toml

mkdir -p "$(dirname "$OUT")"
cp "$BUILD_DIR/$TARGET/release/todo_scan.wasm" "$OUT"
echo "已构建示例插件: $OUT"

cargo run --quiet -p rb-core --bin rb -- plugin "$OUT"
