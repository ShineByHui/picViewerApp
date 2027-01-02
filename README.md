# picViewerApp / qView UI 复刻（Rust + GPUI）

用 **Rust 2024 + GPUI** 写成的图片查看器：界面与交互最初对齐
[qView](https://github.com/jurplel/qView)（`main` 分支），功能对齐已基本追平；2026-12-27 起
进入自主演进阶段，后续功能与取舍以本项目自身为准，不再参照上游。默认界面语言简体中文。

- 程序名 / Cargo 包名 / 二进制：`picViewerApp`；lib crate：`picviewer`
- 主要平台：macOS（原生菜单栏、标题栏、快捷键符号）；Windows/Linux 功能面已追平，Windows 已真机走查，Linux 验证仍在补
- 技术栈：`gpui-kit 1.2.0`（官方 GPUI 0.3.0）、Rust edition 2024；Cargo workspace（界面 crate + `crates/core` 纯逻辑 crate）
- 上游参考源码与基线信息见 [AGENTS.md](AGENTS.md) §9（仅作历史资料，新改动不再对照）

> 接手开发请先读 [AGENTS.md](AGENTS.md)（操作手册）；深度文档见下方「文档」。

## 功能亮点

- **格式**：JPEG/PNG/GIF/WebP/TIFF/BMP/ICO，纯 Rust 解码 HEIC/HEIF、JP2/J2K、JXL、AVIF，SVG/SVGZ；EXIF 方向校正。
- **查看**：缩放/平移/原始尺寸/适应窗口，滚轮/拖拽/捏合；GIF/WebP/APNG 逐帧控制；文件夹导航（多种排序、循环、随机）；`L` 放大镜、`E` 取色器（共用放大镜镜片 + 源图坐标与 sRGB HEX/RGB 读数，`C` 复制色值、`Shift+C` 复制整行读数，两者独立开关）。
- **色彩**：读取内嵌 ICC，macOS 走 Display P3 工作色域。
- **文件与系统**：Trash/恢复/重命名、Save Image As（PNG/JPEG）、Open URL、三平台 Open With、Open Recent、多窗口。
- **界面**：对齐 qView 的设置页与快捷键表（上游 36 条 + 1 条裁剪）、自绘右键菜单、Wayland 自绘标题栏。

完整功能清单、与 qView 的差异和工程债见 [docs/qview-parity.md](docs/qview-parity.md)。

## 快速上手

```bash
cargo run --offline                       # 空查看器
cargo run --offline -- docs/demo.jpg      # 带图启动（也可传文件夹）
cargo build --release --offline           # 发布构建
```

运行细节、性能 bench、配置路径、无头截图与测试见 [docs/development.md](docs/development.md)。
依赖走本地镜像，命令一律带 `--offline`。

## 打包

`./scripts/bundle.sh` 按系统自动分派，一条命令出三平台产物，**不需要证书**；
macOS 另有 dmg、Windows 另有 Inno Setup 安装包、Linux 另有 deb。详见 [docs/packaging.md](docs/packaging.md)。
推送 `v<版本>` 标签后由 GitHub Actions 自动打包三平台产物并发布 GitHub Release。

## 文档

| 文档 | 内容 |
| --- | --- |
| [AGENTS.md](AGENTS.md) | AI 代理/新人操作手册：命令、硬约束、提交约定、平台与构建坑、上游对照 |
| [docs/qview-parity.md](docs/qview-parity.md) | 完整功能概览、与 qView 的已知差异、工程债与当前阶段 |
| [docs/architecture.md](docs/architecture.md) | 工程结构、设计说明（窗口/菜单/平台层/解码缓存等）、已知风险 |
| [docs/development.md](docs/development.md) | 运行、性能 bench、配置、无头截图、测试与 CI |
| [docs/packaging.md](docs/packaging.md) | 三平台打包、Windows 安装器、release profile、图标生成 |

## 状态

CI/CD 已落地（push/PR 跑三平台检查，`v<版本>` 标签自动打包三平台产物并发布 GitHub Release）。
Windows 真机走查已完成（2026-11-10），Linux 自动化测试与打包已补齐，真实桌面体验走查仍在收尾；
具体待办见 [docs/qview-parity.md](docs/qview-parity.md) 的「工程债与待办」。

## 致谢与许可

- 上游项目：[qView](https://github.com/jurplel/qView) by jurplel and contributors（GPLv3）。
  本项目的界面文案、菜单结构、快捷键表、设置项、样式与部分资源取自/参照 qView。
- 本项目以 **GPL-3.0-or-later** 发布，见 [LICENSE](LICENSE)。
- 字体：Lato（SIL OFL 1.1）、Material Icons Outlined（Apache 2.0），
  详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
- “qView” 名称与图标归上游作者所有；本项目是用于学习和本地开发的界面复刻，与上游无隶属关系。