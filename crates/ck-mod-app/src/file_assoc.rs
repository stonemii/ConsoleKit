//! 文件 → 系统默认打开它的程序。
//!
//! 场景：拖进来的不是可执行文件（`.html` / `.pdf` / `.md`…），但用户希望看到
//! 「打开它的那个程序」的图标，而不是首字母色块。
//!
//! - macOS：LaunchServices 的 `LSCopyDefaultApplicationURLForURL` 直接给出 `.app` 路径，
//!   再交给 `pe_icon::extract_png` 走现有的 `.icns → sips` 路线。
//! - Windows：`AssocQueryStringW(ASSOCSTR_EXECUTABLE)` 查扩展名关联的 exe，
//!   再走现有的 PE 资源提取（能拿 256px 高清 PNG）。
//! - 其它平台：返回 None，前端回落到首字母色块。
//!
//! 注意这里拿到的是「打开程序的图标」，不是「文件类型图标」：
//! 两个都用 WPS 打开的 .pdf 和 .docx 会显示同一个图标 —— 前端会用扩展名角标补上区分。

use std::path::{Path, PathBuf};

/// 目录/无扩展名的路径没有「关联程序」语义，直接不查。
pub fn default_app_for(path: &Path) -> Option<PathBuf> {
    if !path.exists() || path.is_dir() {
        return None;
    }
    let ext = path.extension()?.to_str()?;
    if ext.is_empty() {
        return None;
    }
    // ext 只有 Windows 分支用得到（mac 直接按 URL 问 LaunchServices）
    #[cfg(not(windows))]
    let _ = ext;

    #[cfg(target_os = "macos")]
    {
        mac::app_for(path)
    }
    #[cfg(windows)]
    {
        win::exe_for_ext(ext)
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        let _ = ext;
        None
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{c_void, CStr};
    use std::path::{Path, PathBuf};

    type CFUrlRef = *const c_void;

    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        /// kLSRolesAll = 0xFFFFFFFF；出错时返回 null，out_error 可传 null
        fn LSCopyDefaultApplicationURLForURL(
            in_url: CFUrlRef,
            in_role_mask: u32,
            out_error: *mut *const c_void,
        ) -> CFUrlRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_length: isize,
            is_directory: bool,
        ) -> CFUrlRef;
        fn CFURLGetFileSystemRepresentation(
            url: CFUrlRef,
            resolve: bool,
            buffer: *mut u8,
            max_buf_len: isize,
        ) -> bool;
        fn CFRelease(cf: *const c_void);
    }

    pub fn app_for(path: &Path) -> Option<PathBuf> {
        let raw = path.to_string_lossy();
        let bytes = raw.as_bytes();
        if bytes.contains(&0) {
            return None;
        }
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                false,
            );
            if url.is_null() {
                return None;
            }
            let app = LSCopyDefaultApplicationURLForURL(url, 0xFFFF_FFFF, std::ptr::null_mut());
            CFRelease(url);
            if app.is_null() {
                return None;
            }
            let mut buf = vec![0u8; 4096];
            let ok = CFURLGetFileSystemRepresentation(app, true, buf.as_mut_ptr(), buf.len() as isize);
            CFRelease(app);
            if !ok {
                return None;
            }
            // 拿到的可能是 Cryptex 里的系统 app（如 Safari），路径存在即可用
            let p = CStr::from_ptr(buf.as_ptr() as *const i8)
                .to_string_lossy()
                .to_string();
            Some(PathBuf::from(p))
        }
    }
}

#[cfg(windows)]
mod win {
    use std::path::PathBuf;

    // 直连 shlwapi：不用 windows crate 的绑定，避免版本间 PLCWSTR 等泛型签名差异。
    // 参数与 ABI 是稳定的系统接口（x64 上 system == C，x86 上是 stdcall）。
    #[link(name = "shlwapi")]
    extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            str_: i32,
            psz_assoc: *const u16,
            psz_extra: *const u16,
            psz_out: *mut u16,
            pcch_out: *mut u32,
        ) -> i32; // HRESULT
    }

    const ASSOCF_NONE: u32 = 0;
    const ASSOCSTR_EXECUTABLE: i32 = 2;

    pub fn exe_for_ext(ext: &str) -> Option<PathBuf> {
        let assoc: Vec<u16> = format!(".{ext}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            // 第一次问长度（返回 S_FALSE，但 pcch 会被填上所需长度，含终止符）
            let mut len: u32 = 0;
            let _ = AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_EXECUTABLE,
                assoc.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut len,
            );
            if len == 0 || len > 32_768 {
                return None;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let hr = AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_EXECUTABLE,
                assoc.as_ptr(),
                std::ptr::null(),
                buf.as_mut_ptr(),
                &mut len,
            );
            if hr < 0 {
                return None;
            }
            let taken = (len as usize).min(buf.len());
            let end = buf[..taken]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(taken);
            let exe = String::from_utf16_lossy(&buf[..end]);
            let p = PathBuf::from(exe.trim());
            // 关联可能指向不存在的旧路径（卸载后残留），存在才算数
            p.is_file().then_some(p)
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn mac_reports_default_app_for_html() {
        let dir = std::env::temp_dir().join(format!("ck-assoc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("probe.html");
        std::fs::write(&f, "<html></html>").unwrap();

        let app = default_app_for(&f);
        assert!(app.is_some(), "应能查到 .html 的默认应用");
        let app = app.unwrap();
        assert!(
            app.to_string_lossy().ends_with(".app"),
            "默认应用应是 .app，实际：{app:?}"
        );
        assert!(app.exists(), "返回的 .app 必须真实存在：{app:?}");

        // 目录 / 不存在的路径直接不查
        assert!(default_app_for(&dir).is_none());
        assert!(default_app_for(&dir.join("nope.html")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
