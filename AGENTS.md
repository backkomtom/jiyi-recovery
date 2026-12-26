# 辑佚发布约定

修改构建、打包或发布流程前，先读 [构建与发布](docs/BUILDING.md) 和 [验收指南](TESTING.md)。

## Linux 发布附件

- 每版发布五个独立 DEB 和**一个五架构通用 Live 包**。通用包内含 x86_64、ARM64、LoongArch64、MIPS64 小端及大端的桌面程序、CLI 和只读助手，由 `start.sh` 自动选路。单架构 Live 包仅用于开发测试。
- 优先使用同一提交的 Linux packages 工作流汇总产物 `jiyi-release`。`jiyi-linux-*` 是中间产物。本地备齐五套程序后，在空输出目录执行 `cargo xtask all --arch all --output-dir dist`。只合并 Live 时使用 `cargo xtask portable --arch all --output-dir dist`。
- 发布前确认只有一个 `jiyi-live_*.tar.gz`，解包逐一比对五个 DEB 中的 15 个程序，核对启动器选路、自检和摘要。缺少架构时修复构建后再发布。
- 加入同一提交的源码 ZIP 和发布公钥，重新生成并签署总清单 `SHA256SUMS`，验签后上传。私钥保存在仓库和发布目录之外。
- Release 标题只写与标签相同的版本号。常规版本使用 `vX.Y.Z`，DEB 修订号只写入包版本。更新 README 下载链接与发行说明，核实 GitHub Latest 和动态版本徽章。
