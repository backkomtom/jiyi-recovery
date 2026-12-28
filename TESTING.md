# 辑佚数据恢复测试指南

本指南适用于当前主分支。从仓库根目录执行 Cargo 命令。自动化测试使用合成镜像、临时目录和离屏界面，可在 Linux 或 macOS 上运行。目标机验收需要相应架构的 Linux 环境。工具链、运行库和交叉编译步骤见[构建与发布](docs/BUILDING.md)。

## 运行工作区测试

工作区要求 Rust 1.97，CI 使用 1.97.1。先构建调试版 CLI，再串行执行测试。

```sh
cargo build --locked -p jiyi-cli --target-dir target
JIYI_TEST_RENDERER=cpu cargo test --workspace --locked -- --test-threads=1
```

部分界面测试直接查找 `target/debug/jiyi-recover`，找不到时会打印“跳过”并提前返回。即使设置了自定义 `CARGO_TARGET_DIR`，也应保留第一条命令的 `--target-dir target`。`--test-threads=1` 避免同一测试进程中的环境变量、扫描控制和进度计数相互影响。依赖已缓存时可在 Cargo 子命令后加入 `--offline`。

### 按改动范围运行

```sh
cargo test --locked -p jiyi-core -- --test-threads=1
cargo test --locked -p jiyi-app -- --test-threads=1
cargo test --locked -p jiyi-cli --test desktop --test storage --test enhanced --test live -- --test-threads=1
cargo test --locked -p jiyi-ui --lib motion::tests
cargo test --locked -p jiyi-ui --lib pages::task::tests -- --test-threads=1
cargo test --locked -p jiyi-ui --test interact --test encoded -- --test-threads=1
cargo test --locked -p xtask -- --test-threads=1
```

测试范围包括会话导入预算、断点一致性、元数据工作量、实时分页、单实例凭据、退出确认和异常回滚测试。以下命令可单独核对输入边界、发布代码和依赖许可。许可生成会刷新源码树内的汇总文件。

```sh
cargo test --locked -p jiyi-core engine::input_boundaries -- --test-threads=1
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --lib --bins --no-deps -- -D warnings
cargo fmt --all -- --check
cargo xtask notices
git diff --exit-code -- assets/legal/third-party-full.txt
```

单实例测试需要允许绑定私有 Unix 数据报套接字。Linux 下同时验证同用户凭据和无效请求拒绝。协议测试覆盖正反向 Tab、键盘激活、鼠标、文本复制与正常接受。手动复核时，在安装版中分别检查格式标识错误或摘要不符时同意记录失效、CLI 保存后 `guided` 为真、清除设置后再次要求确认。Live 模式下主动导出日志，再确认退出后临时工作区已清理。

| 测试入口 | 重点检查 |
| --- | --- |
| [jiyi-core](crates/jiyi-core/src) | 文件系统探测与目录解析、JBD2 序号回绕、NTFS 运行列表、XFS 和 F2FS 数据区段、Btrfs 历史树与压缩区段、解码上限、ZIP 片段处理、容错重试。另有 LVM2、加密卷合成样本、MD 和 RAID 6 四种布局的单盘及双盘缺失组合。 |
| [jiyi-app](crates/jiyi-app/src) | 模拟系统设备目录，检查磁盘与分区层级、挂载信息缺失、交换区和上层设备占用。另测现存状态合并、核对原名时保留扫描断点、补扫区间计数、预览、场景预设、清单校验、报告统计及更新架构匹配。 |
| [desktop.rs](crates/jiyi-cli/tests/desktop.rs) | 运行 CLI 和内嵌引擎，完成扫描、保存、预览、恢复和校验。检查来源变更、损坏尾部、v1 标识和换行兼容性、失败导入与防覆盖，还覆盖定向扫描、卷查找、WPS 备份、CFB 内部流及两种镜像模式。 |
| [storage.rs](crates/jiyi-cli/tests/storage.rs) | FAT12/16、512/4096 字节扇区、备份 GPT 与 CRC 错误、VHD/VHDX/VDI/VMDK，以及 RAID 0/1/5/10 和线性卷的只读恢复。 |
| [enhanced.rs](crates/jiyi-cli/tests/enhanced.rs) | LVM 逻辑卷、LUKS 正确和错误凭据、BitLocker 元数据、缺盘 MD、Btrfs 压缩文件、XFS、F2FS 以及编码候选的预览和导出。 |
| [live.rs](crates/jiyi-cli/tests/live.rs) | 对照实时扫描和直接扫描的最终结果，检查搜索、分页、预览、暂停、继续和提前停止后的原名补找。 |
| [interact.rs](crates/jiyi-ui/tests/interact.rs) 与 [encoded.rs](crates/jiyi-ui/tests/encoded.rs) | 用指针和键盘事件驱动来源选择、授权确认、预设、阵列、容器、扫描、预览、恢复和校验。另覆盖目录树、历史名称、WPS 版本、日志、指引、暂停与停止，以及按解码后内容计算候选摘要。 |
| [xtask](xtask/tests/packaging.rs) | 合成 ELF 文件检查五种目标的 DEB 与便携包，拒绝错架构、错字节序和错 ABI。用替代的 `uname` 和 `od` 检查启动器选路与参数转发。工具内部另测归档、摘要和 glibc 动态符号识别。 |

## 视频重组和文档检索回归

以下用例已纳入工作区测试，使用合成数据，在本机复现时可单独运行。

```sh
cargo test --locked -p jiyi-core video::tests
cargo test --locked -p jiyi-core video::rebuild
cargo test --locked -p jiyi-core reassembly::
cargo test --locked -p jiyi-engine --test protocol
cargo test --locked -p jiyi-cli --test desktop rebuild_is_an_explicit
cargo test --locked -p jiyi-cli --test desktop uncertain_ranges
cargo test --locked -p jiyi-core carve::documents::tests
cargo test --locked -p jiyi-core office_main_part
cargo test --locked -p jiyi-cli --test desktop deep_scan_follows_pdf
cargo test --locked -p jiyi-app search_terms
```

- 视频用例构造 AVC 和 HEVC 样本表，覆盖前置和后置索引、固定和可变样本大小、1、2 和 4 字节 NAL 长度、双空洞、帧内边界及伪索引。按返回区间拼出的字节须与原件完全一致。局部正向重组无法唯一确定时，检查全源定位是否返回 D 级候选或受限原因。
- 重建测试核对 HEVC 帧率、单声道与双声道 AAC 包偏移、原始媒体字节，以及音频截断或帧率不匹配时仅保留画面。实测可从带 AAC 的合成视频中移除尾部索引，执行全区深扫、碎片查找和重建，对比解码后的原始画面与 PCM 摘要。
- 多 `mdat` 用例检查解码顺序与文件内偏移顺序不同的情况。分片 MP4 测试依次修改片段序号、解码时间、媒体偏移和尾索引，任一检查失败都应放弃重组。传统 AVI 用例跨 18 个空洞，并验证篡改 `idx1` 流标识后拒绝拼接。
- 文档用例覆盖 PDF 交叉引用表与流、流内结束标记、跨读取窗口的增量保存、错误修订链、相邻文件、RTF 二进制段、Office 主部件冲突和 WPS 备份误判。检索用例核对全半角、曾用名、多关键词及补找原名后的缓存刷新。
- TS 用例跨两个空洞，复核节目表 CRC、PES、连续计数、重复块和预算耗尽。MKV/WebM 用例要求有限段、可达的 Cues 和可复核的 SimpleBlock 边界。实机验收可用 FFmpeg 将短片转为 MPEG-TS、Matroska 和 WebM，在 TS 插入两处空洞，在 MKV/WebM 的 SimpleBlock 内插入一处，再逐字节比对并完整解码。
- `deep_scans_directories_within_scope_and_merges_identical_content` 在 F2FS 中检查全区预扫、纯目录筛选、混选、范围排除、断点、去重和无目录时的行为。对照空闲块模式确认不会加入仅靠目录的文件。`catalog_tests` 逐项核对分组、别名、特征类型与目录类型。
- SQLite WAL 用例覆盖两种校验字序、盐值失配、损坏帧、未提交帧与截断。用真实 SQLite 连接开启 WAL，提交后在关闭连接前保存日志副本，篡改末帧后应只找回前一个提交点。另测 JPEG 目录越界、TIFF 子目录循环、无标签 MP3 短帧、7z 次头损坏及不完整的 DXF 和 STEP。
- 实机补充验收可用自行拍摄的短视频副本，分别在两个 4096 字节对齐位置插入整块填充，保存为测试镜像。执行深扫并保存会话，再执行 `jiyi-recover scan 测试.img --resume 初扫.jiyi --fragments -s 重组.jiyi`。若得到重组候选，导出后用 `cmp` 比较原件并完整播放。视频的正向重组路径使用 128 MiB 常规窗口，大型单 `mdat` 视频按需读取，累计间隙最多 32 MiB，最多 64 段。

- 大文件测试用稀疏镜像将 MP4 尾索引放在 1 GiB 之后，确认 8 MiB 的读取预算可完成重组。将切片内的空隙改为无法区分的内容、额外破坏一块、移除索引或减少预算，分别检查放弃重组和原因提示。
- 乱序大视频回归以 8 MiB 为逻辑单元，按逆序写入稀疏镜像，物理起点之间额外相隔 4 KiB。核对所有输出区间的逻辑顺序、实际地址和尾部长度。复制完整单元及尾部索引后应仍可重组。在中间单元及尾部副本的帧头以外分别改变一个字节，单处冲突应出现 2 个 D 级候选，两处冲突应出现 4 个，每个候选的扫描摘要应与对应导出文件一致。检查输出最多 8 个候选，复核未确定的切点范围。检查主扫描进度、视频各阶段进度和速率，途中停止并续扫，核实主断点仍指向未处理完的扫描窗口。移除唯一可匹配的样本头，确认报告片段未定位完整。可用完整视频副本再做一次乱序测试，使用独立原件比对导出的文件。同一单元加入 36 处仅前三个样本匹配的残缺副本，应能排除残缺位置。检查失败时会话中的 video_issues 是否记录起始字节和具体原因，重跑时应清除上轮诊断。
- 反向两段重组回归将 PNG 的 IDAT 或 ZIP 成员从 4 KiB 边界切开，先写尾部再写头部，验证唯一匹配、CRC 损坏、重复尾部和预算耗尽。实际办公文档可在压缩成员内切开，验证重组后扩展名及完整字节内容。

## 回收站和扫描后引导

- 运行 cargo test -p jiyi-core trash 和 cargo test -p jiyi-cli --test desktop trash，覆盖中文百分号编码、GB18030、畸形路径、跨窗口的独立记录、ext4 清空后配对和块被重新分配。
- 在麒麟或 UOS 的测试卷中将两个目录的同名文件移入回收站。核对清空前后的原路径、回收站曾用名、移入时间和内容摘要。清空后仅剩独立记录时，在结果里搜索 trashinfo 或原名关键词并查看预览。
- 默认全区深扫分别完成和主动停止，检查结果框可直接启动查找碎片与视频，也可以选择查看结果。验证定向扫描提示重置范围，结果已满时优先显示限制。保存碎片会话并重新载入，确认主深扫断点仍可用。

## 离屏界面与动效

```sh
cargo test --locked -p jiyi-ui --test snapshots -- --test-threads=1 --nocapture
JIYI_REDUCE_MOTION=1 cargo test --locked -p jiyi-ui --test interact -- --test-threads=1
```

[快照测试](crates/jiyi-ui/tests/snapshots.rs) 将 PNG 写入 `target/snapshots/`。默认的 [CPU 渲染器](crates/jiyi-ui/tests/support/mod.rs) 在中间帧更新纹理，只在 `Harness::render` 时光栅化 egui 网格，处理裁剪、纹理采样和透明度混合。测试构建仍会编译 WGPU 相关依赖，默认运行路径无需显示器或图形适配器。有适配器时可在快照命令前添加 `JIYI_TEST_RENDERER=wgpu` 复查。自定义 GPU 绘制回调需要使用该模式。

打开浅色和深色首页、任务、结果、WPS、校验、文件选择器和弹层，人工核对中文字体、文字截断、选中态、卡片边界以及按钮遮挡。修改间距后，先核对截图和控件位置，再调整坐标与状态断言。

- `home_theme_switch_changes_artwork_only_for_this_session` 检查两种模式每次启动都用浅色、切换后复用盘片纹理，以及主题操作不会生成 `ui.json`。`license_modal_can_be_accepted` 检查默认同意仅本次有效。
- `guide_wizard_supports_next_and_skip` 在 1400 × 900 和 1120 × 720 下分别测试两种主题。检查四步指引的前进、返回、直接跳转、完成和跳过，比较各页弹窗边界。复查 `interact-guide-step-*.png` 与 `interact-guide-small-dark-step-*.png` 中的标题、操作说明、跳过和翻页按钮。[指引截图](docs/UI_DESIGN.md#新手指引)
- `result_panels_selection_and_wps_paging` 在两种窗口尺寸下测量卡片、底栏、勾选框及图标间距，在第 2 页勾选第 41 项后翻回首页。`results_filter_present_before_group_selection_and_keep_saved_choices` 和 `original_directory_shows_recovered_files_and_can_include_present` 检查默认隐藏现存、保留未知项、整组勾选、切换范围和 WPS 历史备份。`live_results_modal_pages_and_previews` 检查实时结果先筛选再分页，预览沿用原始 ID。
- `result_filters_combine_types_paths_grades_and_size_without_losing_selection` 在 1400 × 900 浅色和 1120 × 720 深色窗口中跨类别选择 TXT 和 CSV，限定原目录、60 至 80 B、等级 B 和结构通过。检查大小范围倒置时的提示、弹窗位置、预览与应用后都匹配 2 项、保留 2 项勾选、悬停明细及取消修改。`filter_preview_respects_search_selection_and_present_scope` 检查叠加搜索、“只看已选”和现存范围后的格式数量及列表一致性。[筛选截图](docs/UI_DESIGN.md#结果筛选)

`deep_scope_small_light_interactions` 在 1120 × 720 的浅色界面打开深扫选项，检查跨类选择、全选本类、清空本类和空搜索结果。输入 72 位数字作为起始偏移后，检查报错字段、弹层边界和原扫描配置。恢复默认后选择 .doc 和 .docx，设置 4 KiB 至 64 KiB、512 字节对齐，核对应用后的范围、格式和断点。查看 `interact-scope-small-light*.png` 时，检查末行格式、起止标签和底部操作按钮。

[motion.rs](crates/jiyi-ui/src/motion.rs) 的单元测试覆盖负载解析、软件渲染识别、资源未知、启动门槛、动画中途降级和恢复余量。窗口实测时分别运行普通模式、`JIYI_REDUCE_MOTION=1 jiyi-recovery` 和 `jiyi-recovery --live`。每次退出后再启动下一种模式，避免触发单实例逻辑。

- 普通模式下，可用并行度至少为 2、可用内存至少 512 MiB 且每核负载低于 0.85 时，切换主题、选择可扫描镜像、打开弹层，检查过渡和短暂的盘面扫光。静置后检查扫光停止。
- 选择非零起点的深扫范围，核对百分比以所选范围为基准。补扫包含空隙和断点的多个受限区域时，核对本轮总量只包含待处理区间。核对原名时，检查当前卷、卷内位置、记录数和往返活动条，确认主扫描结束时的百分比已清除。对应测试见 [scan.rs](crates/jiyi-app/src/scan.rs)、[live.rs](crates/jiyi-app/src/live.rs) 和 [task.rs](crates/jiyi-ui/src/pages/task.rs)。
- 在静态模式或检测到软件渲染时，主题、导航和弹层应直接显示目标状态。扫描进度和提示到期仍要更新。任务暂停期间计时与速率应冻结，继续和停止按钮仍可使用。
- 在原名核对期间暂停，或启用静态模式，确认活动条变为固定圆点。点“直接查看结果”可结束这一轮核对。
- 在资源受限的测试环境中复查降级。解除限制后，可用内存至少 768 MiB 且每核负载低于 0.70 才恢复动效。采样随绘制发生，移动指针或切换页面可触发下一帧。扫描进程的内存保护单独检查，具体阈值见[架构指南](docs/ARCHITECTURE.md)。

## Linux 安装包和便携包

[GitHub Actions](.github/workflows/release.yml) 为每个目标配置独立任务。下表描述工作流会执行的检查，实际结果以对应提交的运行记录为准。

| 目标 | 自动化运行范围 |
| --- | --- |
| x86_64、ARM64 | 对应架构的 Linux 运行器执行工作区测试与 CPU 离屏检查，运行便携启动器的桌面和 CLI 版本查询及 CLI 自检。 |
| LoongArch64 LP64D 对象 ABI v1 | 交叉编译后在 QEMU 用户态执行桌面与 CLI 的 `--version`。 |
| MIPS64 N64 小端、MIPS64 N64 大端 | 大小端独立构建，各自使用匹配的 QEMU 用户态模拟器和系统库执行两个入口的 `--version`。 |

各任务检查 DEB 结构、架构、glibc 声明与摘要。汇总任务从同一次运行的五个 DEB 生成一个 Live 包，解压后逐个比对五套桌面程序、CLI 和只读助手，在 x86_64 上从通用包运行 CLI 自检。确认 `jiyi-release` 中恰有五个 DEB、一个 Live 压缩包和一份覆盖这六个文件的 `SHA256SUMS`。`--version` 在窗口初始化前返回。真实图形后端、设备驱动、桌面授权、输入法和安装行为需在目标机另行验收。合成 ELF 用例只检查打包逻辑。

本地检查已生成的文件时，以下示例采用 `dist/` 下的 x86_64 安装包。其他目标使用对应的实际文件名。`xtask inspect` 读取包结构和 ELF 头，签名检查按[签名与发布更新](docs/BUILDING.md#签名与发布更新)执行。

```sh
cargo xtask inspect dist/jiyi-recovery_0.2.0-1_amd64.deb
dpkg-deb -f dist/jiyi-recovery_0.2.0-1_amd64.deb Package Version Architecture Depends
cd dist
sha256sum --check SHA256SUMS
```

## 目标机验收

使用普通桌面账号，在每个目标环境记录系统版本、CPU、字节序、ABI、glibc、桌面会话和图形驱动。安装版可用以下命令核对版本并查看协议。

```sh
uname -m
dpkg --print-architecture
getconf GNU_LIBC_VERSION
readelf -h /bin/sh
jiyi-recovery --version
jiyi-recover --version
jiyi-recover accept-license
```

两条版本命令应输出 `0.2.0`。阅读并同意协议后，执行 `jiyi-recover --agree self-test` 和 `jiyi-recover --live --agree self-test`。便携版在解压目录中执行 `./jiyi-live/start.sh --cli --agree self-test`。Linux 自检会核对引擎已知摘要及设备枚举，JSON 中 `passed` 应为 `true`，失败返回码为 6。对照 `arch` 和 `byte_order` 确认目标，另记录 `memory_available`、`index_budget` 与 `session_format`。MIPS64 两种字节序可能得到相同的 `uname -m`，需结合 `readelf` 和自检输出判断。

### 启动与设置

使用独立测试账号或空的 `XDG_CONFIG_HOME`，检查原配置目录下的 `jiyi-recovery/`。在安装版和 Live 模式分别验证以下操作。

1. **临时工作区**。Linux 专项测试 `desktop_workspace_is_volatile` 分别在独立进程中创建安装版和 Live 工作区，核对目录权限、缓存重定向、设置隔离及退出清理。手动检查 XDG 配置、缓存、数据、状态目录及 `XCOMPOSECACHE`、`TMPDIR`、`TMP`、`TEMP` 都指向 tmpfs 或 ramfs，Mesa 和 NVIDIA 着色器磁盘缓存已关闭。[运行时设置](docs/ARCHITECTURE.md#linux-桌面工作区)
2. **本次同意与外观**。仅同意本次运行，关闭指引，切换深色，退出并重新打开。检查仍从浅色启动且需要确认协议，原目录没有新增同意、外观或更新配置。检查“浅色”在左、“深色”在右，主题指示块与实际配色一致。
3. **保存同意记录**。使用第 1 或第 2 版同意记录升级时，应重新显示第 3 版协议与隐私政策，核对 Beta 风险、验证失败和责任限制的加粗提示。安装版另选“在本机记住同意”后应写入 `consent.json`，下次启动可跳过相同版本的协议和指引。Live 模式应重新确认协议。CLI 的 `--agree self-test` 仅对本次有效，安装模式下可用 `jiyi-recover accept-license --agree` 显式保存，再运行 `jiyi-recover self-test` 检查记录复用。
4. **更新与反馈**　在安装版点击“检查更新”，检查仅请求元数据且不会写入 `updates.json`。确认默认只查稳定版，手动勾选 Beta 后可以选择更高版本的测试包，取消后清除候选，重启后恢复默认。模拟发布公钥摘要变化，确认自动检查给出提醒、手动检查提示核实指纹后覆盖安装，应用停止下载。缺少公钥摘要时仍须验签。模拟签名或安装包摘要不符，检查更新停止且重新下载按钮打开项目发布页。仓库私有、响应无效或不可达时须显示检查失败。启用自动检查并保存后，检查配置仅包含格式标识与开关。关闭并保存应删除该文件。查看项目、作者、发布记录与 GitHub Issues 的链接。Live 模式暂停外部链接与更新设置写入。
5. **发布通道**　检查 `dpkg-deb -f 文件名 X-Jiyi-Channel` 的结果为 1。同通道更新必须先通过签名与摘要核验。使用隔离的测试系统确认缺少通道的同名安装无法直接升级。
6. **安装与依赖冲突**　在隔离系统里使用已签名的同通道升级包，先验证正常 APT 安装。模拟其他包依赖缺失，确认新旧两版架构和依赖相同时出现“仅更新辑佚”，取消后版本不变，确认后只升级辑佚。分别设置辑佚本身缺少依赖、依赖变化、锁定版本，确认不提供单包安装。在确认和授权之间修改条件，应停止单包安装。
7. **安装反馈**　模拟 APT 安装前和配置完成后的钩子失败。前者应报告未完成，后者应提示已安装并显示警告。核对弹窗和日志中的原始诊断仅在开启原始异常信息后可见。

### 设备与恢复

1. **启动和输入**。在可用的 X11、Wayland 会话中分别启动桌面，检查协议、引导、缩放、中文输入、文件选择与弹层关闭。用 `LIBGL_ALWAYS_SOFTWARE=1 jiyi-recovery` 检查软件渲染和静态交互。
2. **镜像扫描**。用含现存、已删和状态未知样本的镜像扫描，在任务页查看实时结果，暂停后继续。确认默认隐藏已确认现存的记录，打开“包含现存文件”或选择“全部结果”后与 CLI 默认列表和 `manifest.json` 的 `candidates` 数组核对。保存 `.jiyi` 文件，重启后用同一镜像载入，比较候选数量、历史名称、预览和勾选。重复保存到原路径应保留已有会话。
3. **导出和核验**。选择另一块物理磁盘上的目录恢复样本，核对 `report.html`、`manifest.json` 与副本内容。在校验页载入该清单，再改动一份测试副本并复查，确认能定位异常。仅导出报告时另查 `directory.html`。在麒麟 UKUI 桌面点击“打开目录”，确认文件管理器显示对应的恢复目录，核对含中文、空格和逗号的路径。
4. **授权与介质**。使用专用测试盘，先取消一次授权再重新选择，核对设备容量、只读确认和同盘提示。分别检查安装版助手和便携版 UDisks2 路径。若设备支持 SMART 且已安装 `smartmontools`，查看健康信息。容错镜像需检查中断后的进度记录、续传和回读结果。
5. **备份和日志**。用样本目录检查 WPS 分组、版本对比与另存。确认原始异常记录默认关闭，手动启用需确认，重启后恢复默认。内存模式下退出后核对临时工作区已清理，保存在外部目录的会话和恢复文件仍可打开。

提交问题时附上可复现步骤、使用的命令、退出码、目标架构及预期与实际结果。注明使用的是合成样本、模拟器、虚拟机还是实机，截图和日志中请移除私人路径、设备标识和文件内容。
