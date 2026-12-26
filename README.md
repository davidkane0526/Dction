# Dction

原生 Rust + Direct2D 编写的 Windows 键鼠重映射与自动化工具（支持宏录制、文本模板、弹出菜单、系统控制、例外规则、自定义修饰键、DPAPI 加密扩展剪贴板、DKMaterial v1.3.4 材质引擎与 GitHub Releases 自动更新）。

![Dction 主界面](shots/din-main.png)

## 特性

- **键鼠重映射与自动化**：支持全局低级键鼠钩子、长按/二次按键、十多类动作（弹出菜单/文件夹、组合键、屏蔽按键、宏序列录制、模拟输入/粘贴、启动程序、打开网页、创建邮件、区域/窗口截图、系统命令、Dction 控制、扩展剪贴板、运行脚本、变量与条件判断）。
- **多种触发方式**：除按键和鼠标键外，还有鼠标手势、双击修饰键、屏幕角落、按住鼠标键滚动、输入缩写和触控板手势。触控板手势需要精确式触控板，且会与 Windows 自带的同名手势同时发生，要在 Windows 设置里把后者关掉。
- **外部调用**：Dction 运行时，可以从命令行或脚本触发动作：

  ```powershell
  dction.exe --run "动作名称"   # 也可写 #编号
  dction.exe --set 模式=1       # 设置变量
  dction.exe --pause           # 暂停；--resume 恢复
  ```

  退出码：0 成功，1 失败，3 没在运行，4 找不到动作，5 已暂停，6 不允许。在选项里打开后，还能用 `dction://run/动作名称` 网址触发选了“外部调用”的动作。
- **AI 助手（MCP）**：在“选项 → AI 与外部”里打开后，支持 MCP 的 AI 软件可以通过 `dction.exe --mcp` 查看窗口控件、编写和修改动作。默认关闭；AI 写的动作要你启用才会执行，保密内容只给名称。还能查看 Dction 的内存占用、日志和崩溃记录；另外打开“完全权限”后，AI 可以自己启用和执行动作，也能查看其他程序和系统的情况。

  ```powershell
  claude mcp add --scope user dction -- "C:\路径\dction.exe" --mcp
  ```
- **AI 流程文件（`.dction`）**：AI 不能直接连上 Dction 时，可以让它写成文件再导入。在“选项 → 更新与备份 → 导入 → 流程文件”里点“复制写法说明”发给 AI，导入后流程加到当前配置里，先停用，看过后再启用。最简单的一份：

  ```json
  {
    "dction": 1,
    "flows": [
      {
        "name": "保存",
        "trigger": { "keys": "Ctrl+Alt+S" },
        "app": "notepad.exe",
        "steps": [{ "type": "KeyCombination", "keys": "Ctrl+S" }]
      }
    ]
  }
  ```
- **DKMaterial v1.3.4 材质引擎**：通过 Git 子模块静态接入 `davidkane0526/DKMaterial`（`v1.3.4`），支持桌面亚克力（推荐，支持 1.3 玻璃样式与厚度调节）、持久亚克力、光学液态玻璃、Mica、Mica Alt、Aero 毛玻璃与纯色模式；系统不支持时自动降级。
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

想提前用新功能，在“选项 → 更新”里把更新通道换成“测试版”，或到 [全部版本](https://github.com/davidkane0526/Dction/releases) 里下载带 Pre-release 标记的版本。换回“稳定版”不会降级，等更新的稳定版发布后再更新过去。

## 自动发版

| 推送到 | 发布 | 版本号 |
| --- | --- | --- |
| `main` | 稳定版 | 补丁号加一，如 `0.1.9` → `0.1.10`；合并了测试过的 `beta` 时发那个次版本，如 `0.2.0` |
| `beta` | 测试版（Pre-release） | 下一个次版本加序号，如 `0.2.0-beta.1`、`0.2.0-beta.2` |

两个分支都由 GitHub Actions（`CI & Release`）完成：
1. 在 `windows-latest` 运行全部单元测试；
2. 在 `windows-latest`（MSVC）编译 `DKMaterial v1.3.4` 静态库，构建单文件版 `dction.exe` 与安装版 `Dction-Setup.exe`（各带 `.sha256`），并实际安装、卸载一遍；
3. 打 Tag、发布 GitHub Release。稳定版会把新版本号提交回 `main`；测试版的版本号只写进安装包，不改分支。

更新日志标题写稳定版的版本号（如 `## [v0.2.0]`），测试版会用同一节。把 `beta` 合进 `main` 时不要用 squash，否则认不出测试过的版本，需要手动触发并选 `minor`。

## 第三方素材

界面图标来自 [Lucide](https://lucide.dev)，以 ISC 许可证发布；完整声明见 `third_party/LUCIDE-LICENSE.txt`。
