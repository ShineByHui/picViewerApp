# picViewerApp 项目交接（HANDOFF）

> 最后更新：2026-10-29
> 跨会话交接文档。新会话按 **本文件 → [README.md](README.md) → [AGENTS.md](AGENTS.md)** 阅读；
> 行为/文案不确定时先查本地 qView 源码（§1.1），不要凭记忆猜。
> 历史细节看 `git log`，本文件只保留当前仍然有效的信息。

---

## 0. 摘要与当前状态

- 用 **Rust 2024 + GPUI（gpui-kit 0.8.0）** 复刻 [qView](https://github.com/jurplel/qView)
  （对照上游 `main`，7.1 之后）的界面与交互。
- 已完成：界面 shell、查看器核心 P0、文件操作、变换/动画/幻灯片、Open URL/With、更新检查、
  系统集成、简体中文、ICC 色彩管理、缩放重采样、Windows/Linux 回收站、三平台打包。
  功能面基本追平 qView，剩余差距见 §7.3。
- 两台开发机：

| 环境 | 本项目工作区 | qView 参考源码 |
| --- | --- | --- |
| macOS（本会话） | `/Users/hui/code/picViewerApp` | `/Users/hui/code/qView` |
| Windows | `D:\data\code\picViewerApp` | `D:\data\open-source\qView` |

- 入口：`src/main.rs` → `picviewer::windows::run()` → 初始化 GPUI、状态、菜单、快捷键 → 主窗口。
- 本机（macOS 27）状态：`cargo build` ✅；`cargo test --lib` 97 passed + 4 ignored ✅；
  `tests/menu_bar.rs` 在 macOS 必然失败（§8.5）；无头截图 ✅（macOS/Linux）；
  `./scripts/bundle.sh` ✅。Windows/Linux 尚未实机验证。
- 版本：以 `Cargo.toml` 为准。Git 远端 Gitee（`https://gitee.com/1099764422/picViewerApp.git`），
  `main` 与 `origin/main` 同步。

---

## 1. 项目定位与参考源码

复刻对象是 [qView](https://github.com/jurplel/qView) 的 Qt/C++ 源码；只参考行为、文案、布局和配置，
本项目仍是独立的 Rust 实现。

### 1.1 qView 源码（必读）

两机各有一份只读克隆，是核对界面/行为的第一手资料，**优先于凭记忆、在线搜索或猜测**。

没有源码时：

```bash
# macOS
git clone https://github.com/jurplel/qView.git /Users/hui/code/qView
git -C /Users/hui/code/qView checkout main

# Windows（PowerShell）
git clone https://github.com/jurplel/qView.git D:\data\open-source\qView
git -C D:\data\open-source\qView checkout main
```

- **基线是上游 `main`**。macOS 克隆当前 HEAD：`b436dff`（2026-10-23，Merge PR #874，
  `git describe` = `nightly-125-gb436dff`）。它比旧基线 `464506e` 多 4 个提交，但只改
  `.github/workflows/build.yml` 和 `build.sh`，**`src/` 完全一致**，所以 2026-10-23 的差距审计仍有效。
  Windows 机器的克隆可能更旧（曾记录 `c5eca1c` / 2026-04-04），用 `git -C ... log -1` 确认。
- 上游最新发布为 **7.1**（tag `0ec246b`，2025-07-26），`main` 领先发布版。
  **不要用 `CMakeLists.txt` 判断版本**——迁移到 CMake 后 `project(qView VERSION 7.0)` 一直没更新。
- 更新：`git -C <路径> fetch origin && git -C <路径> checkout main`，记下新 HEAD，
  同步更新本节、README 和 AGENTS.md §9。
- **只读**：不要修改/提交这份仓库，也不要把 picViewerApp 的改动写进去；不要直接翻译 C++ 代码。
- 分发遵守 GPLv3，并保留上游致谢。

关键文件：

| qView 源码 | 用途 |
| --- | --- |
| `src/mainwindow.cpp` / `.ui` | 主窗口、标题栏、全屏、窗口尺寸、菜单动作 |
| `src/qvgraphicsview.cpp` / `.h` | 视口核心：fit / original / zoom / pan / scroll / crop / rotate / mirror |
| `src/qvimagecore.cpp` / `.h` | 解码、文件夹扫描、6 种排序、预加载/缓存、错误处理 |
| `src/settingsmanager.cpp` / `.h` | 全部 Setting 默认值与 JSON key |
| `src/shortcutmanager.cpp` / `.h` | 快捷键定义与默认值 |
| `src/actionmanager.cpp` / `.h` | Action、菜单结构、enablement |
| `src/qvoptionsdialog.ui` / `.cpp` | Settings 全部控件、布局、文案 |
| `src/qv{welcome,about,info,rename,openwith}dialog.ui` | 各对话框布局与文案 |
| `resources/`、`i18n/` | 字体/图标、上游翻译 |

常用命令：

```bash
rg "ScalingTwoEnabled|PastActualSizeEnabled|ScrollZoom" /Users/hui/code/qView/src -g '*.cpp'
rg "zoom|fitInView|TODO" /Users/hui/code/qView/src/qvgraphicsview.cpp
git -C /Users/hui/code/qView show -s --format="%h %ad %s" --date=short HEAD
```

Windows 上把路径换成 `D:\data\open-source\qView`，搜索用 `Select-String`。
上游构建需要 Qt；对照时读源码 + `.ui` 通常就够了，不必构建它。

### 1.2 跨平台状态

已抽象到 `src/platform/`：Trash/恢复、永久删除、重命名、显示所在位置、隐藏文件判断、
本地化自然排序、配置目录、平台文案、文件名合法性、快捷键修饰键与显示格式、
标题栏隐藏、proxy icon、Dock 最近文件。

回收站后端：macOS `NSFileManager`；Windows `trash` crate（Shell `IFileOperation`）；
Linux `trash` crate（freedesktop）。撤销通过原路径 restore。

仍然存在的平台差异：

- 原生菜单结构、Settings 中的平台专属项按平台显示（属于 UI 差异，不是散落逻辑）。
- macOS 窗口隐藏/显示是平台 facade；非 macOS 使用 fallback。
- Windows/Linux 后端只在隔离 harness 中做过交叉编译验证，**尚未真机运行**。
  完整三平台构建只在 CI runner 上执行。

---

## 2. 新会话必须遵守的硬约束

1. **不要改项目名。**
   - package / bin / 显示名：`picViewerApp`；lib crate：`picviewer`。
   - `qView` 只作为上游项目名/致谢对象出现。

2. **不要回退已完成功能。** 新动作沿用“Action + 菜单/快捷键/对话框 + 测试 + 文档”的模式。

3. **英文是 i18n 源字符串。**
   - UI 写英文，菜单/对话框通过 `crate::i18n::t` 查 qView 翻译表（`assets/i18n/*.json`）。
   - 同一个英文源在“菜单”和“设置”里译文不同的，用 `shortcut/<源字符串>` 命名空间区分；
     `shortcuts::display_name` 会先查 `shortcut/`，再回退菜单译文。
   - 产品名位置用 `picViewerApp` / `crate::theme::APP_NAME`。

4. **不要销毁 NSWindow（见 §8.1）。** macOS 27 上销毁会触发 AppKit KVO 崩溃；
   关闭窗口必须走 `src/ui/window.rs` 的 `orderOut:` / `makeKeyAndOrderFront:` 路径。

5. **Settings 的 JSON key 与 qView 保持一致。** `src/settings.rs` 的 `#[serde(rename)]`
   是上游键名，改名会破坏旧配置。

6. **不要随意升级依赖。** `gpui-kit = "0.8.0"`；`gpui-pre-platform = "=0.3.9"` 精确锁定，
   升级会破坏无头渲染 API。新增依赖前先问用户。

7. **保持 GPLv3 与上游致谢。** 仓库 GPL-3.0-or-later；About / THIRD_PARTY_NOTICES / README
   的归属说明不要删。

8. **平台相关代码走 `src/platform/`。** 不要在 UI/viewer 里散落 `cfg(target_os)` 的
   Trash/恢复/文件管理器/隐藏文件/排序逻辑；新增能力扩展 `Platform` trait。

9. **每次改动后验证：**

   ```bash
   cargo build
   cargo test --lib
   cargo run --offline -- docs/demo.jpg
   cargo run --offline --example snapshot --features snapshot   # 改了界面时
   ```

   `cargo test` 全量在 macOS 上会因 `tests/menu_bar.rs` 失败，见 §8.5。

---

## 3. 当前状态（macOS 验证）

| 项目 | 结果 |
| --- | --- |
| `cargo build` | ✅ |
| `cargo test --lib` | ✅ 97 passed + 4 ignored |
| `cargo test --lib --no-default-features` | ✅ 97 passed + 4 ignored（验证 `image::imageops::resize` 保底） |
| 集成测试 | `ui` 2、`viewer_flow` 1 通过；`dialogs` 在 macOS 上 0 例；`menu_bar` 1 例失败（§8.5） |
| `cargo clippy --all-targets` | ✅ 无代码警告（上游 `block` crate 有 future-incompat 提示） |
| `./scripts/bundle.sh` | ✅ 产出 `.app` + zip，可正常启动 |
| 无头截图 | ✅ 输出到 `target/screenshots/`（gitignore，不入库） |

补充：

- 纯逻辑（视口数学、文件夹排序、重采样目标尺寸、ICC 模式映射）有单测；
  滚轮缩放、拖拽平移等 GPUI 交互仍需真机手工验证。
- CI workflow 已提交但**尚未在真实 runner 跑过**，首次执行可能要补依赖。
- 受限沙箱里可能出现 `~/Library/Application Support/picViewerApp: Operation not permitted`，
  是沙箱权限问题，不是 bug。
- `block v0.1.6` 的 future-incompatibility 警告来自上游依赖，可忽略。

---

## 4. 快速开始

### 运行

```bash
# 空查看器
cargo run --offline

# 带图片启动
cargo run --offline -- docs/demo.jpg

# 发布构建
cargo build --release --offline
./target/release/picViewerApp docs/demo.jpg

# 逐个检查窗口（开发开关，不属于产品功能）
cargo run --offline -- --settings
cargo run --offline -- --welcome
cargo run --offline -- --about
```

### 配置

```text
~/Library/Application Support/picViewerApp/settings.json
```

`PICVIEWER_CONFIG_DIR=/some/dir` 可覆盖；删除配置目录可重新体验首次启动 Welcome。
首次启动会尝试导入 macOS 上 qView 的 options/shortcuts/recents（`src/migration.rs`）。

### 无头截图

```bash
cargo run --offline --example snapshot --features snapshot
```

输出到 `target/screenshots/`，只用于本地肉眼检查；`snapshot` feature 不进入正式二进制，
截图不含原生标题栏。改界面后重跑检查。

### 打包

```bash
./scripts/bundle.sh                 # 按当前系统自动分派（release）
PROFILE=debug ./scripts/bundle.sh   # debug
SIGN=0 ./scripts/bundle.sh          # macOS 跳过 ad-hoc 签名
```

| 平台 | 产物 |
| --- | --- |
| macOS | `dist/picViewerApp.app` + `picViewerApp-<版本>-macos.zip` |
| Linux | `dist/picViewerApp-<版本>-linux-<arch>/` + `.tar.gz` |
| Windows | `dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe` + `.zip` |

**都不需要证书**；`dist/` 已 gitignore。`CODESIGN_IDENTITY` / `NOTARIZE=1` 只在公开发布时需要。
版本号来自 `Cargo.toml`（单一来源）。

### 启动链路

```text
src/main.rs
  → picviewer::windows::run()
    → gpui_kit::application().run(...)
      → gpui_kit::init / load_fonts / app_state::init
      → register_global_actions / rebind_keys
      → cx.set_menus(app_menu::build(cx))
      → open_main_window(cx, initial_file)
      → 首次启动 open_welcome_window；处理 --settings/--welcome/--about
      → cx.activate(true)
```

---

## 5. 代码地图

| 文件 | 职责 |
| --- | --- |
| `src/main.rs` / `src/lib.rs` | 入口；模块声明 + `load_fonts()` |
| `src/windows/` | `startup` / `main_windows` / `dialogs` / `file_ops` / `downloads` / `updates` / `global_actions`；启动、路由、对话框、文件与网络操作 |
| `src/app_state.rs` | `AppState`：偏好、最近文件、窗口注册表、`CommandState`、`Dialogs` 注册表 |
| `src/errors.rs` | `ImageError` / `FileOpError` / `PlatformError`（kind + 文案） |
| `src/app_menu.rs` | 原生菜单栏 + Dock 菜单 + Window 菜单窗口列表 |
| `src/actions.rs` | 全部 Action + 动态 key bindings |
| `src/shortcuts.rs` | 36 条可配置快捷键、平台化默认键位/显示、Settings 显示名 |
| `src/settings.rs` | 全部设置项、默认值、JSON 持久化、最近文件 |
| `src/theme.rs` | `APP_NAME`/`APP_VERSION`、配色、尺寸、Material 图标 |
| `src/main_window/mod.rs` | 查看器编排、Render、文件操作；状态拆分到下列控制器 |
| `src/main_window/session.rs` | `DocumentSession`：文档/文件夹/加载 token/删除与最近文件 |
| `src/main_window/document_service.rs` | `DocumentService`：缓存、LRU、全局预算、在途解码 |
| `src/main_window/viewport_controller.rs` | `ViewportController`：ViewState + drag |
| `src/main_window/resample_controller.rs` | `ResampleController`：静态/动画重采样缓存与任务 |
| `src/main_window/playback.rs` | `SlideshowController`：动画帧/暂停/速度/幻灯片任务 |
| `src/main_window/chrome.rs` | `WindowChrome`：标题栏、几何、represented file、窗口内菜单栏 |
| `src/main_window/animation.rs` | 播放任务、暂停/速度/下一帧 |
| `src/main_window/context_menu.rs` | 右键菜单条目与 Open With 子菜单 |
| `src/main_window/menu_bar.rs` | Windows/Linux 窗口内菜单栏（macOS 不绘制） |
| `src/image_document/mod.rs` | 门面、`ImageDocument`、加载编排 |
| `src/image_document/{meta,detect,render,static_decode,animation_scan,svg,foreign}.rs` | 元数据、格式探测、渲染、静态/动画/特殊格式解码 |
| `src/image_document/apng.rs` | APNG 分块解析、逐帧合成、按需解码 |
| `src/image_document/color.rs` | ICC 解析、显示配置、qcms 变换 |
| `src/animation.rs` | 大动画按需解码：`FrameStore`、6 帧窗口、解码线程、朝向组合 |
| `src/resample.rs` | 缩放重采样：目标尺寸 + `fast_image_resize`/`image` 双后端 |
| `src/i18n.rs` | 翻译表加载、`t`/`tf`/`try_t`、系统语言探测 |
| `src/viewport.rs` | 适应/原始尺寸/缩放/平移/裁剪的纯数学 |
| `src/folder.rs` | 目录扫描、6 种排序、隐藏文件、首/前/后/末/随机 |
| `src/platform/` | 跨平台服务：Trash/恢复/重命名/位置显示/隐藏文件/排序/配置/文案 |
| `src/ui/window.rs` | 窗口 facade；macOS 隐藏代替销毁、深色外观 |
| `src/ui/menu.rs` / `widgets.rs` | 自绘菜单；表单控件 |
| `src/dialogs/options/` | `window_page` / `image_page` / `misc_page` / `shortcuts_page` / `overlay` / `controls` + `mod.rs` 生命周期与 Render |
| `src/dialogs/*.rs` | Welcome / About / File Info / Rename / Open URL / 删除确认 / Open With / 进度 |
| `src/snapshot.rs` / `examples/snapshot.rs` | 无头渲染辅助；全界面截图 |
| `assets/fonts/` | Lato / Material Icons（来自 qView 资源） |
| `docs/demo.jpg` | 示例图片（程序生成） |

---

## 6. 已完成的界面与核心

- **主窗口**：默认 640×480，最小 160×120；深色画布（默认 `#212121`，可改）。
  标题栏 4 种模式（Basic / Minimal / Practical / Verbose）；全屏详情栏；双击切换全屏，
  ESC 退出全屏/关闭右键菜单，⌘W 隐藏，⌘Q 退出。
- **原生 macOS 菜单栏**：应用菜单 + File / Edit / View / Go / Tools / Window / Help，
  结构、分隔线、enablement 与 qView `ActionManager` 对齐；状态变化后重建。
- **右键菜单**：自绘（GPUI 无原生 context menu API），Material 图标、快捷键提示、
  子菜单、边缘翻转、ESC/点外关闭；条目与 qView 对齐。
- **Settings**：顶部标签页 Window / Image / Miscellaneous / Shortcuts（带图标），
  选项顺序/文案/默认值/平台可见性/控件联动对齐 `qvoptionsdialog.ui`；
  含颜色选择器、语言选择、36 条快捷键表（双击编辑、捕获、冲突校验、恢复默认）。
  **注意**：qView 的 Settings 快捷键名用 `ShortcutManager` 译文，菜单用 `ActionManager` 译文；
  两者不同的条目用 `shortcut/` 命名空间区分（见 §2 第 3 条）。
- **其他窗口**：Welcome（首次启动）、About、File Info、Rename…、Open URL…、删除确认、
  Open With、下载进度；对话框复用隐藏窗口并在打开时刷新内容。
- **查看器核心**：格式/EXIF/ICC/动画/视口/缩放重采样/窗口自动尺寸/文件夹导航/标题栏计数；
  细节见 §7.1 与 §8.6。
- **无头视觉回归**：`snapshot` 输出 16 张界面图到 `target/screenshots/`，不入库。

---

## 7. 功能状态：已实现 vs 待实现

### 7.1 已实现（不要回退）

- 解码：JPEG/PNG/GIF/WebP/TIFF/BMP/ICO，纯 Rust HEIC/HEIF、JP2/J2K、JXL、AVIF、APNG、SVG/SVGZ；
  EXIF 方向校正；ICC（display / sRGB / P3）；错误视图。
- 动画：GIF / 动态 WebP / APNG；暂停/逐帧/调速；>128 MiB 按需解码（§8.6）；
  Save Frame As；APNG `dispose_op`/`blend_op` 合成。
- 视口：缩放/平移/原始尺寸/适应窗口；滚轮、拖拽、捏合、中键；Fit whole/height/width；
  `scrollzoom`/`fractionalzoom`/`cursorzoom`/`scalingtwoenabled`/`pastactualsizeenabled` 等设置生效。
- 文件夹：扫描、Name/Modified/Created/Size/Type(MIME)/Random 排序、升降序、隐藏文件、
  循环、首/前/后/末/随机、方向键与 Home/End。
- 窗口：按图像自动调整尺寸（min/max 屏幕百分比）、窗口几何持久化、隐藏标题栏、强制深色。
- 文件：原生多选 Open、拖拽、复制/粘贴（路径+位图+URL）、Reload、Show in Finder、
  Open Recent；删除/撤销/重命名；`askdelete`/`afterdelete`。
- 变换：旋转（跨图延续）、镜像、翻转；旋转在后台解码任务中应用。
- 幻灯片：正/反向、timer、固定节拍推进（解码与等待并行，慢解码至少展示 250ms）。
- Open URL（64MB 上限、魔数校验、可取消）、Open With（LaunchServices、应用图标）、
  更新检查（手动 + 启动 4h 节流，需 `PICVIEWER_UPDATE_URL`）。
- 多窗口 active-window 路由；Dock 菜单/最近文件；标题栏 proxy icon；Window 菜单窗口列表；
  CLI `--help/--version`；三平台打包。
- i18n：主要界面简体中文，菜单/设置/对话框接入 qView 翻译表。

### 7.2 仍待实现 / 工程债

| 项目 | 状态 |
| --- | --- |
| i18n 细节 | MIME、技术错误、部分应用名仍可能英文；语言切换需重启 |
| 更新 feed | 需 `PICVIEWER_UPDATE_URL` 指向 JSON feed |
| 原生 Cocoa 右键菜单 | GPUI 无 API，自绘（视觉接近，无系统菜单树） |
| 文件对话框类型过滤 | `prompt_for_paths` 无 filter，选完再过滤 |
| 系统级安装器 | 只有 tar.gz / zip，无 deb/rpm/msi |
| CI 首跑 | workflow 已提交，未在真实 runner 验证 |
| 缓存 | 有 2 GiB 全局上限与每窗口预算；超大图不自动降采样 |
| 配置迁移 | `config_version` 只写不读，无增量迁移链 |
| 平台抽象 | `Platform` trait 职责偏多，可拆分 |
| 跨平台实机 | Windows/Linux 回收站、窗口内菜单栏、平台可见项未真机验证 |
| 安全 | 临时文件权限可再收紧；新解码格式缺超大图前置限制/模糊测试 |

### 7.3 与 qView `main` 的差距（2026-10-29 复核）

对照本机 `main@b436dff`。已确认：

- 设置项：上游 `settingsmanager.cpp` 的 35 个 JSON key 与 `src/settings.rs` **完全一致**。
- 快捷键表：上游 36 条，本项目 36 条，**key 完全相同**。
- 动作库：上游 `actionmanager.cpp` 有 42 个 action；其中 `about`/`welcome`/`clearrecents`/
  `openwithother`/`fullscreen`/`toggletitlebar` 只是菜单动作，qView 也没有把它们放进
  可重绑定快捷键表，与本项目一致。
- `randomfile`：上游 2026-07 加入，本项目已有，不是差异。

#### 仍未实现

| 功能 | 上游位置 | 说明 |
| --- | --- | --- |
| 原生 Cocoa 右键菜单 | `mainwindow.cpp::contextMenuEvent` | GPUI 无 context menu API，自绘 |
| 文件对话框类型过滤 | `QFileDialog::getOpenFileNames` | `prompt_for_paths` 无 filter 参数 |
| 系统级安装器 | — | 只有 tar.gz / zip |

#### 行为不完全一致

| 项目 | 本项目 | qView |
| --- | --- | --- |
| 缩放实现 | CPU 重采样（`fast_image_resize`） | Qt `SmoothTransformation`；多一次内存拷贝 |
| 动画帧缩放 | 逐帧同步，单帧 4MP 预算，超出回退 GPU | 无预算 |
| SVG 分辨率 | 4096px 上限 + 32× 上采样 | 按最大屏幕尺寸 |
| 错误提示 | 文件名 + 错误文本 | 额外显示 `Error N` 数字码 |
| 滚轮 Auto | 按 `ScrollDelta::Pixels/Lines` 推断设备 | 读取设备类型 |
| 窗口自动尺寸 | 屏幕可见区域 + 百分比近似 | 还扣除边框/标题栏/菜单栏 |
| Open Recent 图标 | 原生菜单无图标（右键菜单有系统图标） | 全部用 `QFileIconProvider` |

---

## 8. 关键实现说明与坑

### 8.1 关闭窗口 = 隐藏

macOS 27 上销毁 NSWindow 会触发：

```text
Cannot remove an observer <_NSTouchBarFinderObservation …> for the key path "nextResponder" …
```

`src/ui/window.rs`（macOS）用 `raw-window-handle` + `objc2` 直接调用 AppKit：

- 关闭 = `orderOut:`，保留 NSWindow；再打开 = `makeKeyAndOrderFront:` 并激活；
- 对话框 `setExcludedFromWindowsMenu:`；主窗口按设置强制深色外观。

**不要**改成真正的窗口销毁，等 GPUI/macOS 修复后再考虑。

### 8.2 状态与设置

- 全局 `AppState`：`prefs`、`active_main`、`main_windows`、`window_titles`、对话框句柄、
  `has_image`、`fullscreen`、`any_slideshow`、`latest_update_version`。
- Settings 持久化为 JSON；修改后调用 `AppState::save()`。
- 设置生效分级：背景色/标题栏/深色/缩放/预加载/排序等即时或下次加载生效；
  隐藏标题栏、Dock 最近文件、窗口几何已接入。
- 对话框通过 `raise_existing` / 存储 handle 复用；显示统一走 `defer_show`。

### 8.3 菜单刷新

菜单是状态快照：图片加载、全屏切换、设置变化后要 `refresh_menus(cx)` / `cx.set_menus(...)`。
新增菜单项时同步更新 Action、快捷键表（需要时）和右键菜单。

### 8.4 右键菜单

GPUI 无原生 context menu，`src/ui/menu.rs` 自绘；条目是 `MenuEntry` 树，支持子菜单/边缘翻转。
没有辅助功能菜单树；原生菜单栏正常可键盘/辅助功能访问。

### 8.5 已知差异 / 风险

1. 切会话前先提交，基线以 `git log -1` 为准。
2. 截图不入库；改 UI 后重跑 `snapshot` 并肉眼检查。
3. `any_slideshow` 仍是应用级标志；窗口注册表已做失效 entity 清理。
4. Window 菜单窗口列表由本项目生成（AppKit `setWindowsMenu:` 在翻译后失效），
   对话框另设 `setExcludedFromWindowsMenu:` 双保险，但隐藏对话框仍可能出现在自动列表。
5. `--settings` / `--welcome` / `--about` 是开发开关。
6. 受限沙箱才会出现 `~/Library` 写入告警，正常 IDE/终端不会。
7. Rust edition 2024；`gpui-kit` 0.8.0；`gpui-pre-platform` 精确 0.3.9。
8. `tests/menu_bar.rs` 在 macOS 必然失败：`menu_bar::visible()` 在 macOS 恒 false，
   测试却断言有 6 个标签。修法：加 `cfg(not(target_os = "macos"))` 或按平台断言。
9. 解码在后台线程；切图靠 `load_token` 丢弃旧结果，不要去掉 token 检查。
10. `RenderImage` 全程 BGRA；重采样直接对 BGRA 做，不要来回转 RGBA。
11. SVG 固定 4096px/32× 栅格化，极限放大仍会糊。
12. 自动窗口尺寸依赖 `window.display(cx)`；headless 截图必须 `suppress_window_resize()`。

### 8.6 解码 / 动画 / ICC / 重采样要点

- **扫描与加载**：`Folder::scan` 在后台执行，用 generation 丢弃过期结果；打开与预加载
  共用同一个 in-flight 解码任务（按 path + rotation + color mode 去重），
  导航到正在预加载的文件不会重复解码。
- **大图**：静态图用 mmap 解码；超过 8GiB 拒绝。预加载按解码内存计预算
  （Adjacent 256,000 KiB / Extended 2,048,000 KiB），>80MP 或 >256MB 不预加载。
- **render 快照与翻译**：render 只复制轻量 `RenderSettings`，不再每帧 clone `Settings`；
  i18n 表存 `Arc<str>`，`t()` 返回 `SharedString`，常规 lookup 不再分配。
- **耗时日志**：`PICVIEWER_LOG=debug` 会打印 folder scan、preload probe、decode、
  静态/动画 resample 的耗时。
- **动画帧重采样**：当前帧 + 2 帧前瞻在 `background_executor` 预缩放，
  结果放进 4 帧的缓存；渲染线程只查表，未命中时先画原图由 GPU 缩放。
- **设置保存**：`Preferences::save()` 只把快照交给后台 writer 线程（合并连续写入），
  退出前 `Preferences::flush()` 等它落盘；UI 线程不再做 `sync_all()`。
- **缓存上限**：每窗口有模式预算，另加进程级 2 GiB 上限；超限时各窗口按 LRU 清理。
- **动画按需解码**：超过 128 MiB 的 GIF/WebP/APNG，打开时只解析容器元数据并解前 6 帧，
  之后由专用解码线程按播放位置解码、按距离淘汰窗口。
  `image::Frames` 不是 `Send`，所以解码器放在 `std::thread`，UI 通过 `mpsc` 请求、
  共享窗口读帧；窗口 6 帧；`Save Frame As`/Copy 走 `ensure()`。
  小动画仍整段解码；2 GiB / 10000 帧上限保留。
- **ICC**：解码时取内嵌 profile，用 `qcms::Transform::new(src, dst, BGRA8, Perceptual)`
  原地转换；目标 profile 用 CoreGraphics 取；源=目标时跳过。
- **重采样**：`resample::target_size()` 是纯函数（3× 上限、1px 容差、保持宽高比）；
  `fast-resize` feature 走 SIMD，否则 `image::imageops::resize`。
  静态图后台任务 + generation 防竞态；动画帧在后台预缩放（4MP/帧预算、4 帧缓存）；50ms debounce。

---

## 9. 下一步建议

按性价比排序（功能面基本追平，剩下多是工程债）：

1. **CI 首跑**：三平台 workflow 真跑一次，修依赖；顺手给 `menu_bar` 测试加平台 cfg
   （macOS 上它会先失败）。
2. **跨平台实机**：Windows/Linux 跑一遍回收站、窗口内菜单栏、Settings 平台可见项。
3. **收尾体验**：最近文件系统图标、窗口自动尺寸扣减。
4. **性能**：超大图降采样/分段加载；已接 `PICVIEWER_LOG=debug` 耗时日志，
   按 scan/decode/resample 的实测结果决定下一步。
5. **分发**：deb/rpm/msi；正式签名/公证只在公开发布前做。

> 已完成的旧条目不要再实现：Open With 图标、File Info 日期本地化、qView 配置迁移器
> （`src/migration.rs`）、隐藏标题栏、窗口几何、Finder 打开事件、Dock 最近文件、CLI。

---

## 10. 文档索引

- [README.md](README.md)：项目说明、运行/打包、工程结构。
- [AGENTS.md](AGENTS.md)：在本仓库工作的约定与命令。
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)：字体、上游 qView 与 Rust 依赖声明。
- [LICENSE](LICENSE)：GPL-3.0-or-later。
- `scripts/bundle*.sh` / `.ps1`：三平台打包。
- `.github/workflows/`：三平台 CI 与交叉检查。
