# <img src="assets/icon.png" width="32" align="absmiddle" alt="JSysMon icon" /> 极限系统监控 (JSysMon)

一款用 Rust + 原生 Win32 / Direct2D / DirectWrite 编写的轻量级 Windows 系统监控悬浮面板，单文件仅约 **200 KB**，支持托盘常驻、多 DPI 清晰缩放与零第三方 UI 框架依赖。

## 功能特性

- **实时监控**
  - **CPU 占用率**（`GetSystemTimes`）与 **CPU 温度**
  - **GPU 占用率**（PDH `\GPU Engine(*)\Utilization Percentage`，支持 AMD / NVIDIA / Intel，与任务管理器同源）
  - **内存占用率与容量**（`GlobalMemoryStatusEx`）
  - **网络上传 / 下载速度**（`GetIfTable2` 64 位计数，自动过滤回环 / 隧道 / NDIS 过滤层）
  - **磁盘读写速度**（PDH `\PhysicalDisk(_Total)`）
- **双显示模式**：**卡片模式**（进度条 + 48 点实时趋势曲线）与 **紧凑胶囊模式**（双击面板即可切换）
- **界面大小**：支持 **小（85%）/ 中（100%）/ 大（125%）** 三档矢量缩放，自动适配 Per-Monitor DPI v2
- **轻量常驻**：系统托盘图标与动态悬停提示、支持 Explorer 重启自动恢复、单实例运行
- **实用设置**：置顶显示、鼠标穿透、透明度（100% / 90% / 75% / 60%）、刷新间隔（0.5s / 1s / 2s）、开机自启动、边缘吸附拖动与位置重置
- **配置持久化**：自动保存至 `%APPDATA%\jsysmon\config.ini`

## CPU 温度说明

程序按以下安全、无需额外驱动的顺序自动获取 CPU 温度：

1. Windows PDH ACPI 热区（`\Thermal Zone Information(*)\High Precision Temperature` / `Temperature`）
2. **HWiNFO** 共享内存（开启 *Shared Memory Support* 后自动识别）
3. **Core Temp** 共享内存

部分台式机主板在默认非管理员权限下不暴露 ACPI 热区，此时会显示 `--°C`；运行 HWiNFO（开启共享内存）或 Core Temp 即可实时显示温度。

## 使用方法

1. 从 [Releases](../../releases) 下载最新的 `jsysmon.exe`（或解压 `.zip` 包）。
2. 双击运行即可，无控制台窗口、无需安装运行库。
3. **左键拖动**：自由移动悬浮窗并自动吸附屏幕边缘。
4. **双击悬浮窗**：在卡片模式与紧凑模式之间切换。
5. **左键托盘图标**：显示 / 隐藏悬浮窗。
6. **右键悬浮窗或托盘图标**：调整界面大小、透明度、刷新间隔、置顶、鼠标穿透、开机自启动等设置。

## 从源码构建

需要 Rust 工具链（`x86_64-pc-windows-msvc`，建议 Rust 1.85+）：

```powershell
cargo test
cargo build --release
```

构建产物位于 `target\release\jsysmon.exe`。

## 自动发布

推送 `v*` 标签（例如 `v0.1.0`）或在 GitHub Actions 中手动触发 `Release` 工作流，会自动运行测试、编译发布版并创建 GitHub Release（附带 `jsysmon.exe`、`jsysmon-x86_64-pc-windows-msvc.zip` 及 `SHA256SUMS.txt`）。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
