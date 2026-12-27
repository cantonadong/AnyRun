//! 常驻宿主：只持有热键和托盘图标。
//!
//! 输入法、外壳扩展等都会随界面加载并长期占用内存，所以界面放在独立进程里
//! 按需拉起、闲置退出；界面即使崩溃或卡死，热键依然有效。

use crate::{history, sys, sys::wide, ui};
use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    process::Child,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{
        Input::{Ime::ImmDisableIME, KeyboardAndMouse::*},
        Shell::*,
        WindowsAndMessaging::*,
    },
};

pub const CLASS: &str = "AnyRunHost";
const WM_TRAY: u32 = WM_APP + 1;
const HOTKEY: i32 = 1;

struct Host {
    hwnd: Cell<HWND>,
    hotkey: Cell<bool>,
    taskbar_created: Cell<u32>,
    ui: RefCell<Option<(Child, Instant)>>,
}

// 只在宿主的唯一线程上访问
unsafe impl Sync for Host {}

static HOST: Host = Host {
    hwnd: Cell::new(null_mut()),
    hotkey: Cell::new(false),
    taskbar_created: Cell::new(0),
    ui: RefCell::new(None),
};

impl Host {
    /// 把 `msg` 交给界面进程；没有就拉起一个（启动后自动显示）。
    unsafe fn activate(&self, msg: u32) {
        unsafe {
            if !self.hotkey.get() {
                self.register_hotkey();
            }
            let window = FindWindowW(wide(ui::CLASS).as_ptr(), null());
            if !window.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                AllowSetForegroundWindow(pid);
                let mut reply = 0;
                let sent = SendMessageTimeoutW(window, msg, 0, 0, SMTO_ABORTIFHUNG, 2000, &mut reply);
                if sent != 0 && reply == 1 {
                    return;
                }
            }
            let mut slot = self.ui.borrow_mut();
            if let Some((child, since)) = slot.as_mut() {
                let starting = window.is_null() && since.elapsed() < Duration::from_secs(3);
                if matches!(child.try_wait(), Ok(None)) {
                    if starting {
                        return; // 正在启动，马上就会显示
                    }
                    let _ = child.kill(); // 界面卡死，换一个新的
                    let _ = child.wait();
                }
            }
            *slot = sys::spawn_self(&["--ui"]).map(|c| (c, Instant::now()));
        }
    }

    unsafe fn register_hotkey(&self) {
        let ok = unsafe { RegisterHotKey(self.hwnd.get(), HOTKEY, MOD_ALT | MOD_NOREPEAT, VK_SPACE as u32) };
        self.hotkey.set(ok != 0);
    }

    unsafe fn tray(&self, action: NOTIFY_ICON_MESSAGE, balloon: &str) {
        unsafe {
            let mut n: NOTIFYICONDATAW = zeroed();
            n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            n.hWnd = self.hwnd.get();
            n.uID = 1;
            n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            n.uCallbackMessage = WM_TRAY;
            n.hIcon = LoadImageW(
                GetModuleHandleW(null()),
                1 as _,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            ) as HICON;
            let put = |d: &mut [u16], s: &str| d.iter_mut().zip(s.encode_utf16()).for_each(|(d, s)| *d = s);
            put(&mut n.szTip, "AnyRun (Alt+Space)");
            if !balloon.is_empty() {
                n.uFlags |= NIF_INFO;
                put(&mut n.szInfo, balloon);
                put(&mut n.szInfoTitle, "AnyRun");
            }
            Shell_NotifyIconW(action, &n);
        }
    }

    unsafe fn tray_menu(&self) {
        unsafe {
            let hwnd = self.hwnd.get();
            let menu = CreatePopupMenu();
            let check = if sys::autostart() { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(menu, MF_STRING, 1, wide("显示\tAlt+Space").as_ptr());
            AppendMenuW(menu, MF_STRING | check, 2, wide("开机自启").as_ptr());
            let gray = if history::is_empty() { MF_GRAYED } else { MF_ENABLED };
            AppendMenuW(menu, MF_STRING | gray, 4, wide("清理记录").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 3, wide("退出").as_ptr());
            let mut p = zeroed();
            GetCursorPos(&mut p);
            SetForegroundWindow(hwnd); // 否则点击别处时菜单不会关闭
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, 0, hwnd, null());
            DestroyMenu(menu);
            match cmd {
                1 => self.activate(ui::WM_SHOW),
                2 => sys::set_autostart(!sys::autostart()),
                4 => history::clear(),
                3 => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            trim();
        }
    }
}

/// 把工作集还给系统；隐藏或待机时调用。
pub fn trim() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let host = &HOST;
    unsafe {
        match msg {
            WM_HOTKEY => {
                host.activate(ui::WM_TOGGLE);
                trim();
            }
            ui::WM_SHOW => host.activate(ui::WM_SHOW),
            WM_TRAY => match l as u32 {
                WM_LBUTTONUP => host.activate(ui::WM_SHOW),
                WM_RBUTTONUP => host.tray_menu(),
                _ => {}
            },
            WM_DESTROY => {
                host.tray(NIM_DELETE, "");
                let window = FindWindowW(wide(ui::CLASS).as_ptr(), null());
                if !window.is_null() {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                PostQuitMessage(0);
            }
            m if m != 0 && m == host.taskbar_created.get() => host.tray(NIM_ADD, ""),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

/// 请求退出并等待进程真正结束，便于随后覆盖 exe。
unsafe fn quit_running() {
    unsafe {
        let mut waits = Vec::new();
        for class in [CLASS, ui::CLASS] {
            let window = FindWindowW(wide(class).as_ptr(), null());
            if !window.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                waits.push(OpenProcess(PROCESS_SYNCHRONIZE, 0, pid));
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        for process in waits.into_iter().filter(|p| !p.is_null()) {
            WaitForSingleObject(process, 3000);
            CloseHandle(process);
        }
    }
}

pub fn run(mode: &str) {
    unsafe {
        if mode == "--quit" {
            return quit_running();
        }
        // 互斥量保证单实例；再次运行等同于唤起界面
        CreateMutexW(null(), 0, wide("Local\\AnyRun").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(wide(CLASS).as_ptr(), null());
            if !other.is_null() && mode != "--background" {
                let mut pid = 0;
                GetWindowThreadProcessId(other, &mut pid);
                AllowSetForegroundWindow(pid);
                PostMessageW(other, ui::WM_SHOW, 0, 0);
            }
            return;
        }

        ImmDisableIME(u32::MAX); // 宿主不接受文字输入，不让输入法注入进来
        let inst = GetModuleHandleW(null());
        let class = wide(CLASS);
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        // 需要普通顶层窗口（而非 message-only）才能收到 TaskbarCreated 广播
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("AnyRun").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        HOST.hwnd.set(hwnd);
        HOST.taskbar_created.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        HOST.register_hotkey();
        let warn = if HOST.hotkey.get() { "" } else { "Alt+Space 已被其他程序占用，可点击托盘图标打开" };
        HOST.tray(NIM_ADD, warn);
        if !cfg!(debug_assertions) {
            sys::apply_autostart();
        }
        if mode != "--background" {
            HOST.activate(ui::WM_SHOW);
        }
        trim();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}
