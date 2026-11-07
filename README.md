# picViewerApp / qView UI 复刻（Rust + GPUI）

用 **Rust 2024 + GPUI** 复刻 [qView](https://github.com/jurplel/qView)（对照上游 `main` 分支）
的图片查看器。版本号见 `Cargo.toml`，功能面已基本追平上游 qView。

- 程序名 / Cargo 包名 / 二进制：`picViewerApp`；lib crate：`picviewer`
- 主要平台：macOS（原生菜单栏、标题栏、快捷键符号）；默认界面语言简体中文
- 技术栈：`gpui-kit 0.8.0`、Rust edition 2024；Cargo workspace（界面 crate + `crates/core` 纯逻辑 crate）
- 跨平台：Trash / 恢复 / 重命名 / 文件管理器 / 隐藏文件 / 排序 / 配置目录 / 快捷键命名
  统一走 `crates/core/src/platform`；Windows 已做真机视觉走查，Linux Wayland 标题栏与 zenity 对话框
  已真机验证（回收站、窗口内菜单栏、暗色主题等待补验）
- 打包：`scripts/bundle.sh` 一条命令出三平台产物，**不需要证书**
- 上游参考源码：macOS `/Users/hui/code/qView`；Windows `D:\data\open-source\qView`
  （只读，基线为上游 `main`；本机记录 `b436dff`／2026-10-23，更新方法见 [AGENTS.md](AGENTS.md) §9）

> 接手开发请先读 [AGENTS.md](AGENTS.md)；功能差距、工程债与实现要点见下文。

## 打包

**不需要任何证书**，也不支持交叉打包；三平台各自在对应系统上用同一 commit 构建，
产物落在 `dist/`（已 gitignore）。

| 平台 | 命令 | 产物 |
| --- | --- | --- |
| macOS | `./scripts/bundle-macos.sh` | `dist/picViewerApp.app`、`picViewerApp-<版本>-macos.zip` |
| Linux | `./scripts/bundle-linux.sh` | `dist/picViewerApp-<版本>-linux-<arch>/`、`.tar.gz` |
| Linux（deb） | `./scripts/bundle-deb.sh` | `dist/picviewerapp_<版本>-1_<arch>.deb` |
| Windows | `.\scripts\bundle-windows.ps1`（PowerShell） | `dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe`、`.zip` |
| Windows（安装包） | `.\scripts\bundle-windows-installer.ps1` | `dist\picViewerApp-<版本>-win64.exe` |

`./scripts/bundle.sh` 按系统自动分派；`PROFILE=debug` 可打调试包，`SIGN=0` 跳过 macOS
ad-hoc 签名。版本号来自 `Cargo.toml`（`APP_VERSION` 单一来源）。

### Windows 安装包

与上游 qView 一样用 **Inno Setup**（`scripts/picViewerApp.iss`），不是 MSI/MSIX；
安装包是**独立命令**，不影响 `bundle-windows.ps1` 的便携包流程。
本机需要装一次 Inno Setup（编译脚本本身不联网）：

```powershell
winget install --id JRSoftware.InnoSetup -e -s winget   # 或 https://jrsoftware.org/isdl.php
.\scripts\bundle-windows-installer.ps1                  # 默认先 cargo build --release，再出安装包
.\scripts\bundle-windows-installer.ps1 -SkipBuild       # 复用 target\release\picViewerApp.exe
```

找不到 `ISCC.exe` 时会直接报错并给出安装提示（不会静默降级）。
脚本会先在 `dist\installer-stage\` 备好打包内容，再交给 ISCC 编译。

- **界面语言**：中文优先。`[Languages]` 里简体中文排第一、英文第二，Inno 默认按 Windows
  显示语言匹配，中文系统直接进中文向导，其他语言落到英文。中文语言包 vendor 在
  `scripts/inno/ChineseSimplified.isl`（来自 Inno Setup 官方源码树，对应 6.5.0+；
  编译器自带包**不含**中文，所以必须随仓库走。换用 Inno Setup 7 时若报缺少消息，
  从 `issrc` 的 `main` 分支取同名的更新版本替换即可）。自定义文案走 `[CustomMessages]`，两语言各一份；
- **默认安装路径**：有固定 D: 盘时装 `D:\picViewerApp`，否则回退到 `%LOCALAPPDATA%\Programs\picViewerApp`
  （选「所有用户」时回退到 `Program Files\picViewerApp`）。判断依据是 `GetDriveType` 返回
  `DRIVE_FIXED`，光驱/优盘/映射的网络盘不算。数据盘不是 D: 的机器用 `/DDataDrive=E:` 覆盖，
  用户在目录页仍然可以自己改；
- 默认**仅当前用户**安装：不弹 UAC，卸载项写在 HKCU；
  向导里仍可切「为所有用户安装」（会提权），静默部署用 `/ALLUSERS`。
  这里故意和 qView 的 all-users 默认不同：Windows 10/11 的默认打开方式（`UserChoice`）和
  本项目的 `settings.json` 本来就是每用户的，提权安装换不到任何额外效果；
- 装 `picViewerApp.exe`（**不带版本号**，快捷方式与注册表 ProgID 才能跨版本保持有效）、
  `LICENSE`、`THIRD_PARTY_NOTICES.md`；
- 开始菜单 / 桌面快捷方式，默认写入桌面图标为**不勾选**；
- 文件关联只写 `OpenWithProgids` 与 `Capabilities`（出现在「默认应用」和「打开方式」里），
  **不改用户的现有默认程序**；扩展名清单与 `src/image_document/detect.rs` 的
  `is_image_path()` 保持一致，新增可解码格式时两处一起改；
- 卸载时询问是否删除 `%APPDATA%\picViewerApp\settings.json`；
- `AppId` 是升级标识（`518E3881-…`），**不要改**，否则会变成并排安装。
- 未做数字签名：SmartScreen 会提示「未知发布者」，需要用户点「更多信息 → 仍要运行」。
  要做签名得买代码签名证书，再给 ISCC 加 `SignTool` 配置。

release profile 使用 `lto = "thin"`、`codegen-units = 1`，并 `strip = "symbols"`、
`panic = "abort"`：产物更小，但 release 编译更慢；release 崩溃没有 Rust backtrace，
排查问题请用 debug 构建。

- macOS：生成 `Info.plist`（图标、单实例、图片 UTI 关联）与 hardened runtime 的 ad-hoc 签名；
  正式分发才需要 `CODESIGN_IDENTITY` / `NOTARIZE=1`。
- 重新打包/重新 ad-hoc 签名后，macOS 可能把 App 当作新的客户端重新询问桌面/网络卷权限；
  在「隐私与安全性 → 文件与文件夹」里重新允许即可（读目录失败时 App 也会提示该路径）。
- Linux：包含 `bin/`、desktop entry、hicolor 图标；`bundle-deb.sh` 另外产出 deb
  （`dpkg-deb` 构建，不需要 root；安装用 `sudo apt install ./dist/picviewerapp_*.deb`）。
  WSL2 建议 Ubuntu 22.04 基线。
- Windows：`build.rs` 用 `assets/app.rc` 把 `assets/icon.ico` 编入 exe。
- 图标源文件是 `assets/icon.svg`（生成脚本的输入）；`assets/icon-original.svg` 是原始 SVG
  的逐字节留档副本，不要编辑。改完图标后运行
  `./scripts/make-icon.sh`（macOS/Linux，需要 rsvg-convert / Inkscape / ImageMagick / sips 之一）
  或 `.\scripts\make-icon.ps1`（Windows，需要 Inkscape 或 ImageMagick），
  重新生成 `icon.png`、多尺寸 `icon.ico` 和 `AppIcon.icns`。

## 功能概览

### 查看器

- **格式**：JPEG/PNG/GIF/WebP/TIFF/BMP/ICO；纯 Rust 解码 HEIC/HEIF、JP2/J2K、JXL、AVIF；
  SVG/SVGZ（`usvg` + `resvg` 直接栅格化）；EXIF 方向校正。
- **色彩**：读取内嵌 ICC。macOS 把窗口的 CAMetalLayer 标记为 Display P3 工作色域，图片像素
  和 UI 颜色都转到 P3（`AutoDetect`/`Disabled` 直接转，`Srgb` 先裁剪到 sRGB 再转），再由
  Core Animation 映射到实际显示器 profile；未标记图片按 sRGB 处理。Windows/Linux 仍是
  未标记的 sRGB 层。
- **动画**：GIF / 动态 WebP / APNG 逐帧控制（暂停、下一帧、速度 ±25%、重置）；
  APNG 支持 `dispose_op`/`blend_op`；超过 128 MiB 走按需解码（6 帧窗口 + 解码线程）。
- **视口**：缩放 / 平移 / 原始尺寸 / 适应窗口；滚轮、拖拽、双指捏合、中键；
  `scrollzoom`、`fractionalzoom`、`cursorzoom`、`scalingtwoenabled` 等设置生效。
- **适配模式**：Fit whole image / Fit height / Fit width；窗口缩放后保持。
- **窗口尺寸**：`windowresizemode` 为 1/2 时按图像尺寸调整，受最小/最大屏幕百分比限制；
  计算时扣除标题栏/边框和菜单栏，百分比相对整屏、以可用区域为上界（对齐 qView `resizeWindow`）。
- **文件夹导航**：Name（自然排序）/ Modified / Created / Size / Type(MIME) / Random，
  升降序、跳过隐藏文件与 `._*`、可选 MIME 内容检测、循环、首/前/后/末/随机。
  目录扫描在后台执行；扫描复用 `DirEntry` 元数据，按排序模式只读取实际需要的字段；
  打开与预加载共享同一个在途解码任务。
- **缩放画质**：`filteringenabled` 选择 Lanczos3 / Nearest，CPU 侧重采样
  （`fast_image_resize` SIMD，关闭 feature 时 `image::imageops::resize` 保底）；
  50ms debounce、3× 上限、接近原尺寸时跳过；动画帧使用同一套重采样，
  当前帧和下一帧在后台预缩放（4MP/帧预算，4 帧缓存），渲染线程不阻塞。

### 文件与系统

- 原生多选 Open、拖拽打开、复制/粘贴（路径 + 位图 + URL）、Reload File、
  Show in Finder / Show File Info、Open Recent。
- Move to Trash / 永久删除 / Restore from Trash；`askdelete`（含 Do not ask again）与
  `afterdelete`（Move Back / Do Nothing / Move Forward）；Rename… 接通真实文件操作。
- Save Image As：导出对话框可选 PNG / JPEG / WebP、JPEG 质量与缩放百分比，并显示目标
  路径（首次使用为用户 Downloads，之后沿用上次选定/使用过的目录，可点 Choose… 改选）；
  动画导出当前帧；后台编码不阻塞界面；同名覆盖由应用内确认框二次确认。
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
- 系统集成：隐藏标题栏、窗口几何持久化、Finder 打开事件、Dock 菜单与最近文件、
  标题栏 proxy icon、Window 菜单窗口列表、CLI `--help/--version`。
- 多窗口：active-window 路由；设置实时应用到所有主窗口。

### 界面与设置

- **主窗口**：深色画布（默认 `#212121`）、4 种标题栏模式、全屏详情栏、
  标题栏 `当前位置/总数`、双击切换全屏、ESC 关闭浮层、⌘W 隐藏、⌘Q 退出。
- **原生 macOS 菜单栏**：picViewerApp / File / Edit / View / Go / Tools / Window / Help，
  菜单项、分隔线、enablement 与 qView `ActionManager` 对齐。
- **右键菜单**：自绘（GPUI 无原生 context menu API），带 Material 图标、快捷键提示、
  子菜单、悬停高亮、边缘翻转。Open Recent / Open With 的系统图标直接画进 32×32 位图，
  渲染后的 `RenderImage` 按路径缓存；菜单每帧重建条目时不会重复转色或上传纹理。
- **Settings**：顶部标签页 Window / Image / Miscellaneous / Shortcuts，选项、顺序、
  默认值、控件联动对齐 qView；含颜色选择、语言选择（Apply/OK 后即时生效，无需重启）、
  36 条快捷键表（双击编辑、键位捕获、冲突校验、恢复默认、即时重新注册）。
- **其他窗口**：Welcome、About、File Info、Rename…、Open URL…、删除确认、Open With、
  Export Image、下载进度。对话框配色跟随系统亮/暗外观（Welcome/About 恒深色）。

## 与 qView 的已知差异

对照上游 `main@b436dff`（2026-11-07 复核）：

- 设置项：上游 `settingsmanager.cpp` 共 35 个 JSON key，`crates/core/src/settings.rs` 实现其中 34 个；
  唯一差异是 `updatenotifications`（更新检查功能已整体移除，不做）。
- 快捷键表：上游 36 条，本项目 36 条，**key 完全相同**。
- 动作库：上游 `actionmanager.cpp` 有 42 个 action；`about`/`welcome`/`clearrecents`/
  `openwithother`/`fullscreen`/`toggletitlebar` 在两边都只是菜单动作，不进可重绑定快捷键表。
- `randomfile`（上游 2026-07 加入）已实现，不是差异。

### 仍未实现

| 功能 | 上游位置 | 说明 |
| --- | --- | --- |
| 原生 Cocoa 右键菜单 | `mainwindow.cpp::contextMenuEvent` | GPUI 无 context menu API，自绘 |
| 系统级安装器 | Windows 有 Inno Setup 安装包（`bundle-windows-installer.ps1`），Linux 有 deb（`bundle-deb.sh`）；macOS 仍只出 zip、Linux 仍缺 rpm | macOS 出 dmg、Linux 出 rpm |

### 行为不完全一致

| 项目 | 本项目 | qView |
| --- | --- | --- |
| 缩放实现 | CPU 重采样（`fast_image_resize`） | Qt `SmoothTransformation`；多一次内存拷贝 |
| 色彩管理 | macOS 以 Display P3 为固定工作色域（窗口层打 P3 标记，图片与 UI 颜色都转 P3，再交给系统映射到显示器）；Windows/Linux 用 sRGB | 每张图片按显示器 profile 转换并给 QImage 打标记，宽色域内容原样保留 |
| 动画帧缩放 | 逐帧同步，单帧 4MP 预算，超出回退 GPU | 无预算 |
| SVG 分辨率 | 4096px 上限 + 32× 上采样 | 按最大屏幕尺寸 |
| SVG 文本 | 系统字体（resvg 栅格化），不做彩色 emoji 逐字替换 | Qt 字体渲染 |
| 错误提示 | 文件名 + 错误文本 | 额外显示 `Error N` 数字码 |
| 滚轮 Auto | 按 `ScrollDelta::Pixels/Lines` 推断设备 | 读取设备类型 |
| Open Recent 图标 | 原生菜单无图标（右键菜单与窗口内菜单栏有系统图标） | 全部用 `QFileIconProvider` |
| 文件对话框过滤 | macOS 用 `NSOpenPanel`/`NSSavePanel`；Windows 用 comdlg32；Linux 用 `zenity`/`kdialog`（缺失时回退 GPUI 对话框） | 全部平台原生过滤 |
| 窗口尺寸上下限 | 百分比下拉选项（5% 步进；最大值按最小值过滤，反之亦然；旧配置的非 5 倍数或越界值作为额外选项保留） | 数值框（5% 步进） |

补充：

- i18n：简/繁中文已补齐代码引用的界面文案；其他语言缺词条时回退英文，MIME/技术错误/部分应用名仍可能英文；语言在 Apply/OK 后即时生效。
- Settings/About/Welcome 使用 GPUI 普通窗口而非 Qt 模态框；视觉与排布对齐 qView。
- 右键菜单不参与系统辅助功能菜单树；原生菜单栏可正常键盘/辅助功能访问。
- 网络卷扫描：按文件名排序时不为隐藏标记逐条 `stat`（网络卷上隐藏判断退化为文件名），
  避免 SMB/NFS 冷缓存下每项数毫秒、大目录累计数秒的延迟；日期/大小排序仍读取元数据。
  扫描期间标题显示「Scanning...（已完成/总数）」，Esc 可取消；同目录再次打开且目录 mtime
  未变时复用现有列表；Reload 强制重扫；文件名定位在精确匹配失败时按大小写不敏感回退；
  读目录失败会弹一次提示，不再静默退化成 1/1。
- 网络卷预加载：按实测延迟自适应。没有测量时只预取下一张、最多 1 个在途；探测+解码
  ≤500ms 时放宽为 Extended 模式前后各两张、最多 3 个在途；≤1500ms 时前后各一张、最多
  2 个在途；更慢则退回 1 个在途。Adjacent 模式始终最多前后各一张。动画暂停时只重采样当前帧，
  预读帧使用低优先级。本地卷仍按设置预取。
- 超大静态图（自适应代理预算约 12–48MP，按物理内存变化；且代理至少要把像素数减半才启用，
  避免为 15% 的收益多分配一份缩放缓冲）：JPEG 用 DCT 缩放直接解码到代理预算，其他格式解码后
  缩到预算；放大到接近原始像素时后台重载全图（左上角显示「正在加载完整分辨率…」），缩回
  适配视图会释放全图恢复代理；导出/复制始终使用全分辨率。代理只降低显示期内存，
  非 JPEG 格式的解码峰值仍是全图。
- 单次解码上限按物理内存的 1/4 动态计算（512 MiB–4 GiB，未知平台 2 GiB）。
- macOS 打包的 `Info.plist` 带有桌面/文稿/下载/可移动卷/网络卷的 TCC 用途说明；读目录因权限
  被拒时，错误框会附带「系统设置 → 隐私与安全性 → 文件与文件夹」的授权路径。
- Linux Wayland：GNOME 不提供服务端窗口装饰，GPUI 也不绘制客户端装饰，因此 Wayland 会话下
  应用显式请求客户端装饰，主窗口与所有对话框自绘标题栏（标题、关闭、拖动、边缘缩放；主窗口
  另有最小化/最大化按钮与双击最大化，对话框只有关闭），全屏时自动隐藏；X11/Windows/macOS
  仍使用系统标题栏。窗口控件为 Firefox 风格 24px 圆形按钮，带无障碍角色/标签与本地化 tooltip；
  标题栏激活时用强调底色、失焦恢复相邻表面色（对齐 Adwaita 的 active/backdrop），与菜单栏
  合并为同一表面、只保留细分隔线；视口、菜单锚点、状态浮层与按图片调整窗口尺寸都会扣除
  标题栏高度，对话框高度按标题栏补偿。

### 工程债与待办

| 项目 | 状态 |
| --- | --- |
| i18n 细节 | 简/繁中文已补齐代码引用的文案；项目新增文案未翻译其他语言，缺词条回退英文；MIME 类型与 Open With 应用名按 qView 保留原文，底层解码细节仍可能英文 |
| CI 首跑 | 暂缓：当前阶段只做功能，不做 CI/自动发布 |
| 缓存 | 2 GiB 全局上限 + 每窗口预算；当前显示的大图也计入全局上限；像素数至少是自适应预算（约 12–48MP）两倍的静态图才使用代理并在放大时重载全图（JPEG 解码峰值已避免，其他格式仍为全图）；预加载缓存允许单个文档用满窗口预算，避免大图预加载后立即被丢弃、反复重解码 |
| 解码峰值 | 单次解码上限按物理内存动态计算；JPEG 使用 `jpeg-decoder` 的 DCT 缩放避免全图峰值；JXL/HEIC/AVIF 没有缩放解码 API |
| 解码线程竞争 | `jpeg-decoder` 走 rayon 全局池；启动时已把池限制为逻辑核数的一半（`windows/startup.rs`），给 GPUI executor 与重采样留核；Windows 实测限核对解码吞吐无显著影响（见「运行」节 bench 数据） |
| JP2 缩放解码 | 暂不做：格式少见；hayro 的 `target_resolution` 需绕开 image hook 并重做色彩/ICC 转换 |
| 配置迁移 | `config_schema` 已有 v0→v1 迁移链；`config_version` 仅记录写入时的应用版本 |
| 色域上限 | 固定 Display P3 工作色域：比 P3 更宽的显示器（Rec.2020 等）会被压到 P3；GPUI 的混合在 P3 编码空间进行；Windows/Linux 仍是 sRGB |
| 跨平台实机 | Windows 已做亮色 150% DPI 视觉走查（2026-11-06），Open With 启动与 File Info 文案已真机确认（2026-11-07）；Linux Wayland 标题栏与 zenity 对话框已真机验证；回收站、窗口内菜单栏、暗色主题仍待补验 |
| 安全 | 剪贴板/下载已改为内存解码；`fuzz/` 已有解码目标，但尚未纳入 CI 长跑 |
| 自动发布 | 暂缓：安装包、签名/公证与发布流程尚未排期 |

当前阶段（2026-11）**只做功能与体验**，CI 与自动发布不在排期：

1. **功能与体验收尾**：最近文件系统图标、右键菜单辅助功能、暗色主题走查等。
2. **性能**：按需用 `PICVIEWER_LOG=debug` 实测 scan/decode/resample；超大图降采样先做设计。
3. **跨平台实机**：补验 Windows/Linux 回收站、窗口内菜单栏、Settings 可见项与暗色主题。
4. **暂缓**：CI 首跑、Gitee Go / GitHub Actions、rpm/msi/dmg、签名/公证与自动发布。

## 运行

```bash
# 空查看器
cargo run --offline

# 启动时显示一张或多张图片
cargo run --offline -- docs/demo.jpg
cargo run --offline -- docs/demo.jpg /path/to/other.png

# 启动时打开文件夹：后台扫描后显示第一张图片（与拖放文件夹一致）
cargo run --offline -- /path/to/folder

# 发布构建
cargo build --release --offline
./target/release/picViewerApp docs/demo.jpg

# 开发用窗口开关
cargo run --offline -- --settings
cargo run --offline -- --welcome
cargo run --offline -- --about
```

需要观察性能时设置 `PICVIEWER_LOG=debug`，会打印目录扫描、preload probe、解码和重采样的耗时。

性能冒烟：`cargo run --release --offline --example bench`（目录扫描、6MP 解码、重采样耗时，
所有耗时取 5 轮中位数以消除桌面背景负载的噪声）。
加 `-- --large` 会额外生成 48MP JPEG，测 DCT 代理解码、全图重载/代理升级，以及并发解码与
重采样抢核时的解码耗时（`jpeg-decoder` 内部用 rayon）。macOS 8 核实测：代理约 315ms /
30.5MiB，全图约 273ms / 183.1MiB；两张并行解码约 1.8×，7 个重采样线程同时跑时单张解码
约慢 1.6×。Windows 16 核实测（2026-11-07）：代理约 330ms / 30.5MiB，全图约 340ms /
183.1MiB；15 个重采样线程抢核时单张解码约 1.2–1.5s。bench 不走应用启动路径，可用
`RAYON_NUM_THREADS=N` 对比限核效果：16→8 线程对解码吞吐的影响在噪声范围内，
限核的收益是给 UI 线程留核、避免多张并行解码时线程过订。**代理主要省内存而不是解码时间**。

配置：

```text
macOS   ~/Library/Application Support/picViewerApp/settings.json
Windows %APPDATA%\picViewerApp\settings.json
Linux   ~/.config/picViewerApp/settings.json（或 $XDG_CONFIG_HOME/picViewerApp/）
```

`PICVIEWER_CONFIG_DIR=/some/dir` 可覆盖；删除配置目录可重新体验首次启动 Welcome。
配置文件无法解析时会先重命名为 `settings.json.corrupt-<时间戳>` 再恢复默认设置，并在启动后提示备份位置。

### 无头 UI 截图

```bash
cargo run --offline --example snapshot --features snapshot
```

用 GPUI 的无头渲染器（macOS 走 Metal）把每个界面输出到 `target/screenshots/`（已 gitignore）。
`snapshot` feature 不进入正式二进制；截图不含原生标题栏，改 UI 后需重跑并肉眼检查。

加 `-- --check` 时不写文件，改为逐屏断言"非空、不是纯色、截图尺寸等于窗口逻辑尺寸 × 缩放因子"
（空窗口/布局尺寸回归会直接失败），CI 的 macOS job 会跑这一项；像素基线与机器字体渲染相关，
因此不做逐像素比对。`tests/ui.rs` 还会断言文件图片与内存图片的右键菜单项及其启用状态。

## 工程结构

Cargo workspace：根 crate `picViewerApp`（lib 名 `picviewer`）只做 GPUI 界面与窗口编排；
纯逻辑在 `crates/core`（lib 名 `picviewer_core`），通过根 lib.rs 的 `pub use` 保持
`crate::settings` / `picviewer::image_document` 等历史路径不变。改 UI 不再重编解码/平台层。

```text
crates/core/         picviewer-core：不依赖窗口系统的纯逻辑（仅余 RenderImage 仍来自 gpui-kit）
  src/
    errors.rs        ImageError / FileOpError / PlatformError
    consts.rs        APP_NAME / APP_VERSION / VIEWER_BG（两个 crate 共用）
    exporter.rs      Save Image As 的编码与缩放（PNG/JPEG/WebP）
    shortcuts.rs     36 条快捷键表与 Settings 显示名（键位格式化在应用侧 shortcut_format）
    settings.rs      qView 设置项与 JSON 持久化
    image_document/  门面、加载编排、元数据/探测/静态/动画/特殊格式解码
      apng.rs        APNG 分块解析/合成/按需解码
      color.rs       ICC 解析、Display P3 工作色域、qcms 变换链
    animation.rs     大动画按需解码（帧窗口 + 解码线程）
    resample.rs      缩放重采样双后端
    i18n.rs          翻译表加载与查找，返回 Arc<str>（词表在 crates/core/assets/i18n/*.json）
    viewport.rs      适配/缩放/平移数学
    folder.rs        目录扫描、排序、前后导航
    platform/        Trash/恢复/显示位置/隐藏文件/名称排序/配置/文件对话框/Open With
    migration.rs     macOS qView 偏好首次启动迁移
    logging.rs       PICVIEWER_LOG 分级日志与 log_* 宏
src/
  main.rs            入口
  windows/           启动、窗口路由、对话框、文件操作、导出与下载
  app_state.rs       全局偏好、命令状态、窗口/对话框注册表
  app_menu.rs        原生菜单栏、Dock 菜单、Window 菜单
  actions.rs         Action 定义与动态键位注册
  theme.rs           配色、尺寸、Material 图标码位（常量 re-export 自 core::consts）
  temp_file.rs       旧版临时图片文件名的识别（仅启动清理使用）
  net.rs             ureq HTTP 客户端（Open URL 下载）
  i18n.rs            应用侧翻译包装：core 的 Arc<str> → GPUI SharedString
  shortcut_format.rs GPUI Keystroke 格式化/捕获（快捷键表数据在 core）
  main_window/       编排（mod.rs）、元素树（view.rs）、动作注册（actions.rs）；
                     session/service/document_controller/viewport/resample/playback/chrome 控制器；
                     file_ops（删除/重命名）、clipboard（复制/粘贴）、export（另存为）
  dialogs/           Settings（按页面拆分）/ Welcome / About / Info / Rename / Open URL / Open With / Export …
  ui/                窗口 facade、自绘菜单、表单控件、共享数值编辑（numeric）、
                     Wayland 自绘标题栏（title_bar）
  snapshot.rs        无头渲染辅助（仅 snapshot feature）
examples/snapshot.rs 全界面截图
fuzz/                解码器模糊测试（独立 crate，cargo-fuzz + nightly）
assets/              字体、图标（i18n 词表在 crates/core/assets/i18n/）
docs/demo.jpg        示例图片
```

## 设计说明

### 为什么关闭窗口是“隐藏”而不是销毁

macOS 27 上，GPUI/AppKit 销毁 NSWindow 会触发 `_NSTouchBarFinderObservation` 的
KVO 异常并崩溃：

```text
Cannot remove an observer <_NSTouchBarFinderObservation …> for the key path "nextResponder" …
```

`src/ui/window.rs` 因此直接调用 AppKit：关闭 = `orderOut:`（保留 NSWindow），
再打开 = `makeKeyAndOrderFront:`；对话框设置 `setExcludedFromWindowsMenu:`；
主窗口按设置强制 `NSAppearanceNameDarkAqua`。

### 菜单

File/Edit/View/Go/Tools/Window/Help 使用 GPUI 原生菜单栏（`cx.set_menus`），
快捷键等价物由 keymap 自动显示。右键菜单没有原生 API，由 `src/ui/menu.rs` 自绘。
Window 菜单的窗口列表由本项目生成（翻译后 AppKit 的自动列表会失效）。

菜单是状态快照：图片加载、全屏切换、设置变化后要 `refresh_menus(cx)` / `cx.set_menus(...)`。
新增菜单项时同步更新 Action、快捷键表（需要时）和右键菜单；条目统一改
`main_window/context_menu.rs` 的 `*_menu_entries()`，右键菜单与窗口内菜单栏会同时生效。

重建原生菜单会收起用户已经打开的菜单，所以 `CommandState` 的相等性按文件扩展名而不是完整路径
比较（Open With 子菜单只依赖扩展名）；幻灯片播放期间只在菜单结构变化时才重建，
播放推进不会把菜单顶掉。

### 平台层

Trash/恢复、重命名、文件管理器、隐藏文件、本地化排序、配置目录、平台文案、快捷键格式
统一走 `crates/core/src/platform` 的 `Platform` trait。macOS 用 `NSFileManager`/CoreFoundation，文件选择用
`NSOpenPanel`/`NSSavePanel`；Windows/Linux 用 `trash` crate（Shell API / freedesktop），
撤销通过原路径 restore。新增平台能力时扩展 trait，不要在 UI 代码里散落 `cfg(target_os)`。
文件选择由 `FileDialogs` 子 trait 提供：返回 `None` 时调用方回退到 GPUI 的
`prompt_for_paths`/`prompt_for_new_path`。原生面板以 oneshot receiver 异步返回，
调用方用 `cx.spawn` 等待，**不能**在 action 回调里 `runModal`。

### 导出

Save Image As 先打开 `ExportDialog` 选格式（PNG/JPEG/WebP）、JPEG 质量与缩放百分比，
对话框里显示目标路径：默认上次使用的目录（首次为 Downloads），点 Choose… 走平台保存面板
（macOS 为 `NSSavePanel`，按所选扩展名过滤）改选。确认后直接写入该路径；目标已存在时
先弹应用内替换确认。编码与缩放由 `exporter.rs` 完成并放到后台 executor；写入前统一扩展名。
下载目录由 `platform::AppPaths::downloads_dir()` 解析（Windows 走 Known Folder API，
Linux 读 XDG `user-dirs.dirs`，macOS 为 `~/Downloads`）。

### 内存图片

剪贴板和 Open URL 的图片用 `ImageDocument::load_from_bytes` 直接解码，不再写临时文件。
`DocumentOrigin::Memory` 记录来源：这类图片没有文件路径，删除/重命名/Show in Finder/
Open With/最近文件等路径动作会被禁用；缩放、旋转、复制、Save Image As 与 File Info 仍可用。

### 状态与设置

- 全局 `AppState`：`prefs`、`active_main`、`main_windows`、`window_titles`、对话框句柄、
  `has_image`、`fullscreen`、`any_slideshow`。
- Settings 持久化为 JSON，修改后调用 `AppState::save()`；保存只把快照交给后台 writer 线程，
  连续写入会合并，退出前 `Preferences::flush()` 等待落盘。
- 设置生效分级：背景色/标题栏/深色/缩放/预加载/排序等即时或下次加载生效；
  隐藏标题栏、Dock 最近文件、窗口几何已接入。
- 语言切换：`OptionsDialog::apply` 调用 `i18n::init` 换表，重建原生菜单并
  `refresh_windows()`；所有标签在下一帧按新语言重新查表，各对话框在 render 里检测语言变化后
  同步自己的窗口标题（标题只在创建时设置，不像标签那样每帧重查）。
- 对话框通过 `raise_existing` / 存储 handle 复用；显示统一走 `defer_show`。

### 解码、动画与缓存

- **扫描与加载**：`Folder::scan` 在后台执行，用 generation 丢弃过期结果；打开与预加载
  共用同一个 in-flight 解码任务（按 path + rotation + color mode 去重），
  导航到正在预加载的文件不会重复解码。
- **大图**：静态图用 mmap 解码；超过 8 GiB 拒绝。预加载按解码内存计预算
  （Adjacent 256,000 KiB / Extended 2,048,000 KiB），>80MP 或 >256MB 不预加载。
- **缓存上限**：每窗口有模式预算，另加进程级 2 GiB 上限；超限时各窗口按 LRU 清理；
  当前显示的文档不入缓存。单个预加载文档可以占满窗口预算（相机原图常超过预算的一半），
  否则会解码后立即丢弃、每次调度都重来一遍。
- **纹理生命周期**：GPUI 的 `img()` 会把 `RenderImage` 常驻在窗口 sprite atlas 中，仅丢弃
  `Arc` 只释放 CPU 缓冲，不释放显存。换图、换缩放、动画帧淘汰、释放代理备份时都要调用
  `main_window::release_images()`（内部 `App::drop_image`，延迟到本帧更新结束执行）。
  显示缩放纹理时也会释放整张原图的 atlas 条目，避免 40MP 照片在适配视图下仍占一整张显存。
- **动画按需解码**：超过 128 MiB 的 GIF/WebP/APNG，打开时只解析容器元数据并解前 6 帧，
  之后由专用解码线程按播放位置解码、按距离淘汰窗口。`image::Frames` 不是 `Send`，
  所以解码器放在 `std::thread`，UI 通过 `mpsc` 请求、共享窗口读帧；
  `Save Frame As`/Copy 走 `ensure()`。小动画仍整段解码；2 GiB / 10000 帧上限保留。
- **ICC / 工作色域**：macOS 的 `ui::window::ensure_working_color_space` 给每个窗口的
  CAMetalLayer 设 `displayP3ColorSpace`；解码时按「内嵌 profile →（`Srgb` 模式下先裁剪到
  sRGB）→ Display P3」组成 qcms 变换链，大图按 4 字节对齐分块并行执行。UI 调色板
  （`theme::working_palette`）、查看器背景色、系统文件/应用图标也统一转 P3；无头渲染
  （snapshot 与像素测试）调用 `use_srgb_working_space()` 退回 sRGB。**不要**只给 CAMetalLayer
  标记却不转换像素，或转换后不标记：两次转换会让照片发灰、发暗。
- **重采样**：`resample::target_size()` 是纯函数（3× 上限、1px 容差、保持宽高比）；
  `fast-resize` feature 走 SIMD，否则 `image::imageops::resize`。静态图后台任务 +
  generation 防竞态；动画帧在后台预缩放（4MP/帧预算；预读 2–4 帧、缓存 4–6 帧，
  按实测重采样耗时与当前帧延迟/播放速度自适应）；50ms debounce。
- **render 快照与翻译**：render 只复制轻量 `RenderSettings`，不每帧 clone `Settings`；
  i18n 表存 `Arc<str>`，core 的 `t()` 返回 `Arc<str>`，应用侧 `src/i18n.rs` 包装成 GPUI
  `SharedString`（同一套 SmolStr 转换，无额外每帧分配）；词表整体放在 `RwLock<Option<Arc<Catalog>>>`，
  读取短暂持读锁克隆 `Arc`，切换语言后旧词表随引用计数回收（不再永久泄漏）。
- **后台任务优先级**：打开文件、静态/动画重采样用 `Priority::High`；预加载、preload probe、
  目录扫描和拖放目录扫描用 `Priority::Low`，大目录扫描不会把当前图的解码与缩放挤到后面。
- **耗时日志**：`PICVIEWER_LOG=debug` 会打印 folder scan、preload probe、decode、
  静态/动画 resample 的耗时。

### 已知风险与注意

1. 解码在后台线程；切图靠 `load_token` 丢弃旧结果，不要去掉 token 检查。
2. `RenderImage` 全程 BGRA；重采样直接对 BGRA 做，不要来回转 RGBA。
3. SVG 固定 4096px/32× 栅格化，极限放大仍会糊。
4. 自动窗口尺寸依赖 `window.display(cx)`；headless 截图必须 `suppress_window_resize()`。
5. `any_slideshow` 仍是应用级标志；窗口注册表已做失效 entity 清理。
6. Window 菜单窗口列表由本项目生成（AppKit `setWindowsMenu:` 在翻译后失效），
   对话框另设 `setExcludedFromWindowsMenu:` 双保险，但隐藏对话框仍可能出现在自动列表。
7. `--settings` / `--welcome` / `--about` 是开发开关。
8. 受限沙箱才会出现 `~/Library` 写入告警，正常 IDE/终端不会出现。
9. 原生文件面板必须用 `beginWithCompletionHandler:` 异步打开；在 action 回调里 `runModal`
   会嵌套 AppKit 事件循环并重入 GPUI 的 `App` RefCell（`RefCell already borrowed` → abort）。
10. release 构建 strip 符号且 `panic = "abort"`：崩溃没有 Rust backtrace；排查问题用 debug 构建。
11. 宽色域依赖 GPUI 把 `CAMetalLayer` 作为窗口 backing layer（`view.layer`）。升级
    `gpui-kit` / `gpui-pre` 后要确认 `ensure_working_color_space` 仍能取到该 layer，并用 sRGB
    与 P3 两张色块图重新对比 qView。

## 测试与 CI

```bash
cargo build
cargo test --workspace --lib   # 200 例（含 7 例 ignored；平台用例按系统条件编译）
cargo test --workspace         # macOS 上 tests/menu_bar.rs 为 0 例（见下）
cargo clippy --all-targets
```

- `tests/menu_bar.rs` 验证窗口内菜单栏，只在 Windows/Linux 有意义——macOS 走原生菜单栏、
  `visible()` 恒为 false，所以文件顶部加了 `#![cfg(not(target_os = "macos"))]`，macOS 上是 0 例。
- `tests/dialogs.rs` 在 macOS 与 Windows/Linux 都运行：macOS 断言隐藏窗口被复用，
  其他平台断言销毁后能重建；无头截图冒烟检查见上文的 `--check`。
- `tests/ui.rs` 用 GPUI test harness 打开真实窗口，覆盖大图代理升降级、键盘导航和
  Reload 强制重扫（目录 mtime 不变时仍刷新列表）。Reload 用例限 Unix：std 在 Windows
  上无法打开目录句柄设置时间戳。
- `tests/settings_edit.rs`、`tests/export_edit.rs`、`tests/window_size_options.rs` 是
  GPUI 接线测试：设置/导出的数值框输入与粘贴必须落到应用后的偏好和编码参数，
  窗口尺寸上下限下拉互相过滤。
- `tests/i18n.rs` 扫描源码中的 `t("…")` 等字面量，守护简中翻译表不缺词条；
  `tests/viewer_flow.rs` 做目录扫描 → 解码 → 变换 → 动画的跨模块集成检查。
- 本机（macOS 27）已通过 `cargo build`、`cargo test --lib`、无头截图与 `./scripts/bundle.sh`；
  Windows 已完成亮色 150% DPI 的真实窗口视觉走查（2026-11-06），Linux Wayland 自绘标题栏
  与 zenity 对话框已真机验证（2026-11）；回收站、窗口内菜单栏与暗色主题仍待补验。
- 纯逻辑（视口/窗口尺寸、排序、重采样、导出编码、i18n、ICC 模式映射）有单测；
  GPUI 交互仍需真机验证。
- 色彩：用 sRGB 色块图与 Display P3 色块图分别对比 qView 截图，P3 层标记后同一张图的
  八个色块逐通道一致（误差 ≤1）；宽色域 P3 原色也一致。无头渲染走
  `use_srgb_working_space()`，不做 P3 转换。
- `.github/workflows/ci.yml` 在 macOS/Ubuntu/Windows 跑 build/test/clippy/fmt；
  `check-cross.yml` 额外验证 `crates/core/src/platform` 的三目标编译。
  Linux 需要 `libfontconfig`、`libfreetype`、`libwayland`、`libx11-xcb`、
  `libxkbcommon-x11`、`libvulkan`、`pkg-config`。
- workflow 已提交，但尚未在真实 runner 上跑过。
- 依赖检查：`deny.toml` + CI 的 `cargo-deny` / `cargo-audit`；工具链由 `rust-toolchain.toml` 固定到 stable。

## 致谢与许可

- 上游项目：[qView](https://github.com/jurplel/qView) by jurplel and contributors（GPLv3）。
  本项目的界面文案、菜单结构、快捷键表、设置项、样式与部分资源取自/参照 qView。
- 本项目以 **GPL-3.0-or-later** 发布，见 [LICENSE](LICENSE)。
- 字体：Lato（SIL OFL 1.1）、Material Icons Outlined（Apache 2.0），
  详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
- “qView” 名称与图标归上游作者所有；本项目是用于学习和本地开发的界面复刻，与上游无隶属关系。
