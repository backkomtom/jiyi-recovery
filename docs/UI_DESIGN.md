# 辑佚数据恢复桌面界面与动效

桌面端以 egui / eframe 绘制。每次启动使用浅色，默认窗口为 1400 × 900，最小尺寸为 1120 × 720，尺寸按逻辑像素计算。顶栏提供磁盘恢复、WPS 历史备份和校验恢复结果三个入口，右侧显示只读或内存模式，并提供外观、指引、日志与设置窗口。

![浅色首页](screenshots/08-light-home.png)

## 新手指引

启动时如需确认协议，阅读《用户协议》和《隐私政策》，勾选同意后点击“同意并继续”。默认仅本次有效。安装版可另选“在本机记住同意”，保存失败时会提示本次同意仍有效。桌面与 CLI 共用同意记录。升级至第 3 版条款时，持有第 1 版或第 2 版同意记录的用户需重新确认。记录的格式标识、条款版本、合并正文摘要和同意时间通过检查后，下次启动可跳过协议和指引，直接进入主页。Live 模式每次启动都需确认协议。

协议、隐私政策和第三方声明正文可滚动、选择和复制。弹窗打开时，焦点和操作限于弹窗内。按 Esc 先收起下拉菜单，再关闭允许取消的弹窗。协议窗口须选择同意或退出。较长的确认信息可单独滚动，操作按钮留在底部。

[四步指引](../crates/jiyi-ui/src/dialogs/guide.rs) 依次介绍选择来源、扫描文件、恢复文件和校验副本。点击横向导航可直接跳转，也可用底栏逐步前进或返回。标题图与首页复用同一套盘片纹理，操作说明按文字高度排版，底栏独立占位。跳过或关闭指引只影响当前窗口，点击顶栏的书本图标可重新打开。

| 默认窗口 · 浅色 | 1120 × 720 · 深色 |
| --- | --- |
| ![浅色新手指引](screenshots/23-guide.png) | ![小窗口中的深色新手指引](screenshots/24-guide-small-dark.png) |

## 来源与扫描

[首页](../crates/jiyi-ui/src/pages/home.rs) 将来源和扫描配置放在同一个窗口。左侧摘要显示路径、容量、文件系统与介质，设备表按实际探测结果列出挂载位置和 TRIM 信息。长路径收起显示，指针悬停时显示完整路径。系统盘、挂载中、等待载入会话和容器识别分别使用对应的提示与操作。

右侧按来源能力启用快速扫描、空闲块深扫和全区域深扫。更改恢复场景会重新计算预设，手动选择扫描方式或应用深扫范围后回到自定义。保存的范围与断点优先。下方显示可用内存、索引预算和当前可执行的操作。

选择物理设备后，确认窗口列出路径、容量和型号。点击“只读打开”后，系统可按需请求管理员授权。已挂载的分区仍可能收到系统写入。打开新镜像、载入会话或切换备份目录将替换未保存结果时，程序先请求确认。容器探测在后台进行，卷解锁失败后可用原来源重试。

![深色首页](screenshots/01-home.png)

### 文件与目录选择

[内置选择器](../crates/jiyi-ui/src/filepick.rs) 的位置栏支持绝对路径、相对于当前文件夹的路径和 `~/`。回车进入目录，打开文件时也可直接输入完整文件路径。目录分批读取，底栏显示已列出项数。读取结束后按目录优先、名称排序，保留已选路径。文件名含非 UTF-8 字节时，从列表选择会沿用原始路径。

- “显示隐藏项”控制以点开头的文件与目录。打开镜像、会话等默认按后缀过滤的文件时，可勾选“显示所有文件”。
- 选择目录时，底栏预览选中的子目录或当前目录。保存文件时，若省略扩展名，选择器会按用途补齐。名称已占用时，提示留在选择器内，可直接改名。

## 深扫选项

选中深度扫描后，在“扫描设置”右上角打开[深扫选项](../crates/jiyi-ui/src/dialogs/scope.rs)。左栏列出 11 类文件和格式数，右栏支持按扩展名搜索。切换类别时保留已选格式，“全选本类”和“清空本类”只影响当前分类。下方汇总跨类勾选，清空全部选择后恢复扫描所有支持格式。

格式区按可用高度排版。默认窗口每行五项，1120 × 720 窗口每行六项，超出可见行数时上下滚动。全区域深扫中，星号标出依赖目录记录的扩展名。空闲块模式仅列支持内容识别的扩展名。偏移框等宽，起点包含在扫描范围内，终点排除在外。起始对齐可选任意位置、512 字节或 4096 字节。输入不合规时，字段名和原因显示在对齐选项下方，底部操作按钮位置固定。

| 默认窗口中的全部文档格式 | 小窗口中选择两种格式并限定范围 |
| --- | --- |
| ![深色深扫选项](screenshots/13-scope.png) | ![浅色深扫选项](screenshots/21-scope-light.png) |

## 扫描任务

[任务页](../crates/jiyi-ui/src/pages/task.rs) 从实时扫描快照或任务计数器获取数据。已知总量时，圆环、进度条和百分比共用同一个进度值。图表保留最近 56 个速率采样点，暂停时停止加入样本，恢复后从当前读数重新计时。

| 阶段 | 用户看到的进度 |
| --- | --- |
| 主扫描 | 按选定范围显示已处理字节和总量。范围从非零偏移开始时，进度扣除起始偏移。 |
| 补扫受限区域 | 按本轮待补扫区间的有效字节总数计算百分比，显示已补扫区域数。跳过区间之间的空隙和上次断点前的部分。 |
| 核对原名 | 显示当前卷、卷内位置和已核对记录数。总量未知时用短条在轨道两端往返提示任务仍在运行，暂停、等待内存或动效关闭时显示三个静态圆点。可点击“直接查看结果”结束本轮核对。 |

![任务进度与扫描速率](screenshots/07-task.png)

### 实时结果

扫描期间点击“实时结果”，可按文件名、扩展名、历史名称或恢复依据搜索。实时结果与结果页都支持空格分词，忽略英文大小写并兼容全角英数字。全部关键词须同时匹配同一个字段，例如同一条历史路径。应用筛选条件后，弹窗分别显示匹配数和已发现数。查询与预览在后台执行。连续修改搜索词时，界面在当前查询返回后按最后一次输入刷新。点击候选后先显示“正在读取预览…”。遇到查询超时，可缩小搜索范围或稍后刷新。

每页最多显示 10 项，单页复制量限于 4 MiB。区段很多的文件可能使一页少于 10 项。底栏显示实际序号范围，下一页从本页最后一项之后继续，上一页返回此前的起点。修改搜索词或切换“包含现存文件”会回到第一页。原名核对改变匹配数量时，超出范围的页面会退回到仍有结果的位置。

### 停止、分批和退出

- 支持原名查找的深扫可勾选“停止后核对原名”。点击“停止并查看结果”后，程序按此选择处理已有候选。核对期间仍可暂停或点击“直接查看结果”。补扫受限区域有独立断点，可停止后继续。
- 启动扫描、检查文件结构或开始下一批时，若检测到可用内存低于 128 MiB，界面提供“重新检查”和“返回”。运行中因内存压力暂停的扫描显示“内存不足，自动等待”。
- 深扫本批结果已满且范围内仍有剩余数据时，打开“恢复工具 → 保存本批并继续”。保存成功后程序复查内存和来源，通过检查后才从断点开始新一批。若此时提示内存不足，点击“返回”仍可查看本批结果。遇到元数据读取或解析上限，可保存会话，改按分区扫描或缩小深扫范围。
- 扫描中断且已有候选或断点时，界面将它们标记为未保存。任务运行中或有未保存结果时，关闭窗口会弹出确认。选择“返回”可回到原页面或弹窗。选择“停止并退出”会请求停止当前任务，未保存的内容会随窗口关闭而丢失。

## 筛选、预览与校验

结果视图用三栏组织文件树、候选记录与预览。左侧可切换文件类型和原目录，右侧可核对内容、恢复依据与十六进制。底部集中显示勾选数量、容量、检查和导出操作。校验页用文字与颜色共同表示通过、摘要不符、缺失和其他异常，详情保留文件相对路径及核对值。

磁盘恢复默认选择“已删或未知”。只有文件系统已确认现存的记录会隐藏，仅有文件特征或状态未知的候选仍可查看。实时结果在搜索和分页前应用同样的筛选，点击预览时沿用原始候选编号。

- 在结果页选择“全部结果”或“现存文件”，或在原目录、实时结果中勾选“包含现存文件”，即可查看现存记录。
- 切换筛选保留已勾选的文件，包括已勾选后又被隐藏的现存项。底栏显示已选总量。原目录按完整路径组织，其余候选可通过部分路径、未找到原名等入口查看。
- WPS 历史备份独立显示各版本。修改筛选会回到第一页，勾选变动计入未保存状态。每次打开新的版本对比时，左右两栏分别初始化显示选项。
- 命令行默认列表、完整会话和报告清单 `manifest.json` 保留完整索引，可能包含被隐藏或未勾选的文件名及路径。单独导出报告时，`report.html` 展示前 1000 条候选。

[文件列表](../crates/jiyi-ui/src/pages/file_list.rs) 为勾选框预留 44 点宽的独立点击区域，距行左缘 13 点，距文件图标 15 点。点击图标或文件名可更新右侧[预览](../crates/jiyi-ui/src/pages/preview.rs)。窄窗口将目录放在文件名下方，长名称保留首尾。扫描结果和 WPS 备份每页显示最多 40 项，换页保留勾选。底栏与主区域的垂直间距固定为 14 点。

预览在后台读取。PNG、JPEG 和 BMP 图片通过尺寸与解码检查后，生成最长边至多 720 像素的缩略图。可用内存低于 144 MiB 时，预览内容限于前 768 字节。重新扫描发现同一区段的抽样已变化、候选被替换时，程序会清除该候选的旧勾选并提示重新核对。

![浅色主题下的文件筛选与预览](screenshots/20-light-results.png)

| 结果与预览 | 小窗口中的两行文件信息 |
| --- | --- |
| ![结果列表](screenshots/02-results.png) | ![1120 × 720 的结果页](screenshots/22-results-small.png) |

![核对导出的副本](screenshots/03-verify.png)

### 结果筛选

在结果页点击“筛选”。[结果筛选](../crates/jiyi-ui/src/dialogs/filters.rs)和[深扫选项](../crates/jiyi-ui/src/dialogs/scope.rs)共用分类栏、格式选项和底部操作区。结果页根据当前目录或分类、搜索词、文件状态和“只看已选”的范围，按文件数量从多到少列出实际找到的扩展名。结果页空闲且没有打开弹窗时，Ctrl+F 可聚焦搜索框。

1. 在左栏选类别，右侧可跨类勾选格式。“全选本类”保留其他类别的选择，“清空已选”清除扩展名限制。也可以直接输入 `txt, csv`，输入时忽略大小写。其他类型最多列出 512 种扩展名，未列出的扩展名可以手动输入。
2. 可同时指定原目录、文件大小、恢复等级和结构检查结果。原目录包含子目录。大小只填整数时按 MiB 计算，也可写成 `512 KiB` 或 `2 GiB`。支持 B、KiB、MiB、GiB 和 TiB。最小值大于最大值时，先修正范围再应用。
3. 底部显示匹配数、当前范围的总数和保留的文件勾选数。候选超过 2 万项时，输入停顿约 180 毫秒后更新计数。点击“应用”更新列表，悬停在工具栏的筛选按钮上可查看生效条件。点击“取消”放弃本次修改。“重置筛选”立即清除弹窗中的条件并返回列表，保留外层的搜索和分类。点击结果页工具栏的“重置”可一起清除搜索和筛选。

| 浅色 · 1400 × 900 | 深色 · 1120 × 720 |
| --- | --- |
| ![组合筛选与匹配数预览](screenshots/26-filters.png) | ![小窗口中的结果筛选](screenshots/27-filters-small-dark.png) |

### 保存与载入

完整会话载入成功后替换当前列表，并恢复文件中保存的勾选和断点。只接受带有辑佚 v1 标识的 `.jiyi` 文件。会话末尾被截断且存在完整记录时，界面提示“会话不完整”。选择“载入完整记录”仅导入此前的有效候选，清空选择和断点。点击“取消”结束本次载入请求。导入超过内存预算时可改选较小的会话。

恢复文件、保存会话和导出报告时，若块设备与目标同盘或无法确认物理磁盘关系，界面会提示风险。勾选知晓风险后才能选择“仅本次继续”。制作镜像时，目标映射无法确认或目标依赖来源设备会阻止写入。普通镜像失败后若临时文件清理出错，界面会提示检查目标目录中的 `disk.img.partial`。容错镜像可用 `rescue.map.json` 从原来源续作。

## 运行模式、日志与更新

Linux 两种桌面模式均要求可写的 tmpfs 或 ramfs。临时目录、图形缓存以及单实例通道的处理见[桌面工作区](ARCHITECTURE.md#linux-桌面工作区)。重复启动会唤起已有窗口，任务或弹窗占用窗口时优先保留当前操作。通过另一次启动请求打开本机 WPS 备份目录时，当前窗口会要求确认。切换安装模式与 Live 模式需先退出当前窗口。

“运行日志”在内存中保留最近 1000 条事件，包括任务耗时。错误默认显示摘要。开启“记录原始异常信息”需单独勾选确认，之后的错误提示和日志可能包含路径、文件名或设备标识。关闭此开关后，可用“清空”删除窗口内已有记录。两种模式都可“复制所选”或“导出全部”，分别交给系统剪贴板或保存到指定文件。

### 设置、更新和反馈

点击顶栏最右侧的圆形信息图标即可进入设置。“运行环境”按实际系统和处理器显示。

- 点击“检查更新”默认查询稳定版。勾选“手动检查时包含 Beta 测试版（仅本次运行）”后也会查询 Beta。切换选项会清除上次结果，启动检查只查稳定版。仓库不可访问或网络不可用时，界面会提示无法读取发布信息。
- 检查到适用版本时，若 GitHub 提供公钥文件摘要，程序会提前与本机公钥指纹比对。不符时会暂停更新并提示核实公钥，详见[换钥与覆盖安装](../README.md#更新与签名异常)。
- 发现适用版本后可点击下载并验证，核验通过后再选择“暂不更新”或“安装更新”。安装前程序重新核验暂存副本并请求系统授权。签名验证失败或摘要不匹配时，“前往 GitHub 重新下载”会打开项目发布页。
- 勾选“启动时自动检查更新”并保存后，程序在启动时查询版本。取消勾选并保存会删除更新设置。“清除本地设置”经确认后删除本地同意记录与更新设置并退出。Live 模式暂停联网更新、外部链接和设置写入。
- “GitHub Issues”在系统浏览器中打开项目问题页。应用只传递固定链接。公开反馈请先脱敏，隐私请求和漏洞报告请使用[私密渠道](../SECURITY.md)。

## 外观和资源

配色在 [theme.rs](../crates/jiyi-ui/src/theme.rs) 集中定义，按钮、进度、文件分类、输入控件和状态提示共用 [widgets.rs](../crates/jiyi-ui/src/widgets.rs)。右侧主题开关左边为太阳图标和“浅色”，右边为月亮图标和“深色”。本次选择保留在内存中。

文字按钮、图标按钮和勾选框向 egui 提供控件角色、名称与可用状态，勾选框另提供选中状态。图标按钮以提示文字作为名称，键盘聚焦时显示边框。

| 用途 | 深色 | 浅色 |
| --- | --- | --- |
| 窗口 / 面板 | `#07090D` / `#141922` | `#EFF3F9` / `#FFFFFF` |
| 主文字 / 辅助文字 / 次要信息 | `#F2F7FF` / `#A1B1C6` / `#8596AD` | `#11203B` / `#526580` / `#5B6B83` |
| 选中 / 速率与只读标识 | `#67B6FF` / `#45E0D3` | `#225BDD` / `#007D88` |
| 通过 / 提示 / 错误 | `#42DDA3` / `#FFBF67` / `#FF8091` | `#007957` / `#AD5907` / `#CD3249` |

西文与数字用 Inter，中文用 Noto Sans SC 子集，等宽区域用 JetBrains Mono。程序将字体、图标与品牌图像编入二进制，初次使用某套盘片图时才解码并缓存对应纹理。图标以透明底单色 PNG 绘制，跟随主题着色，源图保存在 [icons](../crates/jiyi-ui/assets/icons)。

### 编辑图标

[应用图标](../assets/design/jiyi-appicon.ai) 将“辑佚”的拼音首字母 J 和 Y 连成一本展开的书，右侧青色书页代表找回的数据。512 × 512 画板上有三个可独立编辑的图层，分别是钴蓝底板（Cobalt）、白色连笔（Joined JY）和青色书页（Recovered leaf）。

修改标识后，在 [icons](../crates/jiyi-ui/assets/icons) 中同步更新 `appicon.svg` 和 `logo.svg`，并在 [brand](../crates/jiyi-ui/assets/brand) 中分别导出 512 × 512 的 `appicon.png` 和 128 × 128 的 `logo.png`。导出时保留圆角外的透明区域。

[界面图标](../assets/design/jiyi-interface.ai) 使用 68 个按功能命名的图层，图层名与 SVG 文件名对应。图标按 24 × 24 网格设计，导出为 128 × 128 的透明底白色 PNG，运行时由主题着色。两份 AI 文件均采用传统 Illustrator 兼容的 PostScript 矢量格式。

![应用标识和界面图标总览](screenshots/25-icons.png)

## 动效何时启用

[MotionPolicy](../crates/jiyi-ui/src/motion.rs) 在首帧绘制前检查资源。运行中，界面按需绘制时约每秒重新读取 CPU 和内存状况。Linux 估算同时考虑一分钟平均负载、正在运行的任务数、可用并行度和内存控制组余量。

| 条件 | 显示方式 |
| --- | --- |
| 内存模式、软件渲染，或设置 `JIYI_REDUCE_MOTION=1` | 本次运行始终静态 |
| 资源读数缺失、可用并行度低于 2、可用内存低于 512 MiB、每核负载达到 0.85，或引擎报告内存压力 | 直接显示目标状态，停止动画刷新 |
| 压力解除、可用内存至少 768 MiB 且每核负载低于 0.70 | 后续交互恢复动效 |

资源充足时，来源切换触发约 1.3 秒的盘面扫光，主题用 350 毫秒过渡，页面切换用 300 毫秒过渡。任务运行时可看到进度流光与扫描卡片外框的亮度变化。低资源模式下进度、计时、任务按钮和错误提示保持可用，进度页约每 250 毫秒更新一次，工作线程完成后主动唤醒界面。

## 快照与插图来源

截图使用合成数据，由 [snapshots.rs](../crates/jiyi-ui/tests/snapshots.rs) 和 [interact.rs](../crates/jiyi-ui/tests/interact.rs) 调用应用的实际页面绘制。默认 CPU 离屏渲染，原始输出在 `target/snapshots/`。小窗口、暂停、主题和静态交互复查步骤见[测试指南](../TESTING.md#离屏界面与动效)。

[深色盘片](../crates/jiyi-ui/assets/brand/platters.png) 和 [浅色盘片](../crates/jiyi-ui/assets/brand/platters-light.png) 由 AI 图像生成工具分别生成，按原比例缩小为 1200 × 400 和 1200 × 413 像素的 PNG。文字、按钮和盘面扫光由 Rust 绘制。

### 深色盘片提示词

```text
Use case: product-mockup. Create a luxurious, technically accurate industrial design hero photograph for a disk recovery desktop app in dark mode. A super-wide, full-bleed panoramic 3:1 studio image, 2112x704. Art directed macro product shot of a SINGLE exposed spinning hard drive platter seen obliquely from above, its round center spindle with six precise tiny retaining screws, concentric brushed polished metal and a beautifully machined perforated silver read/write actuator arm sweeping diagonally in from the right. The stylized surface is an extraordinary deep sapphire-blue mirror with fine luminous cyan concentric data tracks and ONE narrow fan of hundreds of tiny crisp blue square pixels gently lifting off the back edge as data is recovered. A thin glint of cool white at the head. Strong chiaroscuro, elegant electric blue radial reflections across the record, subtle violet edge reflections, titanium details that look tangible, dark midnight blue-black studio surroundings. Modern, exceptionally clean and restrained technology advertising, razor sharp, beautiful even at small size. Keep the spindle centered at 62% of image width and 53% of height, platter fills most of the RIGHT two thirds, lower rim may extend out through bottom edge, actuator pivot just inside the right edge. Keep the LEFT 32% absolutely quiet, empty and uniformly very dark ink navy blending into shadows; it is needed to overlay text later. One single immersive photograph, no text or letters, no numbers, graphics, branding, watermark, badges, frames, wireframe background or UI. Avoid a stack of disks, optical disc, vinyl, turntable, outer case and busy cables.
```

### 浅色盘片提示词

```text
Use case: product-mockup. Luxurious, technically precise industrial design hero photograph for a disk recovery desktop app in WHITE LIGHT MODE. Super-wide, full-bleed panoramic 3:1 high key studio image 2112x704. Art directed macro product shot of a SINGLE exposed spinning hard drive platter seen obliquely from above, round center spindle with six precise tiny retaining screws, concentric brushed polished metal and a beautifully machined perforated silver read/write actuator arm sweeping diagonally in from the right. The surface is a brilliant glacier silver mirror with rich cobalt sky blue iridescent reflections, fine vivid electric blue concentric data tracks and ONE narrow fan of hundreds of tiny crisp azure square pixels gently lifting off the back edge as data is recovered. A bright clean white glint at the head, cool soft shadows, saturated blue highlights, polished silver and titanium hardware that looks tangible, luminous white studio surroundings. Modern, exceptionally clean and restrained technology advertising, razor sharp and beautiful even at small size. Keep the spindle centered at 62% of image width and 44% of height, platter fills most of the RIGHT two thirds, lower rim may extend out through bottom edge, actuator pivot just inside the right edge. Keep the LEFT 32% absolutely empty uniform pure paper white blending into shadows; it is needed to overlay text later. One single immersive photograph, no text or letters, no numbers, graphics, branding, watermark, badges, frames, wireframe background or UI. Avoid a stack of disks, optical disc, vinyl, turntable, outer case and busy cables.
```
