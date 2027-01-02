# 工程结构与设计说明

> 返回 [README](../README.md) · 功能与差异见 [qview-parity.md](qview-parity.md) · 代理约定见 [AGENTS.md](../AGENTS.md)

## 工程结构

Cargo workspace：根 crate `picViewerApp`（lib 名 `picviewer`）只做 GPUI 界面与窗口编排；
纯逻辑在 `crates/core`（lib 名 `picviewer_core`），通过根 lib.rs 的 `pub use` 保持
`crate::settings` / `picviewer::image_document` 等历史路径不变。改 UI 不再重编解码/平台层。

```text
crates/core/         picviewer-core：不依赖窗口系统/GPUI 的纯逻辑（帧经 FrameImage trait 由渲染器注入）
  src/
    errors.rs        ImageError / FileOpError / PlatformError
    consts.rs        APP_NAME / APP_VERSION / VIEWER_BG（两个 crate 共用）
    frame.rs         FrameImage/FrameFactory trait；未注入时回退纯 CPU 帧（测试/fuzz）
    exporter.rs      Save Image As 的编码与缩放（PNG/JPEG）
    shortcuts.rs     36 条快捷键表与 Settings 显示名（键位格式化在应用侧 shortcut_format；`group()` 为 Settings 表格的 Picview 式分组，仅展示用）
    settings.rs      qView 设置项与 JSON 持久化
    image_document/  门面、加载编排、元数据/探测/静态/动画/特殊格式解码
      mod.rs         ImageDocument 门面、变换与对外 API
      load.rs        文件/内存解码编排（代理、动画、缩略图预算、颜色管线）
      tests.rs       解码/变换/代理/缩略图单测
      apng.rs        APNG 分块解析/合成/按需解码
      png_stream.rs  PNG 行流式 box 平均直产代理（非隔行、无旋转）
      color.rs       ICC 解析、Display P3 工作色域、moxcms 变换链
      photo.rs       File Info 的 EXIF/ICC 轻量读取（无第三方元数据库）
    animation.rs     大动画按需解码（帧窗口 + 解码线程）
    resample.rs      缩放重采样双后端、动画帧重采样预算与自适应预取窗口
    workflow.rs      纯工作流状态机（LoadState/LoadPhase、ProxyMigration、CropPhase/PreviewLoad/FullPreview）
    i18n.rs          翻译表加载与查找，返回 Arc<str>（词表在 crates/core/assets/i18n/*.json）
    viewport.rs      适配/缩放/平移数学
    pixel_probe.rs   放大镜取色：视口点→源图像素映射、按帧尺寸缩放采样与 HEX 格式化
    folder.rs        目录扫描、排序、前后导航（单测在 folder/tests.rs）
    platform/        Trash/恢复/显示位置/隐藏文件/名称排序/配置/文件对话框/Open With
    migration.rs     macOS qView 偏好首次启动迁移
    logging.rs       PICVIEWER_LOG 分级日志与 log_* 宏
src/
  main.rs            入口
  windows/           启动、窗口路由、对话框、文件操作、导出与下载
  app_state.rs       全局偏好、命令状态、窗口/对话框注册表
  app_menu.rs        原生菜单栏、Dock 菜单、Window 菜单（六组共享菜单渲染自 menu_model）
  menu_model.rs      六组共享菜单（File/Edit/View/Go/Tools/Help）的单一声明与启用条件
  actions.rs         Action 定义与动态键位注册
  theme.rs           配色、尺寸、Material 图标码位（常量 re-export 自 core::consts）
  temp_file.rs       旧版临时图片文件名的识别（仅启动清理使用）
  net.rs             ureq HTTP 客户端（Open URL 下载）
  i18n.rs            应用侧翻译包装：core 的 Arc<str> → GPUI SharedString
  frame_bridge.rs    GpuFrame 零拷贝桥：core 帧 → RenderImage（img()/drop_image），app_state::init 注入
  thumbnail_cache.rs 进程级缩略图缓存（path + 色彩模式 + 尺寸，LRU 与失败记忆）
  thumbnail_disk.rs  网络卷缩略图的落盘缓存（原始像素 + 5 天 TTL，仅后台读写；首页最近条另按路径缓存）
  shortcut_format.rs GPUI Keystroke 格式化/捕获（快捷键表数据在 core）
  main_window/       编排（mod.rs）、元素树（view.rs）、根元素输入处理（input.rs）、动作注册（actions.rs）；
                     session/service/document_controller/folder_scan/proxy/transform/viewport/resample/playback/chrome 控制器；
                     navigator（Picview 式放大导航缩略图：后台缩略图缓存 + 白框拖拽/点击平移）；
                     tool_bar（Picview 式底部悬浮快捷操作栏）；
                     sidebar（Picview 式左侧缩略图侧边栏：虚拟化滚动 + 可见范围后台缩略图缓存）；
                     inspector（Picview 式右侧属性面板：点信息按钮 / 菜单 / 快捷键切换，切图实时刷新）；
                     empty_state（Picview 式无图引导页：图标/拖放提示/最近缩略图）；
                     find（⌘F 文件夹内查找浮层：文件名子串匹配、8 行结果 / 64 条预算、直接按键输入）；
                     drag_out（整图可见时把当前图拖出为系统文件拖拽：跟随指针的徽标 + 平台能力门控）；
                     view_sync（View → Sync View：跨窗口广播缩放与相对平移，接收方裁剪后不回写）；
                     loupe（`L` 放大镜：只画镜片，不显示取色读数；镜片与取色器共用）；
                     picker（`E` 取色器：自带共用镜片 + 指针跟随的读数条 + `C`/`Shift+C` 复制；
                     与放大镜独立开关，两者共用同一块镜片不重复绘制）；
                     file_ops（删除/恢复/重命名/Reload/Show in Finder/Open With/File Info）、
                     clipboard（复制/粘贴）、export（另存为）
  dialogs/           Settings（按页面拆分）/ Welcome / About / Crop（Picview 式独立裁剪窗口：
                     crop/mod 会话与预览、crop/geometry 选区几何、crop/save 覆盖保存、
                     crop/render 覆盖层与工具栏、crop/tests 单元测试）/
                     Rename / Open URL / Open With / Export …
  ui/                窗口 facade、自绘菜单、表单控件（widgets 紧凑控件 / dialogs/options/controls
                     设置卡片控件，共用 controls 的按钮与 focus 的键盘焦点/Tab 原语）、
                     对话框公共状态（dialog_shell）、共享数值编辑（numeric）、
                     共享格式化（format）、自绘标题栏（title_bar：Wayland 全部窗口 + macOS 主窗口，
                     主窗口栏尾带幻灯片/置顶按钮）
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
主窗口在勾选“强制深色模式”时设 `NSAppearanceNameDarkAqua`，否则清空窗口外观跟随系统；
Windows/Linux 没有可移植的窗口外观覆盖，同一设置由 `theme` 的全局覆盖直接让对话框与窗口 chrome
使用深色调色板，关闭时回退 `window.appearance()`。

主窗口关闭按 `quitonlastwindow` 处理：最后一个仍打开的主窗口（用 AppKit
`isVisible`/`isMiniaturized` 判断，隐藏的同级窗口不算）关闭时 `cx.quit()`，否则只隐藏。
系统红绿灯按钮与 ⌘W 走同一套 `close_main_window`，避免两条关闭路径行为分叉。

`windows::run()` 用 `Application::on_reopen` 接住 Dock 图标重激活：没有可见主窗口时恢复
上次活动的那个（没有则新建空窗口）。Open / Open URL / Open Recent 在选目标窗口前先调用
`reveal_main_window_if_needed`，避免把内容装进隐藏窗口。窗口几何在 `is_fullscreen()` 时
跳过落盘，恢复时由 `reachable_window_bounds` 把离屏或超出屏幕的窗口收回主屏可见区域。

### 菜单

File/Edit/View/Go/Tools/Window/Help 使用 GPUI 原生菜单栏（`cx.set_menus`），
快捷键等价物由 keymap 自动显示。右键菜单没有原生 API，由 `src/ui/menu.rs` 自绘。
Window 菜单的窗口列表由本项目生成（翻译后 AppKit 的自动列表会失效）。

菜单是状态快照：图片加载、全屏切换、设置变化后要 `refresh_menus(cx)` / `cx.set_menus(...)`。
窗口动作按模式作用域表 `crates/core/src/action_scope.rs`（`UiMode` Viewer/Gallery/Culling ×
`ActionClass` Document/Navigation/Zoom/PathFile/TrashHistory/Global → Current/GallerySelection/
Blocked）判定：处理器用 `MainWindow::action_allowed` / `path_action_target` 守卫，菜单用
`CommandState::action_allowed` 置灰，两处同源。新增单文件动作时先归类并在处理器里调用对应
守卫，再按同一类在 `src/menu_model.rs` 里声明菜单条目与 enabled 条件；路径类动作统一走
`path_action_target()`，不要在 handler 里直接读 `session.file_path()`。
不需要每次重绘都重算快照：窗口首帧注册 `observe_window_activation`，激活/失焦时把
`active_main` 指向当前窗口并发布一次；其余命令状态变化由各自的 action 显式发布
（例如 `toggle_always_on_top`）。这样 render 不再写全局菜单状态，也去掉每帧的标题
`String` 与 `CommandState`（含 `PathBuf`）克隆。
右键菜单与窗口内菜单栏的条目**在打开时构建一次并缓存**（`ContextMenuState` / `MenuBarState`
里存 `Rc<Vec<MenuEntry>>`），悬停、幻灯片推进只改高亮，不再逐帧格式化快捷键或枚举 Open With；
只有命令状态（`CommandState`）或语言变化才重建。菜单渲染因此改为借用条目，动作用
`boxed_clone()` 复制。
新增菜单项时改 `src/menu_model.rs`（顺序、文案、启用与勾选条件、图标与快捷键提示都在这里），
两套渲染器各取所需：`app_menu.rs` 渲染成原生 `Menu`，`main_window/context_menu.rs` 渲染成
`MenuEntry`（窗口内菜单栏、右键菜单的 View/Tools/Help 子菜单共用）；平台/表面差异用
`MenuSurface` 与 `macos` 在模型内分支，不要再分别改两份列表。macOS 独有的应用菜单与 Window
菜单（含窗口列表）仍只在 `app_menu.rs` 构建。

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

Save Image As 先打开 `ExportDialog` 选格式（PNG/JPEG）、JPEG 质量与缩放百分比，
对话框里显示目标路径：默认上次使用的目录（首次为 Downloads），点 Choose… 走平台保存面板
（macOS 为 `NSSavePanel`，按所选扩展名过滤）改选。确认后直接写入该路径；目标已存在时
先弹应用内替换确认。编码与缩放由 `exporter.rs` 完成并放到后台 executor；写入前统一扩展名。
像素由 `windows::export_pixels` 准备：源文件带 RGB profile（含 sRGB）时，先用
`ImageDocument::load_source_space` 重新解码、重放旋转，再缩放并写回原 profile —— 工作色域的
像素已经丢掉了色域外的颜色，直接导出会把广色域永久压窄。未标记文件在 macOS 上同样重解码、
像素值原样保留，写回时补写显式 sRGB ICC（不能打工作色域的 P3 标签）；Windows/Linux 的工作
色域就是 sRGB，直接复用已解码像素（少一次全分辨率解码），导出时同样补写 sRGB ICC。
macOS 上工作色域是 P3，这一步对 sRGB 文件同样必要，否则导出会把普通 sRGB 图静默升级成 P3。
灰度 / CMYK / 动画 / 内存来源回退到 `full_resolution` 的工作色域像素，此时标签取
`working_space_icc()`（灰度源已由解码器展开成 RGB，原灰阶 profile 不再描述这些字节）。
下载目录由 `platform::AppPaths::downloads_dir()` 解析（Windows 走 Known Folder API，
Linux 读 XDG `user-dirs.dirs`，macOS 为 `~/Downloads`）。

### 内存图片

剪贴板和 Open URL 的图片用 `ImageDocument::load_from_bytes` 直接解码，不再写临时文件。
`DocumentOrigin::Memory` 记录来源：这类图片没有文件路径，删除/重命名/Show in Finder/
Open With/最近文件等路径动作会被禁用；缩放、旋转、复制、Save Image As 与 File Info 仍可用。

### 状态与设置

- 全局 `AppState` 拆成 `services`（`documents`/`decode_jobs`/`thumbnails`/`preload`）、
  `windows`（`active_main`/`main_windows`/`window_titles`/退出订阅）、`ui`
  （命令快照、裁剪/模态状态、`dialogs` 句柄）和 `prefs`。窗口注册表、共享服务与界面状态分开。
- 每窗口的加载流水线用 `session::LoadPhase`（Idle / Decoding / Preparing）表达，
  代理升降级用 `session::ProxyMigration`（Idle / Upgrading / Downgrading / Failed）表达；
  控制器只通过 `begin_load` / `begin_install` / `finish_load` 与 `begin_proxy_*` /
  `finish_proxy_*` 转移，过期回调由 token 校验拒绝，不再散落多个并行布尔量。
- 裁剪窗口用 `CropPhase`（Editing / Applying / Review / PreparingOverwrite）、
  `PreviewLoad`（Idle / Waiting / Loading）和 `FullPreview`（Idle / Loading / Failed）表达阶段；
  generation 只负责丢弃过期回调。
- Settings 持久化为 JSON，修改后调用 `AppState::save()`；保存只把快照交给后台 writer 线程，
  连续写入会合并，退出前 `Preferences::flush()` 等待落盘。
- 设置生效分级：背景色/标题栏/深色/缩放/预加载/排序等即时或下次加载生效；
  隐藏标题栏、窗口几何已接入；Dock / Apple 菜单的系统最近项目按 `systemrecents`
  （macOS 专用，默认关）决定是否登记，关闭时启动与 Apply 都会清空系统列表。
- 持久化节流：recents 与窗口几何都采用"静默 500ms 后才落盘"的代际 debounce，
  持续拖动/缩放期间只更新待写值；幻灯片播放期间不逐个记录 recents（否则每秒重写
  settings.json 且把最近文件刷成整段幻灯片），停止或自然播完时只记录当前图片一次。
- 语言切换：`OptionsDialog::apply` 调用 `i18n::init` 换表，重建原生菜单并
  `refresh_windows()`；所有标签在下一帧按新语言重新查表，各对话框在 render 里检测语言变化后
  同步自己的窗口标题（标题只在创建时设置，不像标签那样每帧重查）。
- 对话框统一走 `windows/dialogs.rs` 的 `reuse_dialog` / `open_dialog`：
  复用前探测句柄存活（macOS 隐藏、Windows/Linux 销毁），新开、缓存句柄、blocker 登记与
  `defer_show` 在一个入口完成；需要模态的对话框用 `block` 标志或 `LiveDialog::block`。
  每个对话框嵌一个 `ui::dialog_shell::DialogShell`（焦点句柄、首帧关闭接线与聚焦、语言/标题同步）：
  首帧统一走 `DialogShell::begin` / `begin_hide_on_close` → `ui::window::install_dialog_close`
  （所有平台都经 `on_close` 路由原生关闭按钮，关闭时的清理只写一处；macOS 的关闭=隐藏 +
  `setExcludedFromWindowsMenu:`），标题用 `sync_title` / `sync_title_with`（只在语言或标题键
  变化时写入原生窗口，不像标签那样每帧重查）；新增对话框不要再手抄 `cfg(target_os)` 或
  首帧样板，Esc 语义各对话框不同（export 的 preparing、crop 的分阶段、prompt 的输入栏拦截）
  仍留在各自窗口里。

### 进程级状态与初始化顺序

进程级全局各自有注入点与未注入回退；新增同类状态时登记到此表，注入点尽量放在
`app_state::init`，保证 run / 集成测试 / snapshot 三个入口一致：

| 状态 | 注入点 | 未注入回退 |
| --- | --- | --- |
| 单实例通道 | `windows::run()` 在 help/version 之后、rayon 初始化之前（Windows 命名管道 / macOS、Linux Unix socket） | `Instance::Disabled`（每个文件独立进程） |
| rayon 全局池（限核一半） | `windows::run()` 启动前 | 默认池（测试/snapshot 不限核） |
| panic hook（崩溃报告） | `windows::run()` 第一行 `crash::install()` | 默认 hook（测试二进制不安装） |
| 帧工厂 `FrameFactory` | `app_state::init` → `frame_bridge::init`（OnceLock，重复 no-op） | 纯 CPU 帧（core 单测/fuzz） |
| 菜单键盘拦截器 | `app_state::init` → `intercept_keystrokes`（Subscription detach）；keymap 绑定先于 key-down 监听器解析，弹窗菜单的方向键/Enter 必须在这里拦截 | 无拦截（菜单不可键盘导航） |
| `AppState` | `app_state::init` | 无（取用即 panic，入口必须先 init） |
| i18n 词表 | `run()` 在 app_state 之后 `i18n::init(language)`；切换语言重跑 | 英文源字符串（测试 harness 不 init） |
| 工作色域标志 | 无头/像素测试 `use_srgb_working_space()`；真窗口逐窗口 `ensure_working_color_space` | sRGB |
| 暗色覆盖 | 仅 snapshot feature：`theme::set_dark_appearance_override`（无头测试平台窗口恒亮且无 AppKit 外观通知，走查强制暗色） | 关（按窗口外观） |
| proxy 预算覆盖 | 仅测试 `set_proxy_budget_override`，Drop 归零 | 按物理内存自适应 |

入口顺序：`run()` = 单实例探测（Windows/Linux/macOS；第二个进程转发参数后直接退出）→ rayon →
GPUI init → fonts → `app_state::init`（帧工厂 + AppState）→ `i18n::init` → actions/键位 → 窗口。
测试/snapshot = GPUI init → fonts → `app_state::init`。
应用侧 `gpu()` downcast 以「帧工厂已注入」为前提；绕过 `app_state::init` 的新入口会在
渲染期 panic，务必走统一入口。

崩溃报告：hook 把版本、系统、时间、线程、panic 消息、位置与 backtrace 写入
`<配置目录>/logs/crash-YYYYMMDD-HHMMSS-<pid>.log`（保留 5 份），Help → Open Log Folder
可直接打开目录；正常启动只注册闭包，不读盘、不抓栈。原生崩溃（SIGSEGV、ObjC 异常）
不在 panic hook 的覆盖范围内。

### 解码、动画与缓存

- **扫描与加载**：`Folder::scan` 在后台执行，扫描 key/generation/取消标志/进度/force/
  读目录错误目录收在 `session::FolderScanState`；预载窗口与 probe/decode EWMA 由
  `src/preload.rs` 在 `SharedServices` 中全进程共享，在途上限对所有窗口一起生效；打开与预加载
  共用进程级 in-flight 解码任务（`src/decode_jobs.rs`，按 path + rotation + color mode 去重），
  多个窗口同时打开/预载同一文件也只解码一次；完成回调跑在 App 上下文，
  启动任务的窗口关闭后其他窗口的等待者仍会收到结果。没有等待者、owner 又已关闭的
  preload 结果直接丢弃，不会插入无关窗口的缓存。
- **大图**：静态图用 mmap 解码；超过 8 GiB 拒绝。预加载按解码内存计预算
  （Adjacent 256,000 KiB / Extended 2,048,000 KiB），>80MP 或 >256MB 不预加载。
- **缓存上限**：解码邻图缓存在 `AppState` 里由所有窗口共享（`src/document_cache.rs`）；
  进程级字节账本只有一份：`DocumentCache` 同时记录缓存条目与各窗口当前显示/代理文档的字节
  （`external_bytes`），2 GiB 上限、按窗口裁剪和 debug 日志都从这里取数；
  条目记录所有复用过它的窗口（多 owner），按 owner 分别记账并采用访问序 LRU（命中会刷新顺序），
  一个窗口的预算裁剪只会撤销自己的引用，另一窗口仍在使用时像素不会被释放；
  单窗口按模式预算与 32 条上限裁剪，再加进程级 2 GiB 上限。
  条目按 path + rotation + color mode + size/mtime 分条存储，不同窗口可以各自显示不同朝向，
  同一路径的旧文件版本可以和新版本共存；
  窗口打开时用 `CachePin` 租约固定条目并 clone 文档，显示中的条目不会被 LRU 淘汰，
  多个窗口可同时复用同一份像素；租约的 pin 计数放在缓存 `RefCell` 之外，Drop 不依赖借用，
  因此任何重入场景都不会丢失 unpin。缓存负责 pinned 条目的字节记账，窗口的 current/backup
  计 0，租约释放后条目重新参与淘汰。窗口关闭只撤销 owner 引用（`detach_owner`），
  缓存像素保留给新窗口复用，最终由全局 LRU 回收。`clear_cache` 只清该窗口未 pinned 的引用；
  文件失配时只移除选中的旧版本，Reload 只清该路径的 unpinned 版本，pinned 的旧版本留到租约释放。
  单个预加载文档可以占满窗口预算（相机原图常超过预算的一半），否则会解码后立即丢弃、每次调度都重来一遍。
  幻灯片停止（手动停止或自然播到结尾）会清掉本窗口的预载缓存、抑制停止前已在途的预载结果入缓存，
  并在最后一个在途任务结束后再清一次；下一次导航恢复正常预载（停止时不再立刻重新预载两侧邻图），
  代价是停止后立即回看上一张会重解码。解码帧的最后一个 CPU 引用释放时，macOS 对整页调用
  `madvise(MADV_FREE_REUSABLE)` 立即归还像素页——`malloc_zone_pressure_relief` 对 libmalloc
  的 Malloc Large 缓存无效，直接 advise 才不会让已死的 40MP 帧在 footprint 里停留几分钟。
  macOS 构建还在启动环境里设 `MallocLargeCache=0`（`cargo` 的 `[env]` 与打包 `Info.plist` 的
  `LSEnvironment`），让 libmalloc 的大块 free 直接 munmap，覆盖 madvise 管不到的解码临时缓冲；
  代价是大图解码约慢 5–13%（JPEG 代理路径最明显），幻灯片 1 秒间隔下无感。
- **纹理生命周期**：GPUI 的 `img()` 会把 `RenderImage` 常驻在窗口 sprite atlas 中，仅丢弃
  `Arc` 只释放 CPU 缓冲，不释放显存。换图、换缩放、动画帧淘汰、释放代理备份时都要调用
  `main_window::release_images()`（内部 `App::drop_image`，延迟到本帧更新结束执行）。
  单显示纹理（重采样结果、导航缩略图）用 `main_window::texture::TextureSlot`，替换/清空即释放
  旧纹理；窗口里的文档槽只通过 `set_displayed_document` / `clear_displayed_document` /
  `release_displayed_document_images` 三个入口释放整份文档纹理（内部统一
  `release_document_images()` 并调用 `gpu_all()`），`apply_prescaled` 在安装显示纹理时自动释放
  原图纹理，避免各调用点漏调；代理备份的纹理仍由 `set_proxy_backup` 负责。
  显示缩放纹理时也会释放整张原图的 atlas 条目，避免 40MP 照片在适配视图下仍占一整张显存。
- **动画按需解码**：超过 128 MiB 的 GIF/WebP/APNG，打开时只解析容器元数据并解前 6 帧，
  之后由专用解码线程按播放位置解码、按距离淘汰窗口。`image::Frames` 不是 `Send`，
  所以解码器放在 `std::thread`，UI 通过 `mpsc` 请求、共享窗口读帧；
  `Save Frame As`/Copy 走 `ensure()`。小动画仍整段解码；2 GiB / 10000 帧上限保留。
  动画与幻灯片都跟随 `Window::observe_window_visibility`（macOS 为 NSWindow occlusionState，
  含最小化、被完全遮挡、其他 Space、显示器休眠）：不可见时任务保留但不推进、不解码不预取，
  每 250ms 轮询一次；恢复可见后从当前帧继续。多窗口各自独立判断。
- **ICC / 工作色域**：目标 profile 由 `color::working_pipeline_profile()` 解析——macOS 是
  Display P3（`ui::window::ensure_working_color_space` 给每个窗口的 CAMetalLayer 设
  `displayP3ColorSpace`），Windows/Linux 是 moxcms 内置 sRGB（surface 未标记）。解码时按
  「内嵌 profile →（`Srgb` 模式下先裁剪到 sRGB）→ 工作色域」组成 moxcms 变换链；profile 解析成
  `Arc<moxcms::ColorProfile>` 后一次性构建 `ColorPipeline`（8-bit RGBA 执行器，`Send + Sync`），
  大图按 2 MiB 阈值分块并行、块内再按 64 KiB 流式转换。GPUI 帧是 BGRA，而 moxcms 只认 RGBA，
  R/B 交换融合在 64 KiB 块上：读入 scratch 时换序成 RGBA，变换链在两个块级缓冲间交替，
  结果换序写回帧，整帧不再有前后两次额外的交换遍历。UI 调色板（`theme::working_palette`）、查看器背景色、
  系统文件/应用图标也统一转工作色域；无头渲染（snapshot 与像素测试）调用
  `use_srgb_working_space()` 退回 sRGB。
  **不要**只给 CAMetalLayer 标记却不转换像素，或转换后不标记：两次转换会让照片发灰、发暗。
  格式覆盖：JPEG/PNG/WebP/TIFF 从容器读 ICC，HEIC 由解码器给出，JXL/JP2 走
  `ImageDecoder::icc_profile`，AVIF 读 `colr` box；SVG 按 sRGB 栅格化，不参与转换。
  模式语义：`Disabled`（qView 的「禁用」）忽略内嵌 profile、把文件当 sRGB，但仍转到工作色域
  ——surface 只有一种标记，不转换会让 sRGB 值在 P3 层上偏色；`AutoDetect` 使用内嵌 profile。
  `Srgb` 先经 sRGB 裁剪再进工作色域，`DisplayP3` 在非 macOS 上等同工作色域（即 sRGB）。
  解析不了的 ICC（损坏，或能解析但 moxcms 建不出变换）降级为「未标记」并记 warning（每次
  建链一条；懒动画每个 worker 各建一次、同一文件可能重复记，未做去重），**不**让整张图打不开；静态图、动画与 APNG 共用这一容错策略
  （`ColorPipeline::new_lenient`）。
  降级结果写入 `ImageMeta::color_profile_unapplied`，属性面板的 Color Profile 行会标注「未应用」。
  导出时工作色域的 ICC 总会写入：macOS P3 取自系统 profile，sRGB 由
  `moxcms::ColorProfile::new_srgb().encode()` 生成（ICC v4），Windows/Linux 的导出不再是
  无标签文件。
  源 profile 的 ICC 色彩空间必须是 `RGB `（`color::is_rgb_profile`）：灰度 / CMYK profile 在
  进入管线前就被这个签名过滤掉——moxcms 的 RGBA 布局只配 RGB profile，硬塞进去只会建不出
  变换。灰度 profile 因此走独立路径：由 moxcms 读 `kTRC`（`curv` 与 `para` type 0–4）
  生成 256 项 LUT，把每个通道的编码值还原成线性光后按 sRGB 曲线重编码（Display P3 与 sRGB
  共用该传递函数）；曲线类型不认识时退回「未标记」。CMYK 没有 LUT 路径，按未标记处理。
  实现取舍（改这段之前先读）：
  - 工作色域 profile 优先取系统：macOS 用 `CGColorSpace` 的 sRGB / Display P3 ICC，解析失败
    回退 `moxcms::ColorProfile::new_srgb()` / `new_display_p3()`。窗口层无论解析成败都按 P3
    打标，所以这里不能返回 `None`——那会让全应用像素不转、整体过饱和。
  - sRGB 判定用探针而不是标签：把 profile 转成 sRGB 后跑 16 级灰阶 + 8 个基色/混色（96 字节），
    逐字节差 ≤1 即视为 sRGB。`moxcms` 没有 `is_SRGB()`，而按曲线/基色比较会把「采样型曲线」的真实
    sRGB profile 判错。代价是每次判定建一次变换（亚毫秒级），且近似 sRGB 会判成非 sRGB，
    只多一次转换，不影响正确性。
  - `TransformOptions` 取 moxcms 默认值：Perceptual 意图、`allow_use_cicp_transfer = true`
    （profile 带 CICP 时优先用 CICP 传递函数，与旧 CMS 不完全等价）、
    `prefer_fixed_point = true`。
  - 执行器选 out-of-place（`create_transform_8bit`），不用 `in_place`：后者只支持
    matrix-shaper，LUT 型扫描仪/相机 profile 会直接建不出来；代价是块级缓冲承接输出
    （`run_chain_blocks_swapped` 用双缓冲交替，不再每步把整块回拷）。
  - RGBA→RGBA 由 moxcms 的 `CopyAlphaStage` 复制 alpha，透明 PNG/APNG 不会丢 alpha。
  - 变换链按「每次解码一次」构建；懒动画是每个 worker 各建一次（tone curve 表在构建时烘焙）。
  - 容器格式（JXL/JP2/AVIF/HEIC）的 profile 先过 `readable_icc` 过滤，PNG/JPEG 在
    `resolve_color_pipeline` 解析时降级：两条入口，降级行为一致。
- **色域上限与取舍**（2026-11 评估）：工作色域固定 Display P3。GPUI 的纹理只能整层打标签、
  不能携带 per-image profile，所以解码期必须选一个全局目标色域；超出 P3 的显示器
  （Rec.2020/EDR）由 Core Animation 把 P3 映射上去，源文件中原本超出 P3 的颜色在解码时
  已被裁掉；surface 是 8-bit，16-bit/HDR 源量化后可能出现色带。不按显示器 profile 选目标
  色域：解码缓存与在途解码任务跨窗口共享（键只含 color mode），逐屏目标会让同一文件按显示器
  重复解码，窗口跨屏移动还要重解。sRGB 与 P3 显示器上的结果与 qView 一致。首次打标以 debug
  级别记录显示器色彩空间名（`ensure_working_color_space`），打标失败会 warning 一次，
  避免像素被当成 P3 却按未标记 sRGB 解释。若上游 GPUI 提供 10-bit 或可携带 per-image
  profile 的 surface，再重新评估。
- **覆盖保存不回写工作色域**：显示文档的像素在工作色域里（`ColorSpaceMode::Srgb` 模式还会先裁剪），
  直接保存会把广色域原图压成 sRGB。裁剪窗口因此记住 `applied_area`，覆盖时用
  `ImageDocument::load_source_space`（`ColorHandling::Preserve`，不建任何 ICC 变换）重新解码，
  重放同一旋转与选区，再用 `embedded_profile` 读到的原 ICC 编码。sRGB 与未标记文件也走这条路径
  （后者不写标签），否则 macOS 上会把普通 sRGB 文件改写成 P3 文件。只有 ICC 头里的色彩空间不是
  `RGB `（灰度/CMYK 解码后已变 RGB）、选区未知、重解码失败时才退回工作色域 + `working_space_icc()`。
  **不要**改成「把工作色域像素转回原 profile」：那只是把已裁剪的颜色换个编码，原值已经丢了。
- **缩略图解码**：侧边栏与引导页最近文件的缩略图走 `ImageDocument::load_thumbnail`，
  预算由 `thumbnail_budget(device_edge)` 给出（4× 边长，给 Cover 裁切留余量；40 px 磁贴
  在 2x 屏上是 320×320）。JPEG 走 DCT 缩放、非隔行 PNG 走行流式，和不存在的「整图解码再缩到
  40 px」相比少了两个数量级的像素；GIF/WebP/APNG 只解第一帧，不进动画/懒解码机制；SVG 按预算
  边长栅格化（不是查看器先显示栅格再升级 4096 px 的路径）。其它格式仍整帧解码后缩到预算（上游缺缩放 API），
  但落地的文档只有磁贴大小。缓存采用「命中即信任」：本地目录只在窗口重新聚焦或 2 秒定时器
  触发时批量校验 mtime，网络卷跳过定时校验（由 Reload 兜底），新进入可视范围的项也要校验一次；
  稳定浏览/动画播放时每帧零系统调用。侧边栏与引导页共用进程级
  `src/thumbnail_cache.rs` 的 `ThumbnailCache`（按 path + 色彩模式 + 目标尺寸管理；mtime、
  失败记忆、后台解码与纹理释放一套实现），校验与请求流程统一在 `main_window/thumbnails.rs`：
  `spawn_thumb_stats` 在后台 executor 批量 `stat`（每表面同一时刻一批，新磁贴每批最多 4 条），
  结果回到 UI 后才 `pump_thumbnail_at` 触发解码，**UI 线程不做任何 `stat`**（含新进入范围与首帧）。
  三个条带（侧边栏、图库、引导页最近条）的条目快照、键重建、可见范围裁剪与按 owner 释放、
  窗口聚焦/周期校验及慢速卷降级统一在 `main_window/thumb_strip.rs` 的 `ThumbStrip` 与
  `stats_callback` 里，各面板只保留选择、列数、滚动目标等自身状态；`main_window/culling/`
  的三条列表仍走自己的批次策略，只复用 `pump_thumbnail_at`。
  **网络卷的磁贴额外落盘一份**（`src/thumbnail_disk.rs`）：解码后把原始像素写到
  `cache_dir()/picViewerApp/thumbs-v1`（12 字节头 + 像素，不做 PNG 也不重跑色彩管线——
  像素已是工作色域），同 key 命中直接构造纹理、省掉一次共享盘往返；本地目录不入盘
  （重解码比读缓存文件更便宜，也避免磨损 SSD）。文件名是 path+mtime+设备边长+色彩模式的
  FNV 哈希；**5 天未使用即过期**（命中会刷新 mtime），另设 48 MiB / 4096 条上限，
  启动后首次写入时后台清理一次，之后每 128 次写入清理一次。首页最近条（`guide`）的
  网络磁贴另按 **path+设备边长+色彩模式**（不含 mtime）存一份带 `r` 前缀的条目：
  进入首页时先读这份 5 天缓存，命中就完全不访问共享盘（不 `stat`、不读原图），
  只有缺失或过期才由独立的后台批次 `stat` + 解码并回写两份缓存；侧边栏的网络卷磁贴
  仍走上面的 mtime 键缓存与既有校验逻辑。每个条目记录多个感兴趣 owner（窗口 + sidebar/guide 表面）：
  两个窗口看同一目录可复用缩略图，侧边栏清目录只移除 sidebar 引用，不会清掉首页最近文件磁贴；
  全局有 512 条 / 64 MiB 的 LRU 上限（按 last_used 访问顺序淘汰，命中会刷新），
  失败记录按 owner 隔离（A 窗口解码失败不会阻塞 B 窗口重试同一磁贴，任一 owner 成功解码
  会清掉该 key 的全部失败记录），上限 256 条并按记录时间淘汰；窗口销毁时清理其 owner 条目；
  解码请求在 pending 中记录 `(owner, token)`；完成/失败在 App 级校验 token 后原子更新缓存。
  窗口中途关闭不会让某个缩略图被永久跳过，同窗口或跨窗口的迟到旧请求也不会清掉/覆盖新请求。
  缓存内部用 `Rc<RefCell>` 共享，渲染不再每帧深拷贝 `PathBuf`。
- **重采样**：`resample::target_size()` 是纯函数（3× 上限、1px 容差、保持宽高比）；
  `fast-resize` feature 走 SIMD，否则 `image::imageops::resize`。平滑缩小在两轴倍率都
  超过 **10×** 时分两段：先 Box 面积平均降到目标的 2 倍，再用 Lanczos3 收尾。
  实测（40MP，i7-13620H，单线程 `fast_image_resize`）两段在 4×/5× 反而比单段
  Lanczos3 慢 41%/18%，7× 持平，8–10× 快 7%–17%，20× 耗时降至 0.56×，因此阈值从
  3× 上调到 10×（常见的适配窗口缩小约 4–7× 走单段）；编排统一在
  `ResampleController`（静图与动画两路径、50ms debounce、generation 防竞态）；
  新文档先在后台把首帧缩到显示尺寸（`install_document` 的 prescale），落地后才换图，
  因此切换与幻灯片不会阻塞渲染线程；窗口尺寸未知或中途变化时退回后台首帧缩放
  （`awaiting_first` 期间渲染层显示 Loading，全尺寸纹理仍不上传）。代理升级与降级也在后台先缩到
  当前 zoom 的显示尺寸再换文档，代理/全图在等待期间保持可见；换图与代理升降级都会递增
  generation 丢弃在途结果。
  动画帧在后台预缩放（4MP/帧预算；预读 2–4 帧、缓存 4–6 帧，
  按实测重采样耗时与当前帧延迟/播放速度自适应）。
- **旋转/镜像**：`transform.rs` 把 rotate/mirror/flip 放进后台任务，旧图保持可见直到新文档就绪；
  请求先入队，一个任务按顺序消费（连按会合并，中间朝向不落地）。`document_generation`
  与 `load_token` 共同丢弃过期结果（期间打开新图、代理升级、错误屏都会让结果作废）。
  `FrameStore::transformed` 直接对 BGRA 做 rotate/mirror，不再经过
  BGRA→RGBA→`imageops`→BGRA 的两次通道交换；`examples/bench.rs` 提供 6MP/48MP rotate 基准。
- **render 快照与翻译**：render 只复制轻量 `RenderSettings`，不每帧 clone `Settings`；
  i18n 表存 `Arc<str>`，core 的 `t()` 返回 `Arc<str>`，应用侧 `src/i18n.rs` 包装成 GPUI
  `SharedString`（同一套 SmolStr 转换，无额外每帧分配）；词表整体放在 `RwLock<Option<Arc<Catalog>>>`，
  读取短暂持读锁克隆 `Arc`，切换语言后旧词表随引用计数回收（不再永久泄漏）。
  属性面板的直方图在后台 executor 上采样（65,536 个跨步像素对 40MP 帧是数万次 cache miss），
  回填前按代际丢弃过期文档的结果；256 档折叠成的 64 列（RGB + 亮度）与共享峰值缓存在
  `Inspector` 里（`Rc` 共享给画布绘制闭包），直方图变化时才重建，重绘只读缓存。图表用 GPUI
  `canvas` + `paint_path` 绘制：圆角暗色卡片、四等分浅网格、中性亮度轮廓、RGB 平滑曲线（二次
  中点曲线）叠渐变面积与细描边，不再每帧构造上百个绝对定位 div。
  渲染阶段的副作用有 debug 计数守卫（`RenderSideEffects`：重采样/代理/导航器任务、缩略图
  批处理、纹理释放），UI 测试断言稳态重绘不增加这些计数；`PICVIEWER_LOG=debug` 的 render
  行额外给出 sync 与 panels 的平均耗时。状态机的纯转移规则（加载代际、代理升级/降级、
  裁剪阶段与动画预取窗口）在 core 的 `workflow` 与 `resample` 里，应用侧只保留 GPUI
  任务编排；面板暂未拆成独立 Entity（实测见 development.md）。
- **后台任务优先级**：打开文件、静态/动画重采样用 `Priority::High`；预加载、preload probe、
  目录扫描和拖放目录扫描用 `Priority::Low`，大目录扫描不会把当前图的解码与缩放挤到后面。
- **耗时日志**：`PICVIEWER_LOG=debug` 会打印 folder scan、preload probe、decode、
  静态/动画 resample、transform 批次的耗时。缓存快照（含 RSS 与帧计数）只有在
  debug 级别启用时才采集，正常日志级别不做 native 查询。仅测试使用的计数
  （thumbnail attempts、decode completions、`*_for_test` 访问器）在 release 构建中不编译。

### 超大图降采样（分格式缩放解码）

只需要代理时避免全分辨率解码峰值；按格式能力分矩阵：

| 格式 | 缩放解码 | 解码峰值 |
| --- | --- | --- |
| JPEG | `jpeg-decoder` DCT 1/8–1/2 缩放 | 代理级 |
| PNG（非隔行、无 EXIF 旋转） | `png` crate 行流式 + 整数 box 平均 | 一行 + 累加器 + 代理 |
| PNG 隔行/带旋转 | 回退全图解码 | 全图 + 代理，受 `max_decoded_bytes` 约束 |
| SVG | 按最长边 1024 px 栅格化为显示代理（32× 上采样上限），放大后重栅格 4096 px | 代理级 |
| WebP/TIFF/BMP 等 | 不接：image 仅 BMP/farbfeld 实现 `ImageDecoderRect`，大图少见 | 全图 + 代理 |
| JXL/HEIC/AVIF | 上游无缩放/行级 API | 全图 + 代理 |

- **PNG 流式**：`read_info` 后逐行 `next_row`；`EXPAND | STRIP_16` 归一到
  L8/La8/Rgb8/Rgba8 四种行布局；每个目标像素对其源矩形（行带 × 列带）做 u32
  累加平均，直接产出代理尺寸，不持有全图。色彩管线在降采样后的代理上运行
  （与 JPEG DCT 路径同类近似：先在源空间平均再转色）。APNG 不走该路径。
- **限制跳过**：缩放路径（JPEG/PNG）可在 `max_decoded_bytes` 检查之前尝试；
  缩放不可用回退全图时重新检查上限，超限仍拒绝。
- **触发规则不变**：代理至少减半像素才做（`proxy_is_worthwhile`），避免
  「全图 + 小Resize」双份峰值比单份全图更糟的边界情形。
- **依赖**：`png` 0.17 提为 core 直依赖（锁文件已有、与 image 同版本，无新代码进树）。

### 已知风险与注意

1. 解码在后台线程；切图靠 `load_token` 丢弃旧结果，不要去掉 token 检查。
2. `RenderImage` 全程 BGRA；重采样直接对 BGRA 做，不要来回转 RGBA。
3. SVG 先按最长边 1024px（32× 上采样上限）栅格化为显示代理，放大后升级到 4096px 全量栅格；极限放大仍会糊。
4. 自动窗口尺寸依赖 `window.display(cx)`；headless 截图必须 `suppress_window_resize()`。
5. 窗口注册表会清理失效 entity；幻灯片状态属于各窗口的 `SlideshowController`。
6. Window 菜单窗口列表由本项目生成；GPUI 只在菜单标题字面为 "Window" 时把它注册成
   `NSApp.windowsMenu`（翻译后失效），英文界面下 AppKit 会再追加一份自动列表，导致主窗口
   重复、隐藏对话框也可能混入。因此每次 `set_menus` 之后都调用
   `ui::window::detach_windows_menu()` 清掉该关联，菜单本身仍正常显示。
7. `--settings` / `--welcome` / `--about` 是开发开关。
8. 受限沙箱才会出现 `~/Library` 写入告警，正常 IDE/终端不会出现。
9. 原生文件面板必须用 `beginWithCompletionHandler:` 异步打开；在 action 回调里 `runModal`
   会嵌套 AppKit 事件循环并重入 GPUI 的 `App` RefCell（`RefCell already borrowed` → abort）。
10. release 构建 strip 符号且 `panic = "abort"`：崩溃没有 Rust backtrace；排查问题用 debug 构建。
11. 宽色域依赖 GPUI 把 `CAMetalLayer` 作为窗口 backing layer（`view.layer`）。升级
    `gpui-kit` / `gpui` 后要确认 `ensure_working_color_space` 仍能取到该 layer，并用 sRGB
    与 P3 两张色块图重新对比 qView。