//! 注册表、启动、图标、剪贴板等系统杂项。

use crate::{everything::Item, history};
use std::{
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
    Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
    System::{
        Com::*,
        DataExchange::*,
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        Memory::*,
        Registry::*,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
    UI::{Controls::ImageList_GetIcon, Shell::*, WindowsAndMessaging::*},
};
use windows_sys::core::GUID;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// ---------- 注册表 ----------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY: &str = r"Software\AnyRun";

fn reg_dword(key: &str, name: &str) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut v as *mut _ as _,
            &mut n,
        )
    };
    (r == 0).then_some(v)
}

fn reg_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut n = size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as _,
            &mut n,
        )
    };
    let len = buf.iter().position(|c| *c == 0)?;
    (r == 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

fn reg_set(key: &str, name: &str, kind: u32, data: *const u8, bytes: usize) {
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            kind,
            data as _,
            bytes as u32,
        );
    }
}

pub fn dark_mode() -> bool {
    reg_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme") == Some(0)
}

pub fn autostart() -> bool {
    reg_dword(APP_KEY, "Autostart") != Some(0)
}

/// 默认开启；用户关闭后记住选择，不会在下次启动时偷偷加回来。
pub fn set_autostart(on: bool) {
    let flag = on as u32;
    reg_set(APP_KEY, "Autostart", REG_DWORD, &flag as *const u32 as _, 4);
    apply_autostart();
}

pub fn apply_autostart() {
    if !autostart() {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide("AnyRun").as_ptr()) };
    } else if let Ok(exe) = std::env::current_exe() {
        let cmd = format!("\"{}\" --background", exe.display());
        if reg_string(HKEY_CURRENT_USER, RUN_KEY, "AnyRun").as_ref() != Some(&cmd) {
            let w = wide(&cmd);
            reg_set(RUN_KEY, "AnyRun", REG_SZ, w.as_ptr() as _, w.len() * 2);
        }
    }
}

// ---------- 启动 ----------

/// 启动本程序的另一个角色，并把前台激活权交给它。
pub fn spawn_self(args: &[&str]) -> Option<Child> {
    let child = Command::new(std::env::current_exe().ok()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if cfg!(feature = "trace") { Stdio::inherit() } else { Stdio::null() })
        .spawn()
        .ok()?;
    unsafe { AllowSetForegroundWindow(child.id()) };
    Some(child)
}

/// 换上当前登录用户的最新环境变量。常驻进程的环境停留在登录时，
/// 不刷新的话，之后新装软件改过的 PATH 对启动的程序不可见。
fn refresh_environment() {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) == 0 {
            return;
        }
        let mut block = null_mut();
        if CreateEnvironmentBlock(&mut block, token, 0) != 0 {
            let mut p = block as *const u16;
            while *p != 0 {
                let len = (0..).take_while(|i| *p.add(*i) != 0).count();
                let entry = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                p = p.add(len + 1);
                if let Some((k, v)) = entry.split_once('=').filter(|(k, _)| !k.is_empty()) {
                    std::env::set_var(k, v); // 此进程只有一个线程
                }
            }
            DestroyEnvironmentBlock(block);
        }
        CloseHandle(token);
    }
}

/// 由短命子进程执行：外壳扩展 DLL 不会留在界面进程里，出错也不影响它。
pub fn helper_main(mode: &str, path: &str) {
    refresh_environment();
    if mode == "--reveal" {
        history::add(path);
        let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
        return;
    }
    let (file, verb) = (wide(path), wide("runas"));
    let dir = path.rsplit_once('\\').map(|(d, _)| wide(&format!("{d}\\")));
    unsafe {
        CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC;
        info.lpVerb = if mode == "--runas" { verb.as_ptr() } else { null() };
        info.lpFile = file.as_ptr();
        info.lpDirectory = dir.as_ref().map_or(null(), |d| d.as_ptr());
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) != 0 {
            history::add(path);
        }
    }
}

/// 按服务注册信息找到 Everything 并启动其客户端。
pub fn start_everything() {
    let image = reg_string(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services\Everything", "ImagePath");
    let exe = image
        .as_deref()
        .and_then(|s| match s.strip_prefix('"') {
            Some(rest) => rest.split('"').next(),
            None => s.split(" -").next(),
        })
        .unwrap_or(r"C:\Program Files\Everything\Everything.exe")
        .to_string();
    let _ = Command::new(exe).arg("-startup").spawn();
}

// ---------- 图标 ----------

pub fn load_icon(item: &Item, px: i32) -> HICON {
    let ext = item.ext();
    let path = wide(&item.path());
    unsafe {
        if ext == "exe" {
            // 直接读 PE 资源，不经过外壳
            let mut icon: HICON = null_mut();
            let mut id = 0u32;
            let n = PrivateExtractIconsW(path.as_ptr(), 0, px, px, &mut icon, &mut id, 1, 0);
            if n != 0 && n != u32::MAX && !icon.is_null() {
                return icon;
            }
        }
        let mut info: SHFILEINFOW = zeroed();
        let mut flags = SHGFI_SYSICONINDEX;
        let (name, attr) = if ext == "lnk" {
            (path, 0)
        } else {
            // 只按类型取图标，不碰磁盘上的文件
            flags |= SHGFI_USEFILEATTRIBUTES;
            if item.is_dir {
                (wide("folder"), FILE_ATTRIBUTE_DIRECTORY)
            } else {
                (wide(&format!("x.{ext}")), FILE_ATTRIBUTE_NORMAL)
            }
        };
        let ok = SHGetFileInfoW(name.as_ptr(), attr, &mut info, size_of::<SHFILEINFOW>() as u32, flags);
        if ok == 0 {
            return null_mut();
        }
        const IID_IIMAGELIST: GUID = GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
        let which = if px <= 32 { SHIL_LARGE } else { SHIL_EXTRALARGE };
        let mut list = null_mut();
        if SHGetImageList(which as i32, &IID_IIMAGELIST, &mut list) < 0 {
            return null_mut();
        }
        ImageList_GetIcon(list as isize, info.iIcon, 1 /* ILD_TRANSPARENT */)
    }
}

/// 缓存键：exe/lnk 每个文件不同，其余按类型共用。
pub fn icon_key(item: &Item) -> String {
    if item.is_dir {
        return "\\".into();
    }
    let ext = item.ext();
    if ext == "exe" || ext == "lnk" { item.path() } else { ext }
}

// ---------- 剪贴板 ----------

pub fn copy_text(owner: HWND, text: &str) {
    const CF_UNICODETEXT: u32 = 13;
    let w = wide(text);
    unsafe {
        if OpenClipboard(owner) == 0 {
            return;
        }
        EmptyClipboard();
        let mem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if !mem.is_null() {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                p.copy_from_nonoverlapping(w.as_ptr(), w.len());
                GlobalUnlock(mem);
                if SetClipboardData(CF_UNICODETEXT, mem as _).is_null() {
                    GlobalFree(mem);
                }
            }
        }
        CloseClipboard();
    }
}
