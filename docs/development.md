# 运行、性能与测试

> 返回 [README](../README.md) · 打包见 [packaging.md](packaging.md) · 代理约定见 [AGENTS.md](../AGENTS.md)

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

### 平台

- macOS、Windows：完整支持。
- Linux：Wayland 与 X11 两种会话都支持，一份构建覆盖两者。后端由本项目自己的 `x11`
  feature 打开（同时转发 `gpui_platform/x11` 与 `gpui_platform/wayland`；
  两者是独立 feature，只开 x11 会丢掉原生 Wayland），不直接用 `gpui-kit/x11`（它只转发 x11）。
- gpui-kit 0.13 起的迁移要点：`open_window` 返回 `Task`，窗口登记与显示都在
  任务里完成（`src/windows/dialogs.rs`、`main_windows.rs`）；测试读对话框槽位前要
  `run_until_parked()`；同一 tick 的重复空窗请求靠 `DialogSlot::pending` /
  `WindowRegistry::main_opening` 合并，带不同文件的请求在 `pending_main_files`
  排队依次开窗（多选打开不丢文件）；Windows 默认编入 D3D11 后端。GPUI 的后端选择是纯环境判定：
  `WAYLAND_DISPLAY` 有值走 Wayland，否则 `DISPLAY` 有值走 X11，两者都没有才落 headless。
  - Wayland 会话：原生后端，拖出可用，置顶无解（没有对应协议）。
  - X11（含只有 XWayland 的会话，例如 `env -u WAYLAND_DISPLAY ./picViewerApp`）：能开窗口、
    置顶可用（EWMH `_NET_WM_STATE_ABOVE`，`libX11.so.6` 运行时 `dlopen`，构建期不链接），
    但没有拖出。
  - 两种会话都由应用自绘标题栏（`src/ui/title_bar.rs`，创建窗口时请求客户端装饰）。X11 下
    若继续用系统标题栏，幻灯片/置顶按钮会一起消失，而 X11 正是置顶唯一生效的会话；没有合成器
    时 GPUI 自动回落服务端装饰，自绘栏随之隐藏，不会出现双标题栏。
  - 两者都没有（例如纯 ssh）：落到 headless——进程活着、没有窗口、也不报错。遇到「双击没
    反应」先看 `echo $XDG_SESSION_TYPE` 与 `WAYLAND_DISPLAY`/`DISPLAY`。
- 平台代码的编译自检（不需要真机）：本机 rustup 已装 Linux 与 Windows target，
  `cargo check --offline -p picviewer-core --target x86_64-unknown-linux-gnu` 与
  `--target x86_64-pc-windows-msvc` 都能跑通，`platform/linux.rs`、`platform/windows.rs`
  的改动不必等真机就能发现类型错误。应用层（`src/`）依赖 GPUI 平台后端，仍只能在目标平台编。
- 同一个 `default-features = false` 还关掉了 `component` 与 `assets`：前者是通用组件库，
  与本项目在 `src/ui/widgets.rs` 里自绘的 macOS 风格控件路线冲突；后者与本项目已有的
  字体加载、SVG 渲染重复。改动这一行前先看这两条理由，不要把默认特性加回来。

需要观察性能时设置 `PICVIEWER_LOG=debug`，会打印目录扫描、preload probe、解码和重采样的耗时。
排查内存时同样开 `debug`：每次装图、停止幻灯片都会输出一行 `cache [...]` 快照
（条目数、缓存/当前图/代理备份/存活图像缓冲数、全局字节数、预算与进程 RSS），可直接对照
「被追踪的图片字节」与「系统实际计入进程的内存」。核显下 GPU 纹理图集也会计入 RSS，
所以 RSS 明显高于 tracked 字节不一定是泄漏。放大后播放 GIF/APNG 时，`debug` 每秒还会输出
一行 `navigator [...]`：key 变化数（即未节流时的 resize 频率，其中动画帧请求数单列）、实际
启动的 resize 频率与被节流挡掉的次数，用来实测导航器缩略图的重建开销。
软件光栅会话（无 `/dev/dri`）下的判读基线：7728×5152 大图连翻 84 张，RSS 稳定在
0.9~1.0 GiB，不再随时间增长。真 GPU 会话纹理落在显存、不进 RSS，所以 RSS 不涨同样不能
当作「没有泄漏」的证据。根因与排查手法见下一节。

拖动、缩放或播放动画时每秒还会输出一行 `render [...]`：实际帧率、平均帧耗时与最差一帧。
两次重绘间隔超过一秒的视为窗口闲置，该段样本丢弃，所以这个数字反映绘制成本而不是被空闲
稀释的平均值。解码、probe、重采样各自有耗时日志，这一行只补帧级别的开销。

## 内存问题：根因与排查

连翻大图时 RSS 能涨到数 GB。真正的原因有两处，都是应用侧的普通 bug，与平台无关：

1. **图集条目没删。** `img()` 把每张 `RenderImage` 传进窗口的 sprite atlas 并一直留着，
   只有 `drop_image` 才移除；而释放路径都在 entity update / defer / spawn 里，那时当前
   窗口已被 `App::windows` 借出，`App::drop_image(image, None)` 遍历不到，条目从未删除。
   每换一张图就留下一条原尺寸纹理（7728×5152 ≈ 152 MB）。修复：待释放纹理入队，在
   `MainWindow::render` 开头用 `&mut Window` 执行，并补一次 `App::drop_image` 覆盖其它
   窗口（队列是进程级的，条目可能属于另一个窗口）。
2. **thread_local 的 Resizer 常驻 scratch。** `fast_image_resize` 把卷积/alpha/超采样
   临时缓冲存在 `Resizer` 自己的字段里，为省重复分配被放进了 `thread_local`，生命周期到
   进程退出。缩放一张 45 MP 图会让每个碰过它的工作线程常驻 152 MB。修复：每次缩放后检查
   `size_of_internal_buffers()`，超过 8 MiB 就 `reset_internal_buffers()`；缩略图与动画帧
   的缓冲远小于阈值，复用照旧。

两者的现场特征都是匿名映射按 151.9 MiB 的整数倍增长。

排查由轻到重：

- `PICVIEWER_LOG=debug`，先看三条现成台账：`cache [...]`（缓存/当前/备份字节 + RSS）、
  `frame ledger`（每秒一行：存活帧数、字节数、已释放但仍被持有的帧 ID 与字节）、
  `memory maps`（Linux，每次装图打印 smaps 的 anon / heap / file-backed 汇总与最大的三个
  匿名映射）。`released-but-held` 里挂着大字节，说明查看器放手了、别处还持有；三者都干净
  而 RSS 仍涨，增长就在分配器或驱动侧。
- 对照 `/proc/self/statm` 的 resident 与 smaps，分清匿名页还是文件映射。
- 仍不收敛就上 `heaptrack`：`heaptrack ./target/debug/picViewerApp 图片`，翻完图正常退出
  （数据要等进程退出才落盘），再 `heaptrack_print -f x.zst -p 0 -a 0 -T 0 -l 1` 只看泄漏
  段。`-l 1` 的调用栈是权威答案：这次就是靠它把 753 MB 定位到
  `resize_bytes -> get_temp_image_from_buffer`。
- 判读平台差异：软件光栅下纹理就是匿名页、计入 RSS，真 GPU 会话纹理在显存。macOS 泄漏的
  是 `MTLTexture`、Windows 是 D3D12 纹理，分别计在显存和「GPU 专用内存」；它们的分配器
  （`MADV_FREE_REUSABLE` / `VirtualFree`）还会主动把死页还给系统。glibc 只在 top chunk 上
  按 `trim_threshold` 归还，多 arena 的空闲页要显式 `malloc_trim`，内核也不替进程收缩
  RSS——`discard_buffer_pages`（madvise）与 `release_free_heap`（malloc_trim）就是为此补
  的两个钩子，也解释了为什么同一处泄漏主要在 Linux 上表现为 RSS 增长。

## 性能冒烟

`cargo run --release --offline --example bench`（目录扫描、6MP 解码、重采样、40px 缩略图解码耗时，
所有耗时取 5 轮中位数以消除桌面背景负载的噪声）。
加 `-- --large` 会额外生成 48MP JPEG 与同尺寸 PNG，测 DCT 代理解码、全图重载/代理升级，以及并发解码与
重采样抢核时的解码耗时（`jpeg-decoder` 内部用 rayon）。macOS 8 核实测：代理约 315ms /
30.5MiB，全图约 273ms / 183.1MiB；两张并行解码约 1.8×，7 个重采样线程同时跑时单张解码
约慢 1.6×。Windows 16 核实测（2026-11-07）：代理约 330ms / 30.5MiB，全图约 340ms /
183.1MiB；15 个重采样线程抢核时单张解码约 1.2–1.5s。PNG 行流式实测（macOS 8 核，
2026-11-08）：流式代理约 505ms / 30.5MiB，全图约 476ms / 183.1MiB（0.94×）——代理与
全图耗时同量级，延迟瓶颈在 zlib 顺序解码，**流式的收益是峰值内存（约 1/6）而非速度**，
与 JPEG 的结论一致；不再做延迟向优化。bench 不走应用启动路径，可用
`RAYON_NUM_THREADS=N` 对比限核效果：16→8 线程对解码吞吐的影响在噪声范围内，
限核的收益是给 UI 线程留核、避免多张并行解码时线程过订。**代理主要省内存而不是解码时间**。

Windows 16 线程（i7-13620H，15.7 GiB，Windows 11，2026-12-30）：`bench` 默认项
scan(name/date) 47.6/54.3 ms（400 项）、decode 6MP 10.5 ms、rotate 31.9 ms、mirror 16.6 ms、
resample 43.4 ms（3000×2000→1920×1280）、thumb 40px 21.8 ms；`--large`：JPEG 代理
581 ms/30.5 MiB、全图 509 ms/183.1 MiB、代理升级 532 ms；两张并行解码 2.11×；
15 个重采样线程抢核时单张解码 1.81 s（3.56× solo）；PNG 行流式 523 ms/30.5 MiB、
全图 387 ms/183.1 MiB（0.74×，耗时仍略高于全图，收益是 1/6 内存）。

### 2026-12-30 四项优化实测（1.0.62–1.0.65）

探针在 core 单测里，需手动运行（默认被 `#[ignore]` 跳过）：

```bash
cargo test --release --offline -p picviewer-core --lib bench_ -- --ignored --nocapture --test-threads=1
```

环境同上（i7-13620H，16 线程，Windows 11，release）。结果：

| 优化 | 实测 |
| --- | --- |
| 1.0.62 属性面板直方图 | 40MP（8000×5000 BGRA）采样中位数 509.5 µs（242–946 µs），现已移出 UI 线程到后台 executor；旧版每帧图表重建（`peak` + 3×`fold` + 3 个 `Vec`）中位数 400 ns。采样离开 UI 线程是主要收益，每帧折叠/分配的原成本在微秒以下（当时图表仍每帧重建 192 个 div；1.0.75 已改为 `canvas` 路径绘制）。 |
| 1.0.63 SVG 显示代理 | 512×512 压力图（1500 圆 + 文本）：首帧 1024 代理 177.5 ms / 4.0 MiB；`load_full`（4096 目标）1.17 s / 64.0 MiB → **快 6.6×、内存降 16×**。代理密度 2×，`zoom × pixel_ratio > 2.2` 时后台升级（100% 屏缩放 >2.2×、200% 屏 >1.1×）。 |
| 1.0.64 色彩管线融合 R/B 交换 | 40MP ProPhoto→sRGB 单步、8 worker：旧路径（整帧两次 R/B 交换 + RGBA 链）49.29 ms → 融合块循环 22.27 ms，**耗时降 54.8%（2.2×）**，逐字节输出一致。 |
| 1.0.65 两段重采样 | **实测发现阈值过低**：40MP→1600×1000（5×）单段 93–97 ms vs 两段 111–120 ms（两段慢约 19%–24%）；倍率扫描 4× 1.41×、5× 1.18×、7× 0.99×、8× 0.93×、9× 0.89×、10× 0.83×、12× 0.74×、20× 0.56×（两段/单段耗时比）。画质：合成高频条纹下 MAE 0.87/255、PSNR 41.22 dB，差异集中在硬边，肉眼基本一致（`target/opt-bench/resample-compare.png`）。已把 `TWO_STAGE_RATIO` 从 3× 上调到 **10×**：常见适配缩小走单段（快约 20%），12× 以上仍用两段（快 26%–44%）。 |

四项中前三项按预期生效；第 4 项的原 3× 阈值对常见的 4–7× 适配缩小是负优化，已修正。
`cargo test --offline --workspace`（2026-12-30）全量通过：513 passed / 0 failed
（core lib 233 项，另有 9 项 `#[ignore]` 不计入，其中 5 项是本节新增的手动性能探针；
应用层与集成测试全部通过）。

### 渲染阶段耗时、render 副作用守卫与面板拆分评估（2026-12-31）

- `PICVIEWER_LOG=debug` 的 `render:` 行带阶段拆分：
  `render: N frame/s, avg X ms (sync Y, panels Z), worst W ms`。`sync` 是一次
  `sync_window_state` 的耗时，`panels` 是侧边栏、属性面板、快捷栏三个元素构建函数之和；
  只在 Debug 日志开启时计时，平时没有时钟开销。
- 实测（debug UI 测试脚手架，1600×1100 JPEG，连续 1.3 秒约 50–90 次重绘）：
  - 属性面板关闭：平均 **0.30 ms**（sync 0.02、panels 0.12）
  - 属性面板打开：平均 **0.61–0.76 ms**（sync 0.04、panels 0.45–0.47）
- **面板拆分结论：暂不拆为独立 Entity。** 面板元素构建占 render 的约 40%（关）/60%（开），但
  debug 脚手架下整帧 render 仍小于 0.8 ms，拆分最多省约 0.45 ms/帧，却要把 sidebar / inspector /
  toolbar 的状态和交互重接到子实体。先靠阶段日志观察；若真机 release 下 `render:` 平均持续
  超过 2 ms 或有可感知掉帧，再按本组数据重启评估。
- **render 只读守卫**：debug 构建累计 `resample_tasks / resample_debounces / proxy_tasks /
  navigator_tasks / thumb_batches / texture_releases`，由
  `tests/ui.rs::steady_repaints_spawn_no_work_or_release_textures`
  在缩略图稳定后连续重绘 8 帧断言不变。缩放、切图、可见缩略图范围变化、2 秒重新校验等
  合法触发仍会递增；守卫只针对稳态重绘。用例在每轮重绘前把侧边栏的校验时间戳锚到当前时刻，
  避免慢机器上 8 帧循环跨过 2 秒重新校验 tick、把一次合法 stat 批计成守卫失败。
  `resample_tasks` 只统计真正 spawn 的后台重采样任务；50 ms debounce 定时器的调度单独记在
  `resample_debounces`，这样 render 在稳态下误调 `schedule_resample`（即使定时器到点后走去重/缓存
  命中而不再 spawn）仍会被守卫发现。正向锚点由现有用例承担：代理升级/降级用例断言 `proxy_tasks`、
  `navigator_tasks`、`texture_releases`、`resample_debounces` 递增，缩放重采样用例断言
  `resample_tasks` 递增，避免计数器接线断掉后守卫仍误通过。
- **基准长期跟踪**：`.github/workflows/bench.yml` 每周日 03:17 UTC 与手动 `workflow_dispatch`
  执行 `bench --large` 和 core 手动探针（`bench_` 过滤），输出上传 artifact 保留 90 天；
  不做 PR 门禁（共享 runner 噪声大）。
- **状态机纯逻辑**：core `workflow.rs` 承载 `LoadState`（token 生成、Decoding→Preparing→Idle、
  取消失效）、`ProxyMigration`（按 token/orientation 清理、失败锁存）与 `CropPhase`/`PreviewLoad`/
  `FullPreview`；core `resample.rs` 提供 `animation_target_within_budget` 与
  `animation_lookahead`。应用侧 `session`、`crop`、`resample_controller` 仅做委托与 GPUI 任务编排。
  裁剪选区几何与历史（`dialogs/crop/geometry.rs`）本就是纯函数且有不依赖 harness 的单测，
  文件夹扫描状态与窗口化任务仍留在应用侧，未做无收益搬迁。

## 配置

```text
macOS   ~/Library/Application Support/picViewerApp/settings.json
Windows %APPDATA%\picViewerApp\settings.json
Linux   ~/.config/picViewerApp/settings.json（或 $XDG_CONFIG_HOME/picViewerApp/）
```

`PICVIEWER_CONFIG_DIR=/some/dir` 可覆盖；删除配置目录可重新体验首次启动 Welcome。
配置文件无法解析时会先重命名为 `settings.json.corrupt-<时间戳>` 再恢复默认设置，并在启动后提示备份位置。

## 无头 UI 截图

```bash
cargo run --offline --example snapshot --features snapshot
```

用 GPUI 的无头渲染器（macOS 走 Metal）把每个界面输出到 `target/screenshots/`（已 gitignore）。
每屏出两张：默认亮色 + `-dark` 暗色——无头测试平台的窗口恒为亮色且不走 AppKit 外观通知，
暗色经 `theme::set_dark_appearance_override` 强制（仅 snapshot feature 编译）。
`snapshot` feature 不进入正式二进制；截图不含原生标题栏，改 UI 后需重跑并肉眼检查。

加 `-- --check` 时不写文件，改为逐屏断言"非空、不是纯色、截图尺寸等于窗口逻辑尺寸 × 缩放因子"
（空窗口/布局尺寸回归会直接失败），CI 的 macOS job 会跑这一项；像素基线与机器字体渲染相关，
因此不做逐像素比对。`tests/ui.rs` 还会断言文件图片与内存图片的右键菜单项及其启用状态。

截图约定（2026-11-13）：尽量不截图——截屏与读图消耗大量 token。行为对照优先读源码；
复刻外部应用外观、确需视觉规格时才截一次参考窗口；本项目界面的目视确认交给用户真机，
不为验证反复截图。

## 测试与 CI

```bash
cargo build
cargo test --workspace --lib   # 单元测试（平台用例按系统条件编译）
cargo test --workspace         # macOS 上 tests/menu_bar.rs 为 0 例（见下）
cargo clippy --all-targets
cargo check --features snapshot --all-targets   # feature 门控 example 的签名回归

./scripts/check-fast.sh        # 每次推送的快速门禁：fmt + cargo check --all-targets（增量约 1 秒）
./scripts/check.sh             # 完整门禁：以上 fmt/clippy/测试/feature 检查一次跑完
./scripts/install-hooks.sh     # 可选：装成 pre-push（每次跑 check-fast，每 20 个版本追加 check.sh）
```

- 本地完整门禁 `scripts/check.sh`：fmt 必须干净、clippy 用 `-D warnings`、
  snapshot feature 能编译、全量测试通过。它太慢，不适合每次推送，所以 pre-push 钩子分层：
  **每次推送先跑 `check-fast.sh`**（格式 + 全 target 编译检查），完整门禁只在 patch 号能被
  20 整除的版本（7.2.20、7.2.40…）追加运行。
- GitHub Actions：`.github/workflows/ci.yml` 在 macOS/Ubuntu/Windows 跑 build/test/clippy/fmt
  （含 `--no-default-features`、snapshot feature 编译检查，以及 macOS/Linux 的无头截图冒烟）和依赖审计；
  `check-cross.yml` 验证 `crates/core/src/platform` 的三目标；`release.yml` 负责 CD
  （见下节与 [packaging.md](packaging.md)）。

- `examples/snapshot.rs` 带 `#![cfg(feature = "snapshot")]`，不开 feature 时不参与编译，
  普通 `--all-targets` 抓不到它对对话框/公开 API 签名的落伍；改签名后跑上面最后一条。

- `tests/menu_bar.rs` 验证窗口内菜单栏，只在 Windows/Linux 有意义——macOS 走原生菜单栏、
  `visible()` 恒为 false，所以文件顶部加了 `#![cfg(not(target_os = "macos"))]`，macOS 上是 0 例。
- `tests/dialogs.rs` 在 macOS 与 Windows/Linux 都运行：macOS 断言隐藏窗口被复用，
  其他平台断言销毁后能重建；无头截图冒烟检查见上文的 `--check`。
- `tests/multi_window.rs` 打开两个真实窗口同时请求同一文件，断言进程级解码只完成一次；
  后续窗口复用 pinned 缓存条目不重复解码；同目录的新窗口复用侧边栏缩略图（attempts 为 0）；
  文件 size/mtime 改变后旧缓存条目被替换，后续窗口看到新像素且不重复解码；
  关闭启动解码的窗口后，新窗口仍能通过共享缓存打开邻图；最后验证 Settings 被销毁后能重建。
  用例手动把测试窗口登记进 `AppState.main_windows`，与 `open_main_window` 的缓存归属一致。
- `tests/ui.rs` 用 GPUI test harness 打开真实窗口，覆盖大图代理升降级（含预缩放纹理尺寸断言，
  `display_texture_size` / `prescaled_install_count` 观察器）、损坏缩略图不逐帧重试
  （`sidebar_thumbnail_attempts` / `sidebar_thumbnail_failures` 观察器）、键盘导航和
  Reload 强制重扫（目录 mtime 不变时仍刷新列表）。Reload 用例限 Unix：std 在 Windows
  上无法打开目录句柄设置时间戳；在禁止 `utimensat` 的沙箱里，该用例与缩略图 TTL 用例
  会跳过而不是报错（普通桌面与 CI 会实际执行）。测试用例会设置进程级环境变量（`PICVIEWER_CONFIG_DIR`），
  因此 `tests/common::init_app` 返回一把进程级互斥锁，调用方必须写成
  `let _serial = init_app(cx, &dir);` 并持有到测试结束；其余单测（400+ 个）默认并行跑。
  改动测试脚手架时不要丢掉这个守卫。
- `tests/settings_edit.rs`、`tests/export_edit.rs`、`tests/window_size_options.rs` 是
  GPUI 接线测试：设置/导出的数值框输入与粘贴必须落到应用后的偏好和编码参数，
  窗口尺寸上下限下拉互相过滤。
- `tests/finder.rs` 走窗口级路径验证文件夹内查找：`⌘F` 打开、输入过滤、回车跳到匹配，
  以及无匹配时空回车与 Esc 都不改变当前图片。
- 自动化测试不得弹出系统窗口：选片复制在后台打开 `Kept` 文件夹的 reveal 在测试执行器
  （`background_executor().is_test()`）下自动关闭（`main_window/culling/batch.rs`），
  因此 `tests/culling.rs` 用 Enter 驱动总结页也不会在桌面弹出资源管理器 / 访达窗口；
  以后新增「完成后打开文件夹 / 外部应用」一类副作用时，同样要在测试执行器下跳过。
- `tests/single_instance.rs`（仅 Unix）用真实子进程验证单实例转发：父测试持有 socket，
  子进程是同一个测试二进制加一个 `#[ignore]` 探针，转发参数后退出；另测崩溃残留 socket
  的回收，以及 socket 路径上是普通文件时不会被删除。
- Linux 平台层单测（`crates/core/src/platform/linux*.rs`）覆盖：会话能力门控（Wayland 拖出 /
  X11 置顶 / headless）、XDG 配置/缓存/下载目录解析、隔离 `XDG_DATA_HOME` 的回收站往返、
  zenity/kdialog 参数构造与假可执行文件端到端、临时 XDG data 目录下 `.desktop` 的发现/过滤/启动；
  真实桌面下的回收站、Open With 列表与窗口交互仍需真机走查。
- `tests/i18n.rs` 扫描源码中的 `t("…")` 等字面量（含 `t(` 后换行的调用），守护简中
  翻译表不缺词条、十种完整词表（简繁中文与 de/fr/ja/es/ru/pt_BR/it/ko）与英文源文案
  全量同步，以及语言列表里每种语言都有非空词表；
  `tests/viewer_flow.rs` 做目录扫描 → 解码 → 变换 → 动画的跨模块集成检查。
- 本机（macOS 27）已通过 `cargo build`、`cargo test --lib`、无头截图与 `./scripts/bundle.sh`；
  Windows 真机走查已完成（2026-11-10，含回收站、窗口内菜单栏与暗色主题；此前 11-06
  已做亮色 150% DPI 视觉走查），Linux Wayland 自绘标题栏与 zenity 对话框已真机验证
  （2026-11）；Linux 回收站已有隔离 `XDG_DATA_HOME` 的自动往返测试，真实桌面回收站、
  窗口内菜单栏与暗色主题仍待补验。
- 纯逻辑（视口/窗口尺寸、排序、重采样、导出编码、i18n、ICC 模式映射）有单测；
  导航器缩略图对动画帧做 100ms 节流（切图/旋转/密度变化不受限，另有定时补一次
  重建保证暂停动画停在末帧），判定函数与每秒聚合的 debug 计数在 `navigator.rs` 内嵌单测；
  100ms 已实测确认（2026-11，60fps APNG、1600×1200、放大播放）：帧请求 ~55/s，
  节流后稳定 10/s、其余 ~45/s 被挡，无自旋、定时补帧正常；缩略图 10fps 预览视觉可接受，
  且常见 GIF 多为 10–20fps（100ms 只对更高帧率内容生效），维持 100ms；
  GPUI 交互仍需真机验证。
- 色彩：2026-11 在 qcms 管线下用 sRGB 色块图与 Display P3 色块图对比 qView 截图，P3 层标记后
  八个色块逐通道一致（误差 ≤1），宽色域 P3 原色也一致。2026-12 换成 moxcms 后只跑过编译与
  逻辑测试，**色块/截图对比尚未复测**（误差数值不再有实测依据）。数学层面有平台无关的
  `srgb_and_display_p3_round_trip`：sRGB 纯红转 P3 得到 (234, 51, 35)，再转回误差 ≤2；
  无头渲染走 `use_srgb_working_space()`，不做 P3 转换。
- `.github/workflows/ci.yml` 在 macOS/Ubuntu/Windows 跑 build/test/clippy/fmt，
  macOS/Linux 还跑无头截图冒烟（Linux 依赖 `mesa-vulkan-drivers` 的软件 Vulkan，无需显示器）；
  `check-cross.yml` 额外验证 `crates/core/src/platform` 的三目标编译；
  `release.yml` 在 `v*` 标签或手动触发时打包三平台并发布 GitHub Release。
  Linux 需要 `libfontconfig`、`libfreetype`、`libwayland`、`libx11`、`libx11-xcb`、
  `libxcb1`、`libxcb-shape0`、`libxcb-xfixes0`、`libxkbcommon`、`libxkbcommon-x11`、
  `libvulkan`、`libgl1-mesa`、`mesa-vulkan-drivers`、`pkg-config`（deb 另需 `dpkg-dev`）。
- workflow 配置已补齐，但尚未在真实 GitHub runner 上跑过；首次推送后确认各 job 与 CD 产物。
- CD：`git tag v<Cargo.toml 版本>` 后推送标签即可。`release.yml` 先校验 tag 与 `Cargo.toml`
  版本一致，再并行打包（macOS DMG、Linux tar.gz + deb、Windows 便携 zip + Inno 安装包），
  最后生成 `SHA256SUMS.txt` 并创建/更新 GitHub Release；tag 含 `-` 自动标 prerelease，
  `workflow_dispatch` 只跑打包、不建 Release。三平台产物均未做代码签名/公证。
  打包脚本内部仍是 `cargo build --release --offline`，因此 workflow 先执行
  `cargo fetch --locked` 把依赖预取到 runner 的 Cargo 缓存。
- 依赖检查：`deny.toml` + CI 的 `cargo-deny` / `cargo-audit`。`cargo-deny` 直接在 runner 上运行
  （`dtolnay/rust-toolchain@stable` + `taiki-e/install-action@v2` 安装 0.22.2 预编译二进制），
  不再用 `EmbarkStudios/cargo-deny-action` 的 Docker 容器：其镜像只带 Rust 1.85.0 的 musl
  工具链，与 `rust-toolchain.toml` 的 `stable` 不匹配，每次都要在容器内联网下载整条工具链，
  2026-12-19 复跑时下载失败。工具链由 `rust-toolchain.toml` 固定到 stable（≥ 1.100：GPUI 宏 crate `gpui-pre-macros` 0.3.16 用到 1.100 稳定的 `str::trim_prefix`）。
- gpui-kit 1.0.0 起 `gpui-pre` feature 名保留，但底层从 `gpui-pre =0.3.16` 切到官方
  `gpui =0.3.0` / `gpui_platform =0.3.0`。本项目只用了 `gpui_kit` 重导出与测试 harness，
  源码无需改动，只需同步 `Cargo.toml` 的依赖与 feature 转发（`Cargo.lock` 一并更新）。