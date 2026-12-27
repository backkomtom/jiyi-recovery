# 辑佚数据恢复架构指南

辑佚数据恢复 `0.1.5` 使用 Rust 2021 工作区。桌面和命令行共用来源检查、恢复引擎、会话格式和副本校验。以一次扫描为例，应用层先取得只读句柄，引擎进程从句柄读取数据并逐行返回候选，应用层建立索引。用户选定导出位置后，应用层重新检查来源和目标，再生成副本与清单。

## 代码入口

| 工作区成员 | 入口和职责 |
| --- | --- |
| [jiyi-core](../crates/jiyi-core/src/lib.rs) | 解析磁盘、卷和文件系统，识别文件，处理区段、会话流与报告。引擎动作由 `engine.rs` 分发。 |
| [jiyi-app](../crates/jiyi-app/src/lib.rs) | 管理来源、任务、实时结果、导出、校验、镜像、WPS 备份、设置和更新。`cli.rs` 负责命令行参数与输出。 |
| [jiyi-cli](../crates/jiyi-cli/src/main.rs) | `jiyi-recover`，命令行入口。`run_os` 保留 Unix 路径参数的原始字节。`--help` 列出功能和参数，`formats` 输出当前格式目录。 |
| [jiyi-ui](../crates/jiyi-ui/src/main.rs) | `jiyi-recovery`，基于 egui / eframe 的桌面程序。 |
| [jiyi-device](../crates/jiyi-device/src/main.rs) | 安装版按需调用的 Linux 授权助手，传回只读描述符。 |
| [jiyi-engine](../crates/jiyi-engine/src/main.rs) | 单独调试引擎协议的可选程序，开发时可将 `JIYI_ENGINE` 指向它。 |
| [xtask](../xtask/src/main.rs) | 在构建主机生成和检查 DEB、组装便携包、计算发布文件摘要。 |

## 从来源到引擎

Linux 的设备列表优先读取 `lsblk` 的 JSON。旧版本不支持扇区或 TRIM 字段时，程序会精简列名重试。命令不可用或输出无法解析时，[sysfs.rs](../crates/jiyi-app/src/source/sysfs.rs) 从 `/sys/block` 读取磁盘和分区，核对 `/dev` 设备号，并结合 `/proc/self/mountinfo`、`/proc/swaps` 和 `holders` 标记占用情况。枚举时跳过无法解析的单个交换设备或分区，保留已经识别的挂载点。挂载信息不足时，相应设备显示“挂载状态未知”。

1. `jiyi-app/src/source.rs` 解析来源路径，以只读方式打开，设置 `O_NOFOLLOW`、`O_NONBLOCK` 和 `O_CLOEXEC`。Linux 优先尝试 `O_NOATIME`。打开后核对文件或设备身份、句柄访问模式及容量。命令行读取块设备要求显式传入 `--allow-device`。
2. 如果权限不足，`source/linux.rs` 可通过 `pkexec` 调用安装目录中的 `jiyi-device`，助手通过 Unix 套接字和 `SCM_RIGHTS` 回传描述符。申请方和助手各自通过 `image_access.rs` 检查受限镜像的目录及后缀。助手逐层打开路径，检查文件类型、链接数和身份。缺少安装版助手时，GNU/Linux 的块设备路径可通过 GIO 调用 UDisks2。块设备通过 `BLKSSZGET` 和 `BLKGETSIZE64` 读取扇区大小和容量，后者按目标架构生成 ioctl 编码以适配 MIPS。
3. `jiyi-app/src/engine.rs` 默认启动 `当前程序 __engine <动作>`。两个入口的 `main` 都优先调用 `engine_dispatch`，将动作交给 `jiyi_core::run`。扫描通常从标准输入读取来源，补名、评估和导出则用标准输入发送请求，另传来源描述符。需要继承的附加句柄仅在子进程执行前清除 `FD_CLOEXEC`。
4. 复杂来源通过 `view=` 描述成员、几何信息和映射层。[inherited.rs](../crates/jiyi-core/src/inherited.rs) 按动作检查映射参数的位置和唯一性，从继承句柄重建只读视图，校验成员类型、格式、大小与访问模式，最多接受 32 个槽位和 8 层映射。卷解锁先检查起点与长度相加是否溢出。桌面提交口令时将其移入释放时清零的缓冲区，CLI 从标准输入读取口令。卷密钥通过独立的 Unix 流传递，描述中只保存 `key_fd` 号码。解锁失败时，桌面可通过 `*_keep` 方法取回原来源。
5. 扫描候选和进度使用逐行 JSON。同步和实时扫描都要求引擎以换行结束每条记录，单行上限 16 MiB。部分复制、解码和预览操作传送二进制数据。父进程读取结果、检查退出状态并回收子进程。`Process` 在异常返回时也负责终止和回收子进程。

### 引擎模块索引

下表中的路径相对于 `crates/jiyi-core/src/`。读取磁盘字段时按格式规定的字节序解码。`endian.rs` 提供小端 16、32、64 位和大端 32 位读取函数，MIPS64 两种字节序的主机共用同一套格式解析逻辑。

| 修改方向 | 相关模块 |
| --- | --- |
| 磁盘和阵列 | `disk.rs`、`disk/image.rs` 读取原始镜像与 VHD、VHDX、VDI、VMDK。`disk/raid.rs`、`disk/mdadm.rs` 组装 RAID 0、1、5、6、10、线性卷和 MD 阵列。RAID 6 支持四种布局及缺失一至两个成员的重建。 |
| 分区和容器 | `probe.rs`、`discover.rs` 检查 MBR、GPT、备份表、引导扇区及文件系统几何。`lvm.rs` 映射 LVM2 线性卷和条带卷，`luks.rs`、`bitlocker.rs`、`crypt.rs` 用用户提供的凭据打开受支持的 LUKS1/2 和 BitLocker v2 只读视图。 |
| 目录与历史记录 | `ext4.rs`、`ext4/journal.rs`、`ext4/paths.rs` 处理 ext2/3/4、间接块、备用元数据和 JBD2 已提交事务。`ntfs.rs` 处理 MFT、运行列表与属性列表。`fat.rs`、`apple.rs` 涵盖 FAT12/16/32、exFAT、HFS+/HFSX 和 APFS 检查点。 |
| 区段与压缩 | `xfs.rs` 解析分配组、目录和 BMBT，`f2fs.rs` 解析检查点、日志和节点，`btrfs.rs` 处理单设备 SINGLE/DUP、历史根和压缩区段。`codec.rs` 按计划限量解码 zlib、LZO1X、Zstandard 数据。 |
| 深扫与片段 | `formats.rs` 管理格式及扫描范围，`carve.rs` 和 `carve/` 实现特征识别和结构校验。`fragments.rs`、`joins.rs`、`video.rs` 处理 ZIP、Office 和视频片段。`catalog.rs` 关联目录与候选。 |
| 文件和介质检查 | `office.rs` 解析 CFB 内部流，`preview.rs`、`assessment.rs` 生成预览和结构判断。`backups.rs` 枚举 WPS 备份，`insights.rs` 整理 SMART 和读错分布。`imaging.rs`、`rescue.rs` 执行镜像、重试与回读。 |

## 扫描、实时结果和会话

[scan.rs](../crates/jiyi-app/src/scan.rs) 中的 `Session` 持有 `Source`、候选索引 `Index` 和各模式的断点 `Point`。`Hit` 记录名称、历史名称、恢复依据、区段 `ranges` 和可选的 `encoded` 解码计划。压缩候选的预览、关联散列和恢复都按解码后的逻辑内容处理。`scenarios.rs` 将八类恢复场景映射到扫描选项，再按实际来源能力限制可选模式。

[LiveScan](../crates/jiyi-app/src/live.rs) 让扫描线程独占会话。桌面通过 `start_job` 在创建线程后交接会话，启动失败时会话留在调用方。工作线程捕获扫描过程中的异常展开，通过完成回调交还会话和任务结果。独立调用者可用 `try_start` 在启动失败时取回会话，成功后调用 `finish` 收回会话与结果。兼容入口 `start` 的启动错误可向下转换为 `StartError`。

### 实时查询与分页

桌面通过 `Handle::try_search_filtered` 和 `try_preview` 提交请求，逐帧用 `try_recv` 读取响应。队列可容纳 8 个请求，满时立即返回忙碌提示。扫描线程等候引擎输出时以 20 毫秒为一次轮询的超时值，间隙处理查询和预览。读取介质和解码的耗时取决于设备及文件内容。

- 先按现存状态、名称、扩展名、历史名称和恢复依据匹配，再分页。`SearchCache` 缓存最近一次查询的匹配行号，追加候选时只检查新增行。查询条件变化或已有候选合并后重新匹配。每 4096 行检查停止请求及本轮约 2 秒的查询时间预算。
- `Page` 返回本页记录、匹配数、候选总数和下一页起点 `next_start`。接口单页最多 256 项，按 `Hit::cost` 估算复制量，上限 4 MiB。桌面每次请求 10 项，按实际返回条数前进，保留走过的起点供反向翻页。预览使用原始候选 ID。

### 扫描阶段与计数

`ScanStage` 区分三种进度。实时任务通过 `ScanSnapshot` 交给界面，单独发起的补扫和补名通过 `scan_stage()` 提供阶段数据。[任务页](../crates/jiyi-ui/src/pages/task.rs) 根据阶段决定显示百分比还是活动提示。

- `Main` 按所选范围计算。实时进度以范围起点为零点，分母为终点与起点的差。续扫使用保存的断点，重新扫描从所选起点开始。
- `Review` 累加空闲块和全区域扫描中待补扫的区间长度，跳过已完成区间，从当前区间的断点继续。区间之间的空隙不计入本轮总量。引擎返回有效的区间内游标时，应用层自动接续，并累计已处理字节与已完成区间数。
- `Names` 按卷核对原名，分别记录卷序号、卷内位置和已核对记录数。合并到已有候选的记录也计入核对量，主扫描断点单独保留。总记录数未知时，进度条显示往返移动的短条，暂停或资源紧张时显示静态圆点。

提前停止深扫时，若已有候选且来源支持核对原名，桌面按用户停止时的选择决定是否继续核对。全量深扫停止后运行与手动补找相同的完整目录核对，允许添加独立的目录候选。定向、空闲块和分批续扫只关联已有结果。提交给引擎作区间匹配的目标须完整落在当前卷内、无需解码且为单段。主扫描的停止状态保留到核对结束，实时快照用 `Stopped` 区分用户停止，用 `Limit` 表示触及上限。CLI 收到中断后按 `--session` 指定的位置保存会话，保存成功或未指定会话路径时返回 130。主扫描达到限制时返回 4。

### 候选可见范围

`Hit.current == 1` 表示文件系统已确认现存。桌面磁盘恢复和实时结果默认隐藏这些项，保留仅有文件特征、现存状态未知的候选。`Index.present_count` 随导入、新增及原名合并同步更新。再次命中同一区段且发现旧抽样已变化时，程序重新抽样。经复核可替换的记录沿用候选编号，清除旧勾选并在扫描提示中列出替换数量。

[结果树与列表](../crates/jiyi-ui/src/app.rs) 在统计、整组勾选和分页时使用对应范围。“全部结果”“现存文件”和“包含现存文件”可手动显示现存项。切换筛选保留勾选，载入完整会话时恢复其中保存的勾选。WPS 历史备份、CLI 默认列表与报告使用完整索引。恢复操作只复制选中的候选。

### 会话格式

[会话读写器](../crates/jiyi-core/src/session.rs) 要求 `.jiyi` 后缀和 v1 标识。首条 JSON 记录含 `schema: "org.jiyi.recovery.session"`、`session_format: 1`、来源和扫描设置，随后逐行记录候选。最后一行必须含 `end: true`、`count` 和 `sha256`，条数为候选总数，摘要涵盖首记录与候选。读取时允许文件头 BOM 和 CRLF，按去掉首尾空白的原始记录加 LF 计算摘要。上限为每行 2 MiB、整份 4 GiB、400 万条候选，实际容量还受索引预算约束。

缺失标识、格式不匹配、条数或摘要错误会拒绝载入。若头部正确而末尾截断，桌面允许用户确认后提取截断前的完整候选，清空勾选和断点。命令行仅接受完整会话。恢复清单使用 `org.jiyi.recovery.manifest` 和 `manifest_format: 1`，容错镜像记录使用 `org.jiyi.recovery.rescue` 和 `format: 1`，并核对 `checksum`。

导入时先建立临时索引，校验来源、候选、断点与找回卷后再替换当前索引。完成位置须等于扫描终点，批次起点须位于扫描起点和当前游标之间。每个断点最多保存 8192 个有序、互不重叠的补扫区间，每个区间至多 1 MiB，补扫游标须位于当前区间内部。

### 来源和输出检查

- `Source::check` 结合容量、开头、中间和末尾各最多 64 KiB 的抽样检查变化。活动的单个可写挂载设备可能允许抽样变化，此时记录漂移并提示用户。候选另有首尾各最多 4 KiB 的抽样。未完成镜像还要核对进度记录和已读取内容，深扫排除缺失区间。
- `Source::output` 核对已有目标目录，`Target::check` 在写入前复查目录身份和磁盘映射。块设备同盘风险需要确认，CLI 对应 `--allow-same-disk`。块设备制作镜像时，来源与目标的物理磁盘集合必须确认互不相交。若目标通过 loop 设备挂载了来源文件，恢复前会提示，镜像制作会拒绝写入。WPS 副本须保存在备份目录之外。`atomic_new` 通过临时文件发布新文件，已有会话受到覆盖保护。
- [files.rs](../crates/jiyi-app/src/files.rs) 限制单次预览内容为 16 MiB，可用内存低于 144 MiB 时缩至 768 字节。恢复时在独立目录写入副本，回读并核对摘要。`report.html` 和 `manifest.json` 经 `.partial` 写入并同步后分别发布。单独导出报告时，`tree.rs` 每 1024 条分块排序、归并生成 `directory.html`，在分块与写出期间检查取消请求。[report.rs](../crates/jiyi-core/src/report.rs) 在 HTML 报告中展示前 1000 条候选。完整索引保留在 `manifest.json` 的 `candidates` 字段。
- [files/verify.rs](../crates/jiyi-app/src/files/verify.rs) 按清单中的相对路径校验 SHA-256 和 SM3，拒绝越界路径与符号链接。桌面按通过、变更、缺失、无法读取和原任务写出失败分类统计，命令行遇到首个异常时返回错误。
- [imaging.rs](../crates/jiyi-app/src/imaging.rs) 在镜像发布前同步并完整回读校验。普通镜像失败时，程序核对设备号和 inode 后尝试删除本次创建的 `disk.img.partial` 及空目录，清理失败会报告错误。容错模式用 `rescue.map.json` 保存进度与缺失区间，供 `image --resume-map` 和 `gap-map` 使用。直接打开 `rescue.img.partial` 要求文件长度、记录中的 `size` 和 `offset` 三者相等。较早阶段的断点可从原来源续作，续作时检查来源标识和已写部分的摘要。续作记录的 `checksum` 是无密钥摘要，只能帮助发现数据损坏，文件来源仍需另行确认。

## 桌面线程和资源控制

Linux 启动器检测 X11 与 Wayland，同时可用时优先 X11。可用 `JIYI_BACKEND=x11` 或 `JIYI_BACKEND=wayland` 指定后端。程序优先尝试 EGL，失败后尝试软件渲染，X11 还支持 GLX 回退。`vendor/glutin-winit` 包含图形接口选择补丁。

- `app.rs` 管理窗口、导航、任务状态、计时和消息。`actions.rs` 每次只登记一个前台任务，工作线程通过 `mpsc` 发送 `JobDone` 并唤醒窗口，`workflows.rs` 的 `finish_job` 回填结果。前 220 毫秒屏蔽重复输入，仍在运行的任务才显示进度页。静态任务约每 250 毫秒刷新一次数据。
- 普通会话任务通过 `spawn_session` 借用会话。发布构建使用 `panic = "unwind"`，任务捕获到异常展开时把仍持有的会话交回界面。`interrupt_job` 复位校验、对比和单文件另存状态。关闭有运行中任务或未保存结果的窗口需要确认，确认退出后向任务发出停止请求，最多留出 2 秒等待收尾。
- 弹窗占用模态层并禁用背景交互，待确认协议时拦截任务启动。结果预览、图片解码和卷容器探测交给后台任务。图片解码前检查边长不超过 16384 像素、总像素数不超过 4096 × 4096，解码器分配限制设为 64 MiB，缩略图最长边为 720 像素。
- `pages/home.rs` 处理来源和扫描预设，`pages/task.rs` 绘制进度、速率及暂停状态，`pages.rs` 组织阵列、结果、WPS 与校验页面。`dialogs.rs`、`dialogs_extra.rs`、`filepick.rs` 负责弹层和文件选择，[guide.rs](../crates/jiyi-ui/src/dialogs/guide.rs) 组织四步指引。`theme.rs`、`assets.rs`、`widgets.rs` 管理配色、字体、纹理和控件，`ops.rs` 提供比较、缩略图和系统查询等操作。

### 动效守卫

[MotionPolicy](../crates/jiyi-ui/src/motion.rs) 在首帧决定是否启用动效。后续仅在绘制时采样，内存和负载采样间隔约一秒。Linux 从 `/proc/loadavg` 取一分钟负载与扣除采样线程后的可运行任务数中的较大值，再除以可用并行度。

| 状态 | 条件 |
| --- | --- |
| 允许启动 | 可用并行度至少为 2，可用内存至少 512 MiB，每核负载低于 0.85。 |
| 立即切入静态 | 资源不足、读不到可用内存或负载，或应用层报告内存压力。正在过渡的控件直接到达目标状态。 |
| 压力消退后恢复 | 可用内存至少 768 MiB，每核负载低于 0.70，且满足并行度要求。 |
| 整个窗口使用静态显示 | 内存模式、识别到软件渲染器，或设置 `JIYI_REDUCE_MOTION=1`。 |

页面、主题、弹层和控件共用 `motion::enabled`、`animate_bool`、`Tween` 和 `Transition`。首页更换可扫描来源时，盘面扫光持续约 1.3 秒。扫光和任务进度动效按约 33 毫秒请求下一帧，动画结束后停止请求。静态显示仍处理输入、任务计时、完成通知和提示过期。

测试使用 [egui 离屏渲染器](../crates/jiyi-ui/tests/support/mod.rs)。CPU 路径逐帧接收纹理变化，生成截图时才光栅化网格。桌面运行时由 eframe 的 Glow 后端绘制窗口，软件渲染回退也通过系统图形驱动完成。

### 索引预算与引擎内存保护

[memory.rs](../crates/jiyi-core/src/memory.rs) 在 Linux 上优先读取 `MemAvailable`，缺失时读取 `MemFree`，再沿 cgroup v1/v2 层级取更小的可用量。无法估算时，索引预算采用 256 MiB。

索引预算按可用内存与当前索引估算占用之和计算。合计不足 1 GiB 时，扣除 128 MiB 后取一半，限制在 16 至 256 MiB 之间。达到 1 GiB 后取四分之一，最高 2 GiB。首页按空索引显示估算值。该预算只统计索引，进程还会为解析、预览和界面分配内存。

- 索引在新增或替换前核算开销，每 64 次预算检查或累计增长将超过 4 MiB 时重新采样。会话导入期间只收紧预算，可用内存低于 64 MiB 时拒绝增长。已占用空间计入上限，仍可合并开销相同或更小的记录。WPS 备份使用相同的预算检查，每份备份独立计数。
- 索引最多容纳 400 万条候选、1600 万个区段和 512 MiB 恢复依据。单条候选估算开销最多 1.5 MiB，最多 16385 个区段、16384 个解码片段和 16 个历史名称。各名称至多 4096 个字符，名称合计最多 64 KiB。恢复依据清理控制字符、双向控制符后至多 8 KiB。
- 空闲块或全区域深扫达到 `batch`、`index` 或 `candidates` 上限时，若已有结果且未到范围终点，可保存本批并从断点继续。桌面保存成功后检查余量，`Session::next_batch` 再次核对可用内存与来源，通过后才重建索引。

受 `Process::monitor_with` 监护的操作在开始时若可用内存低于 128 MiB 会返回错误。运行中约每 220 毫秒检查一次，低于 128 MiB 时暂停子进程，回到 192 MiB 且用户已解除暂停时继续。低于 64 MiB 或压力持续 15 秒时终止子进程。用户停止任务也会触发终止。界面的动效阈值独立于这些任务控制阈值。

### 文件系统元数据预算

[budget.rs](../crates/jiyi-core/src/engine/budget.rs) 为每次引擎调用中的每个卷建立共享计数器。下表中 `S` 为卷大小，单位为字节。各预算按计算值取上下限，顺序特征扫描另按窗口控制。

| 计数项 | 计算值 | 下限 | 上限 |
| --- | --- | --- | --- |
| 元数据读取量 | `16 × S` | 128 MiB | 16 GiB |
| 目录处理量 | `2 × S` | 32 MiB | 1 GiB |
| 解析与探测次数 | `S / 32` | 1,048,576 次 | 134,217,728 次 |

引擎保留首次超限原因，即使解析器尝试读取备用节点也会在本轮结束时报告 `reads` 或 `probes`。应用保留此前已发布的断点与候选，提示按分区扫描或缩小深扫范围。

## 配置、打包与更新

### Linux 桌面工作区

桌面入口先建立单实例通道，再初始化 [runtime::Workspace](../crates/jiyi-app/src/runtime.rs) 和 eframe。安装模式和 Live 内存模式都依次检查 `/run/user/<uid>`、`/dev/shm`、`/tmp`，在可写的 tmpfs 或 ramfs 上创建私有目录。候选目录须由当前用户拥有且禁止组和其他用户写入，或由 root 拥有并设置粘滞位。找不到合适位置时，桌面启动会返回错误。正常退出时 `Drop` 尝试清理工作区，`persistent` 阻止将需保留的输出放入工作区。

- 将 `XDG_CONFIG_HOME`、`XDG_CACHE_HOME`、`XDG_DATA_HOME`、`XDG_STATE_HOME` 分别指向工作区内的子目录，X11 的 `XCOMPOSECACHE` 也指向其中的缓存目录。将 `TMPDIR`、`TMP`、`TEMP` 指向工作区。
- 设置 `GSETTINGS_BACKEND=memory`、`GIO_USE_VFS=local`，通过 `MESA_SHADER_CACHE_DISABLE=true` 和 `__GL_SHADER_DISK_CACHE=0` 关闭 Mesa 和 NVIDIA 的着色器磁盘缓存。
- 安装模式在重定向前记录原配置目录。优先采用绝对路径 `$XDG_CONFIG_HOME/jiyi-recovery/`，其次采用绝对路径 `$HOME/.config/jiyi-recovery/`。两者均不可用时，保存设置会提示错误。Live 模式由 `--live` 或系统启动参数触发，便携启动器 [start.sh](../packaging/start.sh) 自动添加 `--live`。

读取镜像、浏览目录和校验副本时优先使用 `O_NOATIME`。权限受限时可能回退到普通只读访问，文件系统会按挂载策略处理访问时间。交换、休眠、系统日志、桌面服务和剪贴板历史仍可能将信息写入磁盘，异常退出也可能留下临时文件。

### 单实例与启动请求

[instance.rs](../crates/jiyi-ui/src/instance.rs) 在内存文件系统的 `jiyi-<uid>` 目录中绑定 `gui.sock`。私有目录须归当前用户且权限为 `0700`。进程通过目录锁串行处理发送、失效套接字清理和绑定，退出时核对所有者、类型和 inode 再移除本次绑定的套接字。macOS 开发版使用系统临时目录中的私有子目录。

Linux 通过 `SO_PASSCRED` 接收发送者凭据，接受同一用户发来的两字节数据报，内容为运行模式和操作编号。窗口每帧最多处理 16 个请求。已有弹窗、任务运行中或启动尚未完成时，请求只唤起窗口。安装模式与 Live 之间的切换需要退出后重新启动。跨实例请求读取 WPS 备份目录时，当前窗口要求确认。

### 配置与同意记录

两种桌面模式每次启动均使用浅色。主题切换和关闭指引只影响当前窗口。运行日志在内存中保留最近 1000 条，包含任务耗时。错误提示和日志默认使用摘要，记录原始异常需要在本次运行中单独确认。用户主动保存会话、制作镜像、恢复文件或导出报告和日志时，程序将文件写入所选目录。

| 操作 | 保存行为 |
| --- | --- |
| 桌面同意协议 | 默认本次有效。安装版勾选“在本机记住同意”后写入 `consent.json`。复用记录时核对标识 `org.jiyi.recovery.consent`、条款版本 `2`、协议与隐私政策合并正文的 SHA-256 及非空同意时间。保存失败时本次同意仍有效。 |
| 命令行 | 常规操作使用 `jiyi-recover --agree 命令` 表示本次同意。安装模式显式执行 `jiyi-recover accept-license --agree` 可保存与桌面共享的同意记录。桌面启动时有有效记录可跳过协议和指引。Live 模式逐次确认。 |
| 版本更新 | 安装版在设置中勾选并保存后才启用自动检查。`updates.json` 只接受 `{"schema":1,"automatic":true}`。关闭并保存会删除该文件。Live 模式暂停更新。 |
| 清除本地设置 | 安装版确认后依次删除 `updates.json` 和 `consent.json`。文件缺失时继续，遇到其他删除错误时提示并保留窗口，清理成功后退出。 |

### 打包和更新

[架构和版本映射](../packaging/deb.rs) 由打包工具和更新检查共用。`xtask` 从同一目录选取桌面、命令行和授权助手，检查 ELF64 机器类型、字节序和 ABI。目标包括 x86_64、ARM64、LoongArch64 LP64D 对象 ABI v1，以及 MIPS64 N64 小端和大端。DEB 版本为 `0.1.5-1`。`libc6` 依赖下限根据动态符号提高，LoongArch64 起点为 2.36，其余目标为 2.28。

[更新组件](../crates/jiyi-app/src/update.rs) 仅从 `backkomtom/jiyi-recovery` 查询公开发布信息。默认手动发起。显式启用自动检查只查询版本，不下载附件。问题反馈在浏览器打开固定的 GitHub Issues 地址。

1. 启动检查及默认的手动检查请求 `/releases/latest`，只接受稳定版。手动勾选包含 Beta 后，读取最近 10 个 Release，跳过草稿，仅接受 `vX.Y.Z-Beta-N` 和标记为非预发布的 `vX.Y.Z`。选项仅本次运行有效，改变选项会清除前一次的更新候选。程序核对 CPU、字节序与本机 dpkg 架构，用 `dpkg --compare-versions` 选择更高且兼容的版本，同版本优先本机架构包。
   对选定版本比对 GitHub 提供的 `release-public.pem` 有效 SHA-256 和本机公钥文件指纹。不符时中止，自动检查也提醒用户查看覆盖安装说明。远端摘要只用于提前预警，缺失时仍执行后续验签。
2. 选择下载后，请求同一发布的 DEB、`SHA256SUMS` 和 `SHA256SUMS.sig`，大小上限分别为 32 MiB、1 MiB 和 8192 字节。用已安装的公钥验证清单签名，核对摘要、文件名、包名、版本、`X-Jiyi-Channel: 1` 和架构。通用包还须在 `X-Jiyi-Architectures` 中列出本机架构。
3. 核验材料位于内存工作区。确认安装后，程序重新核验暂存副本，再通过 `pkexec` 请求系统授权。系统安装的 `jiyi-recover` 从标准输入接收限长的包和签名材料，在 `/run` 下的管理员私有目录中重新验签、核对摘要与包元数据。Beta 包通过 `--install-beta-update` 传递选择，`--install-update` 只接受稳定版。下载、复核或授权安装阶段若发现签名或摘要不符，桌面端提供指向项目 Releases 的固定链接。暂存对象释放时清理私有目录。DEB 的 `preinst` 在升级时要求已安装的软件包属于同一发布通道。
4. 默认由 APT 安装。下载核验后先用 `apt-get -s check` 检查现有依赖。如果 APT 明确报告其他包缺少依赖，且涉及的包中没有辑佚，程序会核对已安装的辑佚是否已配置、未锁定、与运行版本一致、属于通道 1，并比对两版架构与软件包关系字段。全部符合时，确认框提供“仅更新辑佚”。用户确认后，助手收到 `--single-package`，再次检查条件，在私有目录中用 `dpkg --no-act --install` 模拟成功后才安装这一个 DEB。检查失败即停止。APT 安装失败后不会自动改用 dpkg 重试。
5. 桌面端用 `dpkg-query` 复核目标版本、架构、通道和配置状态。助手返回异常但目标包已配置时提示安装完成并显示警告。系统诊断只保留末尾片段，开启原始异常信息后才显示。

`xtask` 生成 `SHA256SUMS`，发布签名由维护者单独完成。

构建、打包和更新签名命令见[构建与发布](BUILDING.md)。测试入口、CPU 离屏检查和目标机验收步骤见[测试指南](../TESTING.md)。
