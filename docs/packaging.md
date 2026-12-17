# 打包

> 返回 [README](../README.md) · 开发操作见 [development.md](development.md) · 代理约定见 [AGENTS.md](../AGENTS.md)

**不需要任何证书**，也不支持交叉打包；三平台各自在对应系统上用同一 commit 构建，
产物落在 `dist/`（已 gitignore）。

**显示名与身份分离**：用户可见名字是 `PicViewerApp`（标题/About/菜单/plist 显示字段/
安装向导/桌面 entry），身份标识保持 `picViewerApp`（二进制名、.app 目录名、bundle ID、
配置目录、注册表键路径、Inno `AppId`/ProgID、desktop Exec）。Open With 三平台自排除
比较的是身份名或当前 exe 路径，改显示名不影响。开始菜单组文件夹保持身份名以避免
升级时孤儿快捷方式。

| 平台 | 命令 | 产物 |
| --- | --- | --- |
| macOS | `./scripts/bundle-macos.sh` | `dist/picViewerApp.app` |
| macOS（dmg） | `./scripts/bundle-dmg.sh` | `dist/picViewerApp-<版本>-macos.dmg` |
| Linux | `./scripts/bundle-linux.sh` | `dist/picViewerApp-<版本>-linux-<arch>/`、`.tar.gz` |
| Linux（deb） | `./scripts/bundle-deb.sh` | `dist/picviewerapp_<版本>-1_<arch>.deb` |
| Windows | `.\scripts\bundle-windows.ps1`（PowerShell） | `dist\picViewerApp-<版本>-windows-<arch>\picViewerApp-<版本>.exe`、`.zip` |
| Windows（安装包） | `.\scripts\bundle-windows-installer.ps1` | `dist\picViewerApp-<版本>-win64.exe` |

`./scripts/bundle.sh` 按系统自动分派；`PROFILE=debug` 可打调试包，`SIGN=0` 跳过 macOS
ad-hoc 签名。版本号来自 `Cargo.toml`（`APP_VERSION` 单一来源）。macOS 默认只出 `.app`
（分发用 DMG），需要 zip 时加 `MAKE_ZIP=1`；`bundle-dmg.sh` 同样尊重该变量。

DMG 用系统自带 `hdiutil`/`ditto`，不需要第三方工具：默认先跑 `bundle-macos.sh`
再封装（含 Applications 拖拽安装快捷方式，只读压缩 UDZO）；`SKIP_BUNDLE=1` 复用
现有 `dist/picViewerApp.app`。`ditto` 拷贝保留签名与扩展属性。DMG 写好后默认删除
`dist/picViewerApp.app`，避免 Spotlight 搜到一份和 `/Applications` 里重复的 App
（`KEEP_APP=1` 保留，方便再次 `SKIP_BUNDLE=1`）。

## Windows 安装包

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
  **不改用户的现有默认程序**；扩展名清单与 `crates/core/src/image_document/detect.rs` 的
  `is_image_path()` 保持一致，新增可解码格式时两处一起改；
- 卸载时询问是否删除 `%APPDATA%\picViewerApp\settings.json`；
- `AppId` 是升级标识（`518E3881-…`），**不要改**，否则会变成并排安装。
- 未做数字签名：SmartScreen 会提示「未知发布者」，需要用户点「更多信息 → 仍要运行」。
  要做签名得买代码签名证书，再给 ISCC 加 `SignTool` 配置。

## release profile 与各平台细节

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

## GitHub Release 自动打包（CD）

`.github/workflows/release.yml` 在推送 `v<version>` 标签时自动出包并发布 Release，
标签必须与 `Cargo.toml` 的 `version` 完全一致（`verify` job 会拒绝不一致的标签）：

```bash
git tag v7.2.115
git push origin v7.2.115
```

- `package` 三平台并行，先 `cargo fetch --locked` 再运行现有打包脚本（脚本内部仍是 `--offline`）：
  - macOS：`./scripts/bundle-dmg.sh` → `picViewerApp-<version>-macos.dmg`（ad-hoc 签名）
  - Linux：`./scripts/bundle-linux.sh` + `./scripts/bundle-deb.sh` →
    `picViewerApp-<version>-linux-<arch>.tar.gz`、`picviewerapp_<version>-1_<arch>.deb`
  - Windows：`.\scripts\bundle-windows.ps1` + `.\scripts\bundle-windows-installer.ps1 -SkipBuild`
    → `picViewerApp-<version>-windows-x86_64.zip`、`picViewerApp-<version>-win64.exe`
    （runner 用 `choco install innosetup` 安装 ISCC）
- `publish` 汇总全部产物到 `release/`，生成 `SHA256SUMS.txt`，用
  `gh release create --generate-notes` 创建 Release；同名 Release 已存在时改为
  `gh release upload --clobber`。标签带 `-`（如 `v7.3.0-beta.1`）自动标记为 prerelease。
- 手动触发 `Release` workflow（`workflow_dispatch`）只打包并上传 workflow artifact
  （保留 14 天），不创建 Release，适合验证打包链路。
- 仍未做代码签名/公证：macOS 为 ad-hoc 签名，Windows 未签名（SmartScreen 会提示未知发布者）。
  将来配置签名证书时，再加 secrets 与对应的 `codesign` / `notarize` / `signtool` 步骤。