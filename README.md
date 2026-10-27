# picViewerApp / qView UI 复刻（Rust + GPUI）

这是一个用 **Rust + GPUI** 复刻 [qView](https://github.com/jurplel/qView)（对照上游 `main` 分支）
界面与交互结构的项目。
当前已完成界面复刻、查看器核心、打开/拖拽/剪贴板、删除/撤销/重命名、旋转/镜像/翻转、
动画控制/幻灯片、Open URL/Open With、更新检查、系统集成、简体中文界面、ICC 色彩管理、
缩放画质、跨平台回收站和三平台打包。功能面已基本追平上游 qView（对照 `main` 分支）。

- 程序显示名：`picViewerApp`（Cargo 包名与二进制名均为 `picViewerApp`）
- 主要平台：macOS（原生菜单栏、标题栏、快捷键符号）；默认界面语言为简体中文
- UI 文案以英文为源字符串；默认简体中文，菜单/设置/欢迎/关于/信息/对话框均已接入 qView 翻译表
- 本地工作区：macOS `/Users/hui/code/picViewerApp`；Windows `D:\data\code\picViewerApp`
- 上游参考源码：macOS `/Users/hui/code/qView`；Windows `D:\data\open-source\qView`（只读对照，基线为上游 `main`，当前记录 `c5eca1c`／2026-04-04；缺失时按 [HANDOFF.md](HANDOFF.md) §1.1 克隆）
- 上游最新发布是 7.1（tag `7.1` @ `0ec246b`），本项目跟的是 `main` 开发分支（比 7.1 领先约 109 个提交）
- 跨平台：macOS 为参考实现；Trash/恢复/重命名/文件管理器/隐藏文件/排序/配置目录/快捷键命名统一走 `src/platform`，Windows/Linux 后端已实现并交叉编译验证
- 色彩管理：按 `colorspaceconversion` 设置做 ICC 变换（Disabled / Auto-detect / sRGB / Display P3）
- 缩放画质：按 `filteringenabled` / `scalingenabled` 在 CPU 侧重采样（SIMD 可选，纯 Rust 保底），静态图和动画帧都生效
- 打包：`scripts/bundle.sh` 一条命令出三平台产物，**不需要任何证书**

> **接手开发或新会话请先读 [HANDOFF.md](HANDOFF.md)**，其中记录了当前阶段目标、已完成界面、功能桩位置和下一步计划。

## 当前已复刻的界面

- **主窗口**：qView 的深色画布（默认 `#212121`）、背景色设置、标题栏文本模式
  （Basic / Minimal / Practical / Verbose）、全屏详情栏、图片按窗口等比显示。
- **原生 macOS 菜单栏**：picViewerApp / File / Edit / View / Go / Tools / Window / Help，
  菜单项、分隔线、禁用状态与快捷键等价物与 ActionManager 对齐。
- **右键上下文菜单**：Open / Open URL / Open Recent（带文件图标）/ Open With / Show in Finder /
  Show File Info / Rename / Move to Trash / Next / Previous / View / Tools / Help，
  带 Material 图标、快捷键提示、悬停高亮、子菜单、窗口边缘自动翻转，ESC / 点击外部关闭。
- **Settings 窗口**：顶部四个标签页（Window / Image / Miscellaneous / Shortcuts），
  选项、顺序、默认值与控件联动对齐 qView；全部表单控件（复选框、单选框、下拉框、
  数字步进器、颜色按钮、表格），Apply / Cancel / Restore Defaults / OK 的状态与行为。
- **Shortcuts**：36 条动作快捷键列表、双击编辑、键位捕获、冲突校验、恢复默认、
  持久化并即时重新注册全局键位。
- **颜色选择**：macOS 风格调色板弹层。
- **语言选择**：完整语言列表与 “Restart Required” 提示；默认简体中文，菜单、设置、对话框均已接入翻译。
- **其他窗口**：Welcome（首次启动自动弹出）、About picViewerApp、File Info（日期按系统 locale）、
  Rename…、Open URL…、删除确认、Open With。
- **首次启动迁移**：如果检测到 qView 的 macOS 偏好设置，会自动导入选项与最近文件
  （Qt 快捷键会尽量转换成 GPUI 键位后导入）。
- **启动**：带图启动时窗口先出现、图片在后台解码（显示 Loading…），不再阻塞首帧。
- **系统集成**：隐藏标题栏、窗口几何持久化、Finder 打开事件、Dock 最近文件、CLI `--help/--version`；
  提供 `scripts/bundle.sh` 统一入口生成三平台产物。
- **行为**：原生 Open 对话框（多选）、拖拽文件打开、复制/粘贴（图片、文件路径、URL）、
  双击切换全屏、ESC 退出全屏/关闭右键菜单、⌘W 关闭窗口（隐藏）、⌘Q 退出、
  设置实时应用到所有主窗口、首次启动欢迎窗口、通过命令行参数 / Open Recent 打开的图片会写入 Open Recent、
  `Quit on last window closed` 生效；多窗口使用 active-window 路由。

## 查看器核心（P0，已实现）

- **色彩管理**：读取 PNG/JPEG/WebP/GIF/TIFF/HEIC 内嵌 ICC；按设置转换到显示器 profile、sRGB 或 Display P3；
  未标记的图片按 sRGB 处理（与 qView 一致）。
- **真实解码**：使用 `image` crate 解码 JPEG/PNG/GIF/WebP/TIFF/BMP/ICO 等格式，
  纯 Rust 解码 HEIC/HEIF（含 `.heics`/`.heifs`/`.hif`）、JPEG 2000、JPEG XL、AVIF，
  用 `usvg` + GPUI `SvgRenderer` 支持 SVG（按 4096 px 最长边栅格化）；
  读取 EXIF 方向并自动校正宽高；超过 8GiB 的图像拒绝解码。
- **错误状态**：解码失败时在画布中显示文件名和具体错误，不会静默空白。
- **动画**：GIF / 动态 WebP / APNG 逐帧控制；幻灯片运行时右下角有状态角标；
  Pause/Resume、Next Frame、速度 ±25%、Reset Speed，
  自定义帧循环保留各帧延迟，速度跨图保留，幻灯片支持正/反向与 Settings 中的 timer。
  APNG 按 `fcTL` 逐帧解码并执行 `dispose_op` / `blend_op` 合成（子矩形帧、alpha 叠加均支持）。
  解码时按 2 GiB / 10000 帧上限边解边校验，暂停会直接停掉帧定时器（不再轮询）；
  每帧单独存成 `RenderImage`，切帧是 `Arc` 克隆，不复制像素。
  解码后超过 **128 MiB** 的 GIF / 动态 WebP / APNG 改走按需解码：打开时只解析容器
  元数据（帧数/延迟）并解码前 6 帧，之后由专用解码线程按播放位置解码并预取
  （`src/animation.rs`）；播放落后时会短暂等待
  下一帧而不是直接跳过，并在右上角显示「正在解码下一帧…」。
  SVG 支持 gzip 压缩的 `.svgz`。
- **旋转延续**：旋转角度会沿用到之后打开的图片（qView 的 `currentRotation` 行为），
  在后台解码任务里套用，不会阻塞界面；缓存条目按角度失效。
  镜像 / 翻转只作用于当前图片，换图后复位。
- **预加载 / 缓存**：后台线程解码；Adjacent 预加载 ±1、Extended ±4，
  按解码内存限制缓存（256MB / 2GB），文件大小变化时丢弃旧缓存。
- **视口**：Zoom In/Out、Reset Zoom（适应窗口）、Original Size（100% 物理像素）、
  滚轮缩放/滚动、⌘/Ctrl 切换、光标位置缩放、拖拽平移、双指捏合缩放、中键重置缩放。
- **裁剪模式**：Fit whole image / Fit height / Fit width；窗口缩放后保持当前模式。
- **设置生效**：`scrollzoom`、`scalefactor`、`fractionalzoom`、`cursorzoom`、
  `cropmode`、`pastactualsizeenabled`、`scalingtwoenabled`、`windowresizemode` 与
  最小/最大窗口尺寸百分比。
- **文件夹导航**：扫描当前目录、按 Name/Modified/Created/Size/Type(MIME)/Random 排序、
  升降序（日期/大小默认降序，与 qView 一致）、跳过隐藏文件与 `._*`、可选 MIME 内容检测、
  首张/上一张/下一张/末张/随机、循环开关、方向键与 Home/End。
- **窗口自动尺寸**：`windowresizemode` 为 1（启动时）或 2（每次打开）时按图像尺寸调整窗口，
  并受最小/最大屏幕百分比限制。

## 文件操作（打开 / 删除 / 撤销 / 重命名）

- Open 对话框（多选，GPUI 跨平台路径选择器）
- 符号链接按链接本身处理：不解析目标，删除/重命名作用于链接，文件夹导航留在链接所在目录
- 拖拽文件打开、复制/粘贴（路径立即可粘贴，位图随后补上；带代际防竞态）
- Move to Trash（macOS `NSFileManager`；Windows 回收站与 Linux freedesktop Trash 走 `trash` crate）与永久删除
- `Restore from Trash` 撤销栈、`askdelete`（含 Do not ask again）、`afterdelete`
  （Move Back / Do Nothing / Move Forward）已生效
- 删除/撤销后自动刷新文件夹、菜单 enablement、撤销栈和当前图像
- Rename… 已接通：校验同名/非法文件名/目标已存在，重命名后重新加载并刷新文件夹
- Open URL：带进度与取消按钮的下载窗口（关闭窗口同样中止），64MB 上限，
  按魔数（而非服务器 Content-Type）校验图片类型后再写入临时文件打开
- Open With：右键菜单与选择窗口都会显示**应用自身的图标**，File 菜单（原生）只有文字
  （GPUI 的 `MenuItem` 不支持图标）；列表来自 LaunchServices，默认应用置顶、最多 8 个

## 仍待实现

| 区域 | 当前状态 | 位置 |
| --- | --- | --- |
| 更新 feed | 手动 `Check for Updates…` + 启动自动检查（4 小时节流，受 `updatenotifications` 控制）；需 `PICVIEWER_UPDATE_URL` 指向 JSON feed | `src/windows.rs` |
| i18n 细节 | 主要界面已中文化；技术错误、MIME 等仍可能英文 | `src/i18n.rs` |
| 系统级安装器 | 只有 tar.gz / zip，没有 deb/rpm/msi | `scripts/` |
| CI 首跑 | `.github/workflows/` 已提交，尚未在真实 runner 上跑过 | `.github/workflows/` |

缩放质量由 `src/resample.rs` 在 CPU 侧实现：`filteringenabled` 选择 Lanczos3 / Nearest，
默认启用 `fast-resize` feature 走 `fast_image_resize` 的 SIMD 路径，关闭后回退到
`image::imageops::resize`。50ms debounce、3× 上限、接近原尺寸时跳过，行为对齐 qView。

图像解码使用 `image` crate（静态图）与 GPUI `SvgRenderer`（SVG），
GIF/WebP 动画由查看器自己的帧循环播放，以便暂停/逐帧/调速。EXIF 方向、透明通道、预加载与相邻文件缓存已实现。
动画帧也走同一套重采样（单帧预算 4MP，超出该预算时回退到 GPU 采样，避免播放卡顿）。
尚未支持：超大图像不会自动降采样。

## 运行

```bash
# 直接运行（空查看器）
cargo run --offline

# 启动时显示一张或多张图片
cargo run --offline -- docs/demo.jpg
cargo run --offline -- docs/demo.jpg /path/to/other.png

# 发布构建
cargo build --release --offline
./target/release/picViewerApp docs/demo.jpg
```

开发用界面开关（方便逐个检查窗口）：

```bash
cargo run --offline -- --settings
cargo run --offline -- --welcome
cargo run --offline -- --about
```

配置保存在：

```text
~/Library/Application Support/picViewerApp/settings.json
```

可用 `PICVIEWER_CONFIG_DIR=/some/dir` 覆盖。删除该目录可重新体验首次启动欢迎窗口。

### 无头 UI 截图

```bash
cargo run --offline --example snapshot --features snapshot
```

会使用 GPUI 的 Metal 无头渲染器把每个界面渲染并输出到 `target/screenshots/`
（已在 `.gitignore` 里忽略，仅供本地肉眼检查，不纳入仓库）。
`--features snapshot` 只用于本地/CI 视觉校验，不参与正式二进制。

## 工程结构

```text
src/
  main.rs            入口
  windows.rs         窗口生命周期、全局动作、首次启动、各对话框打开/复用
  app_state.rs       全局偏好、最近文件、窗口/视图句柄
  app_menu.rs        原生 macOS 菜单栏、Dock 菜单、Window 菜单窗口列表
  actions.rs         全部 Action 定义与动态键位注册
  shortcuts.rs       qView 快捷键表、macOS 符号格式化、冲突辅助
  settings.rs        全部 qView 设置项与 JSON 持久化
  theme.rs           深色画布、浅色/深色对话框配色、Material 图标码位
  image_document/    图像解码、EXIF 方向、SVG、ICC 色彩管理、元数据与错误
    mod.rs           文档加载/变换/静态解码/动画扫描
    apng.rs          APNG 分块解析、逐帧合成、按需解码器
    color.rs         ICC 解析、显示配置、qcms 变换
  resample.rs        缩放重采样（fast_image_resize / image fallback 双后端）
  i18n.rs            翻译表加载与查找（assets/i18n/*.json）
  viewport.rs        适配/缩放/平移数学（独立单测）
  folder.rs          目录扫描、排序、前后导航（独立单测）
  platform/          跨平台服务：Trash/恢复/显示位置/隐藏文件/名称排序
    mod.rs            Platform trait 与当前平台选择
    macos.rs          NSFileManager、CoreFoundation、Finder
    windows.rs        回收站（trash crate → Shell API）/ Explorer
    linux.rs          freedesktop Trash（trash crate）/ xdg-open
  main_window/       查看器窗口
    mod.rs           窗口状态、加载、视口交互、删除/撤销、全屏、缩放重采样
    animation.rs     播放任务、暂停/速度/下一帧
    context_menu.rs  右键菜单条目与 Open With 子菜单
  logging.rs         分级日志（PICVIEWER_LOG=error|warn|info|debug）
  snapshot.rs        无头渲染辅助（仅 snapshot feature）
  ui/
    window.rs        跨平台窗口 facade；macOS 下隐藏代替销毁、深色外观
    menu.rs          浮动右键菜单与下拉弹层
    widgets.rs       按钮、复选框、单选框、下拉框、数字框、文本框等
  dialogs/
    options.rs       Settings 四标签页 + 快捷键表 + 覆盖弹层
    welcome.rs       Welcome
    about.rs         About picViewerApp
    info.rs          File Info
    prompt.rs        Rename… / Open URL…
    progress.rs      Open URL 下载进度 / 取消
    message.rs       删除确认
    open_with.rs     Open With
assets/fonts/        Lato / Material Icons（来自 qView 资源）
docs/demo.jpg        截图用示例图片（程序生成）
```

## 设计与平台说明

### 为什么窗口关闭是“隐藏”而不是销毁

这台机器是 macOS 27，当前 GPUI/AppKit 组合在销毁 NSWindow 时会触发 AppKit 的
`_NSTouchBarFinderObservation` KVO 异常并崩溃（同类问题也影响 winit 等应用）：

```text
Cannot remove an observer <_NSTouchBarFinderObservation …> for the key path "nextResponder" …
```

`src/ui/window.rs`（macOS 实现）因此通过 `raw-window-handle` + `objc2` 直接调用 AppKit：

- 关闭对话框/主窗口时执行 `orderOut:`，保留 NSWindow，避免触发终场销毁；
- 再次打开时 `makeKeyAndOrderFront:` 并把窗口带回前台；
- 对话框设置 `setExcludedFromWindowsMenu:`，不污染 Window 菜单；
- 主窗口默认可强制 `NSAppearanceNameDarkAqua`，让标题栏与 qView 的深色外观一致。

对话框会复用同一个隐藏窗口，并在重新打开时重置为最新状态（设置会重新读取、确认框/重命名框内容会刷新）。

### 菜单

GPUI 提供原生菜单栏（`cx.set_menus`），所以 File/Edit/View/Go/Tools/Window/Help 都是系统菜单；
快捷键等价物由 GPUI 的 keymap 自动显示。右键菜单没有原生 API，由 GPUI 自绘，视觉上模仿 macOS 菜单。

## 打包

**不需要任何证书**，也不支持交叉打包：三个平台各自在自己的系统上执行对应命令，
用同一个 commit 构建，产物都落在 `dist/`（已在 `.gitignore` 中）。

| 平台 | 命令（在仓库根目录执行） | 产物 |
| --- | --- | --- |
| macOS | `./scripts/bundle-macos.sh` | `dist/picViewerApp.app`、`dist/picViewerApp-<版本>-macos.zip` |
| Linux | `./scripts/bundle-linux.sh` | `dist/picViewerApp-<版本>-linux-<arch>/`、`.tar.gz` |
| Windows | `.\scripts\bundle-windows.ps1`（PowerShell） | `dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe`、`.zip` |

直接复制下面整段即可：

```powershell
# Windows（PowerShell；不要在 Git Bash 里调 bundle.sh，它会提示改用这个脚本）
cd D:\data\code\picViewerApp
.\scripts\bundle-windows.ps1
```

```bash
# macOS
cd ~/code/picViewerApp
./scripts/bundle-macos.sh

# Linux（WSL2 也可，建议 Ubuntu 22.04 基线以免 glibc 过新）
cd ~/code/picViewerApp
./scripts/bundle-linux.sh
```

`./scripts/bundle.sh` 只是按 `uname` 转发到上面两个脚本；在 macOS/Linux 上还可以
`PROFILE=debug ./scripts/bundle.sh` 打调试包。

### macOS

```bash
./scripts/bundle-macos.sh
open dist/picViewerApp.app

SIGN=0 ./scripts/bundle-macos.sh   # 连 ad-hoc 签名都跳过
```

脚本生成 `dist/picViewerApp.app`、`Info.plist`（图标、单实例、图片 UTI 关联）和
`PkgInfo`，并用 hardened runtime 做 ad-hoc 签名——本机运行完全够用。
`dist/` 已在 `.gitignore` 中，不会误提交。

如果将来要正式分发，设置 `CODESIGN_IDENTITY` 会改用真实证书，
`NOTARIZE=1` 会调用 `notarytool` 提交并 staple；这两步都不是打包的前提。

### Linux

```bash
./scripts/bundle-linux.sh
# 生成 dist/picViewerApp-<版本>-linux-<arch>/ 和 .tar.gz
```

产物包含 `bin/picViewerApp` 和 `share/applications`、`share/icons/hicolor`，
`MimeType` 覆盖 JPEG/PNG/GIF/WebP/SVG/BMP/TIFF/HEIC/AVIF/JP2。

### Windows

```powershell
.\scripts\bundle-windows.ps1
# 生成 dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe 和同名 .zip
```

脚本固定走 `cargo build --release`（没有 `PROFILE` 开关）。Cargo 的产物名始终是
`target\release\picViewerApp.exe`（`[[bin]] name` 是编译期常量），版本号是在打包复制阶段
加到文件名上的；exe 的「属性 → 详细信息」里暂时没有文件版本，那需要额外的版本资源字段。

图标：`build.rs` 会用 `assets/app.rc` 把 `assets/icon.ico` 编成资源交给链接器，
所以 exe 在资源管理器/任务栏里显示图标（找不到 `rc.exe` 时只打印告警，不影响构建）。
图标设计源文件是 `assets/icon.svg`；改完后运行下面命令重新生成多尺寸 `.ico`
（16/20/24/32/40/48/64/128/256 共 9 个尺寸）：

```powershell
.\scripts\make-icon.ps1
```

## 跨平台 CI

`.github/workflows/ci.yml` 在 macOS / Ubuntu / Windows 上跑构建、测试、clippy 和 fmt；
`check-cross.yml` 额外验证 `src/platform` 在三个目标上的编译。

Linux 需要 `libfontconfig`、`libfreetype`、`libwayland`、`libx11-xcb`、
`libxkbcommon-x11`、`libvulkan` 和 `pkg-config`。

## 已知差异 / 后续

- 简体中文已覆盖菜单、设置、欢迎/关于/信息/对话框；技术错误细节、MIME、应用名等仍可能保留英文。
- ICC 色彩管理和缩放重采样已接入；动画帧也有重采样，但受 4MP 单帧预算限制。
- SVG 按最长边 4096px 栅格化，极限放大仍可能变模糊。
- 更新检查需要配置 `PICVIEWER_UPDATE_URL`；未内置发布 feed。
- 隐藏标题栏、Dock 最近文件、窗口几何、标题栏 proxy icon 已接入；三平台打包脚本已完成。
- 与上游 qView 源码的完整差距表（已对齐 / 仍未对齐）见 [HANDOFF.md](HANDOFF.md) §7.3；
  迁移差异与架构建议见 §12。
- Settings/About/Welcome 使用 GPUI 普通窗口而非 Qt 模态框；视觉与排布对齐 qView。
- 右键菜单是自绘的，不参与系统辅助功能菜单树；原生菜单栏可正常用键盘/辅助功能访问。
- Window 菜单的窗口列表由本项目自己生成（`FocusWindow0..7`）。GPUI 只在菜单名正好是
  `Window` 时才接 AppKit 的 `setWindowsMenu:`，翻译成「窗口」后自动列表会失效。
- 被隐藏的对话框仍可能出现在 AppKit 的自动窗口列表里（`setExcludedFromWindowsMenu` 未完全阻止）。
- 三平台打包脚本均已就绪且无需证书；没有系统级安装器（deb/rpm/msi）。
- Windows/Linux 后端只在隔离 harness 里做过交叉编译验证，还没有在真机上跑过；等 CI 首次执行确认。
- GPUI 的 `prompt_for_paths` 没有文件类型过滤，选择后由应用侧过滤并提示跳过数量。
- 多窗口已改为 active-window 菜单/操作路由；窗口注册表不做关闭清理（窗口通常只隐藏）。
- `--settings` / `--welcome` / `--about` 是开发用启动开关，不属于最终产品界面。

## 致谢与许可

- 上游项目：[qView](https://github.com/jurplel/qView) by jurplel and contributors（GPLv3）。
  本项目的界面文案、菜单结构、快捷键表、设置项、样式与部分资源取自/参照 qView。
- 本项目以 **GPL-3.0-or-later** 发布，见 [LICENSE](LICENSE)；分发时请遵守 GPLv3。
- 字体：Lato（SIL Open Font License 1.1）、Material Icons Outlined（Apache License 2.0）。
  详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
- “qView” 名称与图标归上游作者所有；本项目是用于学习和本地开发的界面复刻，与上游无隶属关系。
