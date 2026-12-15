# DiskTree 简体中文版

磁盘占用分析工具 [DiskTree](https://github.com/tobi/disktree) 的简体中文本地化，外加一组按日常使用习惯做的体验改进。

> **非官方构建**：本项目由第三方制作，与原作者 Tobi Lütke 无隶属关系，也未获其授权或背书。上游代码与设计版权归原作者所有，本项目遵循上游 MIT 许可证。

- 上游仓库：<https://github.com/tobi/disktree>
- 上游版本：`v0.11.0`（[发布页](https://github.com/tobi/disktree/releases/tag/v0.11.0)）
- 本版：`0.11.0-zh-cn.6`
- 平台：Windows x86_64（单文件免安装 exe）

![主界面](docs/截图-主界面.png)

## 这是什么

DiskTree 把一块磁盘或一个目录画成矩形树图，块的大小代表占用，颜色代表类型，用来快速找出「空间到底被谁吃了」。原版只有英文界面，且操作习惯偏 macOS。

这个分支做了两件事：把所有面向用户的界面文字译成简体中文（用词统一，术语表对照），并按 Windows 的使用习惯补了几处高频操作。

## 功能

### 中文界面

- 标题栏、面包屑、工具栏、扫描统计、图例、右侧栏（选中项／值得一看／已标记／磁盘）、复查页、删除确认与卷选择对话框、帮助浮层、状态提示全部为简体中文。
- 目录名、文件名、路径、快捷键名、`Git` / `MFT` / `GiB` 等技术名词保持原文；占位符与格式参数顺序不变。
- 中文界面同步更新了界面测试的断言，真机截图无缺字方框。

### 体验改进

- **记住上次打开的目录**：关闭再打开，回到上次停留的那一层，而不是每次从用户目录开始。记录文件在 exe 旁边 `last-root.txt`（一行纯文本），整个文件夹搬走记忆跟着走；目录不可写时回退到 `%APPDATA%\disktree\last-root.txt`。
- **双击文件用默认程序打开**：双击色块里的文件（mp4、txt、文档）直接交给系统打开，不必先开资源管理器再点一次；双击文件夹仍是进入该目录。
- **滚轮向上能退出最外层**：在记忆目录处继续上滚，会接着向上扫描并退回上一层，一直可以回到盘符，不再卡在扫描根。
- **面包屑长目录名中间省略**：超长目录名保留首尾，完整路径在右侧栏和悬停提示里。
- **常驻滚动条**：右侧栏列表和帮助浮层的滚动条常驻显示、可直接拖动，内容装得下时不出现，宽度固定不挤文字。
- **帮助浮层宽窗口两列**：窗口够宽时 29 条按键说明排成左右两列，一屏看全。
- **小窗口适配**：900×600 下底部快捷键栏与顶部图例自动折行、帮助浮层内部滚动、右侧栏「选中项」字号降一档把高度让给列表。
- **exe 带版本信息**：属性里能看到产品名、文件版本与版权行，方便区分多个构建。

### 资源管理器右键菜单

`scripts/注册右键菜单.ps1` 在资源管理器里给**文件夹**、**盘符**、**目录空白处**各挂一项「通过 DiskTree 打开」，只写当前用户的 `HKCU\Software\Classes`，不需要管理员权限，也不改系统目录。`scripts/取消右键菜单.ps1` 一键撤销，三项一起清干净。

菜单项带 exe 图标，`MultiSelectModel=Single`（多选时也只开一个窗口）；可用 `-Exe` 指定要挂的 exe，整套文件夹搬走后重跑一次即可。

## 截图对照

| 上游原版（英文） | 本分支（简体中文） |
| --- | --- |
| ![上游](docs/截图-上游英文.png) | ![中文版](docs/截图-主界面.png) |

两张图扫的是同一个测试目录（1440×900 @125%），可以逐块对照文案。

小窗口（900×600）下的折行与侧栏紧凑布局：

![小窗口](docs/截图-小窗口.png)

帮助浮层在宽窗口下排成两列（截的是浮层本身，外部目录不进图）：

![帮助两列](docs/截图-帮助两列.png)

面包屑超长目录名的中间省略：

![面包屑](docs/截图-面包屑.png)

## 下载与使用

- 便携版：到 [Releases](https://github.com/muyueguang/opensource-optimizations/releases) 页下载 `disktree-0.11.0-zh-cn-x86_64-windows.zip`，解压双击 `disktree.exe`，无需安装，不需要管理员权限。仓库里只放源码和文档，不放编译产物。
- 首次启动扫描当前用户目录；之后回到上次停留的目录。
- 常用按键与说明见 [`docs/使用说明.txt`](docs/使用说明.txt)，完整变更见 [`docs/发行说明-0.11.0-zh-cn.6.md`](docs/发行说明-0.11.0-zh-cn.6.md)。
- 想回到用户目录启动：删掉 exe 旁边的 `last-root.txt`。

## 从源码构建

需要 Rust 1.97+、MSVC 工具链（Visual Studio Build Tools 的「使用 C++ 的桌面开发」）与 Windows SDK。

```bash
cargo build --release -p disktree-app
# 产物：target/release/disktree.exe
```

自检：

```bash
cargo test --release      # 72 + 157 + 3 全绿
cargo xtask lint          # rustfmt --check + clippy -D warnings
```

## 与上游的差异

只动界面层，核心逻辑未改：

| 文件 | 改动 |
| --- | --- |
| `crates/disktree-app/src/views.rs` | 界面文案、帮助浮层两列、小窗口折行、侧栏紧凑布局、面包屑省略 |
| `crates/disktree-app/src/state.rs` | 界面文案、双击打开文件、滚轮退出最外层、记忆目录、滚动句柄 |
| `crates/disktree-app/src/location.rs` | 新增：上次目录的读写与回退 |
| `crates/disktree-app/src/ui.rs` | 字号与尺寸常量、帮助卡片宽度 |
| `crates/disktree-app/src/main.rs` | 默认窗口尺寸、`--remember` 参数、模块注册 |
| `crates/disktree-app/src/build.rs` | exe 图标与版本资源（产品名、版本、版权） |
| `crates/disktree-app/src/tests.rs` | 界面断言改为中文，新增滚轮退出与目录记忆测试 |
| `scripts/注册右键菜单.ps1`、`scripts/取消右键菜单.ps1` | 新增：给文件夹／盘符／空白处挂「通过 DiskTree 打开」，只写 HKCU，可撤销 |

上游原始的英文 `README` 保留为 [`README.upstream.md`](README.upstream.md)，未经修改。

## 已知问题

- `last-root.txt` 只读回退（软件放在 Program Files 等不可写目录时改存 `%APPDATA%`）逻辑完备，但尚未在真实只读目录长期验证。
- 帮助浮层的两列切换阈值按逻辑像素判断（≥ 1060px），125% 缩放下 1440 物理像素即进入两列；更窄的窗口维持单列并内部滚动。

## 许可证与致谢

- 上游 DiskTree © 2026 Tobi Lütke，MIT 许可证，见 [`LICENSE`](LICENSE)。
- 本分支同为 MIT 许可证；再分发请保留 `LICENSE` 与版权声明，并注明这是修改过的版本。
- 感谢原作者做出这么好用的工具。
