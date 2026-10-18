# picViewerApp 项目交接（HANDOFF）

> 最后更新：2026-10-18
> 本文件用于跨会话/跨 AI 交接。上一个会话因为项目改名（`qView` / `pivViewerApp` → `picViewerApp`）丢失了对话上下文，
> 因此以仓库代码 + [README.md](README.md) + 本文件为准。
>
> 新会话请先读：**本文件 → [README.md](README.md) → `src/main_window.rs` / `src/image_document.rs` / `src/viewport.rs` / `src/folder.rs` / `src/windows.rs`**。

---

## 0. 30 秒摘要

- 这是一个用 **Rust + GPUI（gpui-kit 0.7.3）** 在 macOS 上复刻 **qView 7.0** 界面与交互结构的项目。
- **界面 shell 已完整**；**查看器核心 P0 已实现**：真实解码（含 EXIF 方向/SVG/动画）、缩放/平移/视口、文件夹扫描排序与前后导航、后台解码 + 相邻预加载缓存。
- 仍为桩的功能：旋转/镜像/翻转、幻灯片与动画控制、文件操作、文件对话框/拖拽打开、Open URL、Open With、更新检查、i18n 等。
- 程序名、Cargo package、二进制、配置目录都已统一为 **`picViewerApp`**。
- 本机有上游 **qView 7.0 源码**：`/Users/hui/code/qView`（只读参考，见 §1.1）。
- 入口：`src/main.rs` → `picviewer::windows::run()` → 初始化 GPUI、状态、菜单、快捷键，打开主窗口。
- 当前可直接运行：`cargo build` ✅、`cargo test` ✅（32 passed，1 ignored）、无头截图 ✅。
- Git：基线 commit `35ef210`；P0 改动已在本轮完成（具体提交见 `git log`）。

---

## 1. 项目定位与当前阶段目标

复刻对象：[qView](https://github.com/jurplel/qView) 7.0（Qt 图片查看器）的 macOS 界面。

阶段历史与当前目标：

1. 任务最初要求**先把界面完整复刻/复核好**；
2. 随后用户明确要求实现 P0 的 1/2/3：**图像加载核心、视口（缩放/平移）、文件夹导航**；
3. P0 已完成（2026-10-18），接下来仍建议继续做界面真机复核，然后进入 P1；
4. P1 及以后的功能（旋转、幻灯片、文件操作、Open URL、Open With 等）仍必须保持方法桩/日志，不要顺手实现。

当前阶段的工作方式：

- P0 代码变更需保持菜单/Action/快捷键/对话框接口不变；
- 仍要对照 qView 7.0 检查布局、字号、间距、颜色、菜单结构、窗口行为；
- 功能桩保持 `todo` 日志，并确保菜单/快捷键/对话框都能正确触发；
- 在 README / 本文件的“功能桩”表中记录状态。

---

## 1.1 本地参考项目：`/Users/hui/code/qView`（必读）

本机已经有一份上游 **qView 7.0 的 Qt/C++ 源码**，这是核对界面/行为的第一手资料，
**优先于凭记忆、在线搜索或猜测**。

- 路径：`/Users/hui/code/qView`
- 版本：qView 7.0（`CMakeLists.txt` → `project(qView VERSION 7.0)`）
- Git：branch `main`，HEAD `464506e`（2026-10-11，merge PR #861），工作区干净
- 用途：对照 UI 文案、菜单结构、快捷键、Settings 默认值与 JSON key、缩放/平移/滚动/裁剪、
  文件夹扫描与排序、窗口尺寸/全屏行为，以及各对话框的布局。
- **只读参考**：不要修改这份仓库，也不要把 picViewerApp 的改动写进去；它有自己的 `.git`。
- **不要直接复制 C++ 代码**：这里只参考行为、文案、布局和配置；本项目仍是独立的 Rust 实现，
  分发时遵守 GPLv3 与上游致谢。

关键文件：

| qView 源码 | 用途 |
| --- | --- |
| `src/mainwindow.cpp` / `src/mainwindow.ui` | 主窗口、标题栏、全屏、菜单动作、窗口尺寸 |
| `src/qvgraphicsview.cpp` / `.h` | 视口核心：fit / original / zoom / pan / scroll / crop / rotate / mirror |
| `src/qvimagecore.cpp` / `.h` | 图像加载、文件夹扫描、排序、预加载/缓存、错误处理 |
| `src/settingsmanager.cpp` / `.h` | 全部 Setting 的默认值与 JSON key |
| `src/shortcutmanager.cpp` / `.h` | 快捷键定义与默认值 |
| `src/actionmanager.cpp` / `.h` | Action、菜单 enablement |
| `src/qvoptionsdialog.ui` / `.cpp` | Settings 全部控件与布局/文案 |
| `src/qvwelcomedialog.ui`、`qvaboutdialog.ui`、`qvinfodialog.ui`、`qvrenamedialog.ui`、`qvopenwithdialog.ui` | 各对话框布局与文案 |
| `src/qvimagecore.cpp` 的 `getCompatibleFiles` / `updateFolderInfo` | 图片扩展名过滤、6 种排序、随机排序、循环 |
| `resources/` | Lato / Material Icons 字体与图标（本项目 `assets/fonts/` 的来源） |
| `i18n/` | 上游翻译（后续 i18n 可参考） |
| `tests/` | 上游测试 |

使用建议：

```bash
# 查某个行为/设置项
grep -n "ScalingTwoEnabled\|PastActualSizeEnabled\|ScrollZoom" /Users/hui/code/qView/src/*.cpp
grep -n "TODO\|zoom\|fitInView" /Users/hui/code/qView/src/qvgraphicsview.cpp

# 确认本地参考版本
git -C /Users/hui/code/qView show -s --format='%h %ad %s' --date=short HEAD
```

上游构建需要 Qt；**不需要**为了对照去构建它，读源码 + 看 UI 文件通常就够了。
如果确实要跑 qView 对照手感，再按 `/Users/hui/code/qView/README` 或 `build.sh` 安装 Qt6 后构建。

## 1.2 跨平台状态（2026-10-18 审计）

已经抽象到 `src/platform/`：

- Trash / 永久删除 / Restore from Trash
- Rename（同一文件系统内）
- 文件管理器显示位置（Finder/Explorer/File Manager）
- 隐藏文件判断（dotfile + macOS `UF_HIDDEN` + Windows hidden attribute）
- 本地化自然排序（macOS CoreFoundation；其他平台 fallback）
- 配置目录（macOS Application Support / Windows APPDATA / Linux XDG）
- 平台文案（Finder/Explorer、Trash/Recycle Bin、Move to Trash/Delete、Restore from Trash/Undo Delete）
- 文件名合法性校验（默认规则 + Windows 保留名/非法字符）
- 快捷键主修饰键、默认键位转换（cmd ↔ ctrl）和显示格式（macOS 符号 / 文本）

仍然保留的平台差异：

- Windows Recycle Bin 后端尚未实现（`Platform::move_to_trash` 返回明确错误）
- 原生菜单结构、Settings 中部分平台专属选项仍按平台显示（这是 UI 差异，不是散落逻辑）
- `src/ui/window.rs` 的 macOS 窗口隐藏/显示是平台 facade，非 macOS 使用 fallback
- Linux 实现尚未在 Linux 机器/CI 上编译验证；Windows/Linux 交叉编译也未接入

## 2. 新会话必须遵守的硬约束

1. **不要再改项目名。**
   - package / bin：`picViewerApp`
   - lib crate：`picviewer`
   - 应用显示名：`picViewerApp`
   - `qView` 只作为**上游项目名/致谢对象**出现，不再作为本程序名。

2. **不要回退 P0，也不要顺手实现 P1。**
   - P0（解码、视口、文件夹导航）已经实现，相关 Action 不再是桩；见 §7。
   - 其余 `todo()` 桩（旋转、幻灯片、文件操作等）仍保持日志，等用户明确指定再做。
   - 新增动作时继续沿用“界面接好 + 日志桩”的模式，除非该动作属于用户当前明确要求的阶段。

3. **UI 文案除产品名外，保持 qView 的英文原文。**
   - 不要擅自翻译成中文；qView 7.0 的原文用于逐项对照。
   - 产品名相关的位置使用 `picViewerApp` / `crate::theme::APP_NAME`。

4. **不要销毁 NSWindow（见 §8）。**
   - 当前 macOS 27 + GPUI/AppKit 组合销毁窗口会触发 KVO 崩溃。
   - 关闭窗口必须走 `src/ui/window.rs` 的 hide/show 路径（`orderOut:` / `makeKeyAndOrderFront:`），
     不要改成 `window.remove_window()`、`drop` 或原生 `close`。

5. **Settings 的 JSON key 与 qView 保持一致。**
   - `src/settings.rs` 里大量 `#[serde(rename = "...")]` 是上游键名，不要重命名，否则旧配置不兼容。

6. **不要随意升级依赖。**
   - `gpui-kit = "0.7.3"`；截图专用的 `gpui-pre-platform = "=0.3.9"` 是精确锁定的，升级会破坏无头渲染 API。
   - 新增依赖前先问用户。

7. **保持 GPLv3 与上游致谢。**
   - 仓库是 GPL-3.0-or-later；About / `THIRD_PARTY_NOTICES.md` / README 的 qView 归属说明不要删除。

8. **不确定的行为先查本地 qView 源码（§1.1），不要凭记忆猜。**
   - 尤其是设置默认值、排序规则、缩放/滚动/裁剪语义、菜单文案。
   - 不要修改或提交 `/Users/hui/code/qView`。

9. **平台相关代码必须走 `src/platform/`。**
   - 不要在 UI/viewer 代码里散落 `cfg(target_os)` 的 Trash/恢复/文件管理器/隐藏文件/排序逻辑。
   - 新增系统能力时扩展 `Platform` trait，并为 macOS/Windows/Linux 各写实现（可以先后端实现，但接口要统一）。

10. **每次改动后验证：**
   ```bash
   cargo build
   cargo test
   cargo check --example snapshot --features snapshot
   # 如果改了界面，重新生成截图
   cargo run --offline --example snapshot --features snapshot
   ```

---

## 3. 当前状态（2026-10-18 已验证）

| 项目 | 结果 |
| --- | --- |
| `cargo build` | ✅ 通过 |
| `cargo test` | ✅ 32 passed + 1 ignored（image_document 6 + viewport 9 + folder 9 + settings 2 + shortcuts 2 + platform 5；macOS Trash 往返测试需手动 `--ignored`） |
| `cargo check --example snapshot --features snapshot` | ✅ 通过 |
| `cargo run --package picViewerApp --bin picViewerApp -- docs/demo.jpg` | ✅ 成功启动，无 panic |
| 无头截图 | ✅ 已重新生成，新增 `main-zoomed.png`（200% 视口） |
| Git | ✅ 基线 commit `35ef210`；P0 改动已在本轮提交 |

补充说明：

- P0 的异步加载、缓存、拖拽/滚轮/捏合交互目前只有单元测试覆盖纯逻辑；
  GPUI 交互需要真机手工验证（滚轮缩放、拖拽平移、方向键导航）。
- 在受限沙箱中运行时，日志可能出现：
  `could not create ~/Library/Application Support/picViewerApp: Operation not permitted`。
  这是沙箱禁止写用户目录造成的，不是程序 bug；IDE 正常运行时首次会创建该目录。
- 依赖 `block v0.1.6` 会报 future-incompatibility 警告，是上游依赖问题，可忽略。
- 现在新增了 `usvg` 直接依赖（与 GPUI 已使用的 0.46 版本一致），用于读取 SVG 尺寸。

---

## 4. 快速开始

### 运行

```bash
cd /Users/hui/code/picViewerApp

# 空查看器
cargo run --offline

# 启动时显示一张图片（当前通过 CLI 参数载入，in-app 文件对话框还是桩）
cargo run --offline -- docs/demo.jpg

# 发布构建
cargo build --release --offline
./target/release/picViewerApp docs/demo.jpg
```

### 开发用窗口开关

```bash
cargo run --offline -- --settings
cargo run --offline -- --welcome
cargo run --offline -- --about
```

这些开关只用于逐个检查窗口，不属于最终产品界面。

### 配置

```text
~/Library/Application Support/picViewerApp/settings.json
```

可用 `PICVIEWER_CONFIG_DIR=/some/dir` 覆盖（环境变量已从 `PIVVIEWER_CONFIG_DIR` 更名）。
删除配置目录可重新体验首次启动 Welcome 窗口。

### IDE（RustRover / IntelliJ Rust）

- 运行配置：**Run picViewerApp**
- 命令：`run --package picViewerApp --bin picViewerApp`
- 如果 IDE 还缓存旧包名，执行 Cargo 的 **Reload / Refresh**。
- 旧报错 `no bin target named pivViewerApp` 就是因为 package 拼写是 `pivViewerApp`、bin 却叫 `qView`；现已修复。

### 无头截图

```bash
cargo run --offline --example snapshot --features snapshot
```

输出到 `docs/screenshots/`，用于视觉回归；`snapshot` feature 不进入正式二进制。

### 启动链路

```text
src/main.rs
  → picviewer::windows::run()
    → gpui_kit::application().run(...)
      → gpui_kit::init(cx)
      → crate::load_fonts(cx)
      → app_state::init(cx)
      → register_global_actions(cx)
      → rebind_keys(cx)
      → cx.set_menus(app_menu::build(cx))
      → open_main_window(cx, initial_file)
      → 首次启动时 open_welcome_window(cx)
      → 处理 --settings / --welcome / --about
      → cx.activate(true)
```

---

## 5. 代码地图

| 文件 | 职责 | 当前状态 |
| --- | --- | --- |
| `src/main.rs` | 二进制入口，调用 `picviewer::windows::run()` | ✅ |
| `src/lib.rs` | 模块声明 + `load_fonts()` | ✅ |
| `src/windows.rs` | 应用启动、全局 Action 注册、窗口/对话框复用、删除执行与错误提示 | ✅ |
| `src/app_state.rs` | 全局 `AppState`：`Preferences`、最近文件、设置、窗口句柄、`has_image`/`fullscreen` | ✅ |
| `src/app_menu.rs` | 原生 macOS 菜单栏（picViewerApp / File / Edit / View / Go / Tools / Window / Help） | ✅ |
| `src/actions.rs` | 全部 Action 定义 + 根据快捷键表动态注册 key bindings | ✅ Action 定义 |
| `src/shortcuts.rs` | qView 的 36 条可配置快捷键、平台化默认键位/显示格式、冲突检测 | ✅（含 2 个单测） |
| `src/settings.rs` | 全部设置项、默认值、JSON 持久化、最近文件、配置路径 | ✅ 状态层 |
| `src/theme.rs` | `APP_NAME`/`APP_VERSION`、深/浅色调色板、尺寸、Material 图标码位 | ✅ |
| `src/main_window.rs` | 查看器主窗口、异步/同步解码、缓存预加载、视口交互、导航、标题模式、全屏、右键菜单 | ✅ P0 |
| `src/image_document.rs` | 图像解码、EXIF 方向、SVG 栅格化、元数据、错误信息 | ✅ P0（含单测） |
| `src/viewport.rs` | 适应/原始尺寸/缩放/平移/裁剪的纯数学逻辑 | ✅ P0（含单测） |
| `src/folder.rs` | 目录扫描、6 种排序、隐藏文件过滤、首/前/后/末/随机导航 | ✅ P0（含单测） |
| `src/ui/window.rs` | 跨平台窗口 facade；macOS 下隐藏代替销毁、显示、深色外观、关闭策略 | ✅ |
| `src/ui/menu.rs` | 自绘右键菜单/下拉菜单、子菜单、边缘翻转、悬停/选中 | ✅ |
| `src/ui/widgets.rs` | 复选框、单选框、下拉框、数字框、按钮、文本框等表单控件 | ✅ |
| `src/platform/` | 跨平台服务：Trash/恢复/重命名/位置显示/隐藏文件/排序/配置目录/文案 | ✅ macOS，Windows/Linux 接口 |
| `src/dialogs/options.rs` | Settings 四分类 + 快捷键表 + 覆盖弹层（最大的界面文件） | ✅ |
| `src/dialogs/welcome.rs` | Welcome 窗口 | ✅ |
| `src/dialogs/about.rs` | About 窗口（标题字号已适配长产品名） | ✅ |
| `src/dialogs/info.rs` | File Info（实际读取尺寸/大小/MIME；方向校正后的尺寸） | ✅ |
| `src/dialogs/prompt.rs` | Rename… / Open URL… 输入框 | ✅ Rename 已实现；Open URL 为桩 |
| `src/dialogs/message.rs` | 删除确认 / 错误提示（OK-only） | ✅ 已接通文件操作 |
| `src/dialogs/open_with.rs` | Open With 选择窗口 | ✅ UI，启动应用为桩 |
| `src/snapshot.rs` | 无头 GPUI 渲染辅助（仅 `snapshot` feature） | ✅ |
| `examples/snapshot.rs` | 渲染全部界面到 `docs/screenshots/` | ✅ |
| `docs/demo.jpg` | 程序生成的示例图片 | ✅ |
| `docs/screenshots/` | 视觉基准截图（含 200% 缩放视口） | ✅ |

字体资源：`assets/fonts/`（Lato Regular/Light、Material Icons Outlined），来自 qView 资源，
许可见 `THIRD_PARTY_NOTICES.md`。

本地上游参考源码：`/Users/hui/code/qView`（qView 7.0，只读；见 §1.1）。

---

## 6. 已完成的界面清单

### 6.1 主窗口

- 默认 640×480，最小 160×120，纯深色画布（默认 `#212121`，可在 Settings 改背景色）。
- 图片按窗口等比显示（`img()` + `ObjectFit::Contain`）；当前支持 GPUI 图片加载器能解的格式
  （PNG/JPEG/GIF/WebP/BMP/TIFF 等，GIF/WebP 动画由 GPUI 自动播放）。
- 标题栏四种模式（`titlebar_mode`）：
  - `0` Basic：只显示 `picViewerApp`
  - `1` Minimal：只显示文件名
  - `2` Practical：`1/1 - 文件名`
  - `3` Verbose：`1/1 - 文件名 - 宽x高 - 大小 - picViewerApp`
- 全屏时按设置显示顶部详情栏（`fullscreen_details`）。
- 双击切换全屏；ESC 退出全屏 / 关闭右键菜单；⌘W 隐藏窗口；⌘Q 退出。
- 首次启动/新建窗口、CLI 传图片、最近文件写入、窗口标题刷新都已接好。

### 6.2 原生 macOS 菜单栏

- 应用菜单：About picViewerApp / Settings… / Services / Hide picViewerApp / Hide Others / Show All / Quit picViewerApp。
- File / Edit / View / Go / Tools / Window / Help 结构与 qView 的 `ActionManager` 对齐。
- 菜单项分隔线、图标、快捷键等价物（GPUI keymap 自动显示）、按 `has_image` 启用/禁用。
- 菜单在图片状态变化、全屏切换、设置修改后通过 `cx.set_menus(...)` 重建。

### 6.3 右键上下文菜单

- 条目：Open / Open URL… / Open Recent / Open With… / Show in Finder / Show File Info /
  Rename… / Move to Trash / Next File / Previous File / View / Tools / Help。
- 自绘（GPUI 没有原生上下文菜单 API）：Material 图标、快捷键提示、悬停高亮、子菜单。
- 靠近窗口右侧/底部时自动向左/向上展开；ESC 或点击外部关闭；选中后 dispatch 对应 Action。
- 位置和子菜单由 `MenuEntry` 数据驱动（`src/main_window.rs::context_menu_entries`）。

### 6.4 Settings（四分类）

- **Window**：背景色开关/颜色、标题栏模式、窗口缩放模式、最小/最大缩放百分比、
  隐藏标题栏、强制深色、关闭最后窗口退出、菜单栏、全屏详情、Ctrl 拖拽窗口等。
- **Image**：滤波、缩放、缩放因子、滚轮缩放、分数缩放、光标缩放、裁剪模式、
  超过原始尺寸、色彩空间转换等。
- **Miscellaneous**：语言、排序、预加载、最近文件、更新通知、删除确认等。
- **Shortcuts**：36 条动作快捷键表、双击编辑、键位捕获、冲突校验、恢复默认、
  持久化后即时重新注册全局键位。
- 全部表单控件已实现：复选框、单选框、下拉框、数字步进器、颜色按钮、表格、弹层。
- Apply / Cancel / Restore Defaults / OK 的状态与行为。
- 颜色选择：macOS 风格调色板弹层。
- 语言选择：完整语言列表 + “Restart Required” 提示（i18n 本身未实现）。

### 6.5 其他窗口

- Welcome（首次启动自动弹出一次）
- About picViewerApp（大标题已从 86px 调到 48px，以容纳更长的产品名）
- File Info（真实文件元数据/尺寸/大小/MIME）
- Rename… / Open URL… / Open With… / 删除确认
- 对话框复用同一个隐藏窗口；重新打开时重置内容（设置重新读取、输入框刷新）。

### 6.6 平台/窗口行为

- macOS 原生菜单、标题栏、快捷键符号（⌘⌥⇧⌃）。
- 强制深色外观（`NSAppearanceNameDarkAqua`）让标题栏和 qView 一致。
- 关闭窗口 = 隐藏，避免 AppKit KVO 崩溃；`Quit on last window closed` 可正常退出。
- 对话框不进入 Window 菜单（`setExcludedFromWindowsMenu:`；当前 macOS 上仍有少数残留，见 §8）。

### 6.7 无头视觉回归

- `cargo run --offline --example snapshot --features snapshot` 渲染全部窗口到 `docs/screenshots/`。
- 截图不含原生标题栏；README 中有分组预览。
- 改名后已重新生成；About/Welcome 等界面显示新名字。修改视觉后必须重跑并肉眼检查。

---

### 6.8 查看器核心（P0，已实现）

- **解码**：`image` crate 静态/多帧解码（JPEG/PNG/GIF/WebP/TIFF/BMP/ICO 等；AVIF 暂未启用）；
  `usvg` + GPUI `SvgRenderer` 支持 SVG；EXIF orientation 已在元数据与像素上应用。
- **动画**：GIF / 动态 WebP 保留帧延迟，交给 GPUI `img()` 播放。
- **错误**：解码/权限/格式失败显示文件名 + 具体错误，不空白。
- **后台加载**：导航时在 `background_executor` 解码，避免卡 UI；token 防止过期结果覆盖新图。
- **缓存预加载**：当前图 + 相邻图 LRU（最多 6 个），按 `preloadingmode` 取 ±1 或 ±2；
  超大图（>80MP 或 >256MB）不预加载。
- **视口**：Zoom In/Out、Reset Zoom（fit）、Original Size（100% 设备像素）、滚轮缩放/滚动、
  ⌘/Ctrl 翻转行为、光标锚点缩放、拖拽平移、双指捏合、中键重置。
- **适配模式**：Fit whole / Fit height / Fit width；窗口大小变化时保持逻辑。
- **窗口自动尺寸**：`windowresizemode` 0/1/2，使用屏幕可见区域与
  `min/maxwindowresizedpercentage` 限制；截图 harness 用 `suppress_window_resize()` 固定尺寸。
- **文件夹导航**：Name（自然排序）/Modified/Created/Size/Type/Random，升/降序，`skiphidden`，
  `loopfoldersenabled`，首/前/后/末/随机；方向键、Home/End、鼠标后退/前进键。
- **标题栏**：Practical/Verbose 模式显示真实的 `当前位置/总数`。
- **删除/撤销**：Move to Trash / 永久删除 / Restore from Trash；`askdelete`（含 Do not ask again）、
  `afterdelete`（Move Back / Do Nothing / Move Forward）；撤销菜单随栈启用。
- **平台层**：Trash/恢复/显示位置/隐藏文件/本地化排序统一走 `src/platform/Platform`。

## 7. 功能状态：已实现 vs 功能桩

### 7.1 已实现（P0，不要回退）

- 图像解码、EXIF 方向、SVG、GIF/WebP 动画、错误视图；
- 后台解码、相邻预加载、LRU 缓存、大图保护；
- 缩放/平移/原始尺寸/适应窗口、滚轮/拖拽/捏合/中键；
- 文件夹扫描、6 种排序、隐藏文件、循环、首/前/后/末/随机；
- 窗口按图像自动调整尺寸（含屏幕百分比限制）；
- Reload File、Show in Finder、Open Recent 的真正执行；
- 标题栏显示 `当前位置/总数`。

### 7.2 仍为功能桩（P1，别顺手填）

| 功能 | 当前实现 | 以后实现位置 |
| --- | --- | --- |
| 打开文件对话框 / Open | `register_global_actions` 里打印日志（命令行/Open Recent 可用） | `src/windows.rs`（Open action） |
| 拖拽文件打开 | 未实现 | `MainWindow` / 窗口事件 |
| 旋转 / 镜像 / 翻转 | 日志桩 | `MainWindow::attach_actions` |
| 幻灯片 / GIF 暂停、逐帧、速度 | 日志桩 | `MainWindow` + 动画控制 |
| 复制 / 粘贴 | 日志桩 | `MainWindow::attach_actions` |
| Open URL 下载 | 输入框已就绪，确认后只打印日志 | `src/dialogs/prompt.rs` |
| Open With 启动应用 | 选择窗口已就绪，选择后只打印日志 | `src/dialogs/open_with.rs` |
| 更新检查 / 官网链接 | 日志桩 | `src/dialogs/about.rs` |
| 隐藏标题栏 / Dock 最近文件 / 窗口几何持久化 | 设置项已保存，未系统级生效 | 平台集成层 |
| i18n | 设置项与语言列表已存在，界面仍为英文 | 全局文案层 |
| HEIC/HEIF、JP2、JXL、AVIF、ICC/Display P3 | 无解码/色彩管理 | `src/image_document.rs` |

补充：

- “可工作的” Action：Quit、NewWindow、CloseWindow/CloseAll（隐藏）、Settings、About、Welcome、
  ClearRecents、Hide/Hide Others/Show All、Minimize/Zoom/BringAllToFront、ToggleFullScreen、
  ShowFileInfo、Zoom In/Out/Reset/Original、First/Previous/Next/Last/Random、ReloadFile、
  OpenContainingFolder、Recent1–10、MoveToTrash、DeletePermanently、RestoreFromTrash，
  以及打开 Rename/Open URL/Open With 这些对话框。
- “未工作的” Action 就是上表：它们**故意**只打印日志。
- Welcome 里的 “Drag the image / Scroll to zoom / arrow keys switch files” 现在都已实现，
  Welcome 文案不再是超前宣传。

常用桩位置：

- `src/main_window.rs::MainWindow::todo()`
- `src/main_window.rs::MainWindow::attach_actions()`（旋转、复制/粘贴、幻灯片等）
- `src/windows.rs::register_global_actions()`（Open action；其他窗口动作）
- `src/dialogs/{prompt,open_with,about}.rs`（确认后的实际逻辑）


### 7.3 与上游 qView 源码的功能差距（2026-10-18 对照）

对照对象：`/Users/hui/code/qView`（qView 7.0，`main@464506e`）。下面只列**仍未实现**或**行为不完全一致**的部分。

#### 仍未实现

| 功能 | 上游位置 | 说明 |
| --- | --- | --- |
| 打开文件对话框 / 多选打开 | `qvapplication.cpp::pickFile` | 目前只能用命令行 / Open Recent |
| 拖拽文件打开 | `qvgraphicsview.cpp::dropEvent`、`loadMimeData` | 不支持把文件拖进窗口 |
| 复制 / 粘贴 | `mainwindow.cpp::copy/paste`、`qvgraphicsview.cpp::getMimeData` | 复制图片+路径、粘贴图片/文件/URL 都未实现 |
| 旋转 / 镜像 / 翻转 | `mainwindow.cpp::rotate*`、`qvimagecore.cpp::rotateImage` | 三个动作仍是日志桩 |
| Save Frame As | `mainwindow.cpp::saveFrameAs` | 仅对动画有意义，未实现 |
| 动画暂停 / 逐帧 / 速度 | `mainwindow.cpp::pause/nextFrame/*Speed` | GIF/WebP 能播放，但不能控制 |
| 幻灯片 | `mainwindow.cpp::toggleSlideshow`、`slideshowAction` | `slideshowtimer` / `slideshowreversed` 未生效 |
| Open URL | `mainwindow.cpp::pickUrl/openUrl` | 输入框 UI 已有，下载/进度/错误未实现 |
| Open With 应用列表/启动 | `openwith.cpp`、`populateOpenWithMenu` | 目前是写死的假列表（Preview/Photos/...），不会真正枚举/启动 |
| 更新检查 | `updatechecker.cpp`、About/Welcome | Welcome 的开关只保存值，About 的更新状态是静态 |
| i18n / 语言切换 | `settingsmanager.cpp::loadTranslation`、`i18n/` | 语言设置只提示重启，界面仍英文 |
| 隐藏标题栏 | `mainwindow.cpp::settingsUpdated` + Cocoa vibrancy | `hidetitlebar` 只保存，不生效 |
| Ctrl/⌘ 拖拽移动窗口 | `qvgraphicsview.cpp::mousePressEvent` + `ctrldragwindow` | 未实现 |
| 窗口几何持久化 | `mainwindow.cpp` 的 `restoreGeometry` / `saveGeometry` | 重启后窗口位置/大小不恢复 |
| 从 Finder 打开文件 | `qvapplication.cpp::QFileOpenEvent` | 没有系统文件打开事件；也没有 `.app` 文件关联 |
| Dock 菜单 / Dock 最近文件 | `qvapplication.cpp` dockMenu、`QVCocoaFunctions::setDockRecents` | 未实现 |
| 多文件打开 / 最近活动窗口复用 | `qvapplication.cpp::pickFile/getMainWindow` | 多选文件会开多个窗口；目前只取第一个命令行参数 |
| CLI `--help` / `--version` | `main.cpp` | 目前只有 `--settings`/`--welcome`/`--about` 开发开关 |
| 原生 Cocoa 右键菜单 | `mainwindow.cpp::contextMenuEvent` | 我们仍是 GPUI 自绘菜单（视觉接近，但无系统菜单树） |
| Window 菜单窗口列表 | `QVCocoaFunctions::setWindowMenu` | 目前是静态 Minimize/Zoom/Bring All |
| 窗口标题的文件路径/proxy icon | `mainwindow.cpp::updateWindowFilePath` | 只设置了标题文本 |
| .app 打包/图标/文件关联/签名 | 构建配置 | 未做 |

#### 本轮已对齐（2026-10-18）

- 新增 `src/platform/`：`Platform` trait 统一 Trash/恢复/文件管理器/隐藏文件/本地化排序；
  UI 代码不再直接写 macOS 文件系统调用；Windows/Linux 已有接口与部分实现。
- 删除/撤销完整接通：Move to Trash、永久删除、Restore from Trash、
  `askdelete`（含 Do not ask again）、`afterdelete`（Move Back / Do Nothing / Move Forward）。
- File Info：切图时自动刷新；MIME 用实际解码格式（内容检测）替代纯扩展名。
- Rename… 接通真实文件操作；校验非法名称/目标已存在/同名，成功后重新加载。
- 平台文案、配置目录、快捷键默认键位与显示格式改为由 `Platform` 提供。
- Modified / Created 排序：默认新→旧，`sortdescending` 反转为旧→新。
- Size 排序：默认大→小，`sortdescending` 反转为小→大。
- Type 排序：改为 MIME type（`mime_guess` + 可选内容检测）。
- Name 排序：macOS 使用 CoreFoundation `CFStringCompare`（localized + numeric），
  与 qView 的 `QCollator` 数字自然排序对齐；其他平台保留 Unicode-aware fallback。
- 隐藏文件：同时跳过 `.` 开头、macOS `UF_HIDDEN` 标志，并忽略 `._*` AppleDouble 文件。
- `allowmimecontentdetection`：可识别无扩展名图片和 SVG 内容。
- 预加载：Extended 距离改为 ±4；缓存按解码内存计算，
  Adjacent 256,000 KiB / Extended 2,048,000 KiB，与 qView 的 QCache 上限一致。
- 缓存 key：路径 + 文件大小（文件变化时丢弃旧缓存）；色彩空间部分随色彩管理一起待补。
- 大图保护：按 qView 的 8192 MiB allocation limit 在解码前/后检查。
- SVG：改为按 4096 px 最长边、最多 32× 上采样渲染（比原来的固定倍率清晰）。
- 菜单 enablement：新增 `has_folder` / `has_animation`，Go 菜单、动画动作、
  Next/Previous 等按 qView 的 folder/gif 状态启用。
- 最近文件：启动/打开时清理不存在文件、去重、限制 10 条；每次成功打开都会记录。
- 快照 harness 不再写入用户的 recents 配置。

#### 仍未对齐（实现或平台限制）

| 项目 | 当前行为 | 上游行为 / 原因 |
| --- | --- | --- |
| Windows Recycle Bin | `Platform::move_to_trash` 在 Windows 返回未实现错误 | 需要补 IFileOperation/SHFileOperation；删除接口已抽象好 |
| 过滤 / 平滑缩放 | GPUI 只能使用默认纹理采样；`filteringenabled` / `scalingenabled` 仍不生效 | qView 有 Smooth/Fast 和 expensive scaling；需要自定义 GPUI 渲染器 |
| SVG 分辨率 | 固定 4096 px 上限 + 32× 上采样 | qView 使用最大屏幕尺寸，小 SVG 可能渲染得更大 |
| 错误提示 | 文件名 + 错误字符串 | Qt 额外显示 `Error N` 数字码；image crate 无对应码 |
| 滚轮 Auto | 按 `ScrollDelta::Pixels` / `Lines` 推断触摸板 vs 鼠标 | qView 读取设备类型；GPUI 事件没有可靠的设备类型 |
| 窗口自动尺寸 | 用屏幕可见区域 + min/max 百分比近似 | qView 还扣除窗口边框、标题栏、菜单栏遮挡 |
| 最近文件图标 / Dock 最近文件 | 通用图片图标；Dock 未接 | qView 用系统文件图标并同步 Dock recents |
| File Info 日期本地化 | 固定 `%Y-%m-%d %H:%M:%S` | qView 使用 QLocale 日期时间格式 |
| 缓存色彩空间 key | 只比较路径 + 文件大小 | qView 还包含目标色彩空间 hash；需先实现色彩管理 |
| 预加载等待复用 | 若目标正在预加载，会再发起一次解码 | qView 会等待已有 preload 结果 |

---

## 8. 关键实现说明与坑

### 8.1 为什么关闭窗口是“隐藏”

macOS 27 上，当前 GPUI/AppKit 组合在销毁 NSWindow 时会触发：

```text
Cannot remove an observer <_NSTouchBarFinderObservation …> for the key path "nextResponder" …
```

`_NSTouchBarFinderObservation` KVO 异常会导致进程崩溃（winit 等也有同类问题）。
因此 `src/ui/macos.rs` 通过 `raw-window-handle` + `objc2` 直接调用 AppKit：

- 关闭 = `orderOut:`，保留 NSWindow；
- 再打开 = `makeKeyAndOrderFront:` 并激活到前台；
- 对话框设置 `setExcludedFromWindowsMenu:`；
- 主窗口按设置强制深色外观。

**不要**把它“优化”成真正的窗口销毁。等 GPUI/macOS 修复后再考虑。

### 8.2 状态与设置

- 全局 `AppState` 通过 GPUI 的 global 机制保存：`prefs`、`main_view`、各对话框窗口/视图句柄、
  `has_image`、`fullscreen`。
- Settings 持久化为 JSON；`AppState::save()` 在修改后调用。
- 设置应用是分级的：背景色、标题栏、强制深色、滚动/缩放/裁剪、预加载、排序、
  窗口尺寸模式会立即或在下次加载时生效；`filtering`/`scaling`（平滑缩放开关）、
  语言、隐藏标题栏、Dock 最近文件、窗口几何仍未系统级生效。
- 对话框复用：`windows.rs` 通过 `raise_existing` / 存储的 handle 判断是否已存在，隐藏时重新显示。
- 窗口显示统一走 `defer_show`，避免在打开过程中再次操作 NSWindow。

### 8.3 菜单刷新

- 菜单是“状态快照”：图片加载、全屏切换、设置改变后都要 `refresh_menus(cx)` / `cx.set_menus(...)`。
- 新增菜单项时记得同时更新 Action、快捷键表和（需要的话）右键菜单。

### 8.4 右键菜单

- GPUI 没有原生 context menu，由 `src/ui/menu.rs` 自绘。
- 条目是 `MenuEntry` 树，支持子菜单和边缘翻转。
- 没有辅助功能菜单树；原生菜单栏可正常键盘/辅助功能访问。

### 8.5 已知差异 / 风险

1. 基线 commit 已存在；P0 完成后请再提交一次，避免切会话丢改动。
2. `docs/screenshots/` 已重新生成（含缩放截图）；改 UI 后请重跑并检查。
3. 多窗口时菜单的 `has_image` 是全局状态（单窗口与 qView 默认场景一致）。
4. AppKit Window 菜单仍可能列出隐藏的对话框（`setExcludedFromWindowsMenu:` 未完全生效）。
5. `--settings` / `--welcome` / `--about` 是开发开关，不是产品功能。
6. 只有在受限沙箱里才会出现 `~/Library` 写入告警；正常 IDE/终端运行不会。
7. Rust edition 2024；`gpui-kit` 0.7.3；`gpui-pre-platform` 精确 0.3.9，别随意升级。
8. 没有 UI 自动化测试；视口/文件夹纯逻辑有单测，GPUI 交互靠 snapshot + 手工检查。
9. 解码在后台线程；切换图片很快时旧结果靠 `load_token` 丢弃，别把 token 检查去掉。
10. `RenderImage` 是整图 RGBA（GIF 为全部帧），大图/长动画内存占用高；缓存上限 6 张，
    预加载已对 >80MP / >256MB 做跳过。改缓存策略时注意内存。
11. SVG 是加载时按固定倍率栅格化，极限放大变模糊；HEIC/JP2/JXL/ICC 尚未支持。
12. 自动窗口尺寸依赖 `window.display(cx)`；headless 截图必须调用 `suppress_window_resize()`，
    否则快照窗口会被改成图像尺寸。

---

## 9. 下一步建议

### 9.1 先真机复核 P0（当前优先）

单元测试覆盖了纯数学/扫描逻辑，但 GPUI 交互和视觉效果仍需在真机上逐项验证：

- [ ] 打开示例图：fit、Original Size、Zoom In/Out、Reset Zoom、中键重置。
- [ ] 滚轮/触控板：Zoom / Auto / Scroll 三种模式；⌘/Ctrl 翻转；光标锚点；Fractional Zoom 开关。
- [ ] 拖拽平移与边界钳制；双指捏合；小图在大窗口中的居中。
- [ ] Crop Mode 三种模式；窗口手动缩放后 fit 是否保持。
- [ ] Window Resize Mode 0/1/2；Min/Max Window Resized Percentage。
- [ ] 文件夹导航：方向键、Home/End、随机、循环开关、各排序模式与降序、隐藏文件。
- [ ] 标题栏 Practical/Verbose 的 `当前位置/总数`、四种标题模式。
- [ ] 格式：PNG/JPEG/GIF 动画/WebP/SVG/损坏文件/超大图；EXIF 旋转照片。
- [ ] 预加载与内存：快速连续翻页、Extended 模式、超大图跳过预加载。
- [ ] UI 复核仍按 §6 的清单对照 qView 7.0；修改视觉后重跑截图。

### 9.2 P1 及以后（按优先级）

1. 打开文件对话框（`cx.prompt_for_paths` 可用）+ 拖拽文件打开；
2. 旋转/镜像/翻转（作用于 `RenderImage` 或视口变换）+ Save Frame As；
3. 幻灯片与 GIF/WebP 动画控制（暂停/逐帧/速度）；
4. 其余文件操作（copy/paste、Open 对话框、拖拽打开；trash/delete/undo/rename 已完成）；
5. Open URL 下载、Open With 启动、更新检查；
6. HEIC/HEIF、JP2、JXL、ICC/Display P3；
7. i18n、隐藏标题栏、Dock 最近文件、窗口几何持久化；
8. 打包/签名（如果需要 .app）。

实现 P1 时替换桩，但保持菜单/快捷键/对话框接口不变；为纯逻辑补单元测试。

## 10. 给下一个 AI 会话的启动提示（可直接复制）

```text
项目：/Users/hui/code/picViewerApp
技术栈：Rust 2024 + GPUI（gpui-kit 0.7.3），macOS。

请先完整阅读：
1) HANDOFF.md
2) README.md
3) src/main_window.rs、src/image_document.rs、src/viewport.rs、src/folder.rs

本地上游参考源码：/Users/hui/code/qView（qView 7.0，Qt/C++，只读）。
遇到行为/文案/设置语义不确定时，先查它，不要凭记忆猜；不要修改该仓库。

当前状态：界面 shell 与查看器核心 P0 已实现（真实解码/EXIF/SVG/动画、缩放平移、
文件夹排序与前后导航、后台解码与相邻预加载缓存）。P1 功能仍是桩。

请遵守：
- 先真机复核 P0（HANDOFF §9.1），修 UI/交互问题；
- 不要顺手实现 §7.2 的 P1 桩，除非我明确指定；
- 平台相关能力必须走 src/platform 的 Platform trait，不要散落 cfg(target_os)；
- 关闭窗口必须走 src/ui/window.rs 的隐藏逻辑，不能销毁 NSWindow；
- 应用名固定为 picViewerApp，lib crate 为 picviewer，不要再改名；
- 除产品名外，UI 文案保持 qView 英文原文；
- 新增解码格式/依赖前先说明。

先运行基线：
cargo build
cargo test
cargo run --offline -- docs/demo.jpg
cargo run --offline --example snapshot --features snapshot

每次改完重新生成截图；如果改了功能状态，同步更新 README/HANDOFF。
```
## 11. 交接变更记录

- **2026-10-18（当前会话）**
  - 实现 P0-1 图像加载核心：`image` 解码、EXIF 方向、SVG（usvg + GPUI SvgRenderer）、
    GIF/动态 WebP 帧、错误视图、后台解码、相邻预加载 LRU 缓存、大图保护；
  - 实现 P0-2 视口：fit/original/zoom/pan/滚轮/拖拽/捏合/中键、crop mode、
    scrollzoom/fractionalzoom/cursorzoom/scalefactor、windowresizemode 与屏幕百分比；
  - 实现 P0-3 文件夹导航：扫描、6 种排序、隐藏文件、循环、首/前/后/末/随机、方向键；
  - 新增 `src/image_document.rs`、`src/viewport.rs`、`src/folder.rs`、`src/platform/`；累计 32 个单测 + 1 个 ignored；
  - File Info 使用方向校正后的元数据；标题栏 Practical/Verbose 显示真实位置/总数；
  - 新增 200% 视口截图 `docs/screenshots/main-zoomed.png`；
  - 新增 `src/platform/` 跨平台抽象（Trash/恢复/显示位置/隐藏文件/自然排序），
    macOS 使用 NSFileManager/CoreFoundation，Windows/Linux 提供对应接口；
  - 实现 Move to Trash / 永久删除 / Restore from Trash，接通 askdelete 与 afterdelete，
    菜单 Undo 状态随撤销栈变化；File Info 切图自动刷新并使用内容 MIME；
  - 实现 Rename…：非法名称/同名/目标存在校验，成功后重新加载并刷新文件夹；
  - 平台文案、配置目录、快捷键主修饰键/默认键位/显示格式统一由 Platform 提供；
  - 按 qView 源码对齐差异：日期/大小排序方向、Type=MIME、CoreFoundation 本地化自然排序、
    隐藏文件 + AppleDouble、MIME 内容检测、Extended ±4 预加载与 256MB/2GB 内存缓存、
    缓存 key 含文件大小、8GiB 大图限制、SVG 4096px 渲染、folder/gif 菜单 enablement、
    最近文件审计/去重；
  - 更新 README 与 HANDOFF 的功能状态。

- **2026-10-17（上一会话）**
  - 修复项目名拼写：`pivViewerApp` → `picViewerApp`；
  - 二进制 `qView` → `picViewerApp`，`default-run`、lib crate `piviewer` → `picviewer` 同步；
  - 入口 `src/main.rs` 调用 `picviewer::windows::run()`；
  - 应用显示名、窗口标题、菜单项、Welcome/About、日志前缀、配置目录统一为 `picViewerApp`；
  - 配置环境变量 `PIVVIEWER_CONFIG_DIR` → `PICVIEWER_CONFIG_DIR`；
  - 修复 IDE 运行配置与模块文件名；
  - 重新生成全部界面截图；About 标题字号 86 → 48 以适配更长产品名；
  - 新增本交接文档。
- **更早会话**
  - 完成主窗口、原生菜单、右键菜单、Settings、Welcome/About/Info/各类对话框、
    macOS 窗口隐藏兼容层、无头截图 harness 等 UI 复刻工作（详见 README）。

---

## 12. 迁移差异与建议（2026-10-18）

### 12.1 仍缺的功能（按迁移优先级）

完整清单见 §7.2 / §7.3，按用户能感知的顺序：

1. **Open 文件对话框 + 多选打开 + 拖拽打开 + 复制/粘贴**：没有这些，文件工作流仍不完整。
2. **旋转/镜像/翻转、动画暂停/逐帧/速度、Save Frame As、幻灯片**。
3. **Open URL 下载、Open With 真实应用列表、更新检查、i18n**。
4. **系统集成**：隐藏标题栏、窗口几何、Finder 文件打开事件、Dock 菜单/最近文件、
   多文件/最近活动窗口路由、CLI `--help/--version`。
5. **格式/色彩**：HEIC/HEIF、JP2、JXL、AVIF、ICC/Display P3。
6. **打包/分发**：`.app`、图标、Info.plist、文件类型关联、签名/公证；Windows/Linux 包。

### 12.2 迁移特有的差异（不只是功能缺失）

- **qView 用户配置/最近文件不会自动迁移**：qView 使用 QSettings
  （macOS plist、Linux `qView.conf`、Windows 注册表），本项目使用
  `~/Library/Application Support/picViewerApp/settings.json` 等 JSON。
  键名已经基本对齐，但没有导入器；`config_version` 目前只写不读。
- **应用身份变了**：包名/二进制/配置目录从 qView 改为 picViewerApp；
  macOS 文件关联、Finder 打开事件、Dock 身份都还没接。
- **多窗口路由是全局单例**：`AppState.main_view` 只保存最后一个主窗口，
  `has_image` / `has_folder` / `has_animation` / `has_undo` 也是全局。
  多窗口时 Settings Apply、删除确认、重命名可能作用到错误的窗口；
  qView 使用 active/last-active window 路由。这是迁移中最值得优先修的架构点。
- **快捷键只做了 cmd→ctrl 的基础转换**：Windows/Linux 的 qView 默认键位、
  平台修饰键显示、Delete/F11 等差异仍未逐项对照。
- **窗口生命周期/菜单仍是 macOS 优先**：`ui/window.rs` 的 mac 隐藏策略、
  原生菜单结构和 Settings 可见项在 Windows/Linux 还没有实机验证。
- **Windows Recycle Bin 尚未实现**；Linux Trash 未在 Linux 实机/CI 验证。
- **性能迁移细节**：每次切图都会同步写 recents JSON（qView 延迟 500ms 批量保存）；
  启动图片是同步解码；预加载目标正在解码时可能重复解码。
- **大图/动画内存**：当前整图 RGBA，动画为全部帧；Qt 版有 8GiB 限制和 QCache
  内存预算，我们已有预算但缺少降采样/分段加载。

### 12.3 架构建议

- **把“当前窗口”变成显式上下文**：菜单/Action/对话框回调传递或解析 active window，
  不再依赖 `AppState.main_view`；每个窗口维护自己的 undo stack 和 menu state。
- **拆分 `Platform` 职责**：现在一个 trait 同时管 Trash、排序、配置、快捷键文案；
  继续扩展前建议拆成 `FileManager`、`DesktopIntegration`、`Locale`、`Paths`
  等小 trait，便于平台实现和测试。
- **配置迁移器**：读取 qView QSettings，映射 options/shortcuts/recents；
  按 `config_version` 做一次性迁移，失败时保留原配置并提示。
- **文件对话框与剪贴板优先用 GPUI 能力**：`prompt_for_paths` 可跨平台；
  剪贴板/拖拽先做接口，平台差异留到 `platform`。
- **输入/渲染分离**：旋转可先作用于 `RenderImage`，但 filtering/scaling/ICC
  最终需要自定义 GPUI 图片管线或平台色彩转换；不要继续在 UI 事件里堆逻辑。
- **性能**：recents 写入做 500ms debounce；预加载去重并支持取消；启动大图可先显示
  低分辨率占位，再后台换原图。
- **CI/打包**：加入 macOS/Linux/Windows 交叉编译矩阵；Linux/Windows 至少 `cargo check`；
  视觉回归继续用 snapshot，补 GPUI 交互测试。
- **安全**：Open URL 下载要限制大小/类型并校验；文件操作注意符号链接、只读文件、
  目标覆盖和 Trash 失败后的回滚。

### 12.4 推荐顺序

1. Open 对话框 + 拖拽 + 复制/粘贴；
2. 多窗口 active-window 重构（避免后续功能继续依赖全局 main_view）；
3. 旋转/镜像 + 动画控制 + 幻灯片；
4. Open URL / Open With / 更新检查 / i18n；
5. 隐藏标题栏、窗口几何、Finder/Dock 集成、打包；
6. Windows Recycle Bin + 三平台 CI。

## 13. 文档索引

- [README.md](README.md)：项目说明、截图、运行方式、工程结构、设计说明。
- [HANDOFF.md](HANDOFF.md)：本文件，跨会话交接。
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)：字体与上游 qView 的第三方声明。
- [LICENSE](LICENSE)：GPL-3.0-or-later。
- `docs/screenshots/`：当前界面的视觉基准。
