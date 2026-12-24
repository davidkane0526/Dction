# Dction

原生 Rust + Direct2D 编写的 Windows 键鼠重映射与自动化工具（支持宏录制、文本模板、弹出菜单、系统控制、例外规则、自定义修饰键、DPAPI 加密扩展剪贴板、DKMaterial v1.3.3 材质引擎与 GitHub Releases 自动更新）。

![Dction 主界面](shots/din-main.png)

## 特性

- **键鼠重映射与自动化**：支持全局低级键鼠钩子、长按/二次按键、13 类动作（弹出菜单/文件夹、组合键、屏蔽按键、宏序列录制、模拟输入/粘贴、启动程序、打开网页、创建邮件、区域/窗口截图、系统命令、Dction 控制、扩展剪贴板）。
- **DKMaterial v1.3.3 材质引擎**：通过 Git 子模块静态接入 `davidkane0526/DKMaterial`（`v1.3.3`），支持桌面亚克力（推荐，支持 1.3 玻璃样式与厚度调节）、持久亚克力、光学液态玻璃、Mica、Mica Alt、Aero 毛玻璃与纯色模式；系统不支持时自动降级。
- **内置更新通道**：基于 WinHTTP 直连 GitHub Releases（`davidkane0526/Dction`），支持启动静默检查、手动检查、强制 SHA-256 校验、断点/异常回滚与一键替换重启。
- **配置兼容与迁移**：
  - 首次启动自动从旧目录 `%APPDATA%\KeyManagerRust\keymanager_config.json` 迁移至 `%APPDATA%\Dction\dction_config.json`（保留原目录作为备份）。
  - 支持原版 ATNSOFT Key Manager `settings.dat`（v3/v4，已修正 `paused` / 鼠标与键盘程序化重映射字段偏移）及 `profiles.kps` 名称/修饰键记录导入。
  - > 说明：`profiles.kps` 修饰键记录之后的动作树二进制格式目前尚无含动作的样本可验证，因此暂不会导入其中的动作条目（报告中会明确提示未解析字节数，原文件请妥善保留）。

## 构建

需要 Rust 1.86+；Windows MSVC 构建静态接入 `DKMaterial` 需要 CMake >= 3.20 与 Visual Studio C++ 构建工具。

```bash
git clone --recurse-submodules https://github.com/davidkane0526/Dction.git
cd Dction
cargo test
cargo build --release
```

## 下载

在 [Releases](https://github.com/davidkane0526/Dction/releases/latest) 里二选一：

- `Dction-Setup.exe`：安装版，装到当前用户目录，不需要管理员权限，带开始菜单快捷方式和卸载。
- `dction.exe`：单文件版，放在任意可写文件夹里直接运行。

两种都能在软件里自动更新，配置都保存在 `%APPDATA%\Dction`。

## 自动发版

推送至 `main` 或手动触发 GitHub Actions (`CI & Release Build`) 时：
1. 在 `windows-latest` 运行全部单元测试；
2. 在 `windows-latest`（MSVC）编译 `DKMaterial v1.3.3` 静态库，构建单文件版 `dction.exe` 与安装版 `Dction-Setup.exe`（各带 `.sha256`），并实际安装、卸载一遍；
3. 若当前 `Cargo.toml` 版本对应的 Tag 尚未发布，自动打 Tag、发布 GitHub Release；若已发布，则自动递增补丁版本号（patch）、提交回 `main` 并发布新 Release。

## 第三方素材

界面图标来自 [Lucide](https://lucide.dev)，以 ISC 许可证发布；完整声明见 `third_party/LUCIDE-LICENSE.txt`。
