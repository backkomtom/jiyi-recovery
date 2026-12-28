# 辑佚数据恢复 · Linux 构建与发布

本文对应 `0.2.0`。所有命令从仓库根目录执行，使用 POSIX shell。开发调试可用 Linux 或 macOS，安装包和便携包面向 64 位 Linux。下文介绍本机编译、五个目标的交叉编译和打包发布。

## 目标系统与 ABI

在目标机执行以下命令。安装 DEB 时按 `dpkg` 的结果选包，运行便携版时由启动脚本选择程序。

```sh
uname -m
dpkg --print-architecture
getconf GNU_LIBC_VERSION
```

| CPU 与 ABI | DEB 架构 | Rust 目标 | 发布构建的 glibc 下限 | 便携包内的目录 |
| --- | --- | --- | --- | --- |
| x86_64 | `amd64` | `x86_64-unknown-linux-gnu` | 2.28 | `engines/x86_64` |
| ARM64 小端 | `arm64` | `aarch64-unknown-linux-gnu` | 2.28 | `engines/aarch64` |
| LoongArch64 LP64D，OBJABI v1 | `loong64` | `loongarch64-unknown-linux-gnu` | 2.36 | `engines/loongarch64` |
| MIPS64r2 小端，N64 | `mips64el` | `mips64el-unknown-linux-gnuabi64` | 2.28 | `engines/mips64el` |
| MIPS64r2 大端，N64 | `mips64` | `mips64-unknown-linux-gnuabi64` | 2.28 | `engines/mips64` |

LoongArch64 需要上游 ABI v1 的系统库和 `/lib64/ld-linux-loongarch-lp64d.so.1` 加载器。部分系统使用 `loongarch64` 作为 dpkg 架构名，在确认用户空间 ABI 相符后可用 `--arch loongarch64` 单独生成同名安装包。旧 ABI 用户空间需要匹配的工具链及系统库。可以用 `readelf -h /bin/sh` 查看 ELF 标志，当前目标应为 `0x43`。

MIPS 的两种字节序都可能报告 `uname -m` 为 `mips64`。通过 `readelf -h /bin/sh` 检查 `Class` 和 `Data`，应分别为 ELF64 和对应字节序。两种包都使用 N64 和 `/lib64/ld.so.1`。N32 用户空间和 MIPS Release 6 需要另行适配。

### 桌面运行环境

- 桌面程序通过 egui / eframe 绘制，运行时加载 X11 或 Wayland、xkbcommon、EGL / OpenGL。字体与图标内嵌。软件渲染可使用 Mesa llvmpipe。完整的包依赖见 [Debian control](../packaging/debian/control)。
- 安装版和 Live 模式的 Linux 图形入口都要求可写的 tmpfs 或 ramfs。启动时依次检查 `/run/user/<uid>`、`/dev/shm` 和 `/tmp`。工作区接收 XDG 配置、缓存、数据和状态目录以及 `TMPDIR`、`TMP`、`TEMP`，并关闭 Mesa 和 NVIDIA 的着色器磁盘缓存。正常退出后清理工作区。[运行时实现](../crates/jiyi-app/src/runtime.rs)
- 用普通桌面账户启动。安装版通过 `pkexec` 和桌面 PolicyKit 代理调用只读助手。便携版通过系统 GIO 与 UDisks2 获取受限块设备的只读句柄，受限镜像可使用安装版助手打开。SMART 查询需要 `smartmontools`。
- 桌面启动器优先尝试 EGL，失败时尝试软件渲染，X11 会话还可回退到 GLX。调试时可分别使用 `JIYI_BACKEND=x11 jiyi-recovery`、`JIYI_BACKEND=wayland jiyi-recovery` 或 `LIBGL_ALWAYS_SOFTWARE=1 jiyi-recovery`。可用 `JIYI_GL_API=glx jiyi-recovery` 调整 X11 接口优先级。用 `JIYI_REDUCE_MOTION=1 jiyi-recovery` 可手动关闭动效。

## 本机构建与测试

项目地址固定为 [backkomtom/jiyi-recovery](https://github.com/backkomtom/jiyi-recovery)。用户协议和隐私政策参与本机同意记录的摘要计算，编译与打包须使用同一份正文。发布包随附 [LICENSE](../LICENSE)、[NOTICE](../NOTICE) 和第三方许可材料。

升级依赖或改变构建特性后运行 `cargo xtask notices`。它按五个 Linux 目标的普通依赖和构建依赖生成 [许可汇总](../assets/legal/third-party-full.txt)，并合并相同的许可原文。将汇总和 Cargo.lock 一同提交。DEB 内的文件在 `/usr/share/doc/jiyi-recovery/`，Live 包内的文件在 `jiyi-live/`。

安装 rustup 和主机链接工具。Linux 上可用 `build-essential`，macOS 可用 Xcode Command Line Tools。示例使用 Rust 1.97.1 和仓库内的 `Cargo.lock`。保留 `.cargo/config.toml` 的打包命令别名和 `vendor/glutin-winit` 中的图形后端补丁。

```sh
rustup toolchain install 1.97.1 --profile minimal
export RUSTUP_TOOLCHAIN=1.97.1
cargo build --locked --release -p jiyi-ui -p jiyi-cli -p jiyi-device
target/release/jiyi-recovery --version
target/release/jiyi-recover --version
```

`jiyi-recovery` 是桌面入口，`jiyi-recover` 是 CLI，二者都内嵌恢复引擎。`jiyi-device` 在 Linux 提供受限设备和镜像的只读授权。可选调试程序用 `cargo build --locked --release -p jiyi-engine` 构建。

界面集成测试从 `target/debug/jiyi-recover` 启动工作进程。先在默认位置构建调试版 CLI，再串行运行测试，避免多个用例同时修改进程环境或扫描状态。

```sh
cargo build --locked --target-dir target -p jiyi-cli
JIYI_TEST_RENDERER=cpu cargo test --workspace --locked -- --test-threads=1
```

单独刷新离屏截图可执行 `cargo test --locked -p jiyi-ui --test snapshots -- --test-threads=1 --nocapture`，输出位于 `target/snapshots/`。测试默认使用 CPU 渲染，有图形适配器时可设置 `JIYI_TEST_RENDERER=wgpu`。在目标 Linux 桌面上另外检查窗口启动、缩放、输入法、授权和镜像扫描。

在使用 dpkg 的 Linux 主机上，本机构建后可以直接打包。显式指定本机构建目录可防止复用此前的交叉编译产物。下面以 amd64 为例。

```sh
JIYI_BIN_DIR_AMD64=target/release cargo xtask all --arch amd64 --output-dir dist/native
```

本机编译使用当前系统的链接库。`xtask` 会读取 ELF 动态字符串表中的 glibc 版本，并在需要时提高 DEB 的 `libc6` 下限。要控制旧系统兼容范围，请使用下一节中带版本后缀的目标。

## 交叉编译五个 Linux 目标

将与构建主机匹配的 [Zig 0.15.2](https://ziglang.org/download/#release-0.15.2) 加入 `PATH`，并在同一终端准备 Rust 组件和 `cargo-zigbuild`。Zig 在这里负责目标平台链接。应用、恢复引擎及打包程序均由 Rust 编写。

```sh
rustup toolchain install 1.97.1 --profile minimal --component rust-src
export RUSTUP_TOOLCHAIN=1.97.1
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu loongarch64-unknown-linux-gnu
cargo install cargo-zigbuild --version 0.25.1 --locked
rustc --version
zig version
cargo zigbuild --version
```

下列参数与工作流的发布配置一致。每个目标独立构建，`.2.28` 和 `.2.36` 后缀指定 glibc 链接版本。内存紧张时可在每个 `cargo zigbuild` 命令中增加 `-j 2` 限制并行度。

```sh
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2

cargo zigbuild --locked --release --target x86_64-unknown-linux-gnu.2.28 \
  -p jiyi-cli -p jiyi-ui -p jiyi-device
cargo zigbuild --locked --release --target aarch64-unknown-linux-gnu.2.28 \
  -p jiyi-cli -p jiyi-ui -p jiyi-device
cargo zigbuild --locked --release --target loongarch64-unknown-linux-gnu.2.36 \
  -p jiyi-cli -p jiyi-ui -p jiyi-device
```

两个 MIPS64 目标需要从 `rust-src` 编译标准库。固定工具链下，针对这两次构建设置 `RUSTC_BOOTSTRAP=1` 以使用 Cargo 的实验选项 `-Zbuild-std`，并显式指定 MIPS64r2 指令集。

```sh
RUSTC_BOOTSTRAP=1 RUSTFLAGS='-C target-cpu=mips64r2' \
  cargo zigbuild --locked --release -Zbuild-std=std,panic_unwind \
  --target mips64el-unknown-linux-gnuabi64.2.28 \
  -p jiyi-cli -p jiyi-ui -p jiyi-device
RUSTC_BOOTSTRAP=1 RUSTFLAGS='-C target-cpu=mips64r2' \
  cargo zigbuild --locked --release -Zbuild-std=std,panic_unwind \
  --target mips64-unknown-linux-gnuabi64.2.28 \
  -p jiyi-cli -p jiyi-ui -p jiyi-device
```

默认输出目录采用表中的 Rust 目标名，例如 `target/loongarch64-unknown-linux-gnu/release/`。如需在所有目标上使用相同的标准库构建方式，也可对前三条命令添加 `RUSTC_BOOTSTRAP=1` 和 `-Zbuild-std=std,panic_unwind`。首次构建需要获取工作区与标准库的依赖。更新校验依赖随包的[发布公钥](../packaging/release-public.pem)。

## 生成安装包与便携包

`xtask` 在构建主机运行。从空的发布目录开始，确保清单只包含本次发布文件。`all` 子命令依次生成 DEB、便携包和 `SHA256SUMS`。默认的 `--arch all` 会包含五个目标，MIPS64 小端和大端分别生成安装包。

```sh
cargo build --locked --release -p xtask
target/release/xtask all --arch all --output-dir dist
```

| 发布文件 | 用途 |
| --- | --- |
| `jiyi-recovery_0.2.0-1_<架构>.deb` | 每种架构一份，包含桌面程序、CLI、只读助手、授权策略、桌面入口、图标、手册和许可 |
| `jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz` | 单个便携包，内含五套程序及启动脚本 |
| `SHA256SUMS` | 当前输出目录的文件摘要，供下载校验与更新签名使用 |

`packaging/deb.rs` 将 Cargo 版本 `0.2.0` 转为 DEB 版本 `0.2.0-1`。发布标签与标题均用 `v0.2.0`，末尾的 Debian 修订号只用于软件包。`dpkg` 将本版排在 `0.2.0~beta3-1` 和 `0.1.6-1` 之后。安装包使用 `X-Jiyi-Channel: 1`，支持同一通道直接升级。

发布时只上传一份五架构 Live 包。单架构构建用于本机调试和验证，可用以下命令单独生成 DEB。

```sh
cargo xtask package --arch arm64 --output-dir dist/single
cargo xtask checksums --dir dist/single
```

`xtask` 优先查找 `target/<Rust 目标>/release/`。自定义 `CARGO_TARGET_DIR` 时，构建和打包需使用相同的目录，可用 `cargo xtask` 在当前配置下运行主机工具。也可以设置 `JIYI_BIN_DIR_AMD64`、`JIYI_BIN_DIR_ARM64`、`JIYI_BIN_DIR_LOONG64`、`JIYI_BIN_DIR_MIPS64EL` 和 `JIYI_BIN_DIR_MIPS64`。每个目录都应包含同一次构建的三个程序。打包时检查 ELF64、机器类型、字节序和相关 ABI 标志。维护者可用 `JIYI_MAINTAINER` 指定 DEB 的 `Maintainer` 字段。

### 检查与试用

```sh
for deb in dist/jiyi-recovery_*.deb
do
  target/release/xtask inspect "$deb" || exit 1
done
(
  cd dist || exit 1
  sha256sum --check SHA256SUMS
)
```

macOS 可在 `dist` 中运行 `shasum -a 256 -c SHA256SUMS`。在目标机查看安装依赖并按本机架构安装。

```sh
arch=$(dpkg --print-architecture)
deb="./dist/jiyi-recovery_0.2.0-1_$arch.deb"
dpkg-deb -f "$deb" Package Version Architecture Depends
sudo apt install "$deb"
jiyi-recovery --version
jiyi-recover --version
jiyi-recover accept-license
```

阅读并同意协议后，用 `jiyi-recover --agree self-test` 检查引擎和设备枚举。`--agree` 用于单次操作。需要在安装版保存同意记录时，可显式执行 `jiyi-recover accept-license --agree`。图形入口 `jiyi-recovery` 默认仅本次同意，另选“在本机记住同意”才会保存记录。

便携版解压到允许执行程序的文件系统。`start.sh` 根据 CPU、字节序和 LoongArch 用户空间标志选择程序，自动添加 `--live`。Live 模式每次确认协议，暂停更新和设置保存。启动脚本使用 `sh`、`uname`、`dirname`、`od` 和 `tr`。在待恢复来源之外的目录运行以下命令。

```sh
tar -xzf dist/jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz
./jiyi-live/start.sh --version
./jiyi-live/start.sh --cli --version
./jiyi-live/start.sh --cli accept-license
```

阅读并同意协议后，可用 `./jiyi-live/start.sh --cli --agree self-test` 运行离线自检。直接执行 `./jiyi-live/start.sh` 启动界面。两种模式每次启动都用浅色，切换主题和关闭指引只更新内存。会话、镜像和恢复结果请选择另一块持久磁盘保存。

## GitHub Actions 与容器构建

[Linux packages 工作流](../.github/workflows/release.yml) 在向 `main` 推送、推送 `v*` 标签、提交拉取请求或手动触发时运行五个架构构建任务和一个汇总任务。每个架构任务用 `cargo metadata` 读取 `jiyi-cli` 的版本，核对桌面和命令行入口的 `--version` 输出。

- amd64 和 arm64 使用对应架构的 Linux 运行器，构建 CLI 后运行工作区测试与 CPU 离屏界面检查，并调用便携版入口检查版本和自检。
- amd64 任务还会核对格式、Clippy 和许可汇总。工作流使用固定提交版本的 Actions，跨架构验证容器按镜像摘要选取。
- loong64 和两种 MIPS64 使用交叉编译。工作流在 Debian 容器内准备 QEMU 用户态模拟器和对应系统库，检查 CLI 与桌面程序的 `--version`。该命令在图形初始化前返回，窗口和设备授权仍需在目标桌面验证。
- 各架构任务上传的 `jiyi-linux-<架构>` 仅包含对应的 DEB 和校验清单。汇总任务校验同一次运行的五个 DEB，解出各自的程序，用 `xtask portable --arch all` 打出一个通用 Live 包。解压后逐字节比对全部 15 个程序，并从通用包启动 CLI 自检。
- 发布时下载汇总产物 `jiyi-release`，检查五个 DEB、一个 `jiyi-live_*.tar.gz` 和 `SHA256SUMS`。缺任一架构或存在多个 Live 包时先修复构建，再发布。使用 Docker 单架构构建时，也应先备齐同一提交的五套程序，按上文设置 `JIYI_BIN_DIR_*` 统一打包。

本机也可用 Docker Buildx 运行[原生构建镜像](../packaging/Dockerfile)。默认构建镜像为 `rust:1.97.1-bookworm`，可通过 `--build-arg BUILDER_IMAGE=...` 指定提供 Rust 和 dpkg 的目标平台镜像。原生构建的 glibc 下限取决于镜像系统库。

```sh
docker buildx build --platform linux/amd64 -f packaging/Dockerfile \
  --output type=local,dest=dist/docker-amd64 .
```

## 签名与发布更新

项目使用 RSA 和 SHA-256 对发布清单签名。维护者应将与 `packaging/release-public.pem` 配对的私钥保存在源码和发布目录之外，设置 `JIYI_SIGNING_KEY` 指向该文件。签名前可对照公钥。以下命令返回 0 表示相符。

```sh
openssl pkey -in "$JIYI_SIGNING_KEY" -pubout | cmp - packaging/release-public.pem
```

首次发布前应在源码和发布目录之外生成独立的发布密钥，不要将开发调试所用的密钥用于正式发布。示例（RSA 4096）：

```sh
umask 077
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 \
  -out "$HOME/jiyi-release-key.pem"
openssl pkey -in "$HOME/jiyi-release-key.pem" -pubout \
  -out packaging/release-public.pem
```

私钥只保存在离线介质或受密码保护的安全位置，不要提交到仓库或放入发布包。轮换密钥、原密钥遗失或疑似泄露时，请在发布记录说明原因、受影响的版本和新公钥文件的 SHA-256 指纹，并通过独立的可信渠道提供核对方式。旧安装版使用原公钥，遇到新签名会停止更新。检查更新时若 GitHub 提供公钥附件 SHA-256，v0.1.5 起会提前提示不匹配。请在换钥公告附上[覆盖安装步骤](../README.md#更新与签名异常)。确认新公钥指纹后须验证清单签名与软件包摘要，再退出旧版覆盖安装。

安装版将公钥放到 `/usr/lib/jiyi-recovery/release-public.pem`。后续更新使用已安装版本的公钥验证签名。将汇总产物解压到空目录，校验摘要后放入对应提交的源码 ZIP 和发布公钥，再重新生成一份总清单并签名。

```sh
cargo xtask checksums --dir dist
openssl dgst -sha256 -sign "$JIYI_SIGNING_KEY" \
  -out dist/SHA256SUMS.sig dist/SHA256SUMS
openssl dgst -sha256 -verify packaging/release-public.pem \
  -signature dist/SHA256SUMS.sig dist/SHA256SUMS
```

在 GitHub 创建 `v0.2.0` Release，标题只写 `v0.2.0`，作为稳定版设为 Latest，上传五个独立 DEB、一个五架构通用 Live 包、源码包、`release-public.pem`、`SHA256SUMS` 和 `SHA256SUMS.sig`。更换附件后应重新生成并签署清单。工作流的上传目标是 Actions 构建产物，签名和发布由维护者完成。

安装版在“关于”中点击“检查更新”后，通过 GitHub Releases 查询当前项目。仓库私有时，应用的匿名查询无法取得发布信息。本项目目前公开，用户可在设置中点击“GitHub Issues”打开问题页。

稳定版使用 `vX.Y.Z`，Beta 使用 `vX.Y.Z-Beta-N` 并在 GitHub 标记为预发布，Latest 指向稳定版。默认只检查稳定版，手动勾选包含 Beta 时检查最近十个 Release。安装包名、版本和目标架构需对应。下载与安装分别由用户确认。核验签名、摘要、发布通道和包元数据后交给系统授权安装。每个 DEB 的下载上限为 32 MiB。
