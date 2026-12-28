<h1 align="center">辑佚数据恢复（Jiyi Recovery）</h1>

<p align="center">
  <strong><a href="https://github.com/backkomtom/jiyi-recovery/releases/latest">下载最新稳定版</a></strong> ·
  <a href="#下载安装">选择 DEB 安装包</a> ·
  <a href="https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz">下载五架构通用 Live 包</a> ·
  <a href="#通过-github-api-下载">下载慢？试试 GitHub API</a>
</p>

<p align="center">
  <img src="crates/jiyi-ui/assets/brand/appicon.png" alt="辑佚数据恢复 logo" width="120">
</p>

<p align="center">
  <strong>本地离线、只读扫描的 Linux 数据恢复工具：从磁盘、分区和镜像中找回丢失的文件。</strong>
</p>

<p align="center">
  <a href="#核心能力">核心能力</a> ·
  <a href="#使用方法">使用方法</a> ·
  <a href="#界面预览">界面预览</a> ·
  <a href="#常见问题">常见问题</a> ·
  <a href="docs/BUILDING.md">构建与发布</a> ·
  <a href="SECURITY.md">安全与隐私</a> ·
  <a href="CONTRIBUTING.md">参与贡献</a>
</p>

<p align="center">
  <a href="https://github.com/backkomtom/jiyi-recovery/releases/latest"><img src="https://img.shields.io/github/v/release/backkomtom/jiyi-recovery?label=%E7%89%88%E6%9C%AC&amp;color=blue&amp;sort=date" alt="最新版本"></a>
  <img src="https://img.shields.io/badge/平台-Linux%20x86__64%20%7C%20ARM64%20%7C%20LoongArch64%20%7C%20MIPS64-blue" alt="平台">
  <img src="https://img.shields.io/badge/许可-PolyForm%20Noncommercial%201.0.0-orange" alt="许可">
  <img src="https://img.shields.io/badge/实现-Rust-yellow" alt="实现语言">
</p>

> **[v0.2.0 已发布，下载稳定版](https://github.com/backkomtom/jiyi-recovery/releases/latest)**
>
> 视频找到了却打不开？这次扩大了视频碎片的查找范围，也改进了图片和文档的重组。对部分丢失索引的视频，辑佚可以尝试重建索引，尽量保留原声。清空回收站后，还可以从残留记录中查找文件原来的名字和位置。[查看更新记录](CHANGELOG.md)
>
> **如正在恢复数据，请先停止向来源磁盘写入。** 请在其他磁盘或 Live 环境使用新版。

---

## 项目简介

辑佚（Jiyi Recovery）是一款面向 64 位 Linux 桌面的本地数据恢复工具。它以**只读方式**扫描磁盘、分区、镜像和受支持的虚拟磁盘，在扫描过程中查找、筛选和预览候选文件，再把需要的文件恢复到另一块磁盘，并通过清单核对恢复结果。

恢复引擎、桌面端、命令行、设备授权助手和打包工具全部使用 Rust 实现；桌面端基于 egui / eframe，内嵌中文字体与图标。扫描、预览、恢复和校验均可离线完成。

**特点：**

* **🎯 简单直接** — 选择来源 → 扫描 → 预览勾选 → 恢复校验，桌面端和命令行共用同一套恢复引擎。
* **🔒 安全离线** — 不设账号、不接入广告或遥测，不上传磁盘内容、扫描结果或恢复文件；扫描过程只读访问来源。
* **🧰 能力全面** — 覆盖常见文件系统、虚拟磁盘、RAID/LVM、LUKS/BitLocker、WPS 历史备份、碎片重组和容错镜像。
* **🖥️ 国产系统友好** — 适配常见国产 Linux 桌面环境，不绑定特定发行版或桌面环境；提供 x86_64、ARM64、LoongArch64、MIPS64（大小端）安装包和 Live 便携包。

本项目由 [backkomtom](https://github.com/backkomtom) 维护。

### 关于“辑佚”这个名字

“辑佚”（jí yì）源自中国传统文献学中的“辑佚学”：典籍散失后，学者从存世文献的引文、残篇等材料中搜集佚文，重新拼合、考证，使失传的内容尽量恢复原貌。本工具借用这一名称，寓意从磁盘、分区和镜像的残留记录与数据片段中，尽可能找回已经丢失或删除的文件与信息。

## 使用许可

本项目**免费提供**，目前**暂不接受任何形式的赞助、捐赠或打赏**。

维护者有权授权的原创代码、界面设计、图标和文档依据 [PolyForm Noncommercial License 1.0.0](LICENSE) 提供，允许个人及该许可规定的非商业用途使用、修改和分发。**选择这一授权方式，是为了在公开源码供学习、审查和测试的同时，防止他人未经授权复制或修改后用于售卖、收费分发或其他商业用途；超出许可范围的商业使用须另行取得相应权利人书面授权**（请通过 [ibackkomtom@outlook.com](mailto:ibackkomtom@outlook.com) 联系）。本项目属于 source-available 软件，**不是 OSI 认可的开源许可证**。

第三方组件、字体和元数据遵循各自的许可，详见[软件许可与第三方声明](assets/legal/third-party.txt)与[用户协议](assets/legal/agreement.txt)。

---

<p align="center">
  <img src="docs/screenshots/08-light-home.png" alt="辑佚数据恢复浅色首页" width="900">
</p>

## 核心能力

辑佚不仅按扩展名扫描，还会解析文件系统元数据、目录记录和文件特征，尽可能找回文件名、目录结构以及已删除或丢失的文件内容。

1. **💾 多种来源**：整盘、分区、原始镜像，以及 VHD、VHDX、VDI、VMDK 虚拟磁盘。
2. **🗂️ 广泛文件系统**：ext2/3/4、NTFS、FAT12/16/32、exFAT、HFS+/HFSX、未加密 APFS、XFS v4/v5、F2FS、单设备 SINGLE/DUP 的 Btrfs（支持部分压缩区段）。
3. **⚡ 多种扫描方式**：目录快扫、ext4 空闲块深扫、全区域深扫，以及按类别、偏移范围、起始对齐定向扫描；支持“查找分区”和补找原名。
4. **⏸️ 实时结果与续作**：扫描中可查看实时结果、暂停、继续或提前停止；支持 `.jiyi` 会话断点、分批扫描和补扫。`jiyi-recover formats` 可列出可按特征查找的格式。
5. **🔍 结果筛选与预览**：可按名称、大小、恢复等级、原目录、扩展名和结构检查结果筛选；支持文本、文档、图片、音视频预览，以及缩略图、十六进制和结构信息查看。
6. **🧩 碎片重组与 WPS 备份**：支持部分文档和视频的碎片重组；可读取 WPS 本地历史备份、比较文档版本并另存。
7. **🛡️ 只读访问与容错镜像**：桌面端通过受限只读句柄访问来源，安装版通过 PolicyKit 调用只读设备助手；可制作容错镜像并保存 `rescue.map.json` 以便续作。
8. **🔐 组合来源与加密卷**：只读支持 RAID 0/1/5/6/10、线性卷、Linux MD 0.90/1.x、LVM2 linear/striped；使用本人持有的有效凭据可打开受支持的 LUKS1/2、BitLocker v2 卷。
9. **🧾 报告与校验**：恢复时生成 `report.html`、`manifest.json` 和副本；单独导出报告时还生成 `directory.html`。使用 SHA-256 和 SM3 核对副本。
10. **🖥️ 桌面端与命令行**：桌面端提供图形界面和四步新手指引；`jiyi-recover` 命令行适合脚本化或远程环境；两者都内嵌恢复引擎。
11. **🎨 自适应界面**：支持浅色/深色主题；资源不足、软件渲染或 Live 模式下自动使用静态界面，也可用 `JIYI_REDUCE_MOTION=1` 手动关闭动效。
12. **📦 Live 内存模式**：便携版和 `--live` 模式将临时工作区放入 tmpfs/ramfs，正常退出时清理，并暂停在线更新与外部链接。

## 界面预览

| 扫描进度与读取速率 | 原名、文件类型与内容预览 |
| --- | --- |
| ![扫描任务](docs/screenshots/07-task.png) | ![恢复结果](docs/screenshots/02-results.png) |
| **深色主题** | **恢复清单校验** |
| ![深色首页](docs/screenshots/01-home.png) | ![定位摘要不符或缺失的文件](docs/screenshots/03-verify.png) |
| **浅色结果筛选** | **深扫选项** |
| ![浅色结果](docs/screenshots/20-light-results.png) | ![深扫选项](docs/screenshots/21-scope-light.png) |

截图由桌面端离屏渲染，界面中的设备、速率、文件名和校验结果均为演示数据。更多界面说明见 [界面设计文档](docs/UI_DESIGN.md)。

## 下载安装

### 系统要求

正式发行包面向 Linux，macOS 仅供开发测试。

- 使用 glibc、dpkg 和 X11 或 Wayland 的 64 位 Linux 桌面；
- OpenGL、xkbcommon，可用的 EGL 或 GLX 驱动（支持 Mesa 软件渲染）；
- 可写的 tmpfs 或 ramfs（桌面缓存与临时工作区位于内存）；
- 安装版通过系统 PolicyKit 调用只读设备助手；SMART 查询需要 `smartmontools`；
- Live 便携版访问受限块设备依赖系统 GIO 和 UDisks2。

### 国产 Linux 桌面用户

辑佚适配常见国产 Linux 桌面环境，不绑定特定发行版或桌面环境；具体兼容性取决于系统 glibc 版本和桌面图形环境。

> 欢迎在 [Issues](https://github.com/backkomtom/jiyi-recovery/issues) 反馈问题（请注明系统版本和处理器架构；提交前请隐去个人与设备信息）。

**查询当前架构**，在终端运行：

```bash
uname -m
dpkg --print-architecture
getconf GNU_LIBC_VERSION
```

| 处理器架构 | 适用硬件 | 安装包（[全部发布文件](https://github.com/backkomtom/jiyi-recovery/releases)） |
| --- | --- | --- |
| `x86_64` / `amd64` | 常见 64 位 x86 处理器 | [**jiyi-recovery_0.2.0-1_amd64.deb**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-recovery_0.2.0-1_amd64.deb) |
| `aarch64` / `arm64` | 64 位 ARM 处理器 | [**jiyi-recovery_0.2.0-1_arm64.deb**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-recovery_0.2.0-1_arm64.deb) |
| `loongarch64` / `loong64` | LoongArch64 处理器（LP64D ABI v1，glibc ≥ 2.36） | [**jiyi-recovery_0.2.0-1_loong64.deb**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-recovery_0.2.0-1_loong64.deb) |
| `mips64el` | MIPS64r2 小端（N64） | [**jiyi-recovery_0.2.0-1_mips64el.deb**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-recovery_0.2.0-1_mips64el.deb) |
| `mips64` | MIPS64r2 大端（N64） | [**jiyi-recovery_0.2.0-1_mips64.deb**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-recovery_0.2.0-1_mips64.deb) |

> LoongArch64 旧 ABI、MIPS N32 和 MIPS Release 6 需要各自匹配的构建环境；使用 `loongarch64` 作为包架构名的系统还需核对加载器和 ABI。

### 通过 GitHub API 下载

浏览器下载慢或经常中断时，可用下面的命令从 `api.github.com` 获取附件，并在中断后重新运行以续传。GitHub 可能将两种方式都转到同一附件服务器，实际速度取决于网络。直接在浏览器打开 API 地址通常只会看到 JSON。

在另一块磁盘的空目录中运行，需要 `curl`、`jq` 和 `dpkg`。默认下载本机架构的 DEB，下载便携版时改用注释里的 `file` 行。命令会在当前目录保存软件包、清单、签名和发布公钥。

```bash
(
  set -eu
  api=https://api.github.com/repos/backkomtom/jiyi-recovery/releases
  file="jiyi-recovery_0.2.0-1_$(dpkg --print-architecture).deb"
  # file="jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz"
  release=$(curl -q -fsSL --proto '=https' --retry 3 "$api/tags/v0.2.0")
  for name in SHA256SUMS SHA256SUMS.sig release-public.pem "$file"; do
    id=$(printf '%s' "$release" | jq -er --arg n "$name" '.assets[] | select(.name == $n) | .id')
    curl -q -fL --proto '=https' --retry 3 -C - -H 'Accept: application/octet-stream' \
      -o "$name.part" "$api/assets/$id"
    mv -- "$name.part" "$name"
  done
)
```

下载完成后，按[校验与安装](#校验与安装)核验安装包或 Live 包。若命令未找到对应附件，请先对照上表确认架构名称。

### 校验与安装

使用浏览器下载时，请同时下载同一版本的 [SHA256SUMS](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/SHA256SUMS) 和 [SHA256SUMS.sig](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/SHA256SUMS.sig)，放到软件包所在目录。用已信任的公钥验证清单，再核对目标文件的摘要。已安装用户可使用下方的本机公钥路径。首次安装可下载[发布公钥](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/release-public.pem)（API 命令已一并下载）。用 `sha256sum release-public.pem` 计算指纹，通过可信渠道核实后，将 `key` 改为 `./release-public.pem`。

```bash
key=/usr/lib/jiyi-recovery/release-public.pem
file="jiyi-recovery_0.2.0-1_$(dpkg --print-architecture).deb"
# file="jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz"
openssl dgst -sha256 -verify "$key" -signature SHA256SUMS.sig SHA256SUMS &&
  awk -v name="$file" '$2 == name' SHA256SUMS | sha256sum --check -
```

确认显示 `Verified OK` 且所选文件的摘要校验通过后，再执行以下 DEB 安装命令。便携版请跳到 [Live 便携版](#live-便携版免安装)。

```bash
sudo apt install "./jiyi-recovery_0.2.0-1_$(dpkg --print-architecture).deb"
jiyi-recovery
```

安装后的常用命令：

```bash
sudo apt remove jiyi-recovery      # 卸载
jiyi-recover --version             # 命令行版本
jiyi-recover accept-license        # 阅读用户协议与隐私政策
```

> **安装提示**：
> * 本版 DEB 版本为 `0.2.0-1`。安装版用户可以在“关于”中检查更新，也可以在核验下载文件后保存会话、退出软件，再用上面的命令覆盖安装。
> * 如果图形安装器提示“安装包损坏”，请先核对 `ls -l` 文件大小和 `sha256sum`；确认文件完整后，使用终端 `sudo apt install ./文件名.deb` 安装。部分系统提示 `_apt` 无法访问桌面文件属于常见警告，不影响安装；
> * 若系统安全中心拦截未签名应用，请在测试机中按系统提示开启开发者模式或允许可信来源后再安装；
> * 使用普通桌面账户启动，访问受限设备时由系统弹窗单独授权；
> * 个人配置可在“设置 → 清除本地设置”中删除。

### 旧版升级受阻时

从 v0.1.3 开始，安装版在确认更新前检查系统依赖。若只有其他软件包缺少依赖，且辑佚已正常配置、未锁定、架构和依赖关系一致，确认框会显示**仅更新辑佚**。选择后，安装助手复核条件并用 `dpkg` 模拟安装，通过后再升级辑佚。其他软件的依赖问题仍需单独处理。

**从 v0.1.1 或 v0.1.2 升到本版时，旧更新器仍可能被 APT 拦截。** 请先用 `apt-get -s check` 确认只有其他软件包缺少依赖。保存会话并退出辑佚，下载本机架构的 DEB、清单与签名，按照[校验与安装](#校验与安装)完成验签和摘要校验。在同一终端执行以下命令。若检查报错，请保留输出并停止安装。

```bash
sudo dpkg --no-act --refuse-hold --refuse-downgrade --install "./$file" &&
  sudo dpkg --refuse-hold --refuse-downgrade --install "./$file" &&
  dpkg-query -W -f='${Status} ${Version}\n' jiyi-recovery
```

安装成功时应显示 `install ok installed 0.2.0-1`。重新打开辑佚即可使用新版更新器。

### Live 便携版（免安装）

下载 [**五架构通用 Live 包**](https://github.com/backkomtom/jiyi-recovery/releases/download/v0.2.0/jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz)，同一份压缩包可在 x86_64、ARM64、LoongArch64 和 MIPS64 大小端系统上使用。解压即可运行，完整说明（内存工作区、启动方式、与安装版的差异和使用限制）见 [Live 便携模式](#live-便携模式内存运行)。

```bash
tar -xzf jiyi-live_0.2.0_amd64-arm64-loong64-mips64el-mips64.tar.gz
./jiyi-live/start.sh
```

### 发布包由谁制作

GitHub Releases 里的预编译包由我（项目维护者 [backkomtom](https://github.com/backkomtom)）负责打包、核验、签名和发布。为了让五种架构使用同一份源码，我通过仓库的 [Linux packages 工作流](.github/workflows/release.yml) 从同一提交构建五个 DEB 和一个通用 Live 包，核对两种包中的程序后，再签署总清单。签名可以验证清单来源，摘要可以检查文件是否与清单一致。

如果你对预编译包的来源有顾虑，可以检出对应的版本标签，按[构建与发布指南](docs/BUILDING.md)自行编译打包。也可以把下面这段话交给自己的 AI 助手。

> 请从 `backkomtom/jiyi-recovery` 检出 `v0.2.0`，先读 [AGENTS.md](AGENTS.md)、[构建与发布](docs/BUILDING.md)和[验收指南](TESTING.md)。使用锁定依赖从源码构建，在空目录里生成适合我这台 Linux 电脑的 DEB，检查版本、架构和摘要，告诉我文件位置和验证结果。如果我要 Live 包，请按项目约定构建五个架构，合成一个通用包并核对 15 个程序。只做本地打包，跳过发布签名和上传。

### 更新与签名异常

安装版可在“关于”中检查更新。默认只查稳定版。**“手动检查时包含 Beta 测试版（仅本次运行）”默认关闭，退出后恢复默认。**勾选后点击“检查更新”，程序会从最近十个发布记录中选择适用于本机的最新稳定版或 Beta。切换选项后请重新检查。启动时自动检查仅查询稳定版，下载和安装分别确认。取消勾选不会降级已安装的 Beta。**测试版可能不稳定，建议先用镜像副本试用。**

**看到公钥不符、签名失败或摘要不符的提示，请暂停安装。** 自 v0.1.5 起，检查更新时会比对 GitHub 发布记录中可用的公钥文件 SHA-256 与本机公钥指纹。若记录缺少可用摘要，下载后仍需通过本机公钥验签。密钥轮换、遗失或疑似泄露后换钥，都可能触发提示。文件混用、损坏或篡改也可能造成验证失败。

1. 到[官方仓库发布页](https://github.com/backkomtom/jiyi-recovery/releases)查看换钥公告和受影响版本。下载同一新版的本机架构 DEB、`SHA256SUMS`、`SHA256SUMS.sig` 和 `release-public.pem` 到空目录。
2. 如有换钥，用 `sha256sum release-public.pem` 计算新公钥文件指纹，**通过独立可信渠道核实完整指纹**。无法确认时停止安装。请勿直接替换系统公钥或跳过验证。
3. 按[校验与安装](#校验与安装)操作。确认换钥后，将验签命令的 `key` 设为 `./release-public.pem`。公钥未变时继续使用本机公钥。核对清单签名和 DEB 摘要，任一失败都应停止。
4. **验证通过后，保存会话并退出辑佚，直接用上面的 apt 命令覆盖安装，无需先卸载。** 重新打开后检查版本。Live 用户将核验通过的新包解压到新目录运行。


## Live 便携模式（内存运行）

**Live 便携模式**是辑佚的免安装运行方式，适合临时排查、借用他人电脑，或从 Live 启动介质进入 Linux 桌面后恢复数据。便携包本身不是可引导的 ISO 镜像；如果待恢复数据位于系统盘，建议先用其他 Linux LiveCD/LiveUSB 启动进入桌面，再从另一块持久磁盘或内存盘运行便携包。

### 启动方式

- **便携包**：将通用包解压到允许执行程序的文件系统后运行 `./jiyi-live/start.sh`。启动脚本根据处理器和字节序自动选择 `engines/` 中的对应程序，并自动附加 `--live`。
- **安装版进入 Live 模式**：运行 `jiyi-recovery --live`；也可以使用命令行 `jiyi-recover --live --agree ...`。
- **命令行操作**：`./jiyi-live/start.sh --cli --agree self-test`；Live 模式每次操作都需传入 `--live --agree`（便携启动脚本已自动添加 `--live`）。
- 精简系统缺少 `lsblk` 时，程序会从 `/sys/block` 和 `/proc` 读取设备与挂载信息；便携版通过系统 GIO 和 UDisks2 只读访问受限块设备，安装版则通过 PolicyKit 只读助手授权。

### 内存工作区与清理

- 启动时会依次检查 `/run/user/<uid>`、`/dev/shm` 和 `/tmp`，要求至少有一个可写的 tmpfs 或 ramfs；找不到时无法启动。
- 程序把 XDG 配置、缓存、数据、状态目录以及 `TMPDIR`、`TMP`、`TEMP` 重定向到内存工作区，并关闭 Mesa 和 NVIDIA 的着色器磁盘缓存。
- 协议同意、更新设置、主题切换和指引状态等只保存在本次内存会话中，不写入用户配置目录。
- 正常退出后会清理临时工作区和内存日志；异常退出或断电时，临时目录仍可能残留在系统临时目录中，可由系统重启或手动清理。

### 与安装版的差异

| 项目 | Live 便携模式 | 安装版 |
| --- | --- | --- |
| 安装与升级 | 无需安装，不写入系统目录 | 通过 DEB 安装，可从 GitHub Releases 检查更新 |
| 用户配置 | 不保存同意记录与更新设置 | 可勾选“在本机记住同意”并保存更新设置 |
| 网络与外部链接 | 暂停在线更新、外部链接和设置写入 | 可手动检查更新并打开 GitHub Issues |
| 来源访问 | 便携包使用 GIO/UDisks2；受限设备按系统授权 | 使用 PolicyKit 只读设备助手 |
| 恢复能力 | 与安装版共用同一套恢复引擎和会话格式 | 同左 |

### 注意事项

- 系统仍可能通过交换分区、系统日志、自动挂载或持久化存储写入磁盘；请避免挂载来源磁盘，并尽可能使用无磁盘交换的 Live 环境。
- 会话、镜像、日志、报告和恢复副本需要保留时，请保存到另一块持久磁盘；恢复目标也必须选择另一块物理磁盘。
- 便携包需要放在允许执行程序的文件系统；如果解压目录挂载为 `noexec`，程序无法启动。
- 大容量扫描受可用内存限制；内存不足时请使用分批会话，或改用可用内存更多的设备。

## 使用方法

### 第一步：停止写入并选择来源

**先停止向来源磁盘写入。** 如果待恢复数据在系统盘上，建议从另一块磁盘或 Live 介质启动，并把程序、会话、镜像和恢复结果放在另一块物理磁盘上。换一个分区仍可能位于同一块磁盘。

在“磁盘恢复”选择设备，或点击“打开镜像”。遇到读错或频繁掉线时，先在“制作镜像”中创建容错镜像，并保留 `rescue.map.json`。

### 第二步：选择扫描方式

只想先找原名和目录时可用快速扫描。选择“深度扫描 · 全部区域”后，程序会先查可读目录，再逐段查找文件特征。在“深扫选项”中可以按类别勾选扩展名，设置偏移范围和起始对齐。留空时会扫描整个可用范围内的全部支持格式。分区丢失时可先选“查找分区”。

全量深扫中途停止时，保留勾选“停止后核对原名与目录”。已有候选且来源支持目录核对时，程序会按手动补找的方式查找目录记录，并显示新增候选及路径完整度。可用“直接查看结果”提前结束核对，之后在“原目录”中点击“补找原名”。定向、空闲块和分批续扫只核对已有候选。

WPS 历史备份支持按原文件名、32 位十六进制文档标识和扩展名分组。仅 17 位毫秒时间戳不同的备份可通过“查看同名版本”一起查看，另存时保留各自的备份名称。

### 第三步：筛选、预览与勾选

扫描时可打开“实时结果”，也可暂停、继续或提前停止。结果页默认显示“已删或未知”，可按名称、大小、等级、路径、扩展名筛选，再结合预览和恢复依据勾选文件。

**找不到预期的文件时：**

- 结果页可切换到“全部结果”或“现存文件”；在实时结果或原目录中勾选“包含现存文件”可显示已被文件系统确认现存的记录；
- 默认只隐藏已确认现存的记录，状态未知的候选仍会显示；
- 切换筛选会保留手动勾选，恢复前请核对底栏的已选数量；
- WPS 历史备份、命令行默认列表和报告清单 `manifest.json` 都保留完整结果；
- 点击“筛选”可像设置深扫一样跨类别选择扩展名，再限定原目录、文件大小、恢复等级和结构检查结果；底部会预览匹配数量，点击“应用”更新列表。

**检索与视频恢复**

- 查找文档时可输入 `预算 2026 xlsx`，匹配 `财务/２０２６年预算.XLSX`。关键词可以换序，需同时出现在同一条名称或路径中。搜索也会匹配曾用名。
- 深扫会核对 PDF 的修订记录。若只能还原早期版本，请核对最后几页和最近的修改。Office 文件的内容类型与主部件冲突时，可在 ZIP 类别中查找。
- 视频打不开或文件不完整时，使用不限类型、范围和对齐的全区域深扫。扫描完成或手动停止后，可在结果提示框中点击“查找碎片与视频”，也可先查看结果，稍后从“恢复工具”启动。碎片查找单独检查整个来源，保留深扫断点。结束后筛选“碎片重组”。各类视频的支持范围见[架构说明](docs/ARCHITECTURE.md#视频碎片的证据和限制)。TS 可能只找到连续片段。

**回收站原名、碎片重组与视频索引重建**

- 清空麒麟等 Linux 桌面的回收站后，可在深扫结果中搜索 `trashinfo` 或原路径关键词，预览中文路径和移入时间。ext4 上，如果同一回收站的记录和文件目录项能对应起来，程序会尝试还原原路径，保留回收站里的名称供核对。孤立记录只提供线索，文件内容需要另行查找。
- 对有可用索引的部分 AVC/HEVC 视频和传统 AVI，可跨较远距离查找乱序片段。PNG、Ogg、ZIP 和部分 Office 文件也可借助内部记录重组。基线 JPEG 在 32 MiB 窗口内向后查找续段。
- **D 级表示需要人工核对。** 同一视频头最多列出 8 种候选。点击预览查看恢复依据，待核对区间使用文件内偏移和长度，单位为字节。多个版本均可播放时，优先比对原件摘要。扫描时生成的摘要只能用来核对候选与导出结果的一致性。
- 普通恢复和碎片重组会保留找回的数据，包括其中的原音轨。部分 H.264、H.265 视频丢失索引后，如果找到了可重建的连续画面，可以在“恢复工具 → 尝试重建视频索引”中选择片段，将新的 MP4 保存到另一块磁盘。
- **重建时会尝试保留交错存放的单声道或双声道 AAC-LC 原声。** 结果窗口与清单会标明是否找回音轨。无法确认音频边界或时序时仅保存画面。缺少帧率时默认按 30 帧/秒生成无声视频，知道原帧率可用命令行 `--fps` 重试。重建后请播放核对口型、帧序和时长。

命令行示例依次执行全区域深扫、查找碎片、列出可重建的片段和另存 MP4。请为每次保存使用新会话文件名，并把最后一行的编号换成要重建的片段编号。若缺少解码参数，可用 `--reference 起点:长度` 指定同一来源中相同设备和编码设置的完整 `moov` 字节范围。可用 `--fps 25/1` 指定帧率。

```sh
jiyi-recover --agree scan disk.img --mode deep -s deep.jiyi
jiyi-recover --agree scan disk.img --resume deep.jiyi --fragments -s joined.jiyi
jiyi-recover --agree rebuild-video disk.img -s joined.jiyi
jiyi-recover --agree rebuild-video disk.img -s joined.jiyi 1 -o /media/backup
```

### 第四步：恢复并校验

点击“恢复所选文件”，在另一块磁盘上选择目标目录。恢复完成后打开“校验恢复结果”，选取恢复目录或 `manifest.json`，检查副本相对导出时的变化。文件内容是否完整仍建议用原应用逐份打开核对。

## 恢复能力与边界

| 任务 | 可用功能 |
| --- | --- |
| 来源与镜像 | 整盘、分区、原始镜像、VHD、VHDX、VDI、VMDK。普通镜像支持全量回读校验；容错镜像记录未读区间、重试与续作信息。 |
| 文件系统 | ext2/3/4、NTFS、FAT12/16/32、exFAT、HFS+/HFSX、未加密 APFS、XFS v4/v5、F2FS、单设备 SINGLE/DUP 的 Btrfs，支持部分压缩区段。 |
| 扫描与续作 | 八类恢复场景，目录快扫、ext4 空闲块深扫与全区域深扫。支持断点、分批、补扫、补找原名，以及部分文档和视频的碎片重组。`jiyi-recover formats` 列出可按特征查找的格式。 |
| 组合来源 | 只读 RAID 0/1/5/6/10、线性卷、Linux MD 0.90/1.x 和 LVM2 linear/striped。可使用本人持有的有效凭据打开受支持的 LUKS1/2、BitLocker v2 卷。LUKS 按本机速度预估 PBKDF2 耗时。一次解锁中，密钥槽和卷密钥校验共用 6 秒 PBKDF2 计算预算，单次派生上限为 2000 万次。计算开始后若系统负载变化，实际耗时可能超过预估。 |
| 文件与版本 | 文件类型树、原目录树、历史名称、正文、缩略图、十六进制与结构检查。可单独读取 WPS 本地历史备份，比较文档版本并另存。 |
| 报告与校验 | 恢复时生成 `report.html`、`manifest.json` 和副本，可另存可读取的 Office 内部流。单独导出报告时还生成 `directory.html`。用 SHA-256 和 SM3 核对副本。 |

**已知限制：**

- 文件系统受损、数据覆盖、SSD 的 TRIM、缺失区段和碎片错位都会影响恢复；特征匹配可能产生误报，**无法保证找回全部或任何特定文件**；
- 会话保存索引、扫描范围和断点，但恢复时仍需要原始来源；仅接受带辑佚 v1 标识的 `.jiyi` 会话；
- 载入会话时核对来源、断点、条数和 SHA-256 摘要；末尾截断时，桌面端会在明确确认后提取此前完整记录，并清除勾选和断点；
- 恢复清单和容错续作记录使用各自独立的 v1 标识；
- 内存预算不足时请改用较小的分批会话，或在可用内存更多的设备上打开；
- 容错镜像请连同 `rescue.map.json` 一起保管。校验值用于发现意外损坏，来源真实性需自行确认；
- 仅当映射总长、已确认进度与文件实际长度一致时，才可直接打开 `rescue.img.partial` 扫描；只复制了部分数据时，请用原来源和 `--resume-map` 续作；
- 本软件只进行本地只读恢复和导出，不执行写入修复、分区重建或解锁操作。

### 文件类型、原名和重叠候选

- `jiyi-recover formats` 列出 **240 个可按特征查找的扩展名**。`--types` 也接受 `jpeg`、`tif`、`midi`、`aif`、`htm`、`stp`、`sqlite3`、`db3`、`db`、`dot`、`xlt`、`pps`、`wpt`、`ett`、`dpt` 等别名。共享结构的格式按同类查找，例如 `db` 查 SQLite。程序优先保留目录原名，缺少原名时使用识别出的扩展名。
- **全区域深扫还可选 24 个标 `*` 的扩展名**，依靠文件系统记录确定文件范围。包括 `txt md caj csv tsv skp obj sql json css js tsx py c cpp go rs java yaml yml sh log ini conf`。只选这类文件时，查完目录即结束。混选时，例如 `--mode deep --types txt,pdf`，还会继续查找 PDF 特征。目录损坏或镜像尚未完成时，可能无法找回这类文件。空闲块深扫仅按特征查找。
- 目录预扫按文件起点对齐和全部数据区间筛选。相同数据区间合并为一条候选。预扫时停止会保留已找到的文件，续扫时重新核对目录。进入特征扫描后可从断点继续，分批续扫跳过预扫。切换范围或类型会保留会话内已有结果。
- 视频和音频新增 WMV/WMA、FLV、MPEG/MPG、188 字节 TS、192 字节 MTS、RMVB、FLAC、ADTS AAC、AMR 和无 ID3 标签的 MP3。录制流可能只找回一段，请核对时长。
- `raw` 可查找部分 DNG、CR2、CR3、NEF、ARW、RAF 和具有相机原始图像结构的 TIFF。部分文件可预览内嵌 JPEG 缩略图，请用原应用复核原图。
- WAL 按盐值和滚动校验和逐帧核对，导出到最后可确认的提交点。日志需与匹配的 SQLite 主库一起分析，程序不会把日志自动写入数据库。
- 支持部分 MDB、ACCDB、DBF、PST、OST、EML、MSG、MBOX、BZ2、RPM、DWG（R13 至 2000）、文本 DXF、STEP 和 ASCII STL。Access 连续页、邮件边界和旧版图纸等结果可能只包含部分数据。较新的 DWG 仍可通过目录记录查找。文件类型列表表示可尝试查找的范围。各格式的预览、结构检查和碎片重组能力不同。
- ext 系列、XFS、Btrfs 和 F2FS 的目录名逐段按 UTF-8、GB18030 的顺序解码。无法解码的字节以 `%XX` 显示。会话和清单在 `raw_names` 中按显示路径记录非 UTF-8 路径的十六进制原始字节。`recover` 可加 `--name-encoding auto|utf-8|gb18030|hex` 重新解释这些名称，`hex` 将非 ASCII 字节转义。旧版会话中已经丢失的名称字节需要重新扫描来源才能获取。
- 同一批次内，任意两个候选只要共用部分物理数据区，等级最高为 C。`overlap_with` 给出一个直接重叠的候选编号，`conflict_group` 把直接或间接相连的候选归组。组内可能包含多个互不重叠的片段。`--all` 会保留所有候选，单独导出时也会标出与未选候选的冲突。请对照报告和原件线索复核。`verify` 的 `verified` 计数表示副本与导出时摘要一致，`conflicts` 是清单中标记的重叠副本数。内容是否已在删除后被覆盖仍需确认。

## 命令行用法

以下示例假定 `/mnt/source/disk.img` 是已有镜像，`/mnt/backup` 是另一块已挂载的磁盘。先运行 `jiyi-recover accept-license` 阅读协议；同意后，在每个操作前加 `--agree`，仅对该次命令生效。预览和导出时将 `1` 换成列表中实际的候选 ID。

```bash
jiyi-recover --agree self-test
jiyi-recover --agree scan /mnt/source/disk.img --mode deep --types docx,pdf -s /mnt/backup/office.jiyi
jiyi-recover --agree list /mnt/source/disk.img -s /mnt/backup/office.jiyi --assess
jiyi-recover --agree preview /mnt/source/disk.img -s /mnt/backup/office.jiyi 1
jiyi-recover --agree recover /mnt/source/disk.img -s /mnt/backup/office.jiyi -o /mnt/backup --ids 1
jiyi-recover --agree verify /实际恢复目录/manifest.json
```

续扫用 `--resume first.jiyi -s second.jiyi`，每次保存请指定新文件。读取原始设备另需 `--allow-device`。深扫期间按 `Ctrl+C` 请求停止；程序会尝试完成原名补找，并在提供 `-s` 时保存会话，正常处理中断后返回 130。

安装版如需在本机记住同意，可显式执行 `jiyi-recover accept-license --agree`；协议版本与内容保持一致时，后续常规命令可省略 `--agree`。Live 模式每次操作传入 `--live --agree`，便携入口已添加 `--live`，例如 `./jiyi-live/start.sh --cli --agree self-test`。更多参数见 `jiyi-recover --help` 和 `man jiyi-recover`。

## 数据安全与隐私

* **🔒 本地离线处理** — 默认不联网、不设账号、不接入遥测或广告，不上传磁盘内容、扫描结果、恢复文件或运行日志。
* **🌐 可选网络连接** — 更新检查、下载、打开链接会访问 GitHub，网络挂载和包管理器也可能按系统配置联网；更新前验证签名、摘要、包名、版本、发布通道和架构。Live 模式暂停联网更新和外部链接。
* **🛡️ 只读访问来源** — 通过受限只读句柄访问设备和镜像，安装版通过 PolicyKit 只读助手授权；扫描过程不会向来源写入。
* **🧠 内存工作区** — Linux 桌面模式将 XDG 配置、缓存、数据和状态目录以及临时文件重定向到 tmpfs/ramfs，关闭 Mesa/NVIDIA 着色器磁盘缓存；正常退出时清理内存工作区和内存日志。
* **💾 本地保存** — 安装版主动保存的同意记录和更新设置位于 `$XDG_CONFIG_HOME/jiyi-recovery`（默认 `~/.config/jiyi-recovery`）；会话、镜像、恢复文件和报告写入您选择的位置。
* **🧾 HTML 报告安全** — 报告导出时进行转义并设置内容安全策略（CSP），只读打开。
* **🔐 私密报告** — 隐私请求、安全报告、商业授权及侵权通知请发至 [ibackkomtom@outlook.com](mailto:ibackkomtom@outlook.com)。漏洞也可通过 [GitHub 私密报告](https://github.com/backkomtom/jiyi-recovery/security/advisories/new)提交。GitHub 和 Microsoft Outlook 可能在境外处理信息，请先脱敏。

## 版本维护与协议历史

**项目目前正常维护，功能改进和安全修复会随新版发布。** 为了更好地履行开发者在个人信息保护、数据安全和风险告知方面的义务，维护者依据《中华人民共和国个人信息保护法》《中华人民共和国数据安全法》《中华人民共和国著作权法》等法律法规，结合软件的实际运行方式和社区贡献流程，在 v0.1.5 中全面修订了[《用户协议》](assets/legal/agreement.txt)和[《隐私政策》](assets/legal/privacy.txt)。

### 第 3 版条款改了什么

- **本地数据与隐私。** 扫描、预览、解锁和恢复都在本机完成。新版写明了同意记录、更新设置、日志和临时文件的保存位置、清理方式及可能残留的信息。
- **联网与反馈。** 分别说明检查更新、提交 Issue 或 PR、私密报告漏洞和发送邮件时，维护者能看到哪些信息，以及 GitHub 和 Microsoft Outlook 可能在境外处理哪些数据。
- **个人信息权利。** 补充信息保存期限、删除范围和未成年人保护措施。您可以通过[专用邮箱](mailto:ibackkomtom@outlook.com)申请查阅、更正或删除个人信息，维护者自收到请求起 **15 个工作日内答复**。
- **PR 贡献者权益。** 明确代码著作权仍归贡献者，写清维护者使用、修改、分发及商业再许可的授权范围。单纯反馈问题或提出建议不适用代码贡献授权。提交代码前请阅读[贡献指南](CONTRIBUTING.md)。
- **更新与安全责任。** 说明 Beta 试用风险、签名异常时如何核验和安装，以及维护者在发现安全风险时的告知、补救义务和依法承担的责任。

### 旧版条款是否仍然有效

**仍然有效。** 已取得的许可继续有效，使用旧版软件仍适用该版本随附的用户协议和隐私政策。第 3 版条款不追溯适用于旧版。您可以通过下表或对应的源码标签查阅历版原文。

v0.1.5 的修订范围较广，此前版本的内置条款对隐私保护和贡献授权等事项的说明不够完整，因此建议您及时升级。GitHub Releases 已移除 v0.1.5 之前的发行包，推荐下载[当前稳定版](https://github.com/backkomtom/jiyi-recovery/releases/latest)。安装版用户可在“关于”中检查更新，Live 用户请重新下载通用包。首次使用第 3 版条款的用户需阅读并确认。

| 条款版次 | 生效日期 | 对应版本与主要变化 |
| --- | --- | --- |
| [第 3 版](https://github.com/backkomtom/jiyi-recovery/tree/v0.1.5/assets/legal) | 2026-12-27 | v0.1.5 起 · 个人信息保护、第三方服务、贡献者权益和开发者责任 |
| [第 2 版](https://github.com/backkomtom/jiyi-recovery/tree/v0.1.5-Beta-1/assets/legal) | 2026-12-27 | v0.1.2 至 v0.1.5-Beta-1 · Beta 选择、更新验证与责任限制 |
| [第 1 版](https://github.com/backkomtom/jiyi-recovery/tree/v0.1.1/assets/legal) | 2026-12-25 | 早期版本 · 基本使用条件与本地数据处理，具体以各版本随附文本为准 |

## 常见问题

**Q：安装时提示安装包损坏或无法安装？**
A：先运行 `sha256sum 文件名.deb` 与 `SHA256SUMS` 核对，并确认 `ls -l` 文件大小一致。文件不完整时重新拷贝（推荐 `scp`/`rsync` 或分批传输）；文件完整时用 `sudo apt install ./文件名.deb` 安装。部分国产 Linux 系统的图形安装器可能受安全中心签名设置或文件访问权限影响，可在测试机开启开发者模式或允许可信来源后重试。

**Q：国产 Linux 系统能用吗？**
A：可以。辑佚面向使用 glibc、dpkg 和 X11/Wayland 的 64 位 Linux 桌面发行版，不绑定特定发行版或桌面环境；提供 x86_64、ARM64、LoongArch64 和 MIPS64 安装包。请按 `dpkg --print-architecture` 选择对应架构，并确认 glibc 满足要求；如桌面环境或系统策略存在差异，可尝试 Live 便携版或从源码构建。

**Q：为什么恢复时要选择另一块磁盘？**
A：恢复操作会向目标位置写入文件；写入来源磁盘或同一物理磁盘上的其他分区可能覆盖待恢复数据。程序会检查目标与来源是否可能位于同一磁盘，但无法替代您的物理隔离判断。

**Q：为什么结果里看不到某些文件？**
A：默认隐藏文件系统已确认现存的记录，可切换到“全部结果”或勾选“包含现存文件”。另外，覆盖、TRIM、物理损坏、不支持的文件系统或错误的扫描范围都可能导致没有结果；可尝试深度扫描、调整偏移/对齐或先制作容错镜像。

**Q：启动时提示缺少依赖或无法打开窗口？**
A：请确认系统为 64 位 Linux 桌面，已安装 X11/Wayland、OpenGL、xkbcommon 和可用的 EGL/GLX 驱动；便携版还需要 `/run/user/<uid>`、`/dev/shm` 或 `/tmp` 中至少一个可写 tmpfs/ramfs。检查 `getconf GNU_LIBC_VERSION` 是否满足对应架构的 glibc 下限。

**Q：会话文件保存后还能换电脑或重新打开吗？**
A：会话保存索引、扫描范围和断点，恢复时仍需要原始来源或镜像；载入时会核对来源信息、断点、条数和 SHA-256 摘要。内存不足时建议使用较小的分批会话。

**Q：便携版和安装版有什么区别？**
A：安装版通过 PolicyKit 只读助手访问受限设备和镜像，并可在本机记住协议同意与更新设置；便携版（Live 模式）自动使用内存工作区，暂停在线更新、外部链接和偏好写入，每次启动都需要确认协议。两者使用同一套恢复引擎，详细对比和注意事项见 [Live 便携模式](#live-便携模式内存运行)。

**Q：如何卸载或清除我的数据？**
A：卸载软件包可执行 `sudo apt remove jiyi-recovery`；个人配置可在“设置 → 清除本地设置”中删除。软件不会删除您主动保存的会话、镜像、报告、恢复文件或导出日志，这些需要您自行管理。

**Q：可以商用或闭源分发吗？**
A：不可以直接商用。原创部分采用 PolyForm Noncommercial License 1.0.0，允许许可规定的非商业用途；超出许可范围的商业使用须另获书面授权。维护者仅可授权其享有相应权利的原创部分，洽询请发至 [ibackkomtom@outlook.com](mailto:ibackkomtom@outlook.com)。第三方组件和字体遵循各自许可，详见[软件许可与第三方声明](assets/legal/third-party.txt)。

## 反馈与建议

如果这个工具帮到了你，或者发现了 Bug，欢迎反馈：

- **提交 Issue**：[GitHub Issues](https://github.com/backkomtom/jiyi-recovery/issues) — 请选择对应模板（问题反馈 / 功能建议 / 使用问题），先搜索类似问题，并写明软件版本、系统、架构、复现步骤及预期/实际结果；
- **安全与隐私问题**：请按 [SECURITY.md](SECURITY.md) 通过专用邮箱或漏洞私密报告入口联系。
- **参与贡献**：提交代码或文档前请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)，了解贡献授权方式与提交前检查；
- **请勿在公开 Issue 中提交真实磁盘镜像、用户名、文件名、卷标、设备标识、路径、密钥、恢复口令或他人个人信息。**

## 从源码构建

环境要求：Rust 1.97 或更新版本、系统链接工具。仓库包含锁定依赖版本的 `Cargo.lock` 和图形后端兼容补丁。

```bash
# 构建桌面程序、命令行和只读设备助手
cargo build --locked --release -p jiyi-ui -p jiyi-cli -p jiyi-device
target/release/jiyi-recovery --version
target/release/jiyi-recover --version

# 构建调试版 CLI 后运行工作区测试（串行执行）
cargo build --locked -p jiyi-cli --target-dir target
JIYI_TEST_RENDERER=cpu cargo test --locked --workspace -- --test-threads=1
```

- 发布打包：备齐五个目标后执行 `cargo xtask all --arch all --output-dir dist`，生成五个独立 DEB 和一个通用 Live 包。
- 交叉编译五个 Linux 目标、生成 DEB/便携包、测试、签名与发布流程见[构建与发布指南](docs/BUILDING.md)；
- 架构与模块说明见[架构指南](docs/ARCHITECTURE.md)；
- 界面与设计说明见[界面设计](docs/UI_DESIGN.md)；
- 测试范围与单测入口见[测试指南](TESTING.md)。

GitHub Actions 会在推送 `main`、推送 `v*` 标签、提交 Pull Request 或手动触发时构建五个目标架构，运行测试并上传构建产物。

## 致谢

感谢 Rust 语言与 Cargo 社区，以及所有开源依赖的作者与维护者，特别是 egui / eframe、winit、glutin、serde、RustCrypto、image、wayland-rs、x11rb 等项目；感谢 Inter、Noto Sans SC、JetBrains Mono 等字体的作者；感谢 Zig、cargo-zigbuild 等构建工具，以及公开文件系统规范和数据恢复社区分享的研究成果。也感谢所有使用、测试本项目并提供反馈的用户与贡献者。

完整致谢与第三方许可见[软件许可与第三方声明](assets/legal/third-party.txt)及[依赖许可全文](assets/legal/third-party-full.txt)。致谢不表示被致谢方对本项目的认可、赞助、合作或担保。

## 许可

本项目为非收费软件，目前不收取任何费用，也暂不接受任何形式的赞助、捐赠或打赏。原创代码、设计和文档按 **PolyForm Noncommercial License 1.0.0** 授权（源码可见，非 OSI 开源许可）；采用该授权是为了防止他人未经授权复制、修改后售卖或用于其他商业用途，许可允许非商业用途使用、修改和分发。**超出许可范围的商业使用需要另行取得书面授权**（请通过 [ibackkomtom@outlook.com](mailto:ibackkomtom@outlook.com) 联系维护者）。分发副本时请附上许可原文或官方链接，并保留下列声明。

Required Notice: Copyright 2026 backkomtom (https://github.com/backkomtom)

随附字体、依赖和独立标注的元数据适用各自的许可条款；打包元数据文件 `packaging/debian/jiyi-recovery.metainfo.xml` 依 AppStream 规范单独标注为 CC0-1.0。源码树中的 `assets/legal/third-party.txt`、`assets/legal/third-party-full.txt` 即安装包内的 `THIRD-PARTY-NOTICES.txt`、`THIRD-PARTY-LICENSES.txt`。

[许可原文](LICENSE) · [署名](NOTICE) · [官方文本](https://polyformproject.org/licenses/noncommercial/1.0.0) · [第三方声明](assets/legal/third-party.txt) · [依赖许可全文](assets/legal/third-party-full.txt) · [贡献指南](CONTRIBUTING.md) · [安全策略](SECURITY.md)
