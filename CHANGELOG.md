# Changelog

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
