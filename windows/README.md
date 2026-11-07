# Zel Find · Windows

> 0.5.2 为稳定性修订试用版：包含 0.5 的索引/提示/快捷键改进、中文标点处理，以及逐屏 DPI 适配。自动检查与真实硬件验收分别列出。


秒搜仓库的 Windows Rust 版本。Mac 秒搜仍在仓库根目录，Windows 版独立构建。

## 下载与运行

[Windows 0.5.2 试用版下载](https://github.com/tang730125633/miaosou/releases/tag/windows-v0.5.2)

解压后运行 `ZelFind.exe`。程序为 Windows x64 原生窗口应用，不需要安装 .NET 或浏览器运行时。
关闭窗口后收进托盘；托盘右键“退出”完全结束。`Ctrl+Alt+空格` 唤出，快捷键被占用时可用托盘。
登录启动为可选项，在独立设置窗口内自行开启；下载包不会自动开启它。
本次发布为未签名的试用版，不是正式安装器或自动更新包。

## 功能

- 文件名、部分路径、完整路径、全拼与首字母搜索；支持 `/D:/…`、带引号路径和 `file://`。
- 文件/文件夹索引、实时变化监听、周期核对与缓存恢复。
- 相关度、最近修改、文件名排序；文件类型图标与命中高亮。
- 独立搜索范围设置、排除目录、明确的保存/取消流程。
- 文本与常见图片预览；Windows 文件拖放（复制，不移动原文件）。
- GUI 与命令行共用 Rust 查询核心。

原生主界面采用暖灰背景、白色内容区、深绿主按钮。Mac 秒搜的闪电放大镜图标沿用原 MIT 许可，见 `assets/Miaosou-LICENSE.txt`。

## 快捷键

| 操作 | 功能 |
|---|---|
| Ctrl+Alt+空格 | 唤出窗口 |
| Enter / 双击结果 | 打开 |
| Ctrl+Enter | 在资源管理器定位 |
| 空格（选中结果后） | 预览 |
| Ctrl+C（结果列表） | 复制路径 |
| Esc / 关闭窗口 | 收进托盘 |

搜索框始终只搜索文件。右上角“设置范围”打开另一个窗口，其文件夹输入不会改变搜索词。

## 命令行

```powershell
.\zelfind-cli.exe --query "方案" --root "D:\Projects"
.\zelfind-cli.exe --query "fangan" --root "D:\Projects" --sort recent
.\zelfind-cli.exe --query ".md" --root "D:\Projects" --exclude "D:\Projects\Cache"
.\zelfind-cli.exe --query '"C:\Program Files (x86)\Google\GoogleUpdater\updater.log.old"'
.\zelfind-cli.exe --help
```

`--root`、`--exclude` 可重复；`--sort` 支持 `relevance`、`recent`、`name`；`--days N` 限制最近 N 天。
不指定根目录时使用本机配置。完整路径直接读取，不受范围、排除或类型时间筛选限制。

普通查询支持：空格表示全部条件匹配，`|` 表示或，`!` 排除，`*.md` 通配符，`ext:pdf;docx` 后缀组合。

## 从源码构建

要求 Windows x64、Rust stable GNU 工具链、Python 3。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu --profile default
cd windows
.\build.ps1
```

`rust-toolchain.toml` 选择 GNU 工具链。脚本从 Rust 官方工具链复制 LLVM 链接器到忽略提交的 `tools/`，运行测试、Clippy、Release 构建，并嵌入/逐字节验证图标资源。无需单独安装 Visual Studio C++ 工具。

输出：

- `target-delivery/release/zel-find.exe`：窗口版。
- `target-delivery/release/zelfind-cli.exe`：命令行版。

预生成的 `.ico` 已入库，日常构建不需要 Node。只有重新生成图标时才需要 Node.js 与 `sharp`：`npm install --no-save sharp` 后运行 `node scripts/make-icon.cjs`。

## 测试与边界

已在开发 Windows 上执行：42 项自动测试、Clippy 全目标零警告、Release 构建、图标资源验证。覆盖路径、拼音、排序、候选缓存失效、取消、实时文件及目录改名/删除、范围排除、预览边界、拖放文件数据对象和配色对比度。

`ZelFind.exe --render-preview` 可生成自身隐藏窗口的离线布局预览与独立输入框检查；不注册托盘或热键、不显示窗口、不操作桌面。输出中的示例数据不是实际搜索结果。为了不把本机目录带入截图，分享前应检查设置窗口预览。

尚未完成完整的跨 DPI、跨应用拖放、登录自启及 Windows 各版本兼容矩阵。发布不代表这些人工验收已经全部通过。

- 只搜索文件名/路径，不做正文或 AI 语义搜索；拼音使用字典默认读音。
- 最多展示前 300 项，同时报告总匹配数。
- 预览支持 UTF-8/UTF-16LE 文本和 PNG/JPEG/BMP/GIF/WebP；PDF、Office、CAD 仅显示文件信息。大文本截取前 256KB；GIF 是静态帧。
- 排除依赖目录和重解析点；不可访问的位置会跳过。网络磁盘事件可能不完整，周期扫描用于补查。
- 无在线更新服务。开机启动选项由用户自行决定。

## 本机数据

`%LOCALAPPDATA%\ZelFind` 保存 `folders.txt`、`excluded-folders.txt` 、`hotkey.txt` 和按范围区分的 `index-v5-*.bin`。首次可读取旧 RecentFinder 的范围，否则使用用户常用目录。旧版程序不自动删除。

索引与搜索在本地完成。普通搜索不读取文件正文；仅用户主动预览时读取相应内容。`ZEL_FIND_DATA_DIR` 可指定隔离测试目录，不应带入正常启动环境。

## 源码结构

- `src/core.rs`：索引条目、路径识别、查询、拼音和排序。
- `src/engine.rs`：后台扫描、监听、缓存与取消。
- `src/main.rs` / `theme.rs`：Windows 原生窗口与视觉样式。
- `src/settings_window.rs`：独立设置窗口。
- `src/preview.rs` / `preview_window.rs`：只读预览。
- `src/platform.rs`：托盘、登录启动、文件拖放、图标加载。
- `tests/`：真实文件系统与功能回归。

本目录依赖通过 Cargo.lock 固定；原 Mac Swift 实现未被改写。

## 0.5 系列改进

- 无结果原因说明、清除筛选、完整路径未收录时主动加入目录，以及诊断详情。
- 定期核对不依赖消息队列空闲；文件事件按短时间窗口合并，增量缓存空闲 2 秒后保存，持续变化时最长约 30 秒安排保存。扫描在途时不保存不完整快照。
- 缓存按搜索范围和排除项分开；切换范围取消旧扫描。首次可读取同范围的旧 v3 缓存，再核对磁盘。
- 快捷键可修改和恢复默认；先注册、保存新绑定，再释放旧绑定。失败保留旧键。
- 快捷键持久化到本机 hotkey.txt；不会在开发测试时注册或修改用户的实际快捷键。

网络或离线磁盘的底层读取仍可能等待 Windows 自身超时；取消会在读取返回后停止扫描。

## 0.5.2 稳定性检查

- 新增逐屏 DPI 感知与字体/行高重排；初始窗口限制在当前屏幕工作区内。
- 在自身隐藏窗口模拟 100%、125%、150%、200% 缩放与切换，检查字体、行高、搜索文字及光标保持；无用户桌面捕获或输入注入。
- 超过 260 个 UTF-16 单元的真实中文路径完成扫描、关键词与完整路径查询；扩展路径前缀和普通路径共享范围匹配。
- 批量新增/改名/删除后，索引与磁盘结果一致；重复大小写事件不产生重复条目；正常退出刷新待保存变化。
- 快捷键占用/保存失败测试使用模拟注册器，不更改用户系统快捷键。
- 真实双显示器热插拔、真实输入法候选窗，以及不同 Windows 版本的人工兼容矩阵仍未完整验收。此版本继续作为试用版发布。

将来磁盘清理工具可以复用扫描、监听、范围和查询核心；删除、大小统计、保护目录及恢复策略不在本版中。
