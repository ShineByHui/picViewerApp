# AGENTS.md

面向在本仓库里工作的 AI 编码代理（以及新加入的人）。这里是**操作手册**，不是功能文档：
功能清单、差距表与实现要点在 [README.md](README.md)。

**开工前按顺序读**：本文件 → `README.md` 的「功能概览 / 已知差异 / 工程债 / 实现要点」→ 工程结构。
需要改行为时，先查本地 qView 源码（见下文「对照上游」），不要凭记忆猜。

---

## 1. 项目速览

- **是什么**：用 Rust + GPUI 复刻 [qView](https://github.com/jurplel/qView)（Qt 图片查看器）的界面与交互；
  基线是上游 `main` 分支（最新发布 7.1 之后）；macOS 克隆当前 HEAD `b436dff`（2026-10-23），
  Windows 克隆可能更旧，以 `git -C <qView 路径> log -1` 为准。
- **技术栈**：Rust 2024、`gpui-kit` 0.8.0（底层 `gpui-pre =0.3.9`，版本是精确锁定的）、`image` + `qcms` + `usvg` + JXL/HEIF/AVIF 解码。
- **规模**：Cargo workspace——根 crate `picViewerApp`（lib 名 `picviewer`，约 30 个文件）只做 GPUI
  界面与窗口编排；`crates/core`（lib 名 `picviewer_core`，约 40 个文件）是纯逻辑：解码、视口、
  目录、设置、平台层、i18n。根 `lib.rs` 用 `pub use` 保持 `crate::settings` 等历史路径。
  `main_window/mod.rs` 仍是编排核心，状态、视图与重采样/加载已拆到子模块。
- **平台**：macOS 是参考实现（原生菜单栏、窗口隐藏代替销毁）；Windows/Linux 通过 `crates/core/src/platform/` 适配，功能面已追平，但**真机验证仍在补**。
- **图形/界面语言**：界面源字符串用英文，运行时走 `i18n::t()` 查 qView 翻译表；默认简体中文。

> **当前阶段（2026-11）**：只做功能与体验，**不排期 CI、自动发布与签名/公证**。
> `.github/workflows/` 仅保留为将来参考，不要求首跑；不要主动新增 Gitee Go / GitHub Actions /
> self-hosted runner 配置，除非用户明确要求。
> 例外：Windows 的 Inno Setup 安装器脚本（`scripts/picViewerApp.iss`）已落地，只在本机手动跑，
> 不进 CI、不做代码签名。

## 2. 常用命令

```bash
cargo run --offline                          # 空查看器
cargo run --offline -- docs/demo.jpg         # 带图启动
cargo run --offline -- --settings            # 开发用：直接开设置窗口（还有 --welcome / --about）
cargo check --offline                        # 需要验证时的快速检查（3–10 秒）；不要主动跑，见 §6
cargo test --offline --workspace --lib       # 两个 crate 的单元测试（同上，按需运行）
cargo test --offline --workspace             # 全部（Windows/Linux 才含 menu_bar；见 §6）
cargo test --offline -p picviewer-core       # 只跑核心 crate（不启用 GPUI test-support）
cargo clippy --offline --all-targets         # 用户要求时再跑
cargo build --release --offline
./scripts/bundle.sh                          # 三平台打包，不需要证书
.\scripts\bundle-windows-installer.ps1       # Windows 安装包（需本机装 Inno Setup 6/7）
```

- 依赖走本地镜像，**一律带 `--offline`**，否则可能长时间卡在索引更新。
- 无头截图 `cargo run --offline --example snapshot --features snapshot` **只在 macOS/Linux 可用**；
  Windows 上 `gpui-pre-platform` 不提供 headless renderer，输出在 `target/screenshots/`（不入库）。

## 3. 代码地图

| 路径 | 职责 |
| --- | --- |
| `src/main.rs` → `windows::run()` | 入口：初始化 GPUI、状态、菜单、快捷键，开主窗口；启动时限制 rayon 全局池 |
| `src/lib.rs` | 界面模块 + `pub use picviewer_core::*`（保持 `crate::settings` 等历史路径） |
| `src/windows/` | `startup` / `main_windows` / `dialogs` / `file_ops` / `downloads` / `global_actions`；对话框走 `Dialogs` 注册表 |
| `src/app_state.rs` | 全局偏好、最近文件、`CommandState`、窗口注册表与 `Dialogs` 注册表 |
| `src/app_menu.rs` | 原生应用菜单（macOS）；Windows/Linux 的菜单树由它构建后交给 `cx.set_menus` |
| `src/main_window/` | `mod.rs` 编排；`view.rs` 元素树；`actions.rs` 动作注册；`session` / `document_service` / `document_controller` / `viewport_controller` / `resample_controller` / `playback` / `chrome`（含 `sync_window_state`）控制器；`file_ops` / `clipboard` / `export`；`animation` / `context_menu` / `menu_bar` |
| `src/temp_file.rs` | 旧版临时图片文件名的识别（仅启动清理使用） |
| `src/ui/` | `window.rs` 平台窗口 facade；`menu.rs` 浮动菜单/下拉；`widgets.rs` 表单控件；`numeric.rs` 共享数值编辑；`title_bar.rs` Wayland 自绘标题栏 |
| `src/dialogs/` | `options/`（按页面拆分）/ Welcome / About / File Info / Rename / Open URL / Progress / Message / Open With / Export |
| `crates/core/src/errors.rs` | `ImageError` / `FileOpError` / `PlatformError` |
| `crates/core/src/consts.rs` | `APP_NAME` / `APP_VERSION` / `VIEWER_BG`（界面 crate 的 `theme` re-export） |
| `crates/core/src/exporter.rs` | Save Image As 的编码/缩放（PNG/JPEG/WebP） |
| `crates/core/src/image_document/` | 门面与加载编排；`meta` / `detect` / `render` / `static_decode` / `animation_scan` / `svg` / `foreign`；`apng` / `color`；`proxy`（解码限额与大图代理） |
| `crates/core/src/viewport.rs` / `folder.rs` | 纯数学：适配/缩放/平移；扫描/排序/导航（都有独立单测，改这里先写测试） |
| `crates/core/src/resample.rs` | 缩放重采样（`fast_image_resize` SIMD + `image` 保底双后端） |
| `crates/core/src/settings.rs` / `shortcuts.rs` | qView 设置项与其 JSON key / 快捷键表（键位格式化与捕获在 `src/shortcut_format.rs`，依赖 GPUI Keystroke） |
| `crates/core/src/platform/` | `Platform` trait + macOS/Windows/Linux 实现（Trash、重命名、文件管理器、隐藏文件、排序、配置目录、平台文案） |
| `crates/core/src/i18n.rs` | 翻译表（词表在 `crates/core/assets/i18n/*.json`），返回 `Arc<str>`；应用 `src/i18n.rs` 包装成 SharedString；菜单树翻译在 `src/ui/menu.rs` |
| `crates/core/src/migration.rs` | macOS qView 偏好首次启动迁移（core 内部模块） |
| `tests/` | `ui.rs`、`viewer_flow.rs`、`menu_bar.rs`、`dialogs.rs`、`settings_edit.rs`、`export_edit.rs`、`window_size_options.rs`、`i18n.rs`（平台限制见 §6） |

## 4. 硬性约束（违反会破坏兼容性或平台行为）

1. **不重命名 Settings 的 JSON key**：`crates/core/src/settings.rs` 里的 `#[serde(rename = "...")]` 是 qView 的键名，
   改名会让用户旧配置失效。
2. **UI 文案写英文源字符串**，通过 `crate::i18n::t()` 翻译；不要硬编码中文（`crates/core/assets/i18n/*.json` 里补词条）。
3. **平台相关逻辑必须走 `crates/core/src/platform/`**：不要在 UI/查看器代码里散落 `cfg(target_os)` 的
   Trash/恢复/文件管理器/隐藏文件/排序逻辑；新增系统能力就扩展 `Platform` trait 并补三平台实现。
4. **macOS 不得销毁 NSWindow**：macOS 27 + AppKit 有 `_NSTouchBarFinderObservation` KVO 崩溃，
   关闭窗口一律走 `src/ui/window.rs` 的 hide/show（`orderOut:` / `makeKeyAndOrderFront:`），
   不要改成 `remove_window()` / `drop` / 原生 close。
5. **依赖版本慎动**：`gpui-pre` 系列是 `=0.3.9` 精确锁定（无头渲染与测试 harness 依赖它）；
   升级 `gpui-kit` 或新增依赖前先问用户，并跑完整 `cargo check`/`cargo test` 验证。
6. **保持 GPLv3 与上游致谢**：LICENSE、`THIRD_PARTY_NOTICES.md`、README 中的 qView 归属说明不要删。
   About 页按既定决定只做产品介绍，不放 qView 文案与链接。
7. **不要修改本地 qView 参考仓库**（它有独立的 `.git`），也不要直接把 C++ 代码翻译进来。

## 5. 平台差异里最容易踩的两个坑

1. **对话框"关闭"的语义不同**：macOS 是隐藏（窗口复用）；Windows/Linux 的 `hide_window` 实际执行
   `window.remove_window()`，窗口被销毁。所以复用缓存句柄前必须用
   `windows/dialogs.rs::dialog_window_alive()` 探测，否则会出现「关掉设置后再也打不开」这类静默失败。
2. **窗口内菜单栏只存在于 Windows/Linux**：`main_window/menu_bar.rs` 由 `menu_bar_enabled`
   （Settings → Show menubar，默认关）控制；macOS 用系统菜单栏，所以该选项在 macOS 隐藏。
   新增菜单项时改 `context_menu.rs` 的 `*_menu_entries()`，右键菜单与菜单栏会同时生效。
3. **macOS TCC 授权会随重建变化**：ad-hoc 签名重新打包后，桌面/网络卷权限可能重新询问；
   读目录失败时应用会弹出提示并附带系统设置路径。遇到「只能看到一张图」先检查这里。
4. **Windows 安装包的四个不可动项**（`scripts/picViewerApp.iss`）：`AppId` 是升级标识，改了会并排安装；
   装进 `{app}` 的 exe 必须是**不带版本号**的 `picViewerApp.exe`（快捷方式和 ProgID 指向它，
   跨版本要能复用）；文件关联只写 `OpenWithProgids`/`Capabilities`，扩展名清单必须与
   `src/image_document/detect.rs::is_image_path()` 同步，不要顺手把默认程序抢过来；
   `scripts/inno/ChineseSimplified.isl` 不能删（Inno 编译器不自带中文），且 `[Languages]` 的顺序
   就是默认语言顺序——中文放第一，英文第二，否则中文系统也会进英文向导。

## 6. 测试与验证

- **默认不主动编译、不主动跑测试**：项目所有者明确要求——改完代码不需要顺手 `cargo build` /
  `cargo check` / `cargo test`，也不要为了“验证一下”而触发构建（本项目单次构建 2–5 分钟，
  且会和用户 IDE 的构建抢锁）。需要验证时由用户明确要求，或确有必要的场景（见下一条）。
- **该写的测试代码仍要写**：新增/修改纯逻辑时，按现有模式补测试（`viewport`、`folder`、`resample`、
  `settings`、`image_document` 里都有现成写法），只是**不主动执行**。
- **确有必要才运行**：用户要求、排查已报告的问题、或改动落在高风险纯逻辑
  （`viewport`/`folder`/`image_document`/`settings`）且没有其他验证手段时，才跑 `cargo test --offline --workspace`。
- **完整测试的平台差异**：
  - `tests/menu_bar.rs` 验证窗口内菜单栏，**只在 Windows/Linux 有意义**；macOS 不绘制该菜单栏
    （`menu_bar::visible()` 恒为 false），文件顶部已加 `#![cfg(not(target_os = "macos"))]`，macOS 上 0 例；
  - `tests/dialogs.rs` 在 macOS 与 Windows/Linux 都运行：macOS 走隐藏窗口复用路径，
    其他平台走销毁后重建路径；
  - `tests/ui.rs` 用 GPUI test harness 打开真实窗口，需要先 `init` + `register_global_actions` +
    `rebind_keys`，并用 `PICVIEWER_CONFIG_DIR` 指到临时目录，避免污染真实配置。
- **界面改动**：不做像素基线比对；需要目视确认时按用户要求跑
  `--example snapshot`（macOS/Linux），Windows 上由用户真机查看。
  空窗口冒烟检查用 `--example snapshot --features snapshot -- --check`（CI 的 macOS job 会跑）。

## 7. 提交与协作

- **术语约定**：用户说「提交 git」「提交」时，意思是**提交并推送到远端**（`git commit` + `git push origin main`），
  不需要再追问是否 push；只有明确说「先别推」时才只做本地提交。
- **每次提交前先递增版本号**：根 `Cargo.toml` 的 `[workspace.package] version` 末位 +1（`7.0.1` → `7.0.2` …），
  两个 crate 都继承它；并手动同步 `Cargo.lock` 里 `name = "picViewerApp"` 和 `name = "picviewer-core"`
  两条的 `version`（改这两个字段即可，不必为此跑构建）。minor / major 只在用户明确要求时才跳。
  一个提交一次递增，多个提交就是多次递增，不要攒在一起改。
- **commit message 用简体中文**（标题一行、正文列要点），不要用英文标题。
  - Windows/Git Bash 下多行中文提交信息建议：先写到 `.git/COMMIT_MSG_CN.txt`，再 `git commit -F`，
    提交后删除该文件（含反斜杠路径的 heredoc 可能被安全策略拦截）。
- 一个提交只做一件事；涉及行为变更时同步更新 README 的「已知差异 / 工程债」表，
  变更历史由 `git log` 记录，不再单独维护清单。
- 远端是 Gitee：`origin` = `https://gitee.com/1099764422/picViewerApp.git`，主分支 `main`。
- 改了「仍待实现」的东西，顺手更新 README 的对应表格。

## 8. 已知工程坑（Windows 开发机尤其明显）

- **一次 Run 可能要 2–5 分钟**：GPUI 泛型单态化，dev profile 还是 `opt-level = 1`。
  已拆 workspace（界面 + `picviewer-core`）：改 UI 只重编界面 crate，改核心逻辑两个都重编。
  配置见根 `Cargo.toml`：`[profile.dev] debug = 1`、`[profile.dev.package."*"] debug = false`。
  想更快就先用 `cargo check`，只在看界面时 build。
- **不要在编译过程中重复触发构建**：会抢 `target\debug\.cargo-build-lock`，后一个直接报「拒绝访问」。
- **不要中途打断构建**：损坏的增量缓存会让 MSVC 报 `LNK2001 anon.llvm...`；
  处理办法是删掉 `target/debug/incremental/picviewer-*` 后重编。
- `cargo test` 会启用 `gpui-pre/test-support`，与 `cargo run` 的产物是两套，来回切换会各自重编。
- `target/` 可达 10 GB 量级，`cargo clean` 后首次构建很慢，属正常现象。

## 9. 对照上游 qView（行为对齐的第一手资料）

| 环境 | 本地 qView 源码 |
| --- | --- |
| Windows | `D:\data\open-source\qView` |
| macOS | `/Users/hui/code/qView` |

常用对照文件：`src/mainwindow.cpp`（窗口/全屏/尺寸）、`src/qvgraphicsview.cpp`（缩放/平移/裁剪）、
`src/qvimagecore.cpp`（扫描/排序/预加载）、`src/settingsmanager.cpp`（默认值与 JSON key）、
`src/actionmanager.cpp`（菜单与 enablement）、`src/qvoptionsdialog.ui`（设置布局与文案）。

**基线是 `main`，不是某个固定旧版本**：上游最新发布为 7.1（tag `7.1` @ `0ec246b`），
本项目跟的是 `main`。macOS 克隆当前 HEAD `b436dff`（2026-10-23，`nightly-125`），
它比旧基线 `464506e` 多 4 个提交但 `src/` 零改动；Windows 克隆可能更旧（曾记录 `c5eca1c`）。
注意 `CMakeLists.txt` 里的 `project(qView VERSION 7.0)` 是迁移到 CMake 后没跟着发布更新的历史值，
**不能用来判断上游版本**。

更新基线：`git -C <路径> fetch origin && git -C <路径> checkout main`，然后
`git -C <路径> log -1 --format="%h %ad %s" --date=short` 记录新 HEAD 并同步 README 与本节。

搜索示例：

```bash
# macOS
rg "ScalingTwoEnabled|ScrollZoom" /Users/hui/code/qView/src -g '*.cpp'
```

```powershell
# Windows/PowerShell
Select-String -Path D:\data\open-source\qView\src\*.cpp -Pattern "ScalingTwoEnabled|ScrollZoom"
```

上游构建需要 Qt；对照时读源码 + `.ui` 通常就够了，不必构建它。

需要新行为时先 `git -C <qView 路径> fetch` 再对照；基线 HEAD 与更新方法见本节。

---

**维护约定**：本文件只写"怎么在这里干活"。功能清单、差距表和实现要点放 README，
变更历史看 `git log`，避免两份文档互相抄。结构或硬约束变化时才改这里。
