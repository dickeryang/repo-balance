# 桌面端随包资源

发布流水线（`.github/workflows/build-desktop.yml` 的 `vuln-index` job）会在打包前
运行 `scripts/build-vuln-index.sh`，把生成的 `vuln-index.jsonl.gz` 写入本目录并随
安装包内置（只读基线，不联网、不在运行时更新）。

仓库内不提交完整的漏洞库索引（体积大且随上游 OSV 更新）；本地源码构建不含内置
基线时，桌面端会自动退回「仅结构检查」并允许用户在设置页导入 JSONL / `.jsonl.gz`。
