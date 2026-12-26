use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_dkmaterial_static)");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    link_resources(&manifest_dir.join("installer/dction.ico"));
    let dk_dir = manifest_dir.join("third_party/DKMaterial");
    if !dk_dir.join("CMakeLists.txt").is_file() {
        println!(
            "cargo:warning=third_party/DKMaterial not found; building without static DKMaterial"
        );
        return;
    }
    let native_dir = manifest_dir.join("native");

    println!("cargo:rerun-if-changed={}", dk_dir.join("CMakeLists.txt").display());
    emit_rerun_for_dir(&dk_dir.join("src"));
    emit_rerun_for_dir(&dk_dir.join("include/DKMaterial"));
    emit_rerun_for_dir(&dk_dir.join("adapters"));
    emit_rerun_for_dir(&native_dir);

    let cmake = find_cmake_exe().expect(
        "未找到 CMake >= 3.20（请安装 Visual Studio C++ CMake 工具或设置 DKMATERIAL_CMAKE）",
    );

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let build_dir = out_dir.join("dkmaterial_build");

    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "ARM64",
        Ok("x86") => "Win32",
        _ => "x64",
    };
    let target_features = std::env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    let crt = if target_features.split(',').any(|f| f == "crt-static") {
        "MultiThreaded"
    } else {
        "MultiThreadedDLL"
    };

    let cfg_status = Command::new(&cmake)
        .arg("-S")
        .arg(&dk_dir)
        .arg("-B")
        .arg(&build_dir)
        .arg("-A")
        .arg(arch)
        .arg(format!("-DCMAKE_MSVC_RUNTIME_LIBRARY={crt}"))
        .arg("-DCMAKE_CXX_FLAGS_RELEASE=/O1 /Ob1 /DNDEBUG /Gy /Gw /GR-")
        .arg("-DDKMATERIAL_BUILD_STATIC=ON")
        .arg("-DDKMATERIAL_BUILD_SHARED=OFF")
        .arg("-DDKMATERIAL_BUILD_TESTS=OFF")
        .arg("-DDKMATERIAL_BUILD_EXAMPLES=OFF")
        .arg("-DDKMATERIAL_INSTALL=OFF")
        .arg(format!(
            "-DCMAKE_PROJECT_DKMaterial_INCLUDE={}",
            native_dir
                .join("glass_style.cmake")
                .display()
                .to_string()
                .replace('\\', "/")
        ))
        .status()
        .unwrap_or_else(|e| panic!("执行 CMake 配置 DKMaterial 失败 ({}): {e}", cmake.display()));
    assert!(cfg_status.success(), "CMake 配置 DKMaterial 失败");

    let build_status = Command::new(&cmake)
        .arg("--build")
        .arg(&build_dir)
        .arg("--config")
        .arg("Release")
        .arg("--target")
        .arg("DKMaterial")
        .arg("--parallel")
        .status()
        .unwrap_or_else(|e| panic!("执行 CMake 编译 DKMaterial 失败: {e}"));
    assert!(build_status.success(), "CMake 编译 DKMaterial 静态库失败");

    let lib_dir = build_dir.join("Release");
    assert!(
        lib_dir.join("DKMaterial.lib").is_file(),
        "编译产物缺失: {}",
        lib_dir.join("DKMaterial.lib").display()
    );

    println!("cargo:rustc-cfg=has_dkmaterial_static");
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=static=DKMaterial");
    for sys_lib in [
        "user32",
        "gdi32",
        "dwmapi",
        "d2d1",
        "comctl32",
        "advapi32",
        "windowsapp",
        "CoreMessaging",
        "dxguid",
        "ole32",
        "oleaut32",
    ] {
        println!("cargo:rustc-link-lib={sys_lib}");
    }
}

/// 把图标和版本信息做成资源放进 dction.exe：文件本身和快捷方式才有图标，
/// 任务管理器等处才按 “Dction” 显示，而不是用文件名。
/// 直接写 `.res`（link.exe 能读），不用另外找 rc.exe。
fn link_resources(ico: &Path) {
    println!("cargo:rerun-if-changed={}", ico.display());
    let ico = std::fs::read(ico).expect("读取 dction.ico 失败");
    let word = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([ico[4], ico[5]]);

    fn entry(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(32u32.to_le_bytes());
        for v in [0xFFFF, kind, 0xFFFF, id, 0, 0, 0x1010, 0x0409, 0, 0, 0, 0] {
            out.extend(v.to_le_bytes());
        }
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }

    // 开头固定是一个空条目
    let mut res = Vec::new();
    res.extend([0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    res.resize(32, 0);
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = 6 + i as usize * 16;
        let (len, from) = (word(e + 8), word(e + 12));
        entry(&mut res, 3, i + 1, &ico[from..from + len]);
        group.extend(&ico[e..e + 12]);
        group.extend((i + 1).to_le_bytes());
    }
    entry(&mut res, 14, 1, &group);
    entry(&mut res, 16, 1, &version_info());

    let path = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("dction.res");
    std::fs::write(&path, res).expect("写入 dction.res 失败");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

/// `VS_VERSIONINFO`。测试版 `0.2.0-beta.13` 的数字版本是 0.2.0.13，与安装包一致。
fn version_info() -> Vec<u8> {
    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }
    fn pad(v: &mut Vec<u8>) {
        v.resize(v.len().next_multiple_of(4), 0);
    }
    /// 一个节点：长度、值长度、类型、名称、值、子节点，各部分按 4 字节对齐。
    fn node(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
        let len = if text { value.len() / 2 } else { value.len() } as u16;
        let mut out = vec![0, 0];
        out.extend(len.to_le_bytes());
        out.extend((text as u16).to_le_bytes());
        out.extend(wide(key));
        pad(&mut out);
        out.extend(value);
        for c in children {
            pad(&mut out);
            out.extend(c);
        }
        let len = out.len() as u16;
        out[..2].copy_from_slice(&len.to_le_bytes());
        out
    }

    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut n = version.split(['.', '-']).filter_map(|p| p.parse::<u32>().ok());
    let mut n = || n.next().unwrap_or(0);
    let (high, low) = (n() << 16 | n(), n() << 16 | n());

    // VS_FIXEDFILEINFO：Windows 程序，没有调试等标志
    let fixed = [0xFEEF_04BD, 0x1_0000, high, low, high, low, 0x3F, 0, 0x4_0004, 1, 0, 0, 0];
    let fixed: Vec<u8> = fixed.into_iter().flat_map(u32::to_le_bytes).collect();
    let strings = [
        ("FileDescription", "Dction"),
        ("FileVersion", &version),
        ("InternalName", "Dction"),
        ("OriginalFilename", "dction.exe"),
        ("ProductName", "Dction"),
        ("ProductVersion", &version),
    ];
    let strings: Vec<_> = strings.iter().map(|(k, v)| node(k, true, &wide(v), &[])).collect();
    // 0409 04B0：英语、Unicode
    let table = node("040904B0", true, &[], &strings);
    let lang = node("Translation", false, &[0x09, 0x04, 0xB0, 0x04], &[]);
    let children = [
        node("StringFileInfo", true, &[], &[table]),
        node("VarFileInfo", true, &[], &[lang]),
    ];
    node("VS_VERSION_INFO", false, &fixed, &children)
}

fn emit_rerun_for_dir(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn find_cmake_exe() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("DKMATERIAL_CMAKE") {
        let p = PathBuf::from(custom);
        if p.is_file() && is_cmake_at_least_3_20(&p) {
            return Some(p);
        }
    }

    let path_cmake = PathBuf::from("cmake.exe");
    if is_cmake_at_least_3_20(&path_cmake) {
        return Some(path_cmake);
    }

    let vswhere =
        PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if vswhere.is_file() {
        if let Ok(out) = Command::new(&vswhere)
            .args(["-latest", "-products", "*", "-property", "installationPath"])
            .output()
        {
            if out.status.success() {
                let install = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !install.is_empty() {
                    let candidate = PathBuf::from(install)
                        .join(r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe");
                    if candidate.is_file() && is_cmake_at_least_3_20(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
    }

    for vs_root in [
        r"C:\Program Files\Microsoft Visual Studio",
        r"C:\Program Files (x86)\Microsoft Visual Studio",
    ] {
        let Ok(years) = std::fs::read_dir(vs_root) else {
            continue;
        };
        for year in years.flatten() {
            let Ok(editions) = std::fs::read_dir(year.path()) else {
                continue;
            };
            for edition in editions.flatten() {
                let candidate = edition
                    .path()
                    .join(r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe");
                if candidate.is_file() && is_cmake_at_least_3_20(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

fn is_cmake_at_least_3_20(cmake: &Path) -> bool {
    let Ok(out) = Command::new(cmake).arg("--version").output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(first_line) = text.lines().next() else {
        return false;
    };
    let Some(ver_str) = first_line.split_whitespace().last() else {
        return false;
    };
    let mut parts = ver_str.split('.');
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor_raw = parts.next().unwrap_or("0");
    let minor: u32 = minor_raw
        .split('-')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (major, minor) >= (3, 20)
}
