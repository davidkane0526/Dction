# Changelog

## [v0.1.7] - 2026-12-24

### Changed
- 菜单、对话框和通知的阴影重做：更淡、更柔和，只往下落，不再四周一圈灰边。

## [v0.1.6] - 2026-12-24

### Changed
- **界面改用 Win32 + Direct2D 重写**，不再使用 egui 和 OpenGL。程序体积从约 5.4 MB 降到约 2.3 MB，材质直接由系统合成。
- 弹出动作菜单改为独立窗口，主窗口收进后台时也能弹出，支持方向键和助记键。
- 动作编辑器切换动作类型时，已填的参数会保留。

### Fixed
- 录制按键序列时，“停止录制”按钮点了没用，只能按快捷键停止。
- 录制结束后马上再按刚才录过的键，松开会被吞掉，造成卡键。
- 同时读写剪贴板时程序可能崩溃。

## [v0.1.5] - 2026-12-23

### Added
- 选项里新增“显示托盘图标”。隐藏后再次运行 Dction 即可打开窗口。

### Changed
- 托盘右键菜单改为自绘，与主窗口使用同一套材质、主题和图标。
- 正文字号、行高、分组间距和开关整体放大，侧栏导航间距加大；界面缩放恢复为 100%。

### Fixed
- 修复首次打开窗口时没有材质：窗口等材质就绪后再与它同时出现，暂时挂载失败时会自动重试，不再直接退回纯色。

## [v0.1.4] - 2026-12-23

### Changed
- 侧栏、标题栏与内容区改用同一层材质，去掉中间的分隔线；“表面不透明度”现在作用于整个窗口。
- 界面整体缩小到 90%。

### Fixed
- 修复小字号中文按钮与标签发糊：16 以下的中文不再使用粗体。

## [v0.1.3] - 2026-12-23

### Changed
- **重写全部界面与控件**：自绘标题栏、侧栏导航、动作页、动作编辑器、例外规则、修饰键、扩展剪贴板、日志、选项、所有对话框与弹出菜单；统一按钮、输入框、开关、下拉、滑块、键帽等控件的尺寸、圆角、配色与焦点样式，图标改用 Lucide。
- 深浅两套配色重新校准，正文与控件文字对比度由单元测试保证不低于 4.5:1。
- DKMaterial 升级到 v1.3.3，窗口与弹出菜单共用同一套材质设置。
- 静态链接 VC++ 运行库，电脑上不再需要预装 VC++ Redistributable。
- 缩短三个动作类型的英文名称。

### Added
- **安装版 `Dction-Setup.exe`**：装到当前用户目录，不需要管理员权限，带开始菜单快捷方式和卸载；与单文件版 `dction.exe` 一同发布，两者都支持内置自动更新。
- `Ctrl+F` 聚焦搜索，动作树支持方向键与空格操作。
- 启动参数 `--preview`（不装钩子、不进托盘、不写注册表）与 `--theme light|dark`，用于查看界面。

## [v0.1.2] - 2026-12-23

### Added
- **完整解析原版 `profiles.kps` 配置文件、动作与应用例外规则**：基于真实 `.kps` 样本与反编译结果实现 `Manager` 对象类型索引表、`Settings` 活动配置流 ID、`ClipboardActions` 剪贴板流排除（避免误导入或误报孤立流）、`Limitations` 应用例外规则（含 `OnlyIn` / `ExceptIn`、程序路径 / 文件夹 / 窗口标题三类条目及重名自动去重与完全相同规则复用），以及 Profile 动作树条目解析。
- **支持导入的原版动作类型与触发条件**：完整迁移 `KeyCombination`（type=3，含鼠标内部扫描码与键盘 extended 位）、`LaunchProgram`（type=6，含 Win32 `SW_*` 显示模式与参数）与已验证签名的 `SystemCommand`（type=9，显示器关闭），以及 53 字节通用触发/条件块（修饰键、长按拍数、二次按键、Caps/Num/Scroll Lock 与全屏条件、应用例外关联）；导入后自动切换到新导入的活动配置文件。
- **安全与零静默丢失保障**：未在样本中验证载荷格式的动作类型（如 12/14 及未知 `SystemCommand` 载荷）、越界例外索引（安全禁用）、非零未知条件扩展字节、非空修饰键记录与尾随数据均显式写入迁移报告并标记 `Partial`，绝不猜测执行或静默丢弃。

### Fixed
- 修复 `settings.dat` 布局识别 `detect_settings_layout` 在 `LayoutBoolAt4` 且粘贴延时为 0 时可能误判为 `LayoutBssBoolAt6` 的边界问题。
- 更新原版迁移对话框提示文案，明确 `profiles.kps` 会迁移配置文件、已支持动作与应用例外规则。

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
