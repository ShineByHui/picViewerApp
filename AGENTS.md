# AGENTS.md

面向在本仓库里工作的 AI 编码代理（以及新加入的人）。这里是**操作手册**，不是功能文档：

- 功能清单、已知差异、工程债 → [docs/qview-parity.md](docs/qview-parity.md)
- 工程结构与设计取舍 → [docs/architecture.md](docs/architecture.md)
- 打包与发布 → [docs/packaging.md](docs/packaging.md)
- 测试细节与平台限制 → [docs/development.md](docs/development.md)
- [README.md](README.md) 只是项目门面

**开工顺序**：本文件 → `qview-parity.md` → `architecture.md`。

> **阶段说明（2026-12-27 定案）**：对 qView 的功能对齐已经完成，项目进入自主演进阶段。
> 后续新增功能、行为取舍与缺陷修复都以本项目自己的判断和用户需求为准，**不再参考 qView 的
> 源码、行为或上游语义**；§9 的本地源码路径只作为历史交接资料保留，不参与新决策。

---

## 1. 项目速览

- **是什么**：用 Rust + GPUI 实现的图片查看器，界面与交互最初按
  [qView](https://github.com/jurplel/qView)（Qt 图片查看器）对齐，基线是上游 `main` 分支；
  对齐阶段已于 2026-12-27 完成，此后按本项目自己的判断独立演进。
- **技术栈**：Rust 2024；`gpui-kit` 1.2.0（其 `gpui-pre` feature 自 1.0 起指向官方
  `gpui =0.3.0` / `gpui_platform =0.3.0`，**精确锁定**；需要 stable ≥ 1.100）；
  `image` 0.25 + `moxcms` + `usvg` + JXL/HEIF/AVIF 解码。

**规模**（2026-12-06 实测）：

| 层 | 路径 | 文件 | 行数 |
| --- | --- | --- | --- |
| 应用层（GPUI 界面与窗口编排） | `src/` | 87 | 30,260 |
| 核心库（纯逻辑，不链接 GPUI） | `crates/core/src/` | 44 | 17,308 |
| 集成测试 | `tests/` | 13 | 3,400 |

应用层内部：`src/main_window/` 32 个文件、约 12.4k 行，是编排核心；`src/dialogs/`（含
`crop/`、`options/` 子目录）、`src/ui/`、`src/windows/` 合计 37 个文件；其余 18 个顶层文件
是服务与入口（见 §3）。

- **平台**：macOS 是参考实现（原生菜单栏、窗口隐藏代替销毁）；Windows 真机走查已完成
  （2026-11-10）；Linux **Wayland 与 X11 两种会话都支持**——后端由本项目自己的 `x11`
  feature 打开（同时转发 `gpui_platform/x11` 与 `/wayland`；两者是独立 feature，
  漏掉 wayland 会丢原生 Wayland；不直接用 `gpui-kit/x11`，它只转发 x11）。两种会话
  都自绘标题栏（X11 也请求客户端装饰，否则 pin/幻灯片按钮会被系统标题栏吞掉）。两者都
  没有（纯 ssh）时落 headless：进程活着、没窗口、不报错。
- **界面语言**：源码写英文，运行时经 `crate::i18n::t()` 查表；默认简体中文。

> **当前阶段（2026-12）**：CI/CD 已落地（另有 `.github/workflows/bench.yml` 每周/手动跑性能基线，非 PR 门禁）。`.github/workflows/ci.yml` 与 `check-cross.yml`
> 在 push `main` / PR 上跑检查，`release.yml` 在推送 `v<version>` 标签（必须与 `Cargo.toml`
> 版本一致）时构建三平台产物并发布 GitHub Release（`workflow_dispatch` 只打包验证）。
> 仍不做代码签名与公证（无证书）；不要主动新增自建 runner，
> 除非用户明确要求。Windows 的 Inno Setup 安装包在 CD 中通过 `choco install innosetup`
> 提供 ISCC，本机打包方式不变。

## 2. 开工命令

```bash
cargo run --offline                        # 空查看器
cargo run --offline -- docs/demo.jpg       # 带图启动
cargo run --offline -- --settings          # 直接开设置窗口（还有 --welcome / --about）
cargo check --offline                      # 快速检查（增量 3–10 秒）
cargo test --offline -p picviewer-core     # 只跑核心 crate（不启用 GPUI test-support）
cargo test --offline --workspace           # 全部（Windows/Linux 才含 menu_bar；见 §6）
cargo clippy --offline --all-targets       # 用户要求时再跑
cargo build --release --offline

./scripts/check-fast.sh                    # 快速门禁：fmt + check --all-targets
./scripts/check.sh                         # 完整门禁：fmt + clippy + snapshot + 全量测试
./scripts/bundle.sh                        # 三平台打包，不需要证书
./scripts/bundle-dmg.sh                    # macOS DMG（KEEP_APP=1 保留 .app，SKIP_BUNDLE=1 复用）
.\scripts\bundle-windows-installer.ps1     # Windows 安装包（需本机 Inno Setup 6/7）
```

- 依赖走本地镜像，**一律带 `--offline`**，否则可能长时间卡在索引更新。
- 无头截图 `cargo run --offline --example snapshot --features snapshot` 只在 macOS/Linux 可用
  （Windows 的 `gpui_platform` 没有 headless renderer），输出在 `target/screenshots/`（不入库）。

## 3. 代码地图

### 应用层 `src/`

| 分组 | 模块 | 职责 |
| --- | --- | --- |
| 入口 | `main.rs`、`lib.rs`、`windows/` | 初始化 GPUI/状态/菜单/快捷键，开主窗口；`windows/` 管启动、对话框缓存与全局动作 |
| 编排核心 | `main_window/mod.rs` + `session`、`document_service`、`document_controller`、`proxy`、`resample_controller`、`playback` | 每窗口的文档会话、加载/重采样/动画状态机 |
| 交互 | `main_window/` 下的 `actions`、`context_menu`、`menu_bar`、`tool_bar`、`navigation`、`sidebar`、`inspector`、`empty_state`、`view`、`viewport_controller`、`transform`、`find`、`drag_out`、`view_sync` | 键盘动作、菜单、快捷栏、缩略图、属性面板、查找浮层、拖出、跨窗口同步 |
| 独立窗口 | `dialogs/`（`crop/`、`options/`）、`ui/window` | 裁剪、设置、导出、重命名等；`dialogs/` 里的窗口在非 macOS 上会被销毁，复用前必须探测 |
| 自绘控件 | `ui/` | `widgets`（紧凑控件）、`controls`（共享按钮核心）、`focus`（键盘焦点/Tab 原语）、`dialog_shell`、`menu`、`title_bar`、`numeric`、`text` 等，不依赖组件库 |
| 服务 | `app_state`、`theme`、`i18n`、`thumbnail_cache`、`thumbnail_disk`、`decode_jobs`、`document_cache`、`preload`、`crash`、`net`、`temp_file`、`shortcut_format`、`frame_bridge` | 全局状态、主题、翻译、缓存与任务队列、崩溃日志、临时文件、按键格式化 |
| 动作与原生菜单 | 顶层 `actions`（GPUI 动作定义）、`menu_model`（六组共享菜单的唯一声明）、`app_menu`（macOS 原生渲染） | 新增动作先在这里注册，再接到窗口的 `on_action` |

### 核心库 `crates/core/src/`

- `image_document/`（15 文件）：解码、色彩管理、EXIF、裁剪、导出、格式探测。
- `folder/`、`viewport/`、`resample`、`animation`、`workflow`：导航、缩放平移、重采样（含动画预取窗口策略）、逐帧播放、纯工作流状态机（加载代际/代理迁移/裁剪阶段）。
- `settings`、`migration`、`shortcuts`：配置与迁移、快捷键表。
- `platform/`（10 文件 + `single_instance/`）：三平台能力，macOS 为参考实现。
- `i18n` + `assets/i18n/*.json`（10 种语言，以 `zh_Hans` 为源）。

core **不依赖 gpui-kit**：帧通过 `frame::FrameImage` / `FrameFactory` trait 由应用侧
`frame_bridge` 注入 `GpuFrame` 实现。

### 几条操作约定

- 菜单条目统一改 `src/menu_model.rs`：六组共享菜单的顺序、文案、启用/勾选条件只声明一份，
  `app_menu.rs`（原生 `Menu`）与 `main_window/context_menu.rs`（自绘 `MenuEntry`）只做渲染；
  平台/表面差异在模型里按 `MenuSurface` 与 `macos` 分支。
- 平台能力一律走 `platform/` 的 `Platform` trait，不要散落 `cfg(target_os)`。
- 纯逻辑（`viewport`/`folder`/`resample`/`settings`/`image_document`）改动前先补单测。
- 新增用户可见文案必须同时在 10 个词表里补齐，否则 `tests/i18n.rs` 会失败。

## 4. 硬性约束（违反会破坏兼容性或平台行为）

1. **不重命名 Settings 的 JSON key**：`settings.rs` 里的 `#[serde(rename = "...")]` 是 qView 的
   键名，改名会让用户旧配置失效。
2. **UI 文案写英文源字符串**，经 `crate::i18n::t()` 翻译；不要硬编码中文。
3. **平台相关逻辑走 `crates/core/src/platform/`**：Trash/恢复/文件管理器/隐藏文件/排序都不要
   在 UI 层分平台；新能力扩展 `Platform` trait 并补三平台实现。
4. **macOS 不得销毁 NSWindow**：macOS 27 + AppKit 有 `_NSTouchBarFinderObservation` KVO 崩溃，
   关闭窗口一律走 `src/ui/window.rs` 的 hide/show，不要改成 `remove_window()`/`drop`。
5. **依赖版本慎动**：`gpui-kit` 1.x 与官方 `gpui` / `gpui_platform` `=0.3.0` 精确锁定
   （无头渲染与测试 harness 依赖版本对齐）；升级或新增依赖前先问用户，并跑完整 check/test。
6. **保持 GPLv3 与上游致谢**：LICENSE、`THIRD_PARTY_NOTICES.md`、README 的 qView 归属不要删。
   About 页按既定决定只做产品介绍，不放 qView 文案与链接。
7. **不要修改本地 qView 参考仓库**（它有独立 `.git`），也不要把 C++ 代码直接翻译进来。
   对齐阶段已结束（2026-12-27）：它只作历史资料，新功能与修复不再对照其实现。
8. **不做导出格式扩展**：WebP 输出已从「另存为」和裁剪覆盖保存中移除（提交 `4bf18f0`），
   WebP 源回退 PNG，由 `overwrite_formats_exclude_webp` 与 `preferred_format_index` 锁定。
   这是产品决策，不要当成缺口补回来。
9. **不做更新检查**：不实现 `updatenotifications`，也不在启动或关于页查询版本。
   2026-12-06 已清掉消息框的 Download 链接通路与词表里的 14 条上游更新文案。
   这是产品决策，不要当成「唯一缺失的设置项」补回来。
10. **不做 rpm 包**：Linux 只出 deb（`bundle-deb.sh`），不写 rpm 构建脚本——没有真机验证条件。
    不要当成打包缺口补回来。
11. **不做原生 Cocoa 右键菜单**：GPUI 没有 context menu API，自绘菜单（`ui/menu.rs` +
    `main_window/context_menu.rs`）已是最终形态，带 AccessKit 角色。不要桥接 NSMenu，
    也不要把这条列为缺口。
12. **色彩故障不得升级为加载失败**：ICC 解析失败、或能解析但建不出变换时，一律按「未标记」
    显示并记 warning，`ColorPipeline::new_lenient` 是唯一入口；不要改回 `new()?` 的严格路径。
    降级结果要写入 `ImageMeta::color_profile_unapplied`，属性面板据此标注「未应用」。
13. **窗口创建是异步任务**：gpui-kit 0.13 起 `open_window` 返回 `Task`，窗口登记/显示必须在
    `cx.spawn` 的任务里完成；不要在同步路径上 `expect` 或阻塞等待。测试里用 `run_until_parked`
    （或 `#[gpui::test]` 里 `.await`）再读 `AppState` 的对话框槽位。

## 5. 平台差异里最容易踩的坑

| 坑 | 现象 | 处理 |
| --- | --- | --- |
| 对话框"关闭"语义不同 | macOS 隐藏复用，Windows/Linux `hide_window` 实际销毁；关掉设置后再也打不开 | 复用缓存句柄前用 `windows/dialogs.rs::dialog_window_alive()` 探测 |
| 窗口内菜单栏只存在于 Windows/Linux | macOS 用系统菜单栏，选项在 macOS 隐藏 | 菜单项在 `src/menu_model.rs` 按 `MenuSurface`/`macos` 分支声明 |
| macOS TCC 授权随重建变化 | ad-hoc 签名重打包后桌面/网络卷权限重新询问，"只能看到一张图" | 读目录失败时应用会提示并给出系统设置路径 |
| Linux 两套后端并存 | 同一份构建在 Wayland 与 X11 下行为不同：X11 没有拖出、Wayland 没有置顶 | `supports_file_drag_out()` / `set_always_on_top()` 都按 `linux.rs` 的 `Session` 判定；后端选择是纯环境判定（`WAYLAND_DISPLAY` 优先），见 `docs/development.md`「平台」 |
| 拖出文件只在 macOS / Wayland 提供 | Windows 后端 `can_start_external_drag()` 恒为 false；给图片挂上拖拽源就只剩「徽标跟着指针走、松手什么也不发生」 | 挂拖拽源前先问 `Platform::supports_file_drag_out()`，别直接调 `on_drag` |

**Windows 安装包的四个不可动项**（`scripts/picViewerApp.iss`）：

1. `AppId` 是升级标识，改了会并排安装；
2. 装进 `{app}` 的 exe 必须**不带版本号**，快捷方式与 ProgID 指向它；
3. 文件关联只写 `OpenWithProgids`/`Capabilities`，扩展名清单由
   `image_document/detect.rs` 的 `SUPPORTED_EXTENSIONS` 单一维护，不要抢默认程序；
4. `scripts/inno/ChineseSimplified.isl` 不能删，且 `[Languages]` 顺序决定默认语言——中文第一。

## 6. 测试与验证

- **默认不主动编译、不主动跑测试**：项目所有者明确要求，改完不必顺手 `cargo build`/`check`/`test`
  （单次构建 2–5 分钟，且会和 IDE 抢锁）。需要验证时由用户明确要求，或确有必要（见下条）。
- **该写的测试仍要写**：新增/修改纯逻辑时按现有模式补测试，只是**不主动执行**。
- **确有必要才运行**：用户要求、排查已报告问题，或改动落在高风险纯逻辑
  （`viewport`/`folder`/`image_document`/`settings`）且无其他验证手段时。
- **feature 门控代码也要过编译**：`examples/snapshot.rs` 带 `#![cfg(feature = "snapshot")]`，
  不开 feature 时是空壳，`--all-targets` 抓不到它的签名落伍。改公开签名后跑
  `cargo check --offline --features snapshot --all-targets`。
- **门禁分层**：`./scripts/check-fast.sh` 跑 fmt + `cargo check --all-targets`（增量约 1 秒）；
  `./scripts/check.sh` 跑完整门禁（fmt / clippy `-D warnings` / snapshot / 全量测试）。
  `./scripts/install-hooks.sh` 装成 pre-push：**每次 push 跑快速门禁**，完整门禁只在 patch 号
  能被 20 整除的版本（7.2.20、7.2.40…）追加。GitHub CI 已在 push/PR 自动跑检查；
  发版仍建议先跑一轮完整门禁，CD 触发方式见 docs/packaging.md。
- **测试文件的平台限制**见 `docs/development.md`「测试与 CI」。写 GPUI 窗口测试
  （`tests/ui.rs` 模式）需要 `init` + `register_global_actions` + `rebind_keys`，并用
  `PICVIEWER_CONFIG_DIR` 指到临时目录；`tests/single_instance.rs` 仅 Unix，
  `tests/menu_bar.rs` 在 macOS 上是 0 例。
- **界面改动**：不做像素基线比对；需要目视确认时跑 `--example snapshot`（macOS/Linux），
  Windows 由用户真机查看。空窗口冒烟：`--example snapshot --features snapshot -- --check`。
- **尽量不截图**：截屏与读图消耗大量 token。行为对照优先读源码；确需视觉规格时才截一次参考窗口，
  界面确认交给用户真机。

## 7. 提交与协作

- **"提交"= 提交并推送**（`git commit` + `git push origin main`），不需要再问是否 push；
  只有明确说「先别推」才只做本地提交。
- **每次提交前递增版本**：`Cargo.toml` 的 `[workspace.package] version` 末位 +1，
  两个 crate 都继承它；手动同步 `Cargo.lock` 里 `picViewerApp` 与 `picviewer-core` 两条。
  一个提交一次递增，不要攒。第三段到 150 后下一次递增进位：第二段 +1、第三段归 0
  （`1.0.150` → `1.1.0`）；major 只在用户明确要求时跳。
- **commit message 用简体中文**（标题一行 + 要点正文）。Windows/Git Bash 下多行中文建议先写
  `.git/COMMIT_MSG_CN.txt` 再 `git commit -F`，提交后删除。
- 一个提交只做一件事；行为变更同步更新 `docs/qview-parity.md` 的「已知差异 / 工程债」。
  变更历史由 `git log` 记录，不另维护清单。
- 远端：`origin` = `https://github.com/ShineByHui/picViewerApp.git`，主分支 `main`；
  CI/CD 工作流跑在 GitHub Actions 上。

## 8. 已知工程坑（Windows 开发机尤其明显）

- **一次 Run 可能 2–5 分钟**：GPUI 泛型单态化 + `opt-level = 1`。已拆 workspace，改 UI 只重编
  应用 crate。配置见根 `Cargo.toml`：`[profile.dev] debug = 1`、`[profile.dev.package."*"] debug = false`。
- **不要在编译中重复触发构建**：会抢 `target\debug\.cargo-build-lock`，后一个直接报「拒绝访问」。
- **不要中途打断构建**：损坏的增量缓存会让 MSVC 报 `LNK2001 anon.llvm...`；
  处理办法是删掉 `target/debug/incremental/picviewer-*` 后重编。
- `cargo test` 会启用 `gpui/test-support`，与 `cargo run` 是两套产物，来回切换各自重编。
- **`error deleting lock file ... .lock: 拒绝访问 (os error 5)` 是杀毒软件句柄竞争，不是代码问题**：
  rustc 删除增量会话锁失败会计为 1 条 warning，控制台出现「generated 1 warning」而无 lint 正文。
  把 `target/` 加入安全软件白名单即可；或设 `CARGO_INCREMENTAL=0`（代价是全量重编）。
  若真是代码警告，console 里会有 lint 正文。
- `target/` 可达 10 GB 量级，`cargo clean` 后首次构建很慢，属正常。

## 9. 上游 qView 参考源码（历史资料，不再作为行为依据）

> **2026-12-27 定案**：功能对齐已完成，后续不再参考 qView。以下路径、基线信息与对照命令
> 仅保留用于查阅历史行为（例如核对某个设置键或文案的出处），不参与新功能、修复或取舍；
> 一切以本项目文档、代码现状与用户需求为准。硬约束 6/7（GPLv3、上游致谢、不修改本地克隆）
> 仍然有效。

| 环境 | 本地 qView 源码 |
| --- | --- |
| Windows | `D:\data\open-source\qView` |
| macOS | `/Users/hui/code/qView` |

常用对照文件：`src/mainwindow.cpp`（窗口/全屏/尺寸）、`src/qvgraphicsview.cpp`（缩放/平移/裁剪）、
`src/qvimagecore.cpp`（扫描/排序/预加载）、`src/settingsmanager.cpp`（默认值与 JSON key）、
`src/actionmanager.cpp`（菜单与 enablement）、`src/qvoptionsdialog.ui`（设置布局与文案）。

**基线是上游 `main`**：本地 macOS 克隆当前 HEAD `b436dff`（2026-10-22，
`Merge pull request #874 ...`），与旧基线 `464506e` 相比 `src/` 零改动；Windows 克隆可能更旧，
以 `git -C <qView 路径> log -1` 为准。注意 `CMakeLists.txt` 里的 `project(qView VERSION 7.0)`
是迁移到 CMake 后没跟着发布更新的历史值，**不能用来判断上游版本**。

更新基线：`git -C <路径> fetch origin && git -C <路径> checkout main`，记录
`git -C <路径> log -1 --format="%h %ad %s" --date=short`，并同步 `docs/qview-parity.md` 表头与本节。

```bash
# macOS
rg "ScalingTwoEnabled|ScrollZoom" /Users/hui/code/qView/src -g '*.cpp'
```

```powershell
# Windows/PowerShell
Select-String -Path D:\data\open-source\qView\src\*.cpp -Pattern "ScalingTwoEnabled|ScrollZoom"
```

上游构建需要 Qt；对照时读源码 + `.ui` 通常就够，不必构建它。

---

**维护约定**：本文件只写"怎么在这里干活"。功能清单与差距表放 `qview-parity.md`，
结构与实现要点放 `architecture.md`，打包放 `packaging.md`，测试细节放 `development.md`。
变更历史看 `git log`。结构、规模或硬约束变化时才改这里。
