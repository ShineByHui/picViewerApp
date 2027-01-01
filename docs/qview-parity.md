# 功能概览与 qView 差异对照

> 返回 [README](../README.md) · 架构与设计见 [architecture.md](architecture.md) · 代理约定见 [AGENTS.md](../AGENTS.md)

> **阶段说明（2026-12-27 定案）**：qView 功能对齐已完成，项目进入自主演进阶段。后续功能、
> 行为取舍与缺陷修复以本项目自己的判断和用户需求为准，不再参考 qView 的源码或行为。本文件
> 保留为功能清点与历史差异记录；「已知差异 / 工程债」不再等同于待补缺口，是否处理由本项目
> 自行决定。

## 功能概览

### 查看器

- **格式**：JPEG/PNG/GIF/WebP/TIFF/BMP/ICO，以及 `image` 内置的 PNM 家族、TGA、HDR、EXR、
  Farbfeld、QOI；纯 Rust 解码 HEIC/HEIF、JP2/J2K、JXL、AVIF；SVG/SVGZ
  （`usvg` + `resvg` 直接栅格化）；EXIF 方向校正。扩展名清单由
  `detect.rs::SUPPORTED_EXTENSIONS` 单一维护，Open 对话框过滤器、安装器文件关联与
  `is_image_path` 由测试守护一致（`image` 不能解码的 `.pfm`/`.dds` 不声明）。
- **色彩**：读取内嵌 ICC（含 JXL/JP2 的容器 profile 与 AVIF 的 `colr` box）。macOS 把窗口的
  CAMetalLayer 标记为 Display P3 工作色域，图片像素和 UI 颜色都转到 P3
  （`AutoDetect`/`Disabled` 直接转，`Srgb` 先裁剪到 sRGB 再转），再由 Core Animation 映射到
  实际显示器 profile。Windows/Linux 的 surface 是未标记的 sRGB 层，工作色域即 sRGB，内嵌
  ICC 统一转到 sRGB（`Display P3` 模式在这两个平台退化为 sRGB）；未标记图片按 sRGB 处理。
- **动画**：GIF / 动态 WebP / APNG 逐帧控制（暂停、下一帧、速度 ±25%、重置）；
  APNG 支持 `dispose_op`/`blend_op`；超过 128 MiB 走按需解码（6 帧窗口 + 解码线程）。
- **视口**：缩放 / 平移 / 原始尺寸 / 适应窗口；滚轮、拖拽、双指捏合、中键；
  `scrollzoom`、`fractionalzoom`、`cursorzoom`、`scalingtwoenabled` 等设置生效。
  离散缩放命令（放大/缩小、适应窗口、100%、百分比输入、中键重置）与导航器点击跳转带
  120–140ms 缓动（缩放按对数空间插值，锚点不漂移）；拖拽平移松手后按最近 80ms 的指针速度
  做指数衰减惯性（撞图像边界即停，无回弹）；滚轮与双指捏合保持即时响应。动画只影响绘制，
  重采样/代理判定仍只看目标值（一条命令触发一次）；测试环境直接落位。
- **适配模式**：Fit whole image / Fit height / Fit width；窗口缩放后保持。
- **窗口尺寸**：`windowresizemode` 为 1/2 时按图像尺寸调整，受最小/最大屏幕百分比限制；
  计算时扣除标题栏/边框和菜单栏，百分比相对整屏、以可用区域为上界（对齐 qView `resizeWindow`）。
- **文件夹导航**：Name（自然排序）/ Modified / Created / Size / Type(MIME) / Random /
  Date Taken（本项目新增：EXIF `DateTimeOriginal`，默认最新在前，与 Modified/Created 的
  升降序语义一致；缺失或无法解析时回退文件修改时间，仍按文件名升序打破并列）。
  拍摄时间只读取文件头而不整图解码：JPEG 读扫描前的 APP1、PNG 读 `IDAT` 前的 `eXIf`、
  WebP 读 `EXIF` 块、TIFF 读文件前 256KB 内的 IFD；HEIF/HEIC 只跳读顶层 box 头找到 `meta`，
  解析其中的 `iinf`/`iloc` 后按偏移只读 Exif 条目（`meta` 上限 1MB、Exif 上限 256KB，
  支持文件偏移与 `idat` 内嵌两种存法），不读图像数据；AVIF/JXL/JP2/SVG/GIF 不读 EXIF，
  直接回退修改时间。解析失败一律回退修改时间。
  其中 Created 在文件系统不提供出生时间时回退修改时间，不静默退化为文件名排序；
  Type 排序默认按扩展名，开启“允许 MIME 内容检测”后内容探测与 MIME 结果在并行扫描阶段
  一次读头完成（同时用于无扩展名候选的纳入判定），不在排序阶段串行重读。
  升降序、跳过隐藏文件与 `._*`、可选 MIME 内容检测、循环、首/前/后/末/随机。
  目录扫描在后台执行；扫描复用目录枚举结果，按排序模式只读取实际需要的字段。Windows 平台
  直接使用 `FindFirstFileW`/`FindNextFileW` 返回的 `WIN32_FIND_DATA` 携带大小、创建/修改
  时间、隐藏属性与是否为目录，修改/创建/大小排序与隐藏过滤不再逐文件 `stat`（重解析点仍按
  目标 `stat`）；其他平台沿用 `read_dir` + 按需 `stat`。
  网络卷的拍摄时间与内容探测结果按目录缓存在本机（`scan-v1` 目录，键为 文件名+大小+mtime，
  缺省 TTL 14 天、上限 256 个目录/8MB，原子写入与后台清理，独立于缩略图缓存）；命中时跳过
  逐文件读头，文件变化自动失效。网络卷上的慢排序（Modified/Created/Size、Date Taken、
  Type+内容检测）先做一遍仅目录枚举的名称排序预览并立即安装，使列表与切图可用；扫描期间
  标题与视口顶部都显示「正在扫描… 完成/总数」（视口提示附「按 Esc 取消」）；完整排序
  完成后用最终顺序替换并保持当前图选中（列表标识按 revision 刷新侧边栏/图库）；
  本地目录始终单次扫描，不做预览，也不写扫描缓存。并行读取按每线程 4 个分批上报进度。
  打开与预加载共享同一个在途解码任务。
  快捷键速查浮层（`?`，本项目新增）：只读浮层按设置页同款四组（文件/查看/动画/窗口）两列
  展示当前生效键位（读取用户自定义快捷键，未绑定显示「—」）；`?` 或 `Esc` 或点击浮层外关闭，
  打开时吞掉普通按键避免误触查看器快捷键；不写入配置。
  文件夹内查找（`⌘F` / Go → Find File，本项目新增）：对已加载的列表做文件名子串匹配
  （大小写不敏感，非 ASCII 名同样适用），顶部浮层实时显示前 8 条并标出「序号/总数」，
  `↑`/`↓` 选择（选中行滚动到可见范围内）、回车跳转、Esc 或点击浮层外关闭；不重新扫描目录。
  每次按键最多取 64 条匹配，更靠后的结果需继续输入；查询超过 32 个字符时输入行显示
  「…」加末尾 32 个字符（输入框只能追加、没有横向滚动，光标必须挨着正在输入的字）。
  输入框沿用项目现有的直接按键路径，中文等需要输入法组合的名字请用 `⌘V` 粘贴。
- **图库网格（本项目新增）**：`g` 或 View → Gallery 切入，在查看器视口上覆盖整块虚拟化网格
  （132px 封面缩略图 + 文件名，按窗口宽度自动分列），会话级开关、不写入配置。滚轮滚动；
  方向键、Home/End、PageUp/PageDown 移动选中项并自动滚动到可见；Enter 或双击打开该图并返回
  单图查看，Esc 或再按 `g` 退出并保留当前图。单击只选中不打开；当前图金框、选中项用主题强调色
  边框。缩略图走独立的 gallery surface（按磁贴尺寸解码、与侧边栏同一套后台 stat/解码/失败
  记忆/LRU 缓存，不整图解码），支持单文件视图（单块磁贴）；无文件或空目录时不可用。菜单
  （右键/窗口内菜单栏/macOS 原生菜单）带勾选状态，`g` 等窗口内按键由 app 级按键拦截器优先
  于全局快捷键处理，避免方向键触发旋转或切图。
- **图片对比（本项目新增）**：`c` 或 View → Compare 进入左右双窗格对比：左窗格 A、右窗格 B
  各显示整张图，目录少于 2 张时不可用；B 默认取相邻下一张（到末尾取上一张）。对比时左侧
  缩略图侧边栏保持可见（即使设置里关了侧边栏），用来自由选图：点击某个窗格把它设为当前目标
  （目标窗格带主题色描边、其标签高亮），再点侧边栏缩略图即把该图填入目标窗格——左窗格
  导航到那张图、右窗格设为参考图；若选中的是另一窗格已有的图则两窗格互换。侧边栏高亮并
  自动滚动到目标窗格当前显示的图；`↑`/`↓` 直接切换参考图 B（跳过 A 并循环）；显式选过的 B
  会保留（切换 A 不再改动 B），B 被删除/改名或换目录后回退相邻图。两窗格同步缩放/平移
  （沿用 Sync View 的语义）：缩放按各自窗格适配比例换算（同尺寸图片逐像素对齐），平移按
  显示尺寸的同一比例映射并分别在各自窗格内钳制，在任一窗格滚轮缩放、拖拽平移、键盘缩放/
  重置都会带动两图看同一相对位置。窗格区域为窗口宽度减去侧边栏后的均分（中间 2px 分隔），
  适配比例与钳制按单窗格尺寸计算，退出对比后恢复按整窗计算并回到适配。Esc 或再按 `c` 退出；
  切换图片、删除或重命名时自动重新配对，目录失效时自动退出。对比期间隐藏导航器与属性面板，
  也不向其他窗口发布 Sync View 取景。参考图在后台用缩略图解码路径按视口像素预算
  （2–16MP）解码为单张静态首帧（EXIF 方向已校正、动画不播放），不进入全分辨率文档缓存；
  切换配对、颜色空间变化或退出时释放纹理并作废旧解码；参考图打不开时提示并退出对比。
- **放大镜 Loupe（本项目新增）**：`l` 或 View → Loupe 开关（菜单带勾选）；开启后在光标所在
  图片位置显示直径 136px 的圆形放大镜，相对当前显示比例放大 2.5×，复用当前渲染纹理不新增
  解码/纹理，不改变主视图缩放与平移；指针在图片外、侧边栏/属性面板/快捷栏上或图库/对比
  模式时不显示；镜片位置在可见视口内钳制，不遮挡侧边面板；不写入配置。
- **缩放画质**：`filteringenabled` 选择 Lanczos3 / Nearest，CPU 侧重采样
  （`fast_image_resize` SIMD，关闭 feature 时 `image::imageops::resize` 保底）；
  两轴倍率都超过 10× 的平滑缩小分两段：先 Box 面积预降到 2× 目标再用 Lanczos3
  （4–5× 实测两段反而慢 18%–41%，7× 持平，10× 以上才明显更快，阈值取 10×，
  常见适配窗口缩小走单段）；
  50ms debounce、3× 上限、接近原尺寸时跳过；动画帧使用同一套重采样，
  当前帧和下一帧在后台预缩放（4MP/帧预算，4 帧缓存），渲染线程不阻塞。
- **裁剪**：Picview 式独立裁剪窗口（⌘K / View → Crop），默认最大化打开：框选 + 8 个手柄 +
  三等分线（框外十字、框内抓手、边/角缩放光标），比例预设（无限制、原图、屏幕、1:1、4:3、3:4、3:2、2:3、16:9、9:16、2:1、1:2，
  其中「屏幕」按显示器尺寸）；
  方向键微调选区（1px，Shift 10px）、⌘A / 双击全选，工具栏显示选区尺寸与坐标；
  框选支持 ⌘Z / ⇧⌘Z 撤销与重做：一次拖拽、一次微调、一次比例切换、一次全选各算一步，
  历史保留 64 步，新操作会丢弃重做分支；没有改变选区的操作不占步（点当前已激活的比例、
  ⌘A 已全选时再按一次、方向键顶到图片边缘后继续按），否则第一次撤销看起来毫无反应；
  超大图（代理图）在后台加载全分辨率供框选预览，确认裁剪时复用这份解码；
  确认后在后台按全分辨率裁剪，窗口标题切到「预览」并显示结果（小图按 100% 显示，不放大），
  可选择 取消（返回框选）/ 图片另存为…（建议名加 `-cropped` 后缀）/ 覆盖保存；覆盖保存会二次确认（原文件无法恢复），
  确认框显示原/新文件大小、明显变大时额外提醒，JPEG 会注明质量，文件在打开后被改动时额外提示；未确认前不改写任何文件；写盘统一走临时文件 + 重命名（失败不会截断原文件，
  符号链接按目标写入、只读文件拒绝覆盖；xattr 与 ACL 在 macOS/Linux 上保留（Windows 不保留）），
  另存为/覆盖成功后查看器切到写出的文件（继承旋转清零、目录重扫），覆盖保存仅支持 png / jpg，WebP 文件裁剪后只能另存为 PNG/JPEG（**有意排除**：`image` 只提供无损 WebP 编码，重编码后体积不可控，见提交 4bf18f0 与 `overwrite_formats_exclude_webp` 测试），
  JPEG 质量沿用最近一次导出选择；重编码保留源文件 EXIF（方向标签重置为 1，`PixelXDimension` /
  `PixelYDimension` 更新为输出尺寸，IFD1 内嵌缩略图解除引用，且当 IFD1 与缩略图位于有效数据尾部时
  整段截断、不再保留编辑前的缩略图字节；布局无法安全截断时仅解除引用、其字节留在载荷内但不再被读取；
  其余标签原样写回，`MakerNote` / `SubjectArea` 等不随编辑修正；解码器读不出 EXIF 的格式如
  HEIC/AVIF/JXL/TIFF 不保留）；
  覆盖保存**保持原文件的色彩空间**：
  后台按源编码重新解码（不做 ICC 变换）、按同一旋转与选区裁剪，像素值原样写回并带上原 ICC；
  未标记文件补写显式 sRGB ICC；只有内嵌的是非 RGB profile（灰度/CMYK 解码后已变 RGB）时才退回
  工作空间 ICC（macOS 为 Display P3，Windows/Linux 为 sRGB；两者都会写入标签，不再留成无标签文件）。

### 文件与系统

- 原生多选 Open、拖拽打开（外部文件拖入窗口时显示强调色边框与淡色蒙层作为可放置提示）、
  复制/粘贴（路径 + 位图 + URL；粘贴的文本路径支持文件与目录，剪贴板有多张图片时只打开第一张并提示）、
  Reload File、Show in Finder / Show File Info、Open Recent；当前文件及所在目录通过 `notify`
  系统原生事件监听（Windows ReadDirectoryChangesW / Linux inotify / macOS FSEvents），
  200ms 去抖后比对大小与 mtime，连续两次一致才重载/重扫，避开写入半成品；网络卷或监听
  创建失败回退 500ms 轮询，窗口隐藏期间暂停并在恢复可见时补检。软件内删除到回收站后从系统
  回收站恢复，目录重扫会把文件放回列表；若当时只剩这一张图（查看器已回到空态）则自动重新打开它。
- Move to Trash / 永久删除 / Restore from Trash；`askdelete`（含 Do not ask again）与
  `afterdelete`（Move Back / Do Nothing / Move Forward；Move Back/Forward 到达边界时停在新的首/尾文件，
  Do Nothing 清空视图，与 qView 的 previousFile/nextFile clamp 行为一致）；跨文件系统的 Restore
  （rename 失败回退 copy）会尽量保留 xattr/ACL；Rename… 接通真实文件操作。
- Save Image As：导出对话框可选 PNG / JPEG、JPEG 质量与缩放百分比；写出**新文件**时继承源文件的
  xattr/ACL（替换已有文件则保留目标文件自己的元数据），默认格式跟随源文件
  （png/jpg，其余回退 PNG），JPEG 质量默认沿用上次使用的值（首次 92），并显示目标
  路径（首次使用为用户 Downloads，之后沿用上次选定/使用过的目录，可点 Choose… 改选）；
  动画导出当前帧；后台编码不阻塞界面；同名覆盖由应用内确认框二次确认；
  静态图默认保留源文件的色彩空间：源文件带 RGB 且非 sRGB 的 profile 时，导出在后台按源编码
  重新解码（跳过 ICC 变换），重放旋转与缩放后写回原 profile，超出工作色域的颜色不再丢失。
  macOS（工作色域 P3）上 sRGB 与未标记文件同样重解码以保留原像素值：sRGB 写回原 profile，
  未标记文件补写显式 sRGB ICC；Windows/Linux 的工作色域就是 sRGB，直接复用已解码像素。
  灰度 / CMYK profile / 动画 / 内存来源（剪贴板、URL）回退到工作色域，此时写入工作色域 ICC：
  macOS 为 Display P3（避免被当作 sRGB 解读），Windows/Linux 为 moxcms 生成的 sRGB（ICC v4），
  导出文件不再依赖「无标签即 sRGB」的惯例。
  EXIF 随导出一并写回：PNG 写 `eXIf`、JPEG 写 APP1，Orientation 重置为 1（写出的像素已经按源方向
  校正/旋转/镜像/裁剪过，保留原值会被二次旋转），`PixelXDimension` / `PixelYDimension` 更新为
  输出尺寸，IFD1 内嵌缩略图（仍是编辑前的原图）解除引用，位于尾部时与目录一并从载荷截断；源文件 EXIF 超过 JPEG APP1 上限
  （65,527 字节）时跳过并记 warning，编码器不支持 EXIF 时同样告警跳过而不让导出失败；
  HEIC/AVIF/JXL/TIFF/SVG 等解码器不提供 EXIF 的来源不写。导出对话框在源文件带 EXIF 时显示
  「保留 EXIF 元数据」勾选框（每次打开默认勾选，取消勾选则导出文件不写 EXIF；支持另存为与裁剪另存为）；
  裁剪覆盖不走该对话框、始终保留 EXIF；Save Frame As 使用原生保存面板、仍写回 EXIF。
  保留的 EXIF 含 GPS 与设备信息，不自动脱敏。
  Save Frame As 的原生保存面板同样遵循「上次目录 → Downloads」的默认规则。
- Open：macOS 使用 `NSOpenPanel` 只显示图片；Windows 用 comdlg32 系统对话框；Linux 优先
  `zenity`/`kdialog`，未安装时回退 GPUI 对话框，选完再按扩展名筛选并提示；
  过滤器模式大小写不敏感（相机大写 `.JPG` 等扩展名同样可见）。
- Open URL：可取消的下载窗口、64MB 上限、按魔数校验图片类型；下载字节直接解码，不写临时文件。
- Open With：macOS 走 LaunchServices 枚举（默认应用置顶、右键菜单/选择窗口显示应用图标）；
  Linux 扫描 XDG data 目录的 `.desktop` 项按文件 MIME 过滤（排除隐藏/终端项与自身），
  启动优先 `gio launch`、失败回退解析 Exec 字段码；Windows 用 `SHAssocEnumHandlers`
  枚举系统推荐应用（含 UWP，默认应用置顶），启动走 `IAssocHandler::Invoke`，
  直接选可执行文件时回退为普通启动；最多 8 个 + Other…。应用图标目前仅 macOS 提供。
- 首次启动迁移：检测到 macOS 上 qView 的偏好设置时导入 options/shortcuts/recents。
- 系统集成：隐藏标题栏、窗口几何持久化、Finder 打开事件、Window 菜单窗口列表、
  CLI `--help/--version`；Dock 右键 / Apple 菜单的系统最近项目在 macOS 上默认关闭
  （`systemrecents`，Settings → Miscellaneous 可开）。标题栏 proxy icon 仅保留在
  Windows/Linux 与 macOS 对话框（macOS 主窗口标题栏自绘后不再显示）。
- 单实例：Windows 用命名管道，macOS/Linux 用 Unix 域套接字（按用户隔离；macOS 的 socket
  固定在用户临时目录，避免 Finder 启动与终端环境的 `XDG_RUNTIME_DIR` 不一致导致双实例），
  把后续命令行启动的文件与开关转发给已运行实例，复用同一份解码缓存与设置；Finder 的打开
  事件仍由 LaunchServices 路由。通道无法创建时退化为独立进程，不阻塞启动。
- 多窗口：active-window 路由；设置实时应用到所有主窗口。View → Sync View（本项目新增）
  把缩放与平移镜像到所有主窗口：共享的是缩放比例与「相对显示尺寸的平移比例」，
  同尺寸图片完全对齐、不同尺寸保持相对取景；适应窗口状态下各窗口按自身尺寸适配；
  接收窗口把平移裁剪到自己的边界后只在本地生效，不回写发起窗口（否则可视范围大的
  窗口会把对方拉回）；切换图片不会拖动其他窗口；会话级开关，不写入配置。
- 拖拽导出（本项目新增）：图片完全可见时，在图上按下并拖出窗口，会升级为系统文件拖拽，
  可以直接拖进 Finder、邮件、聊天窗口等。左键的三种手势按此优先级：
  ⌘/Ctrl + 拖动移动窗口 → 放大状态下拖动平移图片 → 完全可见时拖出文件。
  Linux 上只有 Wayland 会话提供它（`wl_data_source`）；X11 后端没有实现，所以 X11 会话下
  `supports_file_drag_out()` 返回 false，不挂拖拽源，避免"徽标跟着指针走、松手什么也没发生"。
  窗口内画一个跟随指针的徽标（76px 深色半透明圆角底板 + 80px 通用图片图标，以指针为中心）：
  不用真实缩略图，避免与背景图片内容重复、抢注意力。GPUI 启动内部拖拽时不看修饰键，
  所以 ⌘/Ctrl 拖动（移动窗口）时隐藏徽标，否则移动窗口会闪出它；指针离开窗口、拖拽交给
  系统之后，由平台画真实文件图标。
  平台差异：macOS 与 Linux/Wayland 生效；GPUI 的 Windows 后端
  `can_start_external_drag()` 返回 `false`，因此
  `Platform::supports_file_drag_out()` 在 Windows 上为 false，**根本不挂拖拽源**——
  不出现窗口内徽标，也没有「拖了半天没反应」这种静默失败，左键保持纯查看语义
  （Windows 上导出请用「复制」或「另存为」）。

### 界面与设置

- **主窗口**：深色画布（默认 `#212121`）、4 种标题栏模式、全屏详情栏、
  标题栏 `当前位置/总数`、双击切换全屏、ESC 关闭浮层、⌘W 关闭窗口（按设置隐藏或退出）、⌘Q 退出。
  标题栏右端两个动作按钮（Picview 式交互）：幻灯片播放/停止（复用 Tools 菜单的
  ToggleSlideshow，无文件夹时禁用）、窗口置顶（ToggleAlwaysOnTop，会话级状态，不持久化）；
  按钮图标用内嵌 Lucide SVG（ISC 许可，`theme::lucide`，gpui `svg().data()` 渲染），
  View 菜单另有可勾选的 Always on Top，三平台可用。
- **原生 macOS 菜单栏**：picViewerApp / File / Edit / View / Go / Tools / Window / Help，
  菜单项、分隔线、enablement 与 qView `ActionManager` 对齐。
- **右键菜单**：自绘（GPUI 无原生 context menu API），带 Material 图标、快捷键提示、
  子菜单、悬停高亮、边缘翻转。键盘导航：↑↓ 移动（跳过禁用/分隔、循环）、→/Enter 进子菜单、
  ← 退子菜单、Enter 激活、Esc 关闭；菜单打开时方向键不再触发图片导航。菜单经 AccessKit
  暴露 Menu/MenuItem 角色、标签与快捷键，高亮行以 aria-activedescendant 上报焦点。
  Open Recent / Open With 的系统图标直接画进 32×32 位图，
  渲染后的 `RenderImage` 按路径缓存；菜单条目在打开时构建一次并复用（命令状态或语言变化才重建），
  悬停只改高亮，不再逐帧枚举 Open With 或格式化快捷键。
- **Settings**：顶部居中的胶囊分段标签 Window / Image / Miscellaneous / Shortcuts，选项集合、默认值、
  联动对齐 qView（默认值两项有意偏离，见差异表）；含颜色选择、语言选择（Apply/OK 后即时生效，无需重启）、
  38 条快捷键表。界面于 2026-12-20 现代化改版：各页为分组圆角卡片（分组标题 + 卡片内行，标签左对齐、
  控件右对齐，行间细分隔线），布尔项用右侧开关，标题栏文本与排序升降序用分段控件，下拉/数值框统一
  26px 圆角；分组按语义归类（Window 页 Appearance / Window / Interface，Image 页 Scaling / Window / Color，
  Miscellaneous 页 General / Slideshow / Files），组内顺序沿用 qView，窗口 680×640，底部为幽灵式
  「恢复默认」（快捷键页另有「全部清空」）+ 取消 / 应用 / 确定。快捷键表采用 Picview 风格（2026-11-15 实机对照）：
  按 文件/查看/动画/窗口 分组展示，「操作 / 键值」两列，键值画成圆角边框芯片，单击键值即进入录制
  （键位捕获、冲突校验、恢复默认、即时重新注册逻辑不变），卡片圆角容器内滚动。
  键盘可达（2026-12-20）：标签、开关、分段控件、下拉框、数值框、快捷键键值格与底部/浮层按钮全部
  进入 Tab 焦点序列，焦点以 2px 强调色环标示——仅键盘导航时显示，鼠标点击不出现焦点环；下拉框内边框
  固定控件描边，打开弹层时不再与焦点环叠成双层蓝框；开关与
  按钮回车/空格触发，分段控件左右（上下）方向键切换，下拉框回车/空格打开弹层、↑/↓ 移动高亮行、
  回车应用、Esc 取消，数值框键盘聚焦时边框变强调色。
  焦点环的判定（2026-12-20 补）：不能用 `window.last_input_was_keyboard()`——它在鼠标**移动**时就会
  翻成 `Mouse`，光标恰好停在对话框上时焦点环会在焦点没变的情况下消失，Tab 看起来像是跳到了看不见的
  控件（底栏的取消 / 确定最明显）。改为对话框自己记导航模态：Tab 与方向键置为键盘，鼠标**按下**
  （含空白处、下拉弹层行、浮层面板）才交回指针。
  Tab 键本身（2026-12-20 补）：GPUI 0.3 没有内置 Tab 绑定，而 `windows::rebind_keys` 每次都
  `clear_key_bindings()` 后只装用户快捷键表，所以真实按键下焦点从不移动（鼠标点哪个控件就停在哪）。
  设置窗口根节点用 `on_key_down` 自行驱动 `focus_next` / `focus_prev`：Tab / Shift+Tab 遍历，
  移动前收起打开的下拉弹层并提交正在输入的数值框；录制快捷键时 Tab 照常被录成组合键，不移动焦点。
  其余对话框没有声明 tab stop，不涉及。
  Tab 滚入可视区（2026-12-20 补）：每次 Tab 后按最小位移滚动当前页，把新焦点控件完整带进视口
  （上留 8px、下留 24px，避开底部渐隐）。四个页面各挂一个 `ScrollHandle`，换标签时各自保留滚动位置；
  控件在渲染时用 `on_children_prepainted` 记录窗口坐标下的纵向跨度，只有页面内的控件登记（标签胶囊、
  底栏与浮层不登记，不会被 Tab 拽进视口）。放得下的页面（图像页）全程不滚动。
  注意 `on_children_prepainted` 给的 bounds 已经是窗口坐标——`Window::layout_bounds` 内部已经加过
  累积的 `element_offset`；再手动加一次会把页面的滚动量算两遍，控件看起来比实际高 `|offset|`，
  折叠线以下的焦点因此被误判为"已可见"而不滚动（窗口页最后两项就停在屏幕外）。
  下拉弹层定位（2026-12-20）：弹层紧贴控件下沿（控件外框高 32px，偏移 33px）。`anchored()` 不带
  `position`/`attach` 时原点取自身布局框，即 taffy 的静态位置——落在 `relative()` 包裹层内弹层的
  在流兄弟（收起的控件）之后，于是偏移量被从控件下沿起算，弹层整整低了一个控件高度并盖住下一行。
  修法是把弹层挂到一个零尺寸绝对定位盒上再交给 `anchored()`，原点回到包裹层左上角，同时保留
  `snap_to_window_with_margin`（语言这类长列表靠它留在窗口内滚动）。
  单项恢复（2026-12-20）：与默认值不同的选项在行尾控件左侧显示蓝色浅底撤销图标按钮（Tab 可达，
  回车/空格或点击只恢复该项；判定基准与「恢复默认值」一致即 Settings::default()，幻灯片计时器按
  当前默认秒数归位），快捷键表被改动的动作在「操作」列同样显示恢复按钮；标签页不另加修改指示点。
  密度与对齐（2026-12-20）：行高 38→36、行内上下留白 5→3、分组标题间距 7→6、组间 16→14、
  页顶 6→4；图像页一屏放得下，窗口/其他页超出部分在滚动区底部以 16px 窗口底色渐隐提示而不是硬切
  （内容底部留白 18px，滚到底或整页放得下时渐隐只盖住留白）。下拉框宽度归为两档：短 180（最小/最大尺寸、
  标题栏透明度、滚动行为、文件排序、预加载、幻灯片方向、删除后行为）与长 240（窗口适应图像尺寸、
  窗口调整大小时、色彩空间转换、语言），数值框与颜色芯片维持自身宽度。
- **其他窗口**：Welcome、About、Rename…、Open URL…、删除确认、Open With、
  Export Image、下载进度。对话框配色跟随系统亮/暗外观，勾选“强制深色模式”后固定为深色
  （三平台均可在设置中切换；Welcome/About 恒深色）。
  Welcome 于 2026-12-13 有意重做，不再照搬 qView 排布：图标/版本标识行 + 24px 「欢迎」
  + 三点要点卡片 + 底部一行（左：格式支持提示，11px 折行；右：小号主按钮「选择文件打开」，
  点击后关闭问候窗口并走 Open 动作，由主窗口的打开对话框接管），窗口内容区 432×360；
  qView 是 56pt 标题 + 圆点列表、347×261。文案仍沿用同一组词条，不新增翻译。
- File Info：上游是独立对话框、7 项（Name / Type / Location / Size / Modified / Dimensions /
  Aspect Ratio，动画另加 Frames）；本项目按 Picview 属性面板做（2026-11-16 实机对照）：
  改为主窗口右侧常驻面板，信息按钮 / 菜单 / 快捷键第一次点击展开、再点收起，切图时实时刷新；
  面板宽 236，半透明深色蒙层（约 50% 不透明，Picview 实测），标签左对齐、值右对齐，
  内容为 Name / Format / Size / Created / Modified /
  Dimensions / Megapixels，文件带 EXIF/ICC 时再追加拍摄时间、色彩空间与描述文件、机身/镜头、
  焦距与 35mm 等效、ISO、光圈、快门、测光/曝光程序、闪光灯、白平衡、曝光模式/偏差。
  EXIF/ICC 由 `image_document/photo.rs` 轻量解析；未嵌入 ICC 的 RGB 图片按 sRGB 显示
  （与 Picview 及本项目颜色管线一致）。内嵌 profile 能解析但建不出变换时，像素按未标记显示，
  描述文件一行会追加「未应用」标记，不再只留在日志里。面板顶部另显示首帧直方图：圆角暗色卡片内
  画浅网格、中性亮度轮廓与 RGB 平滑曲线（二次中点曲线，渐变面积 + 细描边叠加），
  按 65,536 像素等距采样，随切图/旋转/重载刷新；统计基于工作色域（macOS 为 P3），与实际显示一致。
  采样在后台 executor 上执行（按代际丢弃过期结果），折叠后的 64 列（RGB + 亮度）与共享峰值缓存在面板里，
  重绘只读缓存，动画/幻灯片播放期间不再每帧重折通道。

## 与 qView 的已知差异

对照上游 `main@b436dff`（2026-11-07 复核）：

- 设置项：上游 `settingsmanager.cpp` 共 35 个 JSON key，`crates/core/src/settings.rs` 实现其中 34 个；
  `updatenotifications` **永久不做**（更新检查功能整体移除；2026-12-06 已清掉消息框里为更新提示
  准备的 Download 链接通路与词表中的 14 条上游更新文案）。本项目额外增加 macOS 专用的
  `systemrecents`（是否写入 Dock / Apple 菜单的系统最近项目，默认关）、`slideshowtimerdefault`
  （幻灯片默认秒数，默认 0.3 秒；「恢复默认」把幻灯片计时器重置为该配置的值，该配置本身不被重置）
  和 `navigatorenabled`（放大导航缩略图开关，默认开）、`titlebartransparency`
  （macOS 磨砂玻璃标题栏透明度百分比下拉，5% 步进，默认 20；0 不透明、100 全透明，
  旧配置的非 5 倍数作为额外选项保留；设置项仅在 macOS 且未隐藏标题栏时显示）、
  `quickbarenabled`（底部快捷操作栏开关，默认开）、`sidebarenabled`
  （缩略图侧边栏开关，默认开）和 `guidefixedsizeenabled`
  （空态引导页固定尺寸窗口，默认关；基准 544×460，关时引导页铺满当前窗口）。
- 空态引导页：上游无图时只是空背景；本项目按 Picview 实机样式做（2026-11-13 截屏对照）：
  应用图标 + 「拖放文件到这里」+ 支持格式说明、
  「选择文件打开」「设置默认打开」按钮、右上「设置」、底部最近打开缩略图横排 + 「清除最近打开」。
  缩略图后台解码按 path+mtime 缓存（解码失败按失败时的 mtime 记忆，文件变化或最近列表
  变化前不重试）；网络目录的最近条磁贴另按 path+设备尺寸+色彩模式落盘缓存 5 天，
  进入首页先读这份缓存、命中时不 `stat` 也不读取共享盘（只有缺失或过期才访问一次 SMB
  并回写），因此反复进出首页不会触发 SMB 访问。按文件夹分组、每组取最后打开的一张（文件夹按最近活动排序、
  上限 10 组，不按逐文件打开顺序铺满）。分组结果单独持久化为 `folder_recents`
  （最近 10 个文件夹各自最后打开的文件，独立于 10 条的逐文件 `recents` 维护），
  因此在同一文件夹连续浏览多张图不会把其他文件夹挤出引导页；qView 导入时从
  `recents` 派生一次。「设置默认打开」按钮已移除：macOS LaunchServices
  逐 UTI 弹系统确认框，一次点击连弹多个且无批量 API；默认打开交给系统设置与安装器文件关联。
  引导窗基准为 544×460：以 Picview 的 544×500 为参照，去掉自绘标题栏/菜单栏占位后压低 40，
  否则图标块与最近条之间空得发飘；屏幕放得下就用这个尺寸，放不下时宽高按同一比例缩小
  （只缩不放，不跟随屏幕宽高比变形，也不超过可用区域），因此各屏比例一致。最近条底色铺到
  窗口底边，缩略图在底色内垂直居中（上下各 9px），避开圆角裁切；页内图标与缩略图再按可用高度收缩，
  避免矮屏切掉最近条）、
  窗口在创建时就按该尺寸开出（不在首帧 resize：Wayland 会用一个针对保存几何的 configure
  把这步覆盖掉，表现成「设置不生效」）、
  禁止拖拽缩放（macOS styleMask / Windows WS_THICKFRAME，Linux 仅隐藏自绘resize把手），
  打开图片即恢复进入引导前的窗口尺寸、位置与最大化状态（取配置里的上次正常几何，引导尺寸本身
  不写入；配置缺失或旧版本已把引导尺寸/最大化框写进几何时，按默认 640×480 恢复，最大化框按
  最大化恢复；直接带文件启动也走同一套修复）、
  该固定尺寸行为改由
  `guidefixedsizeenabled`（Settings → Window「首屏页固定大小」，默认关）控制：不勾选时引导页
  用当前窗口大小铺满、窗口照常可缩放；勾选后才是上述固定引导窗。
- 快捷键表：上游 36 条，本项目 38 条；多出的 `crop`（Picview 式裁剪窗口，默认 ⌘K）
  与 `find`（文件夹内查找，默认 ⌘F）
  不属上游，其余 **key 完全相同**。上游 `flip` 默认 Ctrl+F（⌘F）与 `find` 冲突，
  本项目默认改为 `Shift+F`（`F` 镜像 / `Shift+F` 垂直翻转）。
- 动作库：上游 `actionmanager.cpp` 有 42 个 action；`about`/`welcome`/`clearrecents`/
  `openwithother`/`fullscreen`/`toggletitlebar` 在两边都只是菜单动作，不进可重绑定快捷键表。
  本项目另多 `ToggleAlwaysOnTop`（标题栏按钮 + View 菜单勾选项）、`Crop`
  （Picview 式独立裁剪窗口，菜单项 + 快捷键）、`FindFile`（文件夹内查找）
  与 `ToggleSyncView`（多窗口视图同步，View 菜单勾选）。
- `randomfile`（上游 2026-07 加入）已实现，不是差异。
- 导航缩略图：上游无此功能，按 Picview 实机样式做（2026-11-12 截屏对照）：放大超出窗口时右下角
  出现整图缩略图（最长边 100 逻辑像素、直角、无面板边框），白直角框标出可视区域、框外罩 35% 黑；
  拖白框或点击缩略图任意处平移主图，适应窗口时自动隐藏，幻灯片播放期间让位给右下角徽标。
  缩略图在后台重采样缓存，不随缩放重建；超大图（>4MP）的动画优先复用播放管线已有的
  显示尺寸帧作为源（只借用 Arc，不扩大缓存），缺失时回退文档自身像素；开关在 Settings → Image。
- 快捷操作栏：上游无此功能，按 Picview 实机样式做（2026-11-12 截屏对照）：底部悬浮深色圆角栏，
  在侧边栏与属性面板之间的图像区居中，缩小/百分比（点击输入精确值，Enter 应用、Esc 取消、上下键按缩放步长微调）/放大/适应、
  上一张/计数/下一张、旋转/镜像/废纸篓、分隔线、信息、「…」（打开右键菜单，
  靠窗口边缘自动向上翻）；裁剪按钮在快捷栏、View → Crop 菜单与 ⌘K 三处可用，网格按钮因无对应功能不做；
  栏上点击与滚轮不穿透到图片。窗口变窄时按可用宽度依次隐藏旋转/镜像、裁剪、侧边栏开关、
  上一张/计数/下一张（对应动作仍可从右键菜单与快捷键使用），避免压住两侧面板与导航缩略图。
  `quickbarenabled` 默认开，开关在 Settings → Window。
- 缩略图侧边栏：上游无此功能，按 Picview 实机样式做（2026-11-13 截屏对照）：左侧叠加竖排缩略图条
  （不挤占主图布局），方形缩略图（40×40、6px 圆角、Cover 裁切），未选中只有微圆角、
  选中为同心圆角金框，点击缩略图跳转、滚轮浏览、
  自动滚动跟随当前图；uniform_list 虚拟化滚动，只后台低优先级解码可见范围的缩略图
  （按 path+mtime 缓存，滚出范围释放纹理；隐藏时保留缓存、重开即现并定位回当前图，
  仅空态与换文件夹释放）；缩略图按磁贴尺寸解码（`ImageDocument::load_thumbnail`：JPEG DCT、
  非隔行 PNG 行流式，预算 = 4× 设备边长平方），不整图解码；动画只取第一帧；
  缓存命中不再逐帧 `stat`（本地目录只在窗口聚焦、2 秒定时或新进入可视范围时校验，
  校验一律在后台批量执行、结果回到 UI 后再触发解码，慢速或被误判为本地卷的网络路径不会卡住界面；
  网络卷跳过定时校验、由 Reload 兜底，且网络卷的磁贴会落盘缓存 5 天（命中省掉一次共享盘读取，
  本地目录不入盘）），解码失败按失败时的 mtime 记忆、mtime 变化或
  目录重读前不重试，`thumbs` 用 `Rc<RefCell>` 与渲染共享、不再每帧深拷贝；
  自绘细滚动条。开关三处同步：底部快捷栏 panel-left
  按钮（激活亮青蓝）、View 菜单可勾选 Sidebar、Settings → Window，`sidebarenabled` 持久化。

### 不补的上游实现

| 功能 | 上游位置 | 本项目做法 |
| --- | --- | --- |
| 原生 Cocoa 右键菜单 | `mainwindow.cpp::contextMenuEvent` | GPUI 无 context menu API；自绘菜单带 Material 图标、快捷键、子菜单与 AccessKit 角色，功能等效。2026-12-06 定案不补原生菜单 |

### 行为不完全一致

| 项目 | 本项目 | qView |
| --- | --- | --- |
| 缩放实现 | CPU 重采样（`fast_image_resize`） | Qt `SmoothTransformation`；多一次内存拷贝 |
| 色彩管理 | macOS 以 Display P3 为固定工作色域（窗口层打 P3 标记，图片与 UI 颜色都转 P3，再交给系统映射到显示器）；Windows/Linux 的 surface 为未标记 sRGB，内嵌 ICC 转到 sRGB，不保留超出 sRGB 的色域 | 每张图片按显示器 profile 转换并给 QImage 打标记，宽色域内容原样保留 |
| 动画帧缩放 | 逐帧同步，单帧 4MP 预算，超出回退 GPU | 无预算 |
| 缩放/平移反馈 | 离散缩放命令与导航器点击跳转带 120–140ms 缓动；拖拽松手有惯性滑行；滚轮与双指捏合即时 | 全部直接落位，无惯性 |
| SVG 分辨率 | 先按最长边 1024px 显示栅格（32× 上采样上限）打开，放大后升级到 4096px 全量栅格 | 按最大屏幕尺寸 |
| SVG 文本 | 系统字体（resvg 栅格化），不做彩色 emoji 逐字替换 | Qt 字体渲染 |
| 滚轮 Auto | 按 `ScrollDelta::Pixels/Lines` 推断设备 | 读取设备类型 |
| 文件对话框过滤 | macOS 用 `NSOpenPanel`/`NSSavePanel`；Windows 用 comdlg32；Linux 用 `zenity`/`kdialog`（缺失时回退 GPUI 对话框） | 全部平台原生过滤 |
| 窗口尺寸上下限 | 百分比下拉选项（5% 步进；最大值按最小值过滤，反之亦然；旧配置的非 5 倍数或越界值作为额外选项保留） | 数值框（5% 步进） |
| 幻灯片预载 | 仅播放时只朝行进方向预载（前进预前方、反向预后方），避免重解码刚离开的图、削减少量并发解码；手动浏览仍双向 | 恒双向预载 |
| 后台播放 | 窗口不可见（最小化 / 被完全遮挡 / 其他 Space / 显示器休眠）时，动画与幻灯片暂停推进并停止解码、预取，恢复可见后从当前帧继续；多窗口各自独立判断 | 继续推进 |
| 幻灯片停止 | 立即取消幻灯片翻页发起的在途解码（含代理升级），停止即刻生效、不再多跳一张；手动停止或自然播到结尾都会清掉本窗口预载缓存并抑制在途预载结果入缓存；解码帧最后一个 CPU 引用释放时 macOS 立即归还像素页；下次手动导航恢复正常预载（停止后立即回看上一张会重解码） | 只停计时器，在途加载仍会落地；预载缓存保留 |
| 设置默认值 | 有意偏离做自己的默认：`titlebarmode`=3（详细）、`loopfoldersenabled`=false（不循环）、`quitonlastwindow`=true（最后一个窗口关闭即退出）、`forcedarkmode`=false（跟随系统外观）、`systemrecents`=false（不写入系统最近项目）、`slideshowtimer`=1（1 秒，另设 `slideshowtimerdefault` 供恢复默认读取）；仅影响新配置，已保存的用户值不变 | `titlebarmode`=1（最简）、`loopfoldersenabled`=true、`quitonlastwindow`=false、`forcedarkmode`=true、`slideshowtimer`=5 |

补充：

- 色彩管线：非 macOS 平台用 moxcms 内置 sRGB profile 作为工作色域，内嵌 ICC 会真正参与转换
  （此前 Windows/Linux 上目标 profile 解析为 `None`，整条管线空转，广色域图片被当 sRGB 显示）。
  JXL/JP2 经 `ImageDecoder::icc_profile` 读取容器 profile（JXL 总是返回其渲染 profile），
  AVIF 读 `colr` box 的 ICC；这三类若 profile 无法解析会退化为「未标记」而不是加载失败。
  PNG/JPEG 走 image 的 `icc_profile` 通道，遇到无法解析的 ICC 同样降级为「未标记」并记日志，
  不再让整张图打不开。能解析但 moxcms 建不出变换的 profile（如缺 TRC、LUT 组合不支持）也按
  「未标记」显示，不会把加载升级成失败——静态图、动画与 APNG 走同一条容错策略。
  「禁用」是 qView 的语义：忽略内嵌 profile、把文件当 sRGB，但仍转到工作色域（surface 只有一种
  标记，不转换会让 sRGB 值在 macOS 的 P3 层上偏色）；「自动检测」才使用内嵌 profile。
  灰度 profile 走独立路径：由 moxcms 读 `kTRC`（`curv` 与 `para` type 0–4）生成 256 项 LUT，
  按源曲线还原线性光后用 sRGB 曲线重编码，Gray Gamma 2.2 / 1.8 的中间调不再被当成 sRGB。
  曲线类型不认识时退回「未标记」。CMYK 解码后已是 RGB，原 profile 不再描述字节，仍按「未标记」。
  SVG 不走色彩管线，按 sRGB 栅格化。
- 复制到剪贴板：先写原文件路径，再异步补一份位图。位图 PNG 复用导出编码器并带工作色域 ICC
  （macOS 为 Display P3；Windows/Linux 为 sRGB），所以接收方按标签解释不会偏色；
  Windows 额外写的 CF_DIB 是 sRGB 原值。只给路径不能满足旋转、当前动画帧与无文件来源的图片。
- 覆盖保存的色域：显示用文档始终在工作色域（macOS P3，其他 sRGB），但覆盖保存不复用这份像素。
  `ImageDocument::load_source_space` 重新解码且不施加 ICC 变换，裁剪窗口用 `applied_area` 重放同一
  旋转与选区，编码时写入原文件 ICC（`embedded_profile` 读文件头）——因此裁剪一张 Adobe RGB / ProPhoto
  原图不会把它压成 sRGB，像素值也保持不变。工作色域宽于 sRGB 的平台（macOS）上，sRGB 与未标记
  文件同样走这条路径（sRGB 写回原 profile，未标记补写显式 sRGB ICC），否则一张普通 sRGB 文件
  会被静默改写成 P3 文件；Windows/Linux 的工作色域就是 sRGB，直接复用已解码像素。只有源 profile
  不是 RGB（灰度/CMYK）、选区未知或重解码失败时，退回工作色域路径（macOS 写 P3 ICC，其他平台写
  sRGB ICC）。代价是这类文件覆盖时多一次全分辨率解码，在后台 Preparing 阶段完成。Save Image As
  复用同一机制（`windows::export_pixels` 优先 `load_source_space`），区别是导出还要重放缩放百分比，
  且动画图统一回退工作色域以免逐帧重解码。
- i18n：简/繁中文与 de/fr/ja/es/ru/pt_BR/it/ko 共十种词表已与英文源文案全量同步
  （各 479 条，含菜单、设置、裁剪窗口、属性面板、错误提示与快捷键短名）；其余语言沿用上游
  qView 的 `.ts` 翻译，覆盖率随上游完成度（多数 37%–50%，vi 仅 3%），缺词条回退英文；
  上游 `qview_sl.ts` 的 279 条全部标记为未翻译，`sl` 已从语言列表移除，避免出现
  「可选中但整个界面是英文」的选项；
  语言在 Apply/OK 后即时生效。
- Settings/About/Welcome 使用 GPUI 普通窗口而非 Qt 模态框；Settings/About 的视觉与排布对齐
  qView，Welcome 是有意重做（见上文「其他窗口」）。
- 右键菜单经 AccessKit 进入辅助功能树（VoiceOver 可读可激活），但不是原生 NSMenu；
  原生菜单栏可正常键盘/辅助功能访问。
- macOS 窗口生命周期：隐藏全部主窗口后，点 Dock 图标 / 应用重激活会恢复上次活动的主窗口
  （没有则新建空窗口）；Open / Open URL / Open Recent 在选目标窗口前也会先恢复隐藏窗口，
  不再把内容装进不可见窗口。窗口几何只在非全屏时落盘（全屏下退出应用不会把屏幕大小写成
  窗口尺寸）；恢复的几何若与所有显示器可见区域的重叠不足，会按主屏可见区域居中并收缩。
- 网络卷扫描：按文件名排序时不为隐藏标记逐条 `stat`（网络卷上隐藏判断退化为文件名），
  避免 SMB/NFS 冷缓存下每项数毫秒、大目录累计数秒的延迟；日期/大小排序仍读取元数据；
  按拍摄时间排序还会在并行阶段逐文件读取 EXIF 头、开启内容检测时还需逐文件探测头，
  目录越大或越远耗时越接近逐项 I/O（两者都在同一并行阶段内最多读一次）。
  网络卷判定：macOS 读 `getfsstat(MNT_NOWAIT)` 的内核缓存挂载表（按 `f_fstypename` 分类，
  不经网络查询，共享休眠或不可达也不会阻塞或回落为本地）、Windows 用 UNC 前缀与
  `GetDriveTypeW`、Linux 读 `/proc/self/mountinfo` 的最长挂载点文件系统类型
  （nfs/cifs/9p/fuse.sshfs/fuse.gvfsd-fuse 等）；三平台共用同一份远程文件系统类型名单与
  最长挂载点匹配，路径匹配前做词法归一（`..`/`.`，不解析符号链接）；
  Linux 表内容进程内缓存 10 秒（读取失败保留上一份），幻灯片与连续导航不再逐次读盘；
  另有运行时退避：侧边栏一次后台校验超过 2 秒即暂停定时校验，直到换目录、Reload 或窗口重新聚焦。
  扫描期间标题显示「Scanning...（已完成/总数）」，Esc 可取消；同目录再次打开且目录 mtime
  未变时复用现有列表；Reload 强制重扫；文件名定位在精确匹配失败时按大小写不敏感回退；
  读目录失败会弹一次提示，不再静默退化成 1/1。
- 网络卷预加载：按实测延迟自适应。没有测量时只预取下一张、最多 1 个在途；探测+解码
  ≤500ms 时放宽为 Extended 模式前后各两张、最多 3 个在途；≤1500ms 时前后各一张、最多
  2 个在途；更慢则退回 1 个在途。Adjacent 模式始终最多前后各一张。测量值与在途上限为
  进程级共享，多窗口同卷不会各自叠加并发。动画暂停时只重采样当前帧，预读帧使用低优先级。
  本地卷仍按设置预取。
- 超大静态图（自适应代理预算约 12–48MP，按物理内存变化；且代理至少要把像素数减半才启用，
  避免为 15% 的收益多分配一份缩放缓冲）：JPEG 用 DCT 缩放直接解码到代理预算，其他格式解码后
  缩到预算；放大到接近原始像素时后台重载全图（左上角显示「正在加载完整分辨率…」），缩回
  适配视图会释放全图恢复代理；导出/复制始终使用全分辨率。代理只降低显示期内存，
  非 JPEG 格式的解码峰值仍是全图。SVG 也走代理：查看器按最长边 1024 px（32× 上采样上限）
  栅格化为显示代理，放大到该栅格密度 ×1.1 以上时后台重栅格为 4096 px 全量（缩回后恢复代理），
  极小 SVG 触到 32× 上限时与全量尺寸相同、不标代理；导出/复制仍取全量栅格。
- 单次解码上限按物理内存的 1/4 动态计算（512 MiB–4 GiB，未知平台 2 GiB）。
- Windows「打开文件夹」（Open Containing Folder）：入口在专用短线程 `picviewer-reveal` 上执行，
  不占 GPUI 后台线程池；本地卷走 `SHOpenFolderAndSelectItems`（进程内 shell API，复用已运行的
  资源管理器，避免新起 `explorer.exe` 的首启耗时）。网络路径（UNC 与网络映射盘）直接走
  `explorer.exe /select`：`ILCreateFromPathW` 会在调用进程内解析 shell 命名空间，共享休眠或
  不可达时会阻塞到 SMB 超时（实测 42 秒）才把请求交给资源管理器；shell API 失败回退时记 warning。
  `PICVIEWER_LOG=debug` 会打印实际走的通路（shell API / `explorer.exe /select`）。
- 文件对话框起始目录：记忆的目录若位于网络卷，不在 UI 线程做 `is_dir`（共享休眠/不可达时实测阻塞
  3.7–42 秒，对话框迟迟不出现）；改由对话框工作线程在 500ms 限时内探测该网络目录，超时或不可达
  时显式回退到本地用户目录（保存对话框回退下载目录），保证对话框立即出现，也不会让通用对话框
  沿用失效共享作为它自己的上次目录。清空最近记录（Clear Menu）同时清掉这个记忆目录；上游只清
  `recentFiles`，`lastFileDialogDir` 会留下（有意偏离，避免清空后下次对话框仍回到刚清掉的网络共享）。
- 网络文件打开失败提示：网络卷上的文件若以 I/O 错误失败（共享离线、休眠或不可达），错误页的
  摘要改为网络文件夹专属说明（提示检查共享可达后重试，保留 Reload 按钮与底层错误码），不再显示
  通用的「文件可能已被移动或删除」；解码/格式错误即使在网络卷也仍用原摘要。网络属性在目录扫描
  或后台探测时采样并缓存，不在 UI/render 线程探测；探测晚于错误页落地时回填标记并重绘摘要。
- 显示纹理：加载时先在后台把新图缩到显示尺寸，落地后才换图（`install_document` 的 prescale），
  因此切换、幻灯片与缓存命中的加载不会阻塞渲染线程，也不会闪 Loading；只有窗口尺寸未知或中途变化时
  才退回「首帧后台缩放 + Loading」的兜底路径（`awaiting_first`）。代理升级/降级同样先预缩放再换
  文档，等待期间原图保持可见。全尺寸纹理仍只在放大回退时才上传 GPU。核显（共享显存）下避免超大图每张都上传 ~150 MiB 的全尺寸纹理导致进程 RSS 累积；代价是新图
  比解码完成晚一次缩放的耗时（约 30–90ms）出现，期间旧图保持可见（qView 在 UI 线程同步缩放，会卡住界面）。
- macOS 打包的 `Info.plist` 带有桌面/文稿/下载/可移动卷/网络卷的 TCC 用途说明；读目录因权限
  被拒时，错误框会附带「系统设置 → 隐私与安全性 → 文件与文件夹」的授权路径。
- Linux（Wayland 与 X11）：GNOME 不提供服务端窗口装饰，GPUI 也不绘制客户端装饰，因此两种会话
  都显式请求客户端装饰，主窗口与所有对话框自绘标题栏（标题、关闭、拖动、边缘缩放；主窗口
  另有最小化/最大化按钮与双击最大化，对话框只有关闭），全屏时自动隐藏。X11 之所以也自绘，
  是因为系统标题栏会把幻灯片/置顶按钮一并吞掉，而 X11 恰好是置顶唯一能生效的会话；没有合成器
  时 GPUI 回落到服务端装饰，自绘栏随之隐藏，不会出现双标题栏。Windows 仍使用系统标题栏。
  窗口控件为 Firefox 风格 24px 圆形按钮，带无障碍角色/标签与本地化 tooltip；
  标题栏激活时用强调底色、失焦恢复相邻表面色（对齐 Adwaita 的 active/backdrop），与菜单栏
  合并为同一表面、只保留细分隔线；视口、菜单锚点、状态浮层与按图片调整窗口尺寸都会扣除
  标题栏高度，对话框高度按标题栏补偿。
- macOS 主窗口标题栏：为在标题栏右端放幻灯片/置顶按钮（GPUI 会隐藏原生 titlebar accessory
  view，原生按钮方案不可行），主窗口改用透明 full-size-content 标题栏 + 自绘栏
  （`app_owns_titlebar_drag`，锁定版 gpui 支持的自绘路径），只保留原生红绿灯。与 qView 的
  原生标题栏相比：标题左对齐（红绿灯后）、不再显示 proxy icon（⌘-点击标题栏弹出
  「Show in Finder / Copy Path」菜单作为路径操作补偿）、双击动作跟随系统
  `AppleActionOnDoubleClick` 偏好、右键仍弹窗口菜单；对话框保持原生标题栏。「隐藏标题栏」设置
  改为控制自绘栏是否绘制（隐藏后图片铺满到红绿灯下，与原先一致）。置顶实现：macOS
  `NSWindow.setLevel`（floating/normal）并给该窗口的 `collectionBehavior` 加/去
  `CanJoinAllSpaces | FullScreenAuxiliary`（跟随所有 Space、浮在其它应用的全屏之上），
  平台调用携带触发窗口的 NSView token，多窗口下不会误改 key window；Windows `SetWindowPos`（TOPMOST/NOTOPMOST）、
  Linux 按会话区分：X11（含只有 XWayland 的会话）走 EWMH `_NET_WM_STATE_ABOVE`，符号经
  `dlopen("libX11.so.6")` 取，构建期不链接 libX11（否则 Wayland-only 的机器缺 `libX11.so`
  会链接失败）；Wayland 会话没有置顶协议（`zwlr_layer_shell_v1` 是建窗类型，Mutter 不实现），
  pin 按钮在那儿只是状态开关。两种 Linux 会话都自绘标题栏，所以 X11 下 pin 按钮可见且生效。
  macOS 标题栏带玻璃效果：图片铺满整窗、标题栏悬浮其上并以半透明色调（`GLASS_TINT`）
  透出图片颜色；空白画布保持不透明背景色，按图片调整窗口尺寸按整窗高度计算；
  其他平台与对话框不受影响。gpui 无 backdrop-filter，栏下图片不做模糊。
  双击自绘栏的动作跟随系统 `AppleActionOnDoubleClick`（最小化 / 缩放 / 不操作，缺省缩放）；
  系统开启「降低透明度」或「提高对比度」时，玻璃栏改用同色不透明底色。

## 工程债与待办

| 项目 | 状态 |
| --- | --- |
| i18n 细节 | 简/繁中文与 de/fr/ja/es/ru/pt_BR/it/ko 十种词表与英文源文案**逐键一致**（479 条），由 `tests/i18n.rs` 的 `fully_translated_catalogues_cover_the_source_catalogue`（不缺词条）与 `fully_translated_catalogues_carry_no_extra_strings`（不多出已改名/删除的词条）从两个方向守护；新增或改名界面文案需同步这十份词表。其余语言按上游 qView `.ts` 的完成度（37%–50%，vi 3%）回退英文，允许是其子集；MIME 类型与 Open With 应用名按 qView 保留原文；上游 `sl` 全部未翻译，不列入语言选项（`every_offered_language_has_a_non_empty_catalogue` 守护）。扫描器同时识别跨行的 `t(\n"…")` 调用 |
| CI/CD | 已落地：`ci.yml` 与 `check-cross.yml` 在 push `main` / PR 上跑检查，`release.yml` 在 `v<version>` 标签构建三平台产物并发布 GitHub Release（`workflow_dispatch` 仅打包验证）；不做签名/公证 |
| 缓存 | 解码邻图缓存由所有窗口共享（按预加载窗口的模式预算 + 32 条上限裁剪），另有 2 GiB 全局上限；当前显示的大图也计入全局上限；像素数至少是自适应预算（约 12–48MP）两倍的静态图才使用代理并在放大时重载全图（JPEG 解码峰值已避免，其他格式仍为全图）；预加载缓存允许单个文档用满窗口预算，避免大图预加载后立即被丢弃、反复重解码 |
| 解码峰值 | 单次解码上限按物理内存动态计算；JPEG 用 `jpeg-decoder` DCT 缩放、PNG（非隔行）用行流式 box 平均直接产出代理，均避免全图峰值；缩略图（侧边栏、引导页最近文件）按磁贴预算解码，不再整图解码；隔行/旋转 PNG 与 WebP/TIFF/JXL/HEIC/AVIF 的主图仍全图（后三者无缩放 API），受上限约束 |
| 解码线程竞争 | `jpeg-decoder` 走 rayon 全局池；启动时已把池限制为逻辑核数的一半（`windows/startup.rs`），给 GPUI executor 与重采样留核；Windows 实测限核对解码吞吐无显著影响（见 [development.md](development.md) 的 bench 数据） |
| JP2 缩放解码 | 暂不做：格式少见；hayro 的 `target_resolution` 需绕开 image hook 并重做色彩/ICC 转换 |
| LUT 型 ICC 覆盖 | moxcms 支持 a2b/b2a 与 3D CLUT，但未做逐 profile 对照；现有实测样本（色块图）都是 matrix/TRC 型。遇到真实失败样例再补 fixture 与回归用例 |
| 配置迁移 | 不做版本迁移：加载时只补齐/裁剪快捷键表（`ensure_shortcuts`），未知快捷键键名丢弃，未知 JSON 字段忽略 |
| 色域上限 | 固定 Display P3 工作色域（仅 macOS）：比 P3 更宽的显示器（Rec.2020 等）会被压到 P3；GPUI 的混合在 P3 编码空间进行。Windows/Linux 的窗口表面是未标记 sRGB，内嵌 ICC 转到 sRGB 后显示，超出 sRGB 的颜色会被裁剪，无法保留宽色域。2026-11 评估：8-bit 输出与固定目标色域是 GPUI 纹理模型的边界，不按显示器 profile 逐屏重解（缓存/任务跨窗口共享）；首次打标有 debug 诊断、打标失败 warning 一次 |
| 跨平台实机 | Windows 真机走查已完成（2026-11-10，含回收站、窗口内菜单栏、暗色主题；此前 11-06 亮色 150% DPI 走查、11-07 Open With/File Info 确认）；core 的 Linux/Windows 平台代码已用交叉 target 编译通过（2026-12-06：`-p picviewer-core --target x86_64-unknown-linux-gnu` / `x86_64-pc-windows-msvc`），应用层仍需目标平台；Linux Wayland 标题栏与 zenity 对话框已真机验证，回收站往返已有隔离 `XDG_DATA_HOME` 的自动测试，真实桌面回收站、窗口内菜单栏、暗色主题仍待补验 |
| 模块规模 | `image_document/mod.rs` 已拆为门面（~360 行）、`load.rs`（解码编排）与 `tests.rs`（单测），`folder` 单测移至 `folder/tests.rs`；再增长时按功能继续拆 |
| 崩溃诊断 | 发布版 panic hook 写 `<配置目录>/logs/crash-*.log`（保留 5 份），Help → Open Log Folder；原生崩溃交给系统转储（macOS `~/Library/Logs/DiagnosticReports` 的 `.ips`、Windows `%LOCALAPPDATA%\CrashDumps` 的 `.dmp`），Help → Open Crash Reports 直接打开该目录，目录不存在时提示「没有找到崩溃报告」；不自研 minidump（离线依赖没有对应 crate，信号处理器内取回溯也不可靠） |
| 安全 | 剪贴板/下载已改为内存解码；`fuzz/decode` 覆盖各解码路径，`fuzz/README.md` 有长跑命令；fuzz 长跑未纳入 CI，需要手动跑，建议发版前跑一轮 |
| 自动发布 | GitHub Release 自动发布已落地（`release.yml`，见 [packaging.md](packaging.md)）；仍不做代码签名/公证 |
| Linux 打包 | 只提供 deb（`bundle-deb.sh`）；**rpm 不做**（没有真机验证条件，2026-12-06 定案） |

当前阶段（2026-12）**CI/CD 已落地**，剩余工作集中在收尾与真机验证：

1. **性能**：按需用 `PICVIEWER_LOG=debug` 实测 scan/decode/resample；超大图降采样已落地
   JPEG/PNG 两路（分格式矩阵见 [architecture.md](architecture.md)），缩略图按磁贴预算解码，
   其余格式接受全图峰值。
2. **跨平台实机**：Windows 走查已完成（2026-11-10）；补验 Linux 真实桌面回收站、窗口内菜单栏、Settings 可见项与暗色主题。
3. **暂缓/不做**：msi、签名/公证、rpm、更新检查；不新增自建 runner。