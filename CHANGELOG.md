# Changelog

## [v0.1.1] - 2026-12-23

### Fixed
- 修复系统托盘右键菜单「退出」无响应问题（隐藏到托盘时 Win32 不向不可见窗口派发 `WM_PAINT`，且 `ViewportCommand::Close` 需第二帧驱动）：改为事件回调 + 主线程 1ms 一次性 Win32 Timer 直接调用 `DestroyWindow` 触发安全退出；同时修复隐藏状态下托盘「暂停/恢复」与「显示主窗口」无法及时生效的问题，并禁用左键误弹菜单（左键/双击直接显示主窗口）。
- 升级主窗口 HWND 查找策略为缓存 + `EnumWindows` 精确 PID/标题匹配，避免同名窗口遮蔽。

### Performance / Memory
- **Windows 系统 CJK 字体零拷贝内存映射**：改用只读 `MapViewOfFile` 暴露为 `FontData::from_static`，消除 `std::fs::read` 与 `epaint` 内部 `clone()` 造成的双份 ~24 MB 私有堆内存（预计节省 ~40–48 MB）；移除未使用的 `Ubuntu-Light` 与 `NotoEmoji-Regular` 内嵌回退字体。
- **托盘隐藏休眠回收**：隐藏到托盘时主动分离 `DKMaterial` 伴生表面、清理页面编辑器临时缓存与搜索缓存、收缩 `logs`/`undo_stack` 并调用 `SetProcessWorkingSetSize` 回收非活跃工作集。
- **移除后台空转轮询线程**：托盘（原 40ms）与引擎状态唤醒（原 60ms）全部改为事件驱动，空闲零唤醒；收紧引擎工作线程栈（512 KB）与钩子线程栈（256 KB）。
- **精简依赖与缓冲区**：关闭 `eframe` 未使用的 `accesskit` / `web_screen_reader` 特性；关闭不必要的 OpenGL 深度/模板/多重采样缓冲与窗口持久化；`logs` 改为 `VecDeque`（O(1) 头插，上限 150 条），`undo_stack` 上限收紧至 10 条。

## [v0.1.0] - 2026-12-23

### Added
- 正式更名为 **Dction**，独立 GitHub 仓库与 Release 发布通道（`davidkane0526/Dction`）。
- 自动配置迁移：首次启动检测旧目录 `%APPDATA%\KeyManagerRust\keymanager_config.json` 并迁移至 `%APPDATA%\Dction\dction_config.json`（保留旧目录不删除）；自启动注册表项同步迁移至 `Dction`。
- 接入 **DKMaterial v1.3.1** 原生 Windows 材质引擎（子模块固定 `v1.3.1`）：支持桌面亚克力、持久亚克力、光学液态玻璃、Mica、Mica Alt、Aero 毛玻璃与纯色回退，以及 1.3 玻璃样式、厚度、立体边缘、防发灰强度与不透明度控制（标准窗口使用 `kGlassFlagClientAreaOnly`）。
- 内置 **GitHub Releases 自动更新通道**（WinHTTP + 零依赖 FIPS 180-4 SHA-256 强制校验 + PowerShell 原子替换重启 + 异常自动回滚）：支持启动自动检查、选项页与关于对话框手动检查及一键下载更新。
- 新增 **GitHub Actions 自动递增版本号与发布工作流**（`.github/workflows/ci.yml`）：Linux 测试 + Windows MSVC 静态编译 DKMaterial + 自动 bump 版本并推送 `dction.exe` 与 `dction.exe.sha256` 至 GitHub Releases。
- 新增 `--updated` 启动参数（更新重启后提示当前版本）。

### Changed
- 明确化 `profiles.kps` 导入摘要与报告：当修饰键记录之后存在未解析动作树字节时，Toast 与报告首行直接提示已创建空配置文件及未解析字节数（需要含动作的原版 `.kps` 样本适配）。
- 延续前序 `settings.dat` 修复（`f[2]` 鼠标重映射、`f[3]` 键盘重映射、`f[8]` 暂停标志）与 Din 风格界面布局、间距、弹窗尺寸重构（默认 `1060×740`、最小 `820×580`）。
