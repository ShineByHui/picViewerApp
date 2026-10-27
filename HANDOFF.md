# picViewerApp 项目交接（HANDOFF）

> 最后更新：2026-10-23
> 本文件用于跨会话/跨 AI 交接。项目早期因为改名（`qView` / `pivViewerApp` → `picViewerApp`）丢过上下文，
> 因此以仓库代码 + [README.md](README.md) + 本文件为准。
>
> 新会话请先读：**本文件 → [README.md](README.md) → `src/main_window/mod.rs` / `src/image_document/mod.rs` / `src/viewport.rs` / `src/folder.rs` / `src/windows.rs`**。
>
> CI：`.github/workflows/ci.yml`（三平台 build/test/clippy/fmt）+
> `check-cross.yml`（平台层交叉验证）。本地交叉编译 GPUI 需要 `llvm-rc`（Windows）
> 和交叉 C 工具链（Linux），所以完整构建只在 CI 的对应 runner 上跑。

---

## 0. 30 秒摘要

- 这是一个用 **Rust + GPUI（gpui-kit 0.8.0）** 复刻 **qView**（对照上游 `main` 分支，7.1 之后）
  界面与交互结构的项目。
- **界面 shell 已完整**；**查看器核心 P0 已实现**：真实解码（含 EXIF 方向/SVG/动画）、缩放/平移/视口、文件夹扫描排序与前后导航、后台解码 + 相邻预加载缓存。
- 已完成：打开/拖拽/复制粘贴、旋转/镜像/翻转、动画控制、幻灯片、Open URL、Open With、可配置更新检查、简体中文全界面、系统集成。
- **近期补齐的三块大件**：
  1. **ICC 色彩管理**（`qcms`）+ **缩放重采样**（`src/resample.rs`，静态图和动画帧都生效）；
  2. **Windows/Linux 回收站**（`trash` crate）+ 三平台 CI；
  3. **三平台打包脚本**，`scripts/bundle.sh` 一条命令出产物，**不需要证书**。
- 程序名、Cargo package、二进制、配置目录都已统一为 **`picViewerApp`**。
- **两台开发机**（两边都可能需要重新拉源码）：
  - Windows（当前）：工作区 `D:\data\code\picViewerApp`，qView 源码 `D:\data\open-source\qView`
  - macOS：工作区 `/Users/hui/code/picViewerApp`，qView 源码 `/Users/hui/code/qView`
  - 哪台机器上没有 qView 源码，就按 §1.1 的 `git clone` 命令克隆到对应路径。
- **当前开发机是 Windows**：`cargo build` / `cargo run` / `cargo test` / 三平台打包脚本中的 Windows 分支可用；
  **无头截图不可用**（`gpui-pre-platform` 不给 Windows 提供 headless renderer），截图与 AppKit 行为需在 macOS 上验证。
- 入口：`src/main.rs` → `picviewer::windows::run()` → 初始化 GPUI、状态、菜单、快捷键，打开主窗口。
- 当前可直接运行：`cargo build` ✅、`cargo test` ⚠️（数字见 §3，来自 macOS 复核；Windows 上 `tests/menu_bar.rs` 反而通过）、
  无头截图 ✅ 仅 macOS/Linux（输出到 `target/screenshots/`，不入库）、打包 ✅。
- Git：远端 `origin` = Gitee（`https://gitee.com/1099764422/picViewerApp.git`），`main` 与 `origin/main` 同步（2026-10-27）。

---

## 1. 项目定位与当前阶段目标

复刻对象：[qView](https://github.com/jurplel/qView)（Qt 图片查看器，上游 `main` 分支）的界面与交互。

阶段历史与当前目标：

1. 任务最初要求**先把界面完整复刻/复核好**；
2. 随后用户明确要求实现 P0 的 1/2/3：**图像加载核心、视口（缩放/平移）、文件夹导航**；
3. P0 已完成（2026-10-18），接下来仍建议继续做界面真机复核，然后进入 P1；
4. 用户已明确要求继续实现 P1 的推荐项 1–4：多窗口路由、拖拽/剪贴板、旋转/动画/幻灯片、Open URL/Open With/更新/i18n；这些已落地，剩余项见 §7.2。

当前阶段的工作方式：

- P0 代码变更需保持菜单/Action/快捷键/对话框接口不变；
- 仍要对照上游 `main` 检查布局、字号、间距、颜色、菜单结构、窗口行为；
- 新功能保持菜单/快捷键/对话框接口一致，并补测试；
- 在 README / 本文件的“仍待实现”表中记录状态。

---

## 1.1 本地参考项目：qView 源码（必读）

本机/两台开发机上都可能放着一份上游 **qView 的 Qt/C++ 源码**（macOS 与 Windows 各一份克隆），
这是核对界面/行为的第一手资料，**优先于凭记忆、在线搜索或猜测**。

| 环境 | 本项目工作区 | qView 参考源码 |
| --- | --- | --- |
| macOS | `/Users/hui/code/picViewerApp` | `/Users/hui/code/qView` |
| Windows（当前） | `D:\data\code\picViewerApp` | `D:\data\open-source\qView` |

没有源码时，先克隆到上表对应路径；**本项目对照上游 `main` 分支**（不再固定某个旧提交）：

```bash
# macOS
git clone https://github.com/jurplel/qView.git /Users/hui/code/qView
git -C /Users/hui/code/qView checkout main

# Windows（PowerShell）
git clone https://github.com/jurplel/qView.git D:\data\open-source\qView
git -C D:\data\open-source\qView checkout main
```

- 版本：上游最新发布为 **7.1**（tag `7.1` @ `0ec246b`，2025-07-26）；本项目跟的是 `main`，
  比 7.1 领先约 109 个提交。**不要用 `CMakeLists.txt` 判断版本**——迁移到 CMake 后
  `project(qView VERSION 7.0)` 一直没跟着发布版本走。
- Git：branch `main`，本地克隆记录 HEAD `c5eca1c`（2026-04-04，「Fix build」），
  `git describe` = `nightly-106-gc5eca1c`；remote `https://github.com/jurplel/qView.git`；
  **不要提交进上游**。
- 更新基线：联网后 `git -C <路径> fetch origin && git -C <路径> checkout main`，
  再用 `git -C <路径> log -1 --format="%h %ad %s" --date=short` 记下新 HEAD，
  同步更新本节、README 的参考源码行和 `AGENTS.md` §9。
  （当前开发机访问 GitHub 走代理会 502，`git fetch` 暂时不可用，本地克隆停在 2026-04-04。）
- 规模参考：相对 tag `7.0`，`main` 领先 122 个提交、75 个文件、+6865/−4752；
  相对 tag `7.1` 为 109 个提交、+6230/−4197。
- 设置项：`src/settingsmanager.cpp` 的 35 个 JSON key 与本项目 `src/settings.rs` **完全一致**
  （2026-10-27 核对，无新增、无缺失），差异集中在行为与 UI 细节。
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
# 查某个行为/设置项（macOS / zsh）
rg "ScalingTwoEnabled|PastActualSizeEnabled|ScrollZoom" /Users/hui/code/qView/src -g '*.cpp'
rg "TODO|zoom|fitInView" /Users/hui/code/qView/src/qvgraphicsview.cpp

# 确认本地参考版本
git -C /Users/hui/code/qView show -s --format="%h %ad %s" --date=short HEAD
```

Windows 会话把路径换成本地表里的 `D:\data\open-source\qView`；搜索用
`Select-String -Path D:\data\open-source\qView\src\*.cpp -Pattern "..."`，版本检查同样是 `git -C ... show`。

上游构建需要 Qt；**不需要**为了对照去构建它，读源码 + 看 UI 文件通常就够了。
如果确实要跑 qView 对照手感，再按 `/Users/hui/code/qView/README.md` 或 `build.sh` 安装 Qt6 后构建。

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
- 标题栏隐藏、标题栏 proxy icon（`set_represented_file`）、Dock 最近文件

回收站/撤销的具体后端：

- macOS：`NSFileManager` moveItemToTrash，撤销走文件 rename
- Windows：`trash` crate → Shell `IFileOperation`，撤销走 `os_limited::list` + `restore_all`
- Linux：`trash` crate → freedesktop 规范（含跨挂载点回收站），撤销同上

仍然保留的平台差异：

- 原生菜单结构、Settings 中部分平台专属选项仍按平台显示（这是 UI 差异，不是散落逻辑）
- `src/ui/window.rs` 的 macOS 窗口隐藏/显示是平台 facade，非 macOS 使用 fallback
- Windows/Linux 后端只在隔离 harness 里做过交叉编译验证（`x86_64-pc-windows-msvc`、
  `x86_64-unknown-linux-gnu` 均通过），**还没有在真机上运行过**；本地整包交叉编译受
  `llvm-rc`（Windows）和交叉 C 工具链（Linux）限制，只有 CI runner 能跑完整构建

## 2. 新会话必须遵守的硬约束

1. **不要再改项目名。**
   - package / bin：`picViewerApp`
   - lib crate：`picviewer`
   - 应用显示名：`picViewerApp`
   - `qView` 只作为**上游项目名/致谢对象**出现，不再作为本程序名。

2. **不要回退已完成功能。**
   - 解码、视口、文件夹导航、文件操作、变换、动画/幻灯片、Open URL/With、菜单 i18n 均已实现；见 §7。
   - 新动作继续沿用“菜单/快捷键/对话框接口一致 + 测试 + 文档”的模式。

3. **英文仍作为 i18n 源字符串。**
   - UI 代码写英文源字符串；菜单/右键菜单通过 `crate::i18n::t` 查询 qView 翻译表。
   - 尚未覆盖的窗口继续使用英文，后续逐项接入 `t()`。
   - 产品名相关的位置使用 `picViewerApp` / `crate::theme::APP_NAME`。

4. **不要销毁 NSWindow（见 §8）。**
   - 当前 macOS 27 + GPUI/AppKit 组合销毁窗口会触发 KVO 崩溃。
   - 关闭窗口必须走 `src/ui/window.rs` 的 hide/show 路径（`orderOut:` / `makeKeyAndOrderFront:`），
     不要改成 `window.remove_window()`、`drop` 或原生 `close`。

5. **Settings 的 JSON key 与 qView 保持一致。**
   - `src/settings.rs` 里大量 `#[serde(rename = "...")]` 是上游键名，不要重命名，否则旧配置不兼容。

6. **不要随意升级依赖。**
   - `gpui-kit = "0.8.0"`（底层 `gpui-pre` 仍是 `=0.3.9`，0.8.0 自身就精确锁定它）；
     截图专用的 `gpui-pre-platform = "=0.3.9"` 同样是精确锁定，升级会破坏无头渲染 API。
   - 新增依赖前先问用户。

7. **保持 GPLv3 与上游致谢。**
   - 仓库是 GPL-3.0-or-later；About / `THIRD_PARTY_NOTICES.md` / README 的 qView 归属说明不要删除。

8. **不确定的行为先查本地 qView 源码（§1.1），不要凭记忆猜。**
   - 尤其是设置默认值、排序规则、缩放/滚动/裁剪语义、菜单文案。
   - 不要修改或提交 qView 源码仓库（macOS `/Users/hui/code/qView`；Windows `D:\data\open-source\qView`）。

9. **平台相关代码必须走 `src/platform/`。**
   - 不要在 UI/viewer 代码里散落 `cfg(target_os)` 的 Trash/恢复/文件管理器/隐藏文件/排序逻辑。
   - 新增系统能力时扩展 `Platform` trait，并为 macOS/Windows/Linux 各写实现（可以先后端实现，但接口要统一）。

10. **每次改动后验证：**
   ```bash
   cargo build
   cargo test   # macOS 上 tests/menu_bar.rs 会失败（平台不适用，见 §8.5）
   cargo check --example snapshot --features snapshot
   # 如果改了界面，本地重跑截图并肉眼检查（输出到 target/screenshots，不入库）
   cargo run --offline --example snapshot --features snapshot
   ```

---

## 3. 当前状态（2026-10-23 在 macOS 上验证）

> 下表是 macOS 上的结果。Windows 上的差异：`tests/menu_bar.rs` 通过（本栏菜单栏只在非 macOS 绘制）、
> `tests/dialogs.rs` 有 1 例、无头截图不可用。

| 项目 | 结果 |
| --- | --- |
| `cargo build` | ✅ 通过 |
| `cargo test` | ⚠️ lib 83 passed + 4 ignored；集成测试 `ui` 2、`viewer_flow` 1 通过，`dialogs` 在 macOS 上 0 例；`menu_bar` 1 例失败（macOS 不绘制窗口内菜单栏，见 §8.5） |
| `cargo test --lib --no-default-features` | ✅ 83 passed + 4 ignored（验证 `image::imageops::resize` 保底后端） |
| `cargo clippy --all-targets` | ✅ 无代码警告（只有上游 `block` crate 的 future-incompat 提示） |
| `./scripts/bundle.sh` | ✅ 产出 `.app` + `picViewerApp-<版本>-macos.zip`，解压后可正常启动 |
| `cargo check --example snapshot --features snapshot` | ✅ 通过 |
| `cargo run --package picViewerApp --bin picViewerApp -- docs/demo.jpg` | ✅ 成功启动，无 panic |
| 无头截图 | ✅ 16 张输出到 `target/screenshots/`（已 gitignore，不入库） |
| Git | ✅ `main` 与 Gitee `origin/main` 同步（2026-10-23） |

补充说明：

- 纯逻辑（视口数学、文件夹排序、重采样目标尺寸、ICC 模式映射）有单测；
  GPUI 交互仍需真机手工验证（滚轮缩放、拖拽平移、方向键导航）。
- CI workflow 已提交但**还没在真实 runner 上跑过**，首次执行可能要补依赖。
- 在受限沙箱中运行时，日志可能出现：
  `could not create ~/Library/Application Support/picViewerApp: Operation not permitted`。
  这是沙箱禁止写用户目录造成的，不是程序 bug；IDE 正常运行时首次会创建该目录。
- 依赖 `block v0.1.6` 会报 future-incompatibility 警告，是上游依赖问题，可忽略。
- 现在新增了 `usvg` 直接依赖（与 GPUI 已使用的 0.46 版本一致），用于读取 SVG 尺寸。

---

## 4. 快速开始

### 运行

```bash
# macOS（当前）
cd /Users/hui/code/picViewerApp
# Windows（早期会话）：cd D:\data\code\picViewerApp

# 空查看器
cargo run --offline

# 启动时显示一张图片（或直接运行后用 Open 对话框）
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

输出到 `target/screenshots/`（已 gitignore，仅供本地肉眼检查，不纳入仓库）；
`snapshot` feature 不进入正式二进制。

### 打包

```bash
./scripts/bundle.sh                 # 按当前系统自动分派，release
PROFILE=debug ./scripts/bundle.sh   # debug 产物
SIGN=0 ./scripts/bundle.sh          # macOS 连 ad-hoc 签名都跳过
```

| 平台 | 脚本 | 产物 |
| --- | --- | --- |
| macOS | `bundle-macos.sh` | `dist/picViewerApp.app` + `picViewerApp-<版本>-macos.zip` |
| Linux | `bundle-linux.sh` | `dist/picViewerApp-<版本>-linux-<arch>/` + `.tar.gz` |
| Windows | `bundle-windows.ps1` | `dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe` + `.zip` |

**都不需要证书。** `dist/` 已在 `.gitignore` 中。
`CODESIGN_IDENTITY` / `NOTARIZE=1` 只在将来要公开发布时才需要。

### 交叉编译验证

本机（macOS）无法整包交叉编译 GPUI：Windows 需要 `llvm-rc`，Linux 需要交叉 C 工具链。
目前的做法是把 `src/platform/{windows,linux}.rs` 放进隔离 harness，
用 `--target x86_64-pc-windows-msvc` / `x86_64-unknown-linux-gnu` 单独验证编译。
完整三平台构建交给 CI。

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
| `src/app_menu.rs` | 原生 macOS 菜单栏 + Dock 菜单 + Window 菜单窗口列表 | ✅ |
| `src/actions.rs` | 全部 Action 定义 + 根据快捷键表动态注册 key bindings | ✅ Action 定义 |
| `src/shortcuts.rs` | qView 的 36 条可配置快捷键、平台化默认键位/显示格式、冲突检测 | ✅（含 2 个单测） |
| `src/settings.rs` | 全部设置项、默认值、JSON 持久化、最近文件、配置路径 | ✅ 状态层（含测试） |
| `src/logging.rs` | 分级日志，`PICVIEWER_LOG` 控制阈值 | ✅（含测试） |
| `src/theme.rs` | `APP_NAME`/`APP_VERSION`、深/浅色调色板、尺寸、Material 图标码位 | ✅ |
| `src/main_window/` | 查看器主窗口：`mod.rs` 状态/加载/视口/全屏，`animation.rs` 播放，`context_menu.rs` 右键菜单 | ✅ P0 |
| `src/image_document/` | 图像解码与元数据：`mod.rs` 加载/静态解码，`apng.rs` 逐帧合成，`color.rs` ICC | ✅ P0（含单测） |
| `src/animation.rs` | 大动画按需解码：`FrameStore`、6 帧窗口、解码工作线程、朝向组合 | ✅（含单测） |
| `src/resample.rs` | 缩放重采样：目标尺寸计算 + `fast_image_resize`/`image` 双后端 | ✅（含 5 个单测） |
| `src/i18n.rs` | 翻译表加载（`assets/i18n/*.json`）、`t`/`tf`、系统语言探测 | ✅（含 2 个单测） |
| `src/viewport.rs` | 适应/原始尺寸/缩放/平移/裁剪的纯数学逻辑 | ✅ P0（含单测） |
| `src/folder.rs` | 目录扫描、6 种排序、隐藏文件过滤、首/前/后/末/随机导航 | ✅ P0（含单测） |
| `src/ui/window.rs` | 跨平台窗口 facade；macOS 下隐藏代替销毁、显示、深色外观、关闭策略 | ✅ |
| `src/ui/menu.rs` | 自绘右键菜单/下拉菜单、子菜单、边缘翻转、悬停/选中 | ✅ |
| `src/ui/widgets.rs` | 复选框、单选框、下拉框、数字框、按钮、文本框等表单控件 | ✅ |
| `src/platform/` | 跨平台服务：Trash/恢复/重命名/位置显示/隐藏文件/排序/配置目录/文案/标题栏/proxy icon | ✅ 三平台后端 |
| `src/dialogs/options.rs` | Settings 四标签页（顶部 tab）+ 快捷键表 + 覆盖弹层（最大的界面文件） | ✅ |
| `src/dialogs/welcome.rs` | Welcome 窗口 | ✅ |
| `src/dialogs/about.rs` | About 窗口（标题字号已适配长产品名） | ✅ |
| `src/dialogs/info.rs` | File Info（尺寸/MIME 取自已解码文档，只 stat 文件；方向校正后的尺寸） | ✅ |
| `src/dialogs/prompt.rs` | Rename… / Open URL… 输入框 | ✅ Rename / Open URL 均已接通 |
| `src/dialogs/message.rs` | 删除确认 / 错误提示（OK-only） | ✅ 已接通文件操作 |
| `src/dialogs/open_with.rs` | Open With 选择窗口 | ✅ 枚举/Other…/启动应用 |
| `src/dialogs/progress.rs` | Open URL 下载进度（百分比、取消、关闭即取消） | ✅ |
| `src/snapshot.rs` | 无头 GPUI 渲染辅助（仅 `snapshot` feature） | ✅ |
| `examples/snapshot.rs` | 渲染全部界面到 `target/screenshots/`（不提交） | ✅ |
| `docs/demo.jpg` | 程序生成的示例图片 | ✅ |

字体资源：`assets/fonts/`（Lato Regular/Light、Material Icons Outlined），来自 qView 资源，
许可见 `THIRD_PARTY_NOTICES.md`。

本地上游参考源码：`/Users/hui/code/qView`（qView `main`，只读；见 §1.1）。

---

## 6. 已完成的界面清单

### 6.1 主窗口

- 默认 640×480，最小 160×120，纯深色画布（默认 `#212121`，可在 Settings 改背景色）。
- 图片按窗口等比显示（`img()` + `ObjectFit::Contain`）；解码由 `image_document` 负责
  （PNG/JPEG/GIF/WebP/APNG/BMP/TIFF 等，GIF/WebP/APNG 动画由查看器自己的帧循环播放）。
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

### 6.4 Settings（顶部标签页）

- 顶部横向标签页（Window / Image / Miscellaneous / Shortcuts，带 Material 图标），
  选中页与下方 pane 连通；各页独立滚动位置。
- 选项与 qView `qvoptionsdialog.ui` 逐项对齐：顺序、文案、默认值、平台可见性
  （macOS 隐藏 Show menubar，只显示 Hide titlebar / Force dark mode / Quit on last window）、
  控件联动（关闭背景色时颜色按钮禁用、Scaling 控制 Scaling above window size、
  Scrolling behavior = Scroll 时禁用 Fractional zooming、Never 时禁用最小/最大尺寸）。
- 表单按 QFormLayout 的方式排布：标签列右对齐，`FieldsStayAtSizeHint` + 居中表单块；
  背景色复选框作为标签列控件，与其它标签右对齐。
- **Window**：背景色开关/颜色、标题栏模式、窗口缩放模式、最小/最大缩放百分比、
  隐藏标题栏、强制深色、关闭最后窗口退出、菜单栏、全屏详情、Ctrl 拖拽窗口等。
- **Image**：滤波、缩放、缩放因子、滚轮缩放、分数缩放、光标缩放、裁剪模式、
  超过原始尺寸、色彩空间转换等。
- **Miscellaneous**：语言、排序、预加载、最近文件、更新通知、删除确认等。
- **Shortcuts**：36 条动作快捷键表（Action / Shortcuts 两列、150pt 首列、隔行底色、
  无网格线）、双击编辑、键位捕获、冲突校验、恢复默认、持久化后即时重新注册全局键位。
- 全部表单控件已实现：复选框、单选框、下拉框、数字步进器、颜色按钮、表格、弹层。
- Apply / Cancel / Restore Defaults / OK 的状态与行为。
- 颜色选择：macOS 风格调色板弹层。
- 语言选择：完整语言列表 + “Restart Required” 提示；菜单/右键菜单按 `src/i18n.rs` 显示。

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

- `cargo run --offline --example snapshot --features snapshot` 渲染全部窗口到 `target/screenshots/`。
- 截图只用于本地检查，已 gitignore，不提交进仓库；README 不再内嵌截图。
- 截图不含原生标题栏；修改视觉后必须重跑并肉眼检查。

---

### 6.8 查看器核心（P0，已实现）

- **解码**：`image` crate 静态/多帧解码（JPEG/PNG/GIF/WebP/TIFF/BMP/ICO 等）；
  纯 Rust 解码 HEIC/HEIF、JP2、JXL、AVIF；`usvg` + GPUI `SvgRenderer` 支持 SVG；
  EXIF orientation 已在元数据与像素上应用。
- **色彩**：内嵌 ICC profile → 目标 profile（display / sRGB / P3）用 `qcms` 转换。
- **动画**：GIF / 动态 WebP / APNG 保留帧延迟，由查看器自己的帧循环驱动（便于暂停/逐帧/调速），
  当前帧也会经过缩放重采样。APNG 由内置解码器按 `fcTL` 逐帧装配 + `dispose_op`/`blend_op`
  合成到画布。GIF/WebP/APNG 解码成功后 >128 MiB 的动画走 `src/animation.rs` 的按需解码
  （窗口 + 解码线程，见 §14）；其余仍整段解码。播放时若下一帧尚未解码会短暂等待
  （最多 500ms）而不是直接跳帧，并在画布右上角显示「正在解码下一帧…」。
  2 GiB / 10000 帧上限仍然生效；暂停/速度 0 时帧任务直接取消。
- **旋转延续**：`MainWindow::rotation` 记录累计角度，`open_path`/`set_image`/预加载在
  **后台解码任务**里调用 `ImageDocument::rotated()` 套用，换图不丢朝向（qView
  `currentRotation`）；缓存条目带角度，旋转后整体失效并重新预热。镜像/翻转不延续。
- **错误**：解码/权限/格式失败显示文件名 + 具体错误，不空白。
- **后台加载**：导航时在 `background_executor` 解码，避免卡 UI；token 防止过期结果覆盖新图。
- **缓存预加载**：当前图 + 相邻图 LRU（最多 6 个），`preloadingmode` 0=关 / 1=±1 / 2=±4；
  超大图（>80MP 或 >256MB）不预加载。
- **视口**：Zoom In/Out、Reset Zoom（fit）、Original Size（100% 设备像素）、滚轮缩放/滚动、
  ⌘/Ctrl 翻转行为、光标锚点缩放、拖拽平移、双指捏合、中键重置。
- **适配模式**：Fit whole / Fit height / Fit width；窗口大小变化时保持逻辑。
- **窗口自动尺寸**：`windowresizemode` 0/1/2，使用屏幕可见区域与
  `min/maxwindowresizedpercentage` 限制；截图 harness 用 `suppress_window_resize()` 固定尺寸。
- **文件夹导航**：Name（自然排序）/Modified/Created/Size/Type/Random，升/降序，`skiphidden`，
  `loopfoldersenabled`，首/前/后/末/随机；方向键、Home/End、鼠标后退/前进键。
- **标题栏**：Practical/Verbose 模式显示真实的 `当前位置/总数`。
- **打开文件**：原生多选文件对话框；第一个文件进入当前窗口，其余文件各开新窗口。
- **删除/撤销**：Move to Trash / 永久删除 / Restore from Trash；`askdelete`（含 Do not ask again）、
  `afterdelete`（Move Back / Do Nothing / Move Forward）；撤销菜单随栈启用。
- **平台层**：Trash/恢复/显示位置/隐藏文件/本地化排序统一走 `src/platform/Platform`。

## 7. 功能状态：已实现 vs 待实现

### 7.1 已实现（P0，不要回退）

- 图像解码、EXIF 方向、SVG、GIF/WebP/APNG 动画、错误视图；
- 后台解码、相邻预加载、LRU 缓存、大图保护；
- 缩放/平移/原始尺寸/适应窗口、滚轮/拖拽/捏合/中键；
- 文件夹扫描、6 种排序、隐藏文件、循环、首/前/后/末/随机；
- 窗口按图像自动调整尺寸（含屏幕百分比限制）；
- 原生 Open 对话框（多选，GPUI `prompt_for_paths`）、拖拽打开、复制/粘贴（路径 + 位图 + URL）、
  Reload File、Show in Finder、Open Recent 的真正执行；
- 删除/撤销/重命名；旋转/镜像/翻转（旋转角度跨图延续）；动画暂停/逐帧/调速；幻灯片；Save Frame As；
- Open URL 下载、Open With 应用枚举/启动（File 菜单 + 右键菜单）、可配置更新检查；
- 菜单/右键菜单 i18n（qView 翻译表）；多窗口 active-window 路由；
- 标题栏显示 `当前位置/总数`；
- ICC 色彩管理（display / sRGB / Display P3）；
- 缩放重采样（`filteringenabled` / `scalingenabled`），静态图 + 动画帧；
- Windows/Linux 回收站与撤销；Dock 菜单、标题栏 proxy icon、Window 菜单窗口列表；
- 三平台打包脚本（无需证书）。

### 7.2 仍待实现

| 功能 | 当前实现 | 以后实现位置 |
| --- | --- | --- |
| i18n 细节 | 主要界面已中文化；MIME、技术错误等仍可能英文 | `src/i18n.rs` + 各 UI 文件 |
| 更新 feed | 手动 + 启动自动检查（4h 节流）已实现，需 `PICVIEWER_UPDATE_URL` | `src/windows.rs` |
| 系统级安装器（deb/rpm/msi） | 未做，`scripts/bundle.sh` 产出 tar.gz / zip | `scripts/` |
| 原生 Cocoa 右键菜单 | GPUI 无 API，仍是自绘菜单 | `src/ui/menu.rs` |
| CI 首跑 | workflow 已提交，尚未在真实 runner 验证 | `.github/workflows/` |

补充：

- 已完成隐藏标题栏、窗口几何持久化、Finder 打开事件、Dock 最近文件、CLI `--help/--version`。
- 已对齐 qView 的空窗口路由（Open URL / Open Recent 优先用无图窗口）、随机文件排除当前、
  删除前可写检查与失败回滚、文件对话框目录记忆、启动更新检查 4 小时节流、About 显示最新版本。
- ICC 色彩管理已接入：内嵌 profile → 目标 profile（display / sRGB / P3）用 `qcms` 转换，
  缓存 key 含色彩模式（对齐 qView 的 `getPixmapCacheKey`）。
- Windows/Linux 回收站改用 `trash` crate（Windows 走 Shell API，Linux 走 freedesktop），
  撤销通过 `trash::os_limited::list` 找到原路径后 `restore_all`。
- Dock 菜单（New Window / Open）、标题栏 proxy icon（`setRepresentedURL`）已接入。
- 文件对话框没有原生类型过滤，选择后由 `filter_selected_images` 过滤并提示跳过数量。
- 动画帧也会重采样（`ANIMATION_RESAMPLE_BUDGET` 限制 4MP，超出回退 GPU 采样）。
- Window 菜单加了动态窗口列表：GPUI 只在菜单名正好是 `Window` 时才接
  `setWindowsMenu:`，翻译后会失效，所以自己按 `main_windows` 生成
  `FocusWindow0..7` 条目。
- 打包：统一入口 `scripts/bundle.sh` 按系统分派，`bundle-macos.sh`（hardened runtime
  + ad-hoc 签名，`SIGN=0` 可跳过）、`bundle-linux.sh`（tar.gz + desktop entry +
  hicolor 图标）、`bundle-windows.ps1`（zip）。**都不需要证书**。
- 缩放画质已接入：`src/resample.rs` 按 `filteringenabled` / `scalingenabled` 选择
  Lanczos3 或 Nearest，默认走 `fast_image_resize`（SIMD），关闭 feature 时回退
  `image::imageops::resize`；50ms debounce、3× 上限、接近原尺寸时跳过，对齐 qView。
- 默认语言为 `zh_Hans`，菜单/设置/欢迎/关于/信息/对话框均已接入 `i18n::t`。
- 解码支持新增 HEIC/HEIF（含 `.heics`/`.heifs`/`.hif`）、JP2/J2K、JXL、AVIF、APNG、SVGZ。
- 多窗口操作通过 `AppState.active_main` / `main_windows` 路由；窗口关闭会清理失效 entity。
- Open With 缓存应用列表；拖拽文件夹打开首图；recents 500ms debounce；临时图片自动清理。

### 7.3 与上游 qView 源码的功能差距（2026-10-23 复核；2026-10-27 基线改为 main）

对照对象：上游 `main`（本地克隆 `D:\data\open-source\qView`，记录 HEAD `c5eca1c`，见 §1.1）。
基线在 2026-10-27 从 qView 7.0 改为 `main`，下表内容**尚未按 main 重新逐项复核**；
需要确认某条时先 `git -C <路径> fetch` 更新克隆。下面只列**仍未实现**或**行为不完全一致**的部分。

2026-10-27 的两项机器核对（可作为复核起点）：

- **设置项**：上游 `settingsmanager.cpp` 的 35 个 JSON key 与 `src/settings.rs` 完全一致，无新增、无缺失。
- **动作/快捷键**：上游 `main` 有 40 个动作，本项目快捷键表 36 条。差 `fullscreen`（我们支持全屏，但未接入
  可重绑定的快捷键表）与 4 个无默认键的菜单动作（`about` / `welcome` / `clearrecents` / `openwithother`）；
  我们多一个 `randomfile`（上游 Go 菜单没有随机）。

#### 仍未实现

| 功能 | 上游位置 | 说明 |
| --- | --- | --- |
| 原生 Cocoa 右键菜单 | `mainwindow.cpp::contextMenuEvent` | GPUI 无 context menu API，自绘（视觉接近，无系统菜单树）；菜单项已 i18n |
| 文件对话框类型过滤 | `QFileDialog::getOpenFileNames` 的 name filter | GPUI `prompt_for_paths` 无 filter 参数，只能选完再过滤 |
| 系统级安装器 | — | 只有 tar.gz / zip，没有 deb/rpm/msi |

#### 本轮已对齐（2026-10-18）

- 原生 Open 多选、拖拽打开、复制/粘贴（路径 + 位图 + URL）、旋转/镜像/翻转、
  动画暂停/逐帧/调速、幻灯片、Save Frame As、Open URL 下载、Open With 应用枚举/启动。
- 菜单/右键菜单接入 qView `.ts` 翻译表；更新检查支持 `PICVIEWER_UPDATE_URL` JSON feed。
- 多窗口 active-window 路由：`AppState.active_main` + `main_windows`，菜单/删除/重命名/设置按活动窗口。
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
- 缓存 key：路径 + 文件大小 + 目标色彩模式（文件或设置变化时丢弃旧缓存）。
- 大图保护：按 qView 的 8192 MiB allocation limit 在解码前/后检查。
- SVG：改为按 4096 px 最长边、最多 32× 上采样渲染（比原来的固定倍率清晰）。
- 菜单 enablement：新增 `has_folder` / `has_animation`，Go 菜单、动画动作、
  Next/Previous 等按 qView 的 folder/gif 状态启用。
- 最近文件：启动/打开时清理不存在文件、去重、限制 10 条；每次成功打开都会记录。
- 快照 harness 不再写入用户的 recents 配置。
- Dock 最近文件（`NSDocumentController.noteNewRecentDocumentURL`）和 Dock 右键菜单
  （`cx.set_dock_menu`：New Window / Open）已接入。

#### 仍未对齐（实现或平台限制）

| 项目 | 当前行为 | 上游行为 / 原因 |
| --- | --- | --- |
| 缩放实现层 | CPU 重采样（`fast_image_resize` / `image` 兜底） | qView 用 Qt `SmoothTransformation`；结果接近，但本项目多一次内存拷贝 |
| 动画帧缩放 | 逐帧同步重采样，单帧预算 4MP | qView 无此预算；超出预算时本项目回退 GPU 采样 |
| SVG 分辨率 | 固定 4096 px 上限 + 32× 上采样 | qView 使用最大屏幕尺寸，小 SVG 可能渲染得更大 |
| 错误提示 | 文件名 + 错误字符串 | Qt 额外显示 `Error N` 数字码；image crate 无对应码 |
| 滚轮 Auto | 按 `ScrollDelta::Pixels` / `Lines` 推断触摸板 vs 鼠标 | qView 读取设备类型；GPUI 事件没有可靠的设备类型 |
| 窗口自动尺寸 | 用屏幕可见区域 + min/max 百分比近似 | qView 还扣除窗口边框、标题栏、菜单栏遮挡 |
| 最近文件图标 | 通用图片图标 | qView 用系统文件图标（`QFileIconProvider`） |
| 预加载等待复用 | 若目标正在预加载，会再发起一次解码 | qView 会等待已有 preload 结果 |

---

## 8. 关键实现说明与坑

### 8.1 为什么关闭窗口是“隐藏”

macOS 27 上，当前 GPUI/AppKit 组合在销毁 NSWindow 时会触发：

```text
Cannot remove an observer <_NSTouchBarFinderObservation …> for the key path "nextResponder" …
```

`_NSTouchBarFinderObservation` KVO 异常会导致进程崩溃（winit 等也有同类问题）。
因此 `src/ui/window.rs`（macOS 分支）通过 `raw-window-handle` + `objc2` 直接调用 AppKit：

- 关闭 = `orderOut:`，保留 NSWindow；
- 再打开 = `makeKeyAndOrderFront:` 并激活到前台；
- 对话框设置 `setExcludedFromWindowsMenu:`；
- 主窗口按设置强制深色外观。

**不要**把它“优化”成真正的窗口销毁。等 GPUI/macOS 修复后再考虑。

### 8.2 状态与设置

- 全局 `AppState` 通过 GPUI 的 global 机制保存：`prefs`、`active_main`、`main_windows`、
  `window_titles`（Window 菜单用）、各对话框窗口/视图句柄、`has_image`、`fullscreen`、
  `any_slideshow`、`latest_update_version`。
- Settings 持久化为 JSON；`AppState::save()` 在修改后调用。
- 设置应用是分级的：背景色、标题栏、强制深色、滚动/缩放/裁剪、预加载、排序、
  窗口尺寸模式会立即或在下次加载时生效；隐藏标题栏、Dock 最近文件、窗口几何已接入；
  `filtering`/`scaling` 已实现（CPU 重采样），仍受 GPUI 无 GPU 采样器控制的限制。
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

1. 切会话前先提交，基线以 `git log -1` 为准，避免丢改动。
2. 截图不再入库：需要时本地跑 `snapshot` 生成到 `target/screenshots/`；改 UI 后请重跑并检查。
3. 多窗口菜单已按 active-window 同步；`any_slideshow` 仍是应用级标志。
4. Window 菜单的窗口列表是本项目自己生成的（AppKit 的 `setWindowsMenu:` 在菜单被翻译后不会生效）；
   对话框仍设置了 `setExcludedFromWindowsMenu:` 作为双保险。
5. `--settings` / `--welcome` / `--about` 是开发开关，不是产品功能。
6. 只有在受限沙箱里才会出现 `~/Library` 写入告警；正常 IDE/终端运行不会。
7. Rust edition 2024；`gpui-kit` 0.8.0；`gpui-pre-platform` 精确 0.3.9，别随意升级。
8. UI 自动化只有 `tests/ui.rs`（真实 MainWindow 异步加载/切图）和 `tests/menu_bar.rs`。
   后者在 macOS 上必然失败：macOS 走原生菜单栏，`main_window/menu_bar.rs::visible()` 明确
   不绘制窗口内菜单栏，测试却断言有 6 个标签。修法：给该测试加 `cfg(not(target_os = "macos"))`
   或按平台分支断言；视口/文件夹等纯逻辑另有单测。
9. 解码在后台线程；切换图片很快时旧结果靠 `load_token` 丢弃，别把 token 检查去掉。
10. `RenderImage` 是整图 BGRA；GIF/WebP/APNG 超过 128 MiB 都走 §14 的窗口化按需解码；
    缓存上限 6 张，预加载已对 >80MP / >256MB 做跳过。改缓存策略时注意内存。
11. SVG 按最长边 4096px、最多 32× 上采样栅格化，极限放大仍可能变糊；
    HEIC/JP2/JXL/AVIF/APNG/SVGZ、ICC、缩放重采样均已支持。
    `RenderImage` 始终是 BGRA，重采样在 BGRA 上做（四通道等价，不必转回 RGBA）。
12. 自动窗口尺寸依赖 `window.display(cx)`；headless 截图必须调用 `suppress_window_resize()`，
    否则快照窗口会被改成图像尺寸。

---

## 9. 下一步建议

按性价比排序（功能面已经基本追平 qView，剩下的多是工程债）：

1. **CI 首跑**：`.github/workflows/` 已提交但没跑过。先在真实 runner 上跑一轮，
   大概率要补 Linux 依赖或 Windows 的 `llvm-rc`；注意 macOS 上 `tests/menu_bar.rs`
   会先失败（见 §8.5 第 8 条），需要加平台 cfg。
2. **最近文件图标**：Open With 子菜单已用应用自身图标；Open Recent 仍是通用图片图标
   （qView 用系统文件图标）。
3. **性能债**：静态大图已用 mmap；大动画打开只解析元数据 + 前 6 帧。剩余：
   动画重采样在 UI 线程、缓存没有全局总量上限。
4. **系统级安装器**：deb/rpm/msi（tar.gz / zip 已有）。
5. **Windows/Linux 实机**：回收站、窗口内菜单栏、Settings 的平台可见项需要真跑一遍。

> 已完成的旧条目：Open With 图标、File Info 日期本地化、qView 配置迁移器
> （`src/migration.rs`，macOS 首次启动导入 options/shortcuts/recents），不要再重复实现。

## 10. 给下一个 AI 会话的启动提示（可直接复制）

```text
项目（看当前机器，两处都可能需要重新拉 qView 源码）：
- macOS：  /Users/hui/code/picViewerApp
- Windows：D:\data\code\picViewerApp
技术栈：Rust 2024 + GPUI（gpui-kit 0.8.0）；当前开发机 Windows（macOS 为参考平台，截图/AppKit 行为需在 macOS 上验证）
参考基线：上游 qView main（本地记录 c5eca1c，2026-04-04），最新发布为 7.1。

请先完整阅读：
1) HANDOFF.md
2) README.md
3) src/main_window/mod.rs、src/image_document/mod.rs、src/viewport.rs、src/folder.rs

本地上游参考源码（缺失时按 §1.1 克隆 main）：
- macOS：  /Users/hui/code/qView
- Windows：D:\data\open-source\qView
（qView main，Qt/C++，只读）
遇到行为/文案/设置语义不确定时，先查它，不要凭记忆猜；不要修改该仓库。

当前状态：界面 shell、查看器核心、文件操作、变换/动画/幻灯片、Open URL/With、
简体中文全界面、系统集成、HEIC/JP2/JXL/AVIF、ICC 色彩管理、缩放重采样、
Windows/Linux 回收站、三平台打包均已实现；Settings 已改为顶部标签页并与 qView 选项对齐；
剩余项见 §7.2 / §9。

请遵守：
- 先跑通基线（§3 / §4），再按 §9 的顺序挑活；
- 新功能先对照 §7.2 / §7.3 / §9，避免重复实现；
- 平台相关能力必须走 src/platform 的 Platform trait，不要散落 cfg(target_os)；
- 关闭窗口必须走 src/ui/window.rs 的隐藏逻辑，不能销毁 NSWindow；
- 应用名固定为 picViewerApp，lib crate 为 picviewer，不要再改名；
- 英文源字符串 + `crate::i18n::t`；新增 UI 文案必须接入翻译；
- 新增解码格式/依赖前先说明。

先运行基线：
cargo build
cargo test          # macOS 上 menu_bar 用例会失败，见 §8.5
cargo run --offline -- docs/demo.jpg
cargo run --offline --example snapshot --features snapshot   # 输出到 target/screenshots
./scripts/bundle.sh

改完界面后重新生成截图并肉眼检查；截图不入库。如果改了功能状态，同步更新 README/HANDOFF。
```
## 11. 交接变更记录

- **2026-10-27（对照基线切到 qView `main`；打包链路整理）** — 最新
  - **参考基线**：从 qView 7.0（`464506e`）改为上游 `main` 分支。本地克隆记录 HEAD
    `c5eca1c`（2026-04-04，`nightly-106`），比最新发布 7.1（tag `0ec246b`）领先约 109 个提交；
    相对 tag `7.0` 领先 122 个提交、75 个文件、+6865/−4752。README / AGENTS.md §9 同步。
  - **设置项核对**：`settingsmanager.cpp` 的 35 个 JSON key 与 `src/settings.rs` 完全一致，
    无新增、无缺失；7.0→7.1 的实际变化在行为与 UI（fractional zoom 开关、scroll zoom 强制覆盖、
    触控板手势启发式、native gesture fallback），§7.3 仍需按 `main` 逐项复核。
  - **版本号单一来源**：`APP_VERSION` 改为 `env!("CARGO_PKG_VERSION")`，`--version` / About /
    `config_version` / 打包目录名统一跟 `Cargo.toml`；三个打包脚本改为读 `Cargo.toml`。
  - **Windows 图标与版本文件名**：新增 `assets/icon.svg` + `scripts/make-icon.ps1` 生成 9 尺寸
    `assets/icon.ico`，`build.rs` 用 `rc.exe` 把 `assets/app.rc` 编进 exe；分发目录里的 exe 带版本号
    （`picViewerApp-<版本>.exe`）。
  - **构建提速**：`[profile.dev] debug = 1`、`[profile.dev.package."*"] debug = false`。
  - **release 无控制台**：`windows_subsystem = "windows"`（仅 release-Windows），`--help`/`--version`
    在无控制台时改用对话框展示。
  - **幻灯片节奏**：间隔从上一次切图起算，解码与等待并行，不再每张多等一个解码时间；
    解码超出间隔时至少展示 250 ms。
- **2026-10-23（Settings 顶部标签页 / 截图不再入库 / 测试稳定性）**
  - Settings 从左侧竖排分类改为顶部横向标签页（Window / Image / Miscellaneous /
    Shortcuts），选中页与下方 pane 连通，各页独立滚动；表单按 QFormLayout 排布
    （标签列右对齐、字段保持自身宽度、表单块居中）。
  - 选项与 qView `qvoptionsdialog.ui` 复核：背景色复选框右对齐标签列、关闭时禁用颜色按钮；
    快捷键表改为 Action / Shortcuts 两列、150pt 首列、无网格线。
  - 截图不再入库：删除 `docs/screenshots/`，`examples/snapshot.rs` 输出改到
    `target/screenshots/`（gitignore），README/HANDOFF 不再内嵌截图。
  - 测试：修复图片测试临时文件并行重名导致的偶发解码失败（gif/png 互相覆盖）；
    确认 `tests/menu_bar.rs` 在 macOS 必然失败（macOS 不画窗口内菜单栏，见 §8.5）。
  - 本地上游参考源码路径回到 macOS：`/Users/hui/code/qView`（`main@464506e`，工作区干净）。

- **2026-10-22（幻灯片等待加载 / 重采样颜色修复 / 语言下拉滚动 / 参考源码路径）**
  - **重采样红蓝互换（人脸变色）**：`resample::resize_render_image` 对已经是 BGRA 的数据又
    做了一次 swap，重采样纹理替换全分辨率帧后整图红蓝对调，肤色发青。删掉多余 swap，
    补回归测试 `resampling_a_render_image_keeps_bgra_order`。
  - **幻灯片不再「没加载完就下一张」**：每个 interval 先等当前图 `loading == false`
    （上限 20s、25ms 轮询）再开始计时；文件夹末尾且未开启循环时按 qView 的
    `cancelSlideshow()` 停止而不是空转。`step_file` 改为返回「是否真的前进了」。
  - **加载期间保留上一张画面**：`prepare_open` 不再清空 `document` / 标题 / 视图，
    新增 `pending_path` 记录正在解码的文件，解码完成才替换（对齐 qView 的
    `waitingOnLoad`）；加载失败时 `adopt_pending_path()` 把标题指到失败的文件，
    `install_document` 还会重置重采样目标。
  - **Settings 语言下拉可滚动**：`ui::menu::dropdown` 支持 `max_height` +
    `overflow_y_scroll`（按窗口高度 `clamp(160, 420)`），长列表打开时自动滚到当前项。
  - **Windows 编译零警告**：qView 迁移用的 `QVIEW_SUITE` / `OPTION_KEYS` 加
    `#[cfg(target_os = "macos")]`，`Value` 与 `number()` 用 `cfg_attr` 关掉非 macOS 的
    `dead_code`；macOS 上仍保留完整检查。
  - **本地上游参考源码路径**：从 macOS 的 `/Users/hui/code/qView` 迁移到 Windows
    `D:\data\open-source\qView`（`main@c5eca1c`，可能落后上游，必要时先 `git fetch`）。

- **2026-10-18（UI 测试 / 动画元数据 / 日志 / fuzz / 快捷键迁移）**
  - **UI 交互测试**：`tests/ui.rs` 用 GPUI test harness 打开真实 `MainWindow`，
    验证异步加载与 `right` 键切换文件的完整链路（dev-dep 启用 `gpui-pre/test-support`）。
  - **大动画快速打开**：新增 GIF 块解析与 WebP `VP8X`/`ANMF` 解析，
    `load_with` 不再为大动画整段解码来收集 delays；只解码前 6 帧后转 lazy。
    容器解析失败时回退到原来的整段扫描。
  - **分级日志**：`src/logging.rs`，`PICVIEWER_LOG` 控制阈值；替换现有 `eprintln!`，
    启动/迁移/解码错误按级别输出。
  - **损坏输入测试**：APNG 截断/随机变异、GIF 元数据截断/变异各 300 轮；
    顺带修复了截断 GCE 的越界 panic。
  - **快捷键迁移**：qView 的 Qt 键序列（`Meta+Ctrl+F`、`Del`、`Ctrl+=`）转换为 GPUI 键位
    并合并进默认表；本机 qView 偏好验证导入 36 组快捷键。
  - 测试 72 → 79 lib（+2 集成 +1 UI），4 个 `#[ignore]` 实机手测。

- **2026-10-18（工程债 / 迁移 / mmap / 体验）**
  - **mmap 解码**：`load_with` 用 `memmap2` 映射文件，静态图不再把整个文件读进堆；
    lazy 动画仍会复制一份压缩字节给工作线程。
  - **解码线程空闲退出**：worker 30s 无请求自动退出（`alive` 置 false），
    下次请求再重启，避免长期占用线程。
  - **qView 迁移**：首次启动（无配置文件）通过 NSUserDefaults 读取 `com.qview.qView`
    的 `options.*` 与 `recents.recentFiles`，导入设置与最近文件；快捷键不迁移。
    映射函数有单测，另有 `#[ignore]` 实机验证。
  - **APNG 负向测试**：越界帧、截断文件、无像素数据、过短 fdAT、IDAT 分片。
  - **集成测试**：新增 `tests/viewer_flow.rs`（目录扫描/排序导航/旋转/动画/签名嗅探）。
  - **最近文件图标**：右键菜单的 Recent 子菜单显示真实文件图标（32px，带缓存）。
  - **File Info 日期**：改用 `NSDateFormatter` 按系统 locale 格式化。
  - **幻灯片状态角标**：运行中右下角显示「幻灯片播放中」。
  - **i18n**：补齐新错误与状态文案的中文翻译。
  - **CI**：新增 `cargo clippy --no-default-features -D warnings` 步骤。
  - **大文件拆分**：`image_document.rs` → `image_document/{mod,apng,color}.rs`；
    `main_window.rs` → `main_window/{mod,animation,context_menu}.rs`。行为不变，测试全绿。
  - 测试 65 → 72 passed（lib）+ 2 集成测试，4 个 `#[ignore]` 实机手测。

- **2026-10-18（符号链接 / 预加载 / 线程健康 / 缓冲提示）**
  - **符号链接语义**：`prepare_open` 与 `Folder::scan` 从 `canonicalize` 改为 `std::path::absolute`，
    不再解析链接。删除/重命名作用于链接本身（此前会误操作真实文件），
    文件夹导航停留在链接所在目录，标题栏显示链接名。新增 `#[cfg(unix)]` 单测。
  - **预加载**：跳过 >16 MiB 的 GIF/WebP/APNG——这类文件即便只解析元数据也要读整文件，
    而且大多会被 32 MiB 的解码缓存上限拒绝；实际打开时按需解码。
  - **解码线程健康**：`LazyAnimation` 增加 `alive` 标志（线程退出/panic 时置 false），
    发送失败会自动重启线程；`ensure()` 改为 200ms 分片轮询，线程死亡时立即返回而不是等满 10s。
  - **缓冲提示**：lazy 动画等下一帧时在画布右上角显示「正在解码下一帧…」，
    `current_render` 用 `frame_ready` 判断；单测覆盖就绪/未就绪。
  - 测试 64 → 65（符号链接扫描 + lazy 就绪断言）。

- **2026-10-18（APNG 按需解码 / 启动后台化 / 应用图标 / 杂项）**
  - **APNG 接入按需解码**：`parse_apng` 改为输出压缩数据 ranges，新增 `ApngFrames`
    逐帧合成器并接入 `FrameEnumerator`；APNG 帧数/延迟不再需要解完整段像素。
  - **缓冲感知播放**：动画 tick 在推进前检查下一帧是否已解码，未就绪最多等 500ms；
    `FrameWindow::nearest` 在回绕到 0 帧时优先返回上一循环的末帧。
  - **启动后台化**：`with_image` 改为调用 `open_path`，窗口先出现、图片后台解码，
    不再阻塞首帧。
  - **Open With 应用图标**：自绘右键菜单与 Open With 窗口显示应用真实图标（32px）。
    macOS 用 `NSWorkspace.iconForFile` + AppKit 转 PNG（NSImage 的 TIFF 可能是
    16-bit float，`image` 解不了）。原生 File 菜单受 GPUI `MenuItem` 限制仍只有文字。
  - **杂项**：预加载复用 header 探测（不再解析两次）；应用列表按需只取前 8；
    Window 菜单扩到 16 个；`any_slideshow` 改名为 `active_slideshow`；
    Cargo 版本对齐 7.0.0；下载临时文件权限 0600；Copy 先写路径、位图后台补上，
    启动时清理 24h 前的残留临时文件（已有）。
  - 测试 62 → 64（APNG lazy、回绕回退、应用图标手测）；共 3 个 `#[ignore]` 手测。

- **2026-10-18（大动画按需解码）**
  - 新增 `src/animation.rs`：`FrameStore`、6 帧窗口、专用解码线程、`Orientation` 组合。
    GIF/动态 WebP 解码后超过 128 MiB 时不再整段常驻，只保留压缩字节 + 窗口，
    播放时按位置顺序解码并预取；≤128 MiB 的动画保持原来的整段路径。
  - `ImageDocument` 的帧访问改为 `FrameStore`；`frame_image` 对 lazy 文档命中窗口即返回，
    未命中发预取并回退到最近帧；保存/复制用阻塞 `ensure()` 取准确帧。
  - 内部统一 BGRA 后再做 qcms 变换；旋转/镜像按 D4 组合，窗口帧就地变换，
    后续帧由工作线程带朝向解码。
  - 窗口淘汰改为按“离当前帧距离”，修复后退 seek 时新帧被立刻淘汰的问题。
  - 单测：eager/lazy 分支、后退 seek、旋转后新解码帧、窗口淘汰、朝向组合；
    测试 60 → 62。APNG 的按需解码留待下一轮（见 §14）。

- **2026-10-18（动画帧零拷贝 / Open URL 收尾 / 缓存内存）**
  - **每帧独立 RenderImage**：`ImageDocument` 由单个多帧 `RenderImage` 改为
    `Vec<Arc<RenderImage>>`；`frame_image()` / `current_render()` 只做 `Arc::clone`，
    动画 tick 不再复制整帧，也不再需要 `animation_render` 缓存。测试断言 `Arc::ptr_eq`。
  - **预加载内存**：解码后超过 32 MiB 的动画不再进入预加载缓存（避免浏览文件夹时
    把整段动画钉在内存里）；单窗口播放逻辑不变。
  - **Open URL 收尾**：无 `Content-Length` 时进度条显示为暗色全宽（不确定态）；
    响应头声明 `total > 64MB` 时立即失败，不再读到超限；启动时清理 24 小时前的
    `picviewer-url-*` 残留临时文件。
  - **LaunchServices 缓存**：按扩展名缓存改为 30 秒 TTL，运行中修改默认应用会被刷新。
  - 测试保持 60（在现有 APNG 用例中加入 `Arc::ptr_eq` 零拷贝断言）。

- **2026-10-18（Open URL / Open With / 旋转后台化 / 动画帧）**
  - **Open URL**：新增 `ProgressDialog`（百分比 + 已下载/总量 + Cancel），
    分块读取并实时更新；Cancel 或关闭窗口都会置取消标志中止传输。下载完成前用
    `sniff_image` 校验魔数（PNG/JPEG/GIF/WebP/AVIF/HEIC/JP2/JXL/SVG 等），
    扩展名从字节推断而不是 Content-Type。并发下载用 generation 防止旧任务覆盖新进度。
  - **Open With**：macOS 改为 `NSWorkspace::URLsForApplicationsToOpenURL:`
    （只列能打开该类型的应用，默认应用置顶），按扩展名缓存；LaunchServices 无结果时
    回退到扫描 `/Applications`。应用图标未做（菜单只支持字形图标）。
  - **旋转后台化**：`ImageDocument::rotated()` + `ImageTransform::for_rotation()`，
    在解码任务里应用；缓存改为 `CachedDocument { rotation, document }`，
    旋转后清空并重新预加载。`install_document` 不再做像素工作；
    若加载期间用户又旋转，`finish_load` 会补上角度差。
  - **动画帧去双拷贝**：`frame_image` 直接复用存储的 BGRA 字节，
    不再 BGRA→RGBA→BGRA 两次全帧遍历。
  - **保存/复制异步化**：`Save Frame As` 与 Copy 的 PNG 编码移到后台 executor；
    Copy 用 `clipboard_generation` 防止慢编码覆盖更新的剪贴板内容。
  - **File Info 回退**：解码失败时（`document` 为空）点开信息窗口会按需探测 header，
    正常浏览路径仍只 stat。
  - 测试 58 → 60（新增 sniff、rotated、扩展名推断；另加一个 `#[ignore]`
    LaunchServices 手测，实机 14 个关联应用、Preview 置顶）。

- **2026-10-18（健壮性 / UI 线程 / 暂停零唤醒）**
  - **动画解码预算**：新增 `AnimationBudget`（2 GiB / 10000 帧），GIF/WebP 边解边记账，
    APNG 用 `acTL.num_frames` 与画布尺寸提前拒绝；不再"先解完再检查"。
  - **消除 UI 线程重 I/O**：`ImageMeta::read_with_bytes` 复用 `load_with` 已读的字节
    （HEIC/AVIF/JXL/JP2 之前每张图读两遍）；File Info 改为 `FileInfo::apply_document`
    取自已解码文档，只 `stat` 文件；预加载的体积/尺寸探测移到后台线程。
  - **暂停零唤醒**：暂停或速度为 0 时直接取消动画任务，恢复/调速时重建；
    速度下限 25% → 0..1000，且跨图保留（对齐 qView）。
  - **格式/清理**：支持 `.svgz`、`.heics`/`.heifs`/`.hif`、`.jpe`/`.jfi`；
    删除 `is_image_path` 里不可达的 AVIF 分支；`png_chunks` 在 `IEND` 停止；
    Win/Linux 隐藏无效的 "Show menu bar" 开关（GPUI 不渲染菜单）。
  - 测试 53 → 58（动画预算、超帧声明、IEND 尾部数据、扩展名、元数据复用字节、GIF 帧延时单位）。

- **2026-10-18（APNG / 旋转延续 / File ▸ Open With）**
  - **APNG**：`image` crate 只解首帧，新增内置 APNG 解码（`decode_apng`）：
    解析 `fcTL`/`fdAT`，每帧装配成独立 PNG 交给 `image` 解码，再按
    `dispose_op` / `blend_op` 合成到画布；支持子矩形帧与 alpha 叠加。
    `crc32fast` 负责每帧 CRC（替代逐位实现，24 帧 22 MB 样本 136 ms → 35 ms）。
  - **帧延迟单位修复**：`image::Delay::numer_denom_ms()` 返回的就是毫秒分数，
    原实现又乘了 1000，真实 GIF/动态 WebP 会慢 1000 倍（100 ms 帧被算成 100 s）。
  - **旋转延续**：`MainWindow::rotation` + `apply_persisted_rotation`，换图保留朝向；
    镜像/翻转仍只影响当前图（与 qView 一致）。
  - **File ▸ Open With**：`AppState.active_image_path` 随 active-window 发布，
    原生菜单与右键菜单一样列出应用（最多 8 个）+ `Other…`。
  - 测试 50 → 53（新增 APNG 两帧、子帧 alpha 合成、静态 PNG 不算动画、旋转映射）。

- **2026-10-18（ICC / 重采样 / 跨平台 / 打包）**，`94aeac9`
  - **ICC 色彩管理**（`qcms`）：从 PNG/JPEG/WebP/GIF/TIFF/HEIC 提取内嵌 profile，
    按 `colorspaceconversion` 转到显示器 profile / sRGB / Display P3；未标记图片按 sRGB；
    缓存 key 加入色彩模式。实测 P3 标记红 `(234,51,35)` → sRGB `(255,0,0)`，与 ColorSync 一致。
  - **缩放重采样**（`src/resample.rs`）：双层后端——默认 `fast-resize` feature 走
    `fast_image_resize`（x86_64 用 AVX2/SSE4.1、arm64 用 Neon、其他架构标量），
    `--no-default-features` 回退 `image::imageops::resize`；
    50ms debounce、3× 上限、接近原尺寸跳过、平滑放大交给 GPU，对齐 qView `scaleExpensively()`。
  - **动画帧重采样**：动画也走同一路径，单帧预算 4MP（`ANIMATION_RESAMPLE_BUDGET`）。
  - **Windows/Linux 回收站**：改用 `trash` crate（Windows → Shell `IFileOperation`，
    Linux → freedesktop），撤销用 `os_limited::list` + `restore_all`；两个目标均交叉编译验证。
  - **Window 菜单窗口列表**：GPUI 只在菜单名正好是 `Window` 时接 `setWindowsMenu:`，
    翻译后失效，改为按 `main_windows` 生成 `FocusWindow0..7`。
  - **Dock 菜单 / 标题栏 proxy icon**：`set_dock_menu`、`setRepresentedURL`。
  - **文件对话框**：GPUI 无 filter，选完由 `filter_selected_images` 过滤并提示跳过数量。
  - **三平台打包**：`scripts/bundle.sh` 统一入口；macOS（hardened runtime + ad-hoc 签名，
    `SIGN=0` 可跳过）+ zip、Linux（tar.gz + desktop entry + hicolor）、Windows（zip）。
    **都不需要证书**。
  - **CI**：`.github/workflows/ci.yml`（三平台 build/test/clippy/fmt）+
    `check-cross.yml`（平台层交叉验证）。**尚未在实际 runner 上跑过**。
  - 测试从 42 → 50（49 passed + 1 ignored）。

- **2026-10-18（本轮收尾）**
  - 六项快修：拖文件夹首图、手动导航/关窗停幻灯片、URL/剪贴板临时文件清理、
    recents 500ms debounce、Open With 缓存、失效窗口清理；
  - 系统集成：原生隐藏标题栏、窗口几何持久化（含 Cmd+Q/AppleScript 退出）、
    Finder 打开事件、Dock 最近文件、CLI `--help/--version`；
  - `scripts/bundle-macos.sh` 生成 `.app`、图标、Info.plist、图片文件关联、ad-hoc 签名；
  - 默认语言改为 `zh_Hans`；菜单、Settings、Welcome/About/Info/对话框全量接入 i18n；
  - 新增纯 Rust HEIC/JP2/JXL/AVIF 解码；HEIC/JP2/AVIF 已用实图验证，JXL 用测试样本验证；
  - ICC 色彩管理：内嵌 profile 经 `qcms` 转到显示器 / sRGB / Display P3，缓存按模式失效；
  - 测试 41 passed + 1 ignored；截图重新生成为简体中文；
  - 修复右键二级菜单在指针移入时立即消失的问题。

- **2026-10-18（本会话）**
  - 多窗口 active-window 路由：`AppState.active_main` / `main_windows`；
  - 拖拽打开、复制/粘贴（ExternalPaths + Image + 文本 URL）；
  - 旋转/镜像/翻转、动画暂停/逐帧/调速、幻灯片、Save Frame As；
  - Open URL 下载（GPUI http client）、Open With 应用枚举/Other…/启动；
  - `Check for Updates…`（`PICVIEWER_UPDATE_URL` JSON feed）；
  - 菜单/右键菜单 i18n：从 qView `.ts` 生成 `assets/i18n/*.json`；
  - 测试 38 passed + 1 ignored。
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
  - 实现原生 Open 对话框（多选，GPUI `prompt_for_paths`）；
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

> 本节记录 2026-10-18 的迁移计划，多数条目已经落地；现状以 §7 / §13 为准，
> 下面只保留仍成立的部分。

### 12.1 仍缺的功能（按迁移优先级）

§12 最初列的五项**已全部完成**：系统集成（隐藏标题栏/窗口几何/Finder 事件/Dock 菜单
与最近文件/CLI）、i18n 全覆盖、格式与色彩（HEIC/JP2/JXL/AVIF/ICC/缩放重采样）、
打包分发（三平台脚本 + 文件关联）、Windows Recycle Bin + 三平台 CI。

当前剩余的都偏工程债，详见 §9：

1. CI 首跑（workflow 未在真实 runner 验证）；
2. 最近文件系统图标；
3. 性能债（动画重采样在 UI 线程、缓存无全局总量上限）；
4. 系统级安装器（deb/rpm/msi）；
5. Windows/Linux 实机验证（回收站、窗口内菜单栏、平台可见项）。

### 12.2 迁移特有的差异（不只是功能缺失）

- **qView 用户配置/最近文件自动迁移**：已实现（`src/migration.rs`，仅 macOS；首次启动且没有
  配置文件时导入 options/shortcuts/recents，Qt 键序列尽力转换）。本项目仍使用 JSON 配置，
  `config_version` 目前只写不读，跨版本升级还没有专门的迁移链。
- **应用身份变了**：包名/二进制/配置目录从 qView 改为 picViewerApp；
  macOS 文件关联（`Info.plist` 的 UTI 列表）、Finder 打开事件、Dock 最近文件都已接，
  qView 的选项与最近文件会随首次迁移导入。
- **多窗口路由已改为 active-window**：`AppState.active_main` + `main_windows`；
  仍需注意窗口注册表不做关闭清理、`any_slideshow` 仍是应用级标志。
- **快捷键只做了 cmd→ctrl 的基础转换**：Windows/Linux 的 qView 默认键位、
  平台修饰键显示、Delete/F11 等差异仍未逐项对照。
- **窗口生命周期/菜单仍是 macOS 优先**：`ui/window.rs` 的 mac 隐藏策略、
  原生菜单结构和 Settings 可见项在 Windows/Linux 还没有实机验证
  （平台后端本身已交叉编译通过）。
- Windows/Linux 回收站走 `trash` crate，已交叉编译验证；仍缺 CI 实机运行。
- **性能迁移细节**：recents 已改成 500ms debounce；启动图片已在后台解码并先显示窗口；
  预加载目标正在解码时仍可能重复解码。
- **大图/动画内存**：静态整图 BGRA；GIF/WebP/APNG 超过 128 MiB 已按需解码，
  缓存有预算但缺少全局总量上限与降采样/分段加载。

### 12.3 架构建议

- **保持 active-window 上下文**：菜单/Action/对话框回调统一通过 `active_main_view`；
  每个窗口有自己的 undo stack，新增全局状态时先判断是否应属于窗口。
- **拆分 `Platform` 职责**：现在一个 trait 同时管 Trash、排序、配置、快捷键文案；
  继续扩展前建议拆成 `FileManager`、`DesktopIntegration`、`Locale`、`Paths`
  等小 trait，便于平台实现和测试。
- **配置迁移**：macOS 的 qView 一次性导入已完成（`src/migration.rs`）；
  后续按 `config_version` 做增量迁移，失败时保留原配置并提示。
- **文件对话框/剪贴板/拖拽已用 GPUI 能力**：`prompt_for_paths`、`ClipboardItem`、`ExternalPaths`；
  平台差异继续留在 `platform`。
- **输入/渲染分离**：旋转作用于 `RenderImage`；ICC 在解码后转换；filtering/scaling
  在渲染前用 `src/resample.rs` 重采样。
- **性能**：recents 已做 500ms debounce；剩余预加载去重/取消；启动大图可先显示
  低分辨率占位，再后台换原图。
- **CI/打包**：已加三平台矩阵（`.github/workflows/`）；视觉回归用 snapshot
  （输出到 `target/screenshots/`，不入库）；已有 `tests/ui.rs` 交互测试，
  `tests/menu_bar.rs` 需按平台 cfg 修。
- **安全**：Open URL 下载要限制大小/类型并校验；文件操作注意符号链接、只读文件、
  目标覆盖和 Trash 失败后的回滚。

### 12.4 推荐顺序

原四项已完成（隐藏标题栏/窗口几何/Finder-Dock 集成/打包、i18n、filtering-scaling、
Windows Recycle Bin + 三平台 CI）。新的顺序见 §9。

### 12.5 重采样与 ICC 的实现要点（新）

- **ICC**：解码阶段取内嵌 profile（`image` 的 `icc_profile()`、HEIC 的 `metadata.icc_profile`），
  用 `qcms::Transform::new(src, dst, BGRA8, Perceptual)` 原地转换。
  内置目标（sRGB / Display P3）用 CoreGraphics 取 ICC 字节；Auto-detect 用
  `CGDisplayCopyColorSpace(CGMainDisplayID())`。源与目标相同时直接跳过。
- **重采样**：`src/resample.rs` 的 `target_size()` 是纯函数（可单测），
  负责 3× 上限、`scalingtwoenabled`、1px 容差、保持宽高比；
  `resize_rgba()` 是双后端入口，`fast-resize` feature 决定走 SIMD 还是 `image` 兜底。
- **两层缓存**：静态图用 `resampled`（后台任务 + generation 防竞态），
  动画用 `animation_resampled`（渲染时同步、单帧预算 4MP）。
- **别把 BGRA 换成 RGBA**：`RenderImage` 全程 BGRA，重采样对四通道等价，来回转换只是浪费。

## 13. 剩余对齐审计（2026-10-23 复审）

### 13.1 用户可见差异

- **Open With**：File 菜单与右键菜单都直接列出应用（最多 8 个）+ `Other…`；
  列表来自 LaunchServices（`URLsForApplicationsToOpenURL:`），只含能打开当前文件的应用，
  默认应用置顶；右键菜单与 Open With 窗口显示应用自身图标（32px），
  原生 File 菜单仍是文字（GPUI `MenuItem` 没有图标字段）。
- **拖拽文件夹**：已打开首图。
- **Open URL**：已有可取消的进度窗口（关闭窗口同样中止）、64MB 上限，
  并按字节魔数校验类型（`sniff_image`）后再落盘。
- **幻灯片**：手动翻页/关闭窗口会停止；隐藏窗口的 timer 已停止。
- **更新检查**：手动 + 启动自动检查（受 `updatenotifications` 控制、4 小时节流）
  都已接；仍需 `PICVIEWER_UPDATE_URL` 指向 JSON feed；About 会显示最新版本。
- **i18n**：主要界面已中文化；MIME、技术错误/应用名仍可能英文；语言切换需要重启。
- **格式/色彩**：HEIC/HEIF、JP2、JXL、AVIF、APNG、ICC、缩放重采样均已接入，
  `filteringenabled` / `scalingenabled` 对静态图和动画都生效。
- **文件对话框**：GPUI `prompt_for_paths` 没有图片类型过滤器，选完由应用侧过滤并提示跳过数量。
- **系统集成**：隐藏标题栏、窗口几何、Finder 打开、Dock 菜单与最近文件、CLI、
  `.app`/文件关联、Ctrl/⌘ 拖拽移窗、标题栏 proxy icon、Window 菜单窗口列表都已接。
- **File Info / 最近文件**：日期已按系统 locale 格式化（`Platform::format_datetime`）；
  最近文件图标仍是通用图片图标，与 qView 的系统文件图标不同。
- **Windows/Linux**：回收站与撤销已实现，但只在 harness 里交叉编译验证，没跑过真机。

### 13.2 工程 / 性能债

- **动画**：每帧已独立存成 `RenderImage`，切帧零拷贝；GIF/WebP/APNG 超过 128 MiB 都已按需解码
  （§14）。预加载会跳过 >16 MiB 的 GIF/WebP/APNG（扫描延迟太贵），工作线程有存活检查、
  线程死亡后按需重启。剩余：开着重采样时每帧多做一次 CPU 缩放（4MP 预算兜底）。暂停不轮询。
- **窗口注册表**：已做失效 entity 清理；`any_slideshow` 仍是应用级标志。
- **配置迁移**：macOS 首次启动会导入 qView 的 options/shortcuts/recents（`src/migration.rs`）；
  `config_version` 只写不读，跨版本升级没有增量迁移。
- **平台抽象**：`Platform` 已同时承担文件、配置、文案、快捷键、Open With，建议拆分。
- **CI/测试**：三平台 workflow 已提交但未跑过；Windows/Linux 平台后端只在 harness 里
  交叉编译验证；已有 `tests/ui.rs` 交互测试，`tests/menu_bar.rs` 在 macOS 上不适用（§8.5）。
- **格式解码**：新增 HEIC/JP2/JXL/AVIF 依赖纯 Rust crate，尚未做超大图前置限制/模糊测试。
- **安全**：URL 下载已按魔数校验、64MB 上限、启动清理 24h 前的残留临时文件；
  临时文件权限（0600）仍可再收紧。

### 13.3 建议顺序

1. **CI 首跑**：让三平台 workflow 真跑一次，修依赖问题；顺手给 `menu_bar` 测试加平台 cfg。
2. **收尾快修**：最近文件系统图标；Open URL/Open With 的边角体验。
3. **跨平台实机**：Linux/Windows 上真跑一遍（回收站、窗口内菜单栏、Settings 平台可见项）。
4. **分发**：系统级安装器（deb/rpm/msi）；正式签名/公证只在需要公开发布时才做。

## 14. 动画按需解码（GIF / WebP / APNG 均已接入）

**背景**：整段动画全帧常驻内存时，1080p×60 帧约 500 MiB。目标是把“全部帧”换成
“压缩字节 + 当前 6 帧窗口 + 按播放位置解码”。

**约束**：`image::Frames<'a>` 内部是 `Box<dyn Iterator<Item = ImageResult<Frame>> + 'a>`，
**没有 `Send`**，不能放进跨线程共享的 `Mutex`。所以解码器放在专用 `std::thread` 里，
UI 只通过 `mpsc` 发请求、通过共享 `FrameWindow` 读帧。

**实现**（`src/animation.rs` + `src/image_document.rs`）：

1. `FrameStore::{ All(Vec<Arc<RenderImage>>), Lazy(Arc<LazyAnimation>) }`；
   `ImageDocument::frame_image` 命中即 `Arc` 克隆。
2. GIF/WebP：先走 `animation_metadata` 直接解析容器（GIF 块 / RIFF ANMF）得到帧数与延迟，
   超过 128 MiB 时只解码前 6 帧作种子；解析失败或小动画仍走 `scan_image_animation` 整段解码。
   APNG：`parse_apng` 先解析 `fcTL`/`fdAT`（存 `(start,end)` ranges，不复制压缩数据），
   用画布×帧数预估决定是否 lazy，再按需解码。
3. 工作线程持有 `FrameEnumerator`（`image::Frames` 或 `ApngFrames`），按 `Ensure { target, done }`
   顺序解码；窗口按“离当前帧距离”淘汰；`target < next` 时重建解码器（循环/后退）。
4. UI：`frame()` 未命中发 `index + 3` 预取并返回最近帧（回绕时优先上一循环末帧）；
   动画 tick 检查下一帧是否就绪，未就绪最多等 500ms 再前进；
   `Save Frame As` / Copy 走 `ensure()`（≤10s）取准确帧。
5. 颜色：内部统一 BGRA；ICC 在扫描时建 qcms transform，工作线程内建自己的（非 `Send`）。
6. 旋转/镜像：`Orientation`（rotation + mirrored）按 D4 组合；复制窗口就地变换，
   后续帧由工作线程带着组合朝向解码。

**门槛与回退**：128 MiB；以内保持整段解码的原路径。首次请求 lazy 文档时才启动线程。
**验证**：单测覆盖 eager/lazy（GIF 与 APNG）、种子帧、越窗解码、预取、保存 PNG、
后退 seek、旋转后新解码帧、窗口淘汰、朝向组合；原生菜单无法显示应用图标的限制见 §13.1。

## 15. 文档索引

- [README.md](README.md)：项目说明、运行方式、工程结构、设计说明。
- [HANDOFF.md](HANDOFF.md)：本文件，跨会话交接；§14 是动画按需解码的实现说明（APNG 仍是整段解码）。
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)：字体、上游 qView 与 Rust 依赖的第三方声明。
- [LICENSE](LICENSE)：GPL-3.0-or-later。
- `scripts/bundle*.sh` / `.ps1`：三平台打包。
- `.github/workflows/`：三平台 CI 与交叉检查。
