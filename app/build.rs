//! Windows 资源：把 `assets/icon.ico` 嵌进 exe（任务栏/资源管理器/窗口图标）。
//!
//! 为什么需要：gpui 的 `gpui_platform_windows::platform::load_icon()` 是
//! `LoadImageW(module, PCWSTR(1), IMAGE_ICON, ...)`，也就是**按资源 ID 1 找 RT_GROUP_ICON**。
//! 仓库之前只有 macOS 的 `assets/icon.icns`，exe 里没有任何图标资源 →
//! `load_icon()` 返回 Err → `unwrap_or_default()` 给一个空 HICON → 窗口/任务栏没图标。
//!
//! 做法：用 mingw 的 `windres` 把 rc 编成 COFF 对象（`.rsrc` 段），
//! 再用 `cargo:rustc-link-arg` 交给链接器合并。不需要额外 crate，也不污染其他平台。
//!
//! 前置：`windres` 在 PATH 里 —— 与链接器 `gcc` 同目录（便携 mingw 的 bin），
//! 走 `cargo win-build` 时本来就要求它在 PATH，所以通常不用额外配置。
//! 找不到 windres 时只打印 warning、不失败（构建仍可继续，只是没图标）。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // 只支持 x86_64（项目实际目标）；其他架构先不嵌，避免 windres 目标参数猜错。
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        println!("cargo:warning=non-x86_64 windows target: skipping icon resource");
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let ico = manifest_dir.join("..").join("assets").join("icon.ico");
    if !ico.exists() {
        println!("cargo:warning=assets/icon.ico missing: skipping icon resource");
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let rc = out_dir.join("rlxmusic_icon.rc");
    let obj = out_dir.join("rlxmusic_icon.o");
    // 绝对路径 + 转义反斜杠，避免 rc 里的字符串解析歧义。
    let ico_escaped = ico.display().to_string().replace('\\', "\\\\");
    // 资源 ID 1 必须和 gpui 的 load_icon() 对齐；图标组进 RT_GROUP_ICON(14)。
    if let Err(e) = std::fs::write(&rc, format!("1 ICON \"{ico_escaped}\"\n")) {
        println!("cargo:warning=failed to write icon rc: {e}");
        return;
    }

    // 依次尝试 `windres` 与 mingw 前缀版本；都找不到就跳过。
    let candidates = ["windres", "x86_64-w64-mingw32-windres"];
    let mut compiled = false;
    for bin in candidates {
        let status = Command::new(bin)
            .arg("-i")
            .arg(&rc)
            .arg("-o")
            .arg(&obj)
            .arg("-O")
            .arg("coff")
            .arg("-F")
            .arg("pe-x86-64")
            .status();
        match status {
            Ok(s) if s.success() && obj.exists() => {
                compiled = true;
                break;
            }
            Ok(s) => println!("cargo:warning={bin} exited with {s}: will try next candidate"),
            Err(_) => continue,
        }
    }
    if !compiled {
        println!(
            "cargo:warning=windres not found (add mingw bin to PATH): exe will have no icon"
        );
        return;
    }
    // 链接器把这枚 COFF 对象当成一个输入文件即可（.rsrc 段会被合并）。
    println!("cargo:rustc-link-arg={}", obj.display());
}
