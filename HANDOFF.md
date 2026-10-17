# picViewerApp 项目交接（HANDOFF）

> 最后更新：2026-10-17
> 本文件用于跨会话/跨 AI 交接。上一个会话因为项目改名（`qView` / `pivViewerApp` → `picViewerApp`）丢失了对话上下文，
> 因此以仓库代码 + [README.md](README.md) + 本文件为准。
>
> 新会话请先读：**本文件 → [README.md](README.md) → `src/windows.rs` / `src/main_window.rs` / `src/actions.rs`**。

---

## 0. 30 秒摘要

- 这是一个用 **Rust + GPUI（gpui-kit 0.7.3）** 在 macOS 上复刻 **qView 7.0** 界面与交互结构的项目。
- **当前阶段只做界面**：界面 shell 已基本完整；图片缩放/平移/旋转/导航/文件操作等功能**故意保留为方法桩和日志**，后续再实现。
- 程序名、Cargo package、二进制、配置目录都已统一为 **`picViewerApp`**（修复了原来的拼写错误 `pivViewerApp`，以及二进制名 `qView`）。
- 入口：`src/main.rs` → `picviewer::windows::run()` → 初始化 GPUI、状态、菜单、快捷键，打开主窗口。
- 当前可直接运行，`cargo build` / `cargo test` / 无头截图均通过。
- ⚠️ **仓库目前还没有任何 commit**（`git log` 为空）。切换会话前建议先提交一次基线，避免再次丢内容。

---

## 1. 项目定位与当前阶段目标

复刻对象：[qView](https://github.com/jurplel/qView) 7.0（Qt 图片查看器）的 macOS 界面。

当前阶段（用户已明确）：

1. **先把界面完整复刻/复核好**；
2. 功能（图像核心、文件操作等）后面再做；
3. 暂时只需保留对应的方法块/Action 桩，点击时有日志即可；
4. 不要为了“让它能跑”而提前写功能实现。

因此本阶段的正确工作方式是：

- 对照 qView 7.0 检查布局、字号、间距、颜色、菜单结构、快捷键、窗口行为；
- 修 UI 问题、补齐遗漏的界面状态；
- 功能桩保持 `todo` 日志，并确保菜单/快捷键/对话框都能正确触发；
- 在 README / 本文件的“功能桩”表中记录状态。

---

## 2. 新会话必须遵守的硬约束

1. **不要再改项目名。**
   - package / bin：`picViewerApp`
   - lib crate：`picviewer`
   - 应用显示名：`picViewerApp`
   - `qView` 只作为**上游项目名/致谢对象**出现，不再作为本程序名。

2. **本阶段不要实现查看器功能。**
   - 用户要求先做界面复核；除非用户明确说“开始实现功能”，否则不要把 `todo()` 桩替换成真实逻辑。
   - 新增动作时继续沿用“界面接好 + 日志桩”的模式。

3. **UI 文案除产品名外，保持 qView 的英文原文。**
   - 不要擅自翻译成中文；qView 7.0 的原文用于逐项对照。
   - 产品名相关的位置使用 `picViewerApp` / `crate::theme::APP_NAME`。

4. **不要销毁 NSWindow（见 §8）。**
   - 当前 macOS 27 + GPUI/AppKit 组合销毁窗口会触发 KVO 崩溃。
   - 关闭窗口必须走 `src/ui/macos.rs` 的 hide/show 路径（`orderOut:` / `makeKeyAndOrderFront:`），
     不要改成 `window.remove_window()`、`drop` 或原生 `close`。

5. **Settings 的 JSON key 与 qView 保持一致。**
   - `src/settings.rs` 里大量 `#[serde(rename = "...")]` 是上游键名，不要重命名，否则旧配置不兼容。

6. **不要随意升级依赖。**
   - `gpui-kit = "0.7.3"`；截图专用的 `gpui-pre-platform = "=0.3.9"` 是精确锁定的，升级会破坏无头渲染 API。
   - 新增依赖前先问用户。

7. **保持 GPLv3 与上游致谢。**
   - 仓库是 GPL-3.0-or-later；About / `THIRD_PARTY_NOTICES.md` / README 的 qView 归属说明不要删除。

8. **每次改动后验证：**
   ```bash
   cargo build
   cargo test
   cargo check --example snapshot --features snapshot
   # 如果改了界面，重新生成截图
   cargo run --offline --example snapshot --features snapshot
   ```

---

## 3. 当前状态（2026-10-17 已验证）

| 项目 | 结果 |
| --- | --- |
| `cargo build` | ✅ 通过 |
| `cargo test` | ✅ 2 passed（`src/shortcuts.rs` 的快捷键解析/显示测试） |
| `cargo check --example snapshot --features snapshot` | ✅ 通过 |
| `cargo run --package picViewerApp --bin picViewerApp` | ✅ 成功启动，Launch Services 识别为 `picViewerApp` |
| 无头截图 | ✅ 已用改名后的代码重新生成 `docs/screenshots/*.png` |
| Git | ⚠️ **无 commit**，全部改动还在工作区/索引中 |

补充说明：

- 当前工作区里旧 `pivViewerApp.iml` 在索引中显示为“先添加后删除”，新 `picViewerApp.iml` 尚未跟踪。
  第一次提交前执行 `git add -A`，让 .iml 文件以重命名形式入库。
- 在受限沙箱中运行时，日志可能出现：
  `could not create ~/Library/Application Support/picViewerApp: Operation not permitted`。
  这是沙箱禁止写用户目录造成的，不是程序 bug；IDE 正常运行时首次会创建该目录。
- 依赖 `block v0.1.6` 会报 future-incompatibility 警告，是上游依赖问题，可忽略。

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
| `src/windows.rs` | 应用启动、全局 Action 注册、主窗口/各对话框打开与复用、窗口关闭/隐藏 | ✅ 界面壳 |
| `src/app_state.rs` | 全局 `AppState`：`Preferences`、最近文件、设置、窗口句柄、`has_image`/`fullscreen` | ✅ |
| `src/app_menu.rs` | 原生 macOS 菜单栏（picViewerApp / File / Edit / View / Go / Tools / Window / Help） | ✅ |
| `src/actions.rs` | 全部 Action 定义 + 根据快捷键表动态注册 key bindings | ✅ Action 桩 |
| `src/shortcuts.rs` | qView 的 36 条可配置快捷键、macOS 符号格式化、冲突检测 | ✅（含 2 个单测） |
| `src/settings.rs` | 全部设置项、默认值、JSON 持久化、最近文件、配置路径 | ✅ 状态层 |
| `src/theme.rs` | `APP_NAME`/`APP_VERSION`、深/浅色调色板、尺寸、Material 图标码位 | ✅ |
| `src/main_window.rs` | 查看器主窗口、标题模式、全屏详情栏、右键菜单、图片预览、Action 桩 | ✅ 界面壳 |
| `src/ui/macos.rs` | macOS：隐藏代替销毁、显示、深色外观、对话框配置 | ✅ |
| `src/ui/menu.rs` | 自绘右键菜单/下拉菜单、子菜单、边缘翻转、悬停/选中 | ✅ |
| `src/ui/widgets.rs` | 复选框、单选框、下拉框、数字框、按钮、文本框等表单控件 | ✅ |
| `src/dialogs/options.rs` | Settings 四分类 + 快捷键表 + 覆盖弹层（最大的界面文件） | ✅ |
| `src/dialogs/welcome.rs` | Welcome 窗口 | ✅ |
| `src/dialogs/about.rs` | About 窗口（标题字号已适配长产品名） | ✅ |
| `src/dialogs/info.rs` | File Info（实际读取尺寸/大小/MIME） | ✅ |
| `src/dialogs/prompt.rs` | Rename… / Open URL… 输入框 | ✅ UI，操作为桩 |
| `src/dialogs/message.rs` | 删除确认框 | ✅ UI，文件操作待实现 |
| `src/dialogs/open_with.rs` | Open With 选择窗口 | ✅ UI，启动应用为桩 |
| `src/snapshot.rs` | 无头 GPUI 渲染辅助（仅 `snapshot` feature） | ✅ |
| `examples/snapshot.rs` | 渲染全部界面到 `docs/screenshots/` | ✅ |
| `docs/demo.jpg` | 程序生成的示例图片 | ✅ |
| `docs/screenshots/` | 视觉基准截图（已按新名字重新生成） | ✅ |

字体资源：`assets/fonts/`（Lato Regular/Light、Material Icons Outlined），来自 qView 资源，
许可见 `THIRD_PARTY_NOTICES.md`。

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

## 7. 功能桩清单（后面实现，现在别填）

核心原则：**界面/菜单/快捷键/对话框都已接好，桩只负责 `eprintln!` 日志**。

| 功能 | 当前实现 | 以后实现位置 |
| --- | --- | --- |
| 打开文件对话框 / Open | `register_global_actions` 里打印日志 | `src/windows.rs`（Open action） |
| Open Recent | 右键/菜单条目可生成，Recent1–10 是桩 | `MainWindow::attach_action_stubs` + 最近文件模型 |
| 缩放（放大/缩小/重置/原始尺寸/适应窗口） | 日志桩 | `MainWindow::attach_action_stubs` + viewport 状态 |
| 平移 | 未实现（Welcome 文案提到拖拽，但目前没有） | `MainWindow` viewport |
| 旋转 / 镜像 / 翻转 | 日志桩 | 同上 |
| 文件夹导航（首/前/后/末/随机） | 日志桩 | 新建目录/排序模型 + `MainWindow` |
| 幻灯片 / GIF 暂停、逐帧、速度 | 日志桩 | `MainWindow` + 动画控制 |
| 复制 / 粘贴 / 重新加载 / Show in Finder | 日志桩 | `MainWindow::attach_action_stubs` |
| 删除到废纸篓 / 永久删除 / 撤销 | 确认框已就绪，确认后只打印日志 | `src/windows.rs` + `src/dialogs/message.rs` |
| 重命名文件 | Rename 对话框已就绪，确认后只打印日志 | `src/dialogs/prompt.rs` |
| Open URL 下载 | 输入框已就绪，确认后只打印日志 | `src/dialogs/prompt.rs` |
| Open With 启动应用 | 选择窗口已就绪，选择后只打印日志 | `src/dialogs/open_with.rs` |
| 更新检查 / 官网链接 | 日志桩 | `src/dialogs/about.rs` |
| 隐藏标题栏 / Dock 最近文件 / 窗口几何持久化 | 设置项已保存，未系统级生效 | 平台集成层 |
| i18n | 设置项与语言列表已存在，界面仍为英文 | 全局文案层 |

补充：

- “可工作的” Action：Quit、NewWindow、CloseWindow/CloseAll（隐藏）、Settings、About、Welcome、
  ClearRecents、Hide/Hide Others/Show All、Minimize/Zoom/BringAllToFront、ToggleFullScreen、
  ShowFileInfo、以及打开 Rename/Open URL/Open With/删除确认这些对话框。
- “未工作的” Action 就是上表：它们**故意**只打印日志。
- Welcome 里的 “Drag the image / Scroll to zoom / arrow keys switch files” 是照搬 qView 的文案；
  这些功能在当前 UI 阶段尚未实现，**不要误以为已经可用**。

常用桩位置：

- `src/main_window.rs::MainWindow::todo()`
- `src/main_window.rs::MainWindow::attach_action_stubs()`（ReloadFile、Copy/Paste、缩放、旋转、导航、幻灯片等）
- `src/windows.rs::register_global_actions()`（Open、Quit、窗口/菜单动作）
- `src/dialogs/{prompt,message,open_with,about}.rs`（确认后的实际逻辑）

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
- 设置应用是分级的：背景色、标题栏模式、强制深色会立即影响主窗口；
  其他查看器设置目前只保存状态。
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

1. **仓库无 commit**：切会话前建议提交基线；否则 `git clean` 会丢全部内容。
2. `docs/screenshots/` 已按新名字重新生成；如果改了 UI 请重跑截图并检查。
3. 多窗口时菜单的 `has_image` 是全局状态（单窗口与 qView 默认场景一致）。
4. AppKit Window 菜单仍可能列出隐藏的对话框（`setExcludedFromWindowsMenu:` 未完全生效）。
5. `--settings` / `--welcome` / `--about` 是开发开关，不是产品功能。
6. 只有在受限沙箱里才会出现 `~/Library` 写入告警；正常 IDE/终端运行不会。
7. Rust edition 2024；`gpui-kit` 0.7.3；`gpui-pre-platform` 精确 0.3.9，别随意升级。
8. 没有 UI 自动化测试；界面回归主要依赖 snapshot 截图 + 手工检查。

---

## 9. 下一阶段建议

### 第一阶段：界面复核（当前任务）

按这个顺序检查，发现问题只改 UI，不实现功能：

- [ ] 空窗口、带图片窗口、四种标题栏模式。
- [ ] 原生菜单：所有菜单项、快捷键显示、禁用状态、全屏状态。
- [ ] 右键菜单：三条打开路径、子菜单、悬停、键盘、窗口右/下边缘翻转。
- [ ] Settings 四个分类逐项对照；Apply / Cancel / Restore Defaults / OK。
- [ ] Shortcuts 表格：双击编辑、键位捕获、冲突、恢复默认、重启后持久化。
- [ ] 颜色选择弹层、语言重启提示。
- [ ] Welcome（首次启动仅一次）、About、File Info、Rename、Open URL、删除确认、Open With。
- [ ] 系统浅色/深色外观、强制深色、全屏详情栏。
- [ ] 小窗口（最小 160×120）、长文件名、超长标题模式 3。
- [ ] 关闭/重新打开窗口、⌘Q、Quit on last window closed、对话框复用。
- [ ] 修改后重新生成 `docs/screenshots/`，与 qView 7.0 截图逐项比对。

复核时的注意点：

- 不要因为“点了没反应”就去补功能——先确认这是桩（日志）还是 UI 绑定漏了。
- 产品名字更长，About 标题已经缩到 48px；如果未来改名要重新评估字号/换行。
- 当前 Welcome 的提示文案超前于实现，属于已知 UI-only 阶段差异，可先保留以便对照上游。

### 第二阶段：查看器核心（等用户明确发话）

建议拆成独立小步，每步都能编译/截图/手工验证：

1. 图像解码与 viewport 模型（缩放/平移/原始尺寸/适应窗口/crop mode）；
2. 文件夹模型 + 排序 + 首/前/后/末/随机导航；
3. 文件操作（trash/delete/undo/rename、Show in Finder、Open 对话框、拖拽打开）；
4. 幻灯片 + GIF/WebP 动画控制（暂停/逐帧/速度）；
5. Open URL 下载、Open With 启动、更新检查；
6. i18n、隐藏标题栏、Dock 最近文件、窗口几何持久化；
7. 打包/签名（如果需要 .app）。

实现功能时替换桩，但保持菜单/快捷键/对话框接口不变；为纯逻辑补单元测试。

---

## 10. 给下一个 AI 会话的启动提示（可直接复制）

```text
项目：/Users/hui/code/picViewerApp
技术栈：Rust 2024 + GPUI（gpui-kit 0.7.3），macOS。

请先完整阅读：
1) HANDOFF.md
2) README.md
3) src/windows.rs、src/main_window.rs、src/actions.rs

当前阶段只做 UI 复核，不要实现图片功能：
- 所有功能动作都是故意留的桩（日志），只有界面/菜单/快捷键/对话框接好；
- 关闭窗口必须走 src/ui/macos.rs 的隐藏逻辑，不能销毁 NSWindow；
- 应用名固定为 picViewerApp，lib crate 为 picviewer，不要再改名；
- 除产品名外，UI 文案保持 qView 英文原文。

先运行基线：
cargo build
cargo test
cargo run --offline -- docs/demo.jpg
cargo run --offline --example snapshot --features snapshot

然后对照 qView 7.0 做界面复核，列出差异并逐项修正；每次改完重新生成截图。
除非我明确说“开始实现功能”，否则不要填任何功能桩。
```

---

## 11. 交接变更记录

- **2026-10-17（当前会话）**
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

## 12. 文档索引

- [README.md](README.md)：项目说明、截图、运行方式、工程结构、设计说明。
- [HANDOFF.md](HANDOFF.md)：本文件，跨会话交接。
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)：字体与上游 qView 的第三方声明。
- [LICENSE](LICENSE)：GPL-3.0-or-later。
- `docs/screenshots/`：当前界面的视觉基准。
