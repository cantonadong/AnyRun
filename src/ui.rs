//! 搜索界面：按需启动，隐藏闲置一段时间后整个进程退出。

use crate::{everything, everything::Item, history, host::trim, rank, shadow::Shadow, sys, sys::wide};
use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{Com::*, DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
    UI::{
        Controls::{EM_GETSEL, EM_REPLACESEL, EM_SETSEL},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

pub const CLASS: &str = "AnyRunWindow";
const WM_NEXT_QUERY: u32 = WM_APP + 2;
pub const WM_SHOW: u32 = WM_APP + 3;
pub const WM_TOGGLE: u32 = WM_APP + 4;
const TIMER_QUERY: usize = 1;
const TIMER_ICONS: usize = 2;
const TIMER_EXIT: usize = 3;
/// 隐藏这么久没再用就退出，把输入法、外壳组件占的内存全部归还。
/// 冷启动只要十几毫秒，所以不必久留。
const IDLE_EXIT_MS: u32 = 15_000;

// 尺寸均为 96 DPI 下的像素
const WIDTH: i32 = 680;
const SEARCH_H: i32 = 60;
const ROW_H: i32 = 50;
const PAD: i32 = 8;
const ICON: i32 = 32;
/// 列表最多同时显示的行数，超出的滚动查看。
const MAX_ROWS: usize = 10;
/// 滚轮一格滚动的行数。
const WHEEL_ROWS: isize = 3;

const NO_EVERYTHING: &str = "Everything 未运行，按 Enter 启动";
const NO_RESULT: &str = "没有找到匹配的结果";
const NO_RECENT: &str = "还没有使用记录";

struct App {
    shadow: Shadow,
    hwnd: Cell<HWND>,
    edit: Cell<HWND>,
    edit_proc: Cell<WNDPROC>,
    composing: Cell<bool>,

    dpi: Cell<i32>,
    dark: Cell<bool>,
    font_input: Cell<HFONT>,
    font_name: Cell<HFONT>,
    font_path: Cell<HFONT>,
    font_glyph: Cell<HFONT>,
    brush_bg: Cell<HBRUSH>,

    /// 每次输入变化加一；回复里的旧序号直接丢弃。
    generation: Cell<u32>,
    stage: Cell<usize>,
    /// 输入已变但还没开始查询 / 查询已发出但结果未到。
    dirty: Cell<bool>,
    in_flight: Cell<bool>,
    /// 结果到达前按下的回车，等新结果出来再执行，避免打开旧的选中项。
    deferred: Cell<Option<&'static str>>,
    query: RefCell<String>,
    /// 当前显示的是“最近使用”而不是搜索结果。
    recent: Cell<bool>,
    /// 使用记录，每次唤起时重新读取。
    history: RefCell<Vec<Item>>,
    pending: RefCell<Vec<Item>>,
    items: RefCell<Vec<Item>>,
    status: Cell<&'static str>,
    selected: Cell<usize>,
    top: Cell<usize>,
    /// 当前屏幕放得下的行数。
    fit: Cell<usize>,
    wheel: Cell<i32>,
    mouse: Cell<(i32, i32)>,
    icons: RefCell<Vec<(String, HICON)>>,
}

// 程序只有一个线程；借用都很短，不跨越会派发消息的 Win32 调用。
unsafe impl Sync for App {}

static APP: App = App {
    shadow: Shadow::new(),
    hwnd: Cell::new(null_mut()),
    edit: Cell::new(null_mut()),
    edit_proc: Cell::new(None),
    composing: Cell::new(false),
    dpi: Cell::new(0),
    dark: Cell::new(false),
    font_input: Cell::new(null_mut()),
    font_name: Cell::new(null_mut()),
    font_path: Cell::new(null_mut()),
    font_glyph: Cell::new(null_mut()),
    brush_bg: Cell::new(null_mut()),
    generation: Cell::new(0),
    stage: Cell::new(0),
    dirty: Cell::new(false),
    in_flight: Cell::new(false),
    deferred: Cell::new(None),
    query: RefCell::new(String::new()),
    recent: Cell::new(false),
    history: RefCell::new(Vec::new()),
    pending: RefCell::new(Vec::new()),
    items: RefCell::new(Vec::new()),
    status: Cell::new(""),
    selected: Cell::new(0),
    top: Cell::new(0),
    fit: Cell::new(MAX_ROWS),
    wheel: Cell::new(0),
    mouse: Cell::new((0, 0)),
    icons: RefCell::new(Vec::new()),
};

struct Palette {
    bg: u32,
    text: u32,
    dim: u32,
    select: u32,
    line: u32,
}

// COLORREF = 0x00BBGGRR
const DARK: Palette = Palette { bg: 0x262322, text: 0xF2F2F2, dim: 0xA09C9A, select: 0x4A4240, line: 0x3C3836 };
const LIGHT: Palette = Palette { bg: 0xFAF9F9, text: 0x1C1A1A, dim: 0x74706E, select: 0xEFE6E1, line: 0xE4E2E1 };

impl App {
    fn colors(&self) -> &'static Palette {
        if self.dark.get() { &DARK } else { &LIGHT }
    }

    fn px(&self, v: i32) -> i32 {
        v * self.dpi.get().max(96) / 96
    }

    // ---------- 显示 / 隐藏 ----------

    unsafe fn show(&self) {
        unsafe {
            let hwnd = self.hwnd.get();
            KillTimer(hwnd, TIMER_EXIT);
            let mut pt = zeroed();
            GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96);
            GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            self.apply_style(dx as i32);

            self.reset();
            self.history.replace(history::load());
            SetWindowTextW(self.edit.get(), wide("").as_ptr());
            let work = mi.rcWork;
            let w = self.px(WIDTH);
            let y = work.top + (work.bottom - work.top) / 6;
            let room = work.bottom - y - self.px(SEARCH_H + PAD * 4);
            self.fit.set((room / self.px(ROW_H)).clamp(3, MAX_ROWS as i32) as usize);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                work.left + (work.right - work.left - w) / 2,
                y,
                w,
                self.height(),
                SWP_NOACTIVATE,
            );
            self.layout_edit();
            self.update_shadow();
            self.shadow.show();
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(self.edit.get());
        }
    }

    unsafe fn hide(&self) {
        unsafe {
            if IsWindowVisible(self.hwnd.get()) == 0 {
                return;
            }
            ShowWindow(self.hwnd.get(), SW_HIDE);
            self.shadow.hide();
            self.reset();
            // 待机时不持有任何结果和图标，并把工作集还给系统
            self.pending.replace(Vec::new());
            self.items.replace(Vec::new());
            self.history.replace(Vec::new());
            self.clear_icons();
            SetTimer(self.hwnd.get(), TIMER_EXIT, IDLE_EXIT_MS, None);
            trim();
        }
    }

    unsafe fn reset(&self) {
        unsafe {
            KillTimer(self.hwnd.get(), TIMER_QUERY);
            KillTimer(self.hwnd.get(), TIMER_ICONS);
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        self.query.borrow_mut().clear();
        self.recent.set(false);
        self.dirty.set(false);
        self.in_flight.set(false);
        self.deferred.set(None);
        self.wheel.set(0);
        self.items.borrow_mut().clear();
        self.status.set("");
        self.selected.set(0);
        self.top.set(0);
    }

    unsafe fn clear_icons(&self) {
        for (_, icon) in self.icons.replace(Vec::new()) {
            unsafe { DestroyIcon(icon) };
        }
    }

    unsafe fn apply_style(&self, dpi: i32) {
        unsafe {
            let hwnd = self.hwnd.get();
            let dark = sys::dark_mode();
            if self.brush_bg.get().is_null() || dark != self.dark.get() {
                self.dark.set(dark);
                DeleteObject(self.brush_bg.replace(CreateSolidBrush(self.colors().bg)));
                let v = dark as i32;
                DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &v as *const _ as _, 4);
            }
            if dpi != self.dpi.get() {
                self.dpi.set(dpi);
                self.clear_icons();
                for (slot, face, size) in [
                    (&self.font_input, "Segoe UI", 24),
                    (&self.font_name, "Segoe UI", 16),
                    (&self.font_path, "Segoe UI", 12),
                    (&self.font_glyph, "Segoe MDL2 Assets", 20),
                ] {
                    let mut lf: LOGFONTW = zeroed();
                    lf.lfHeight = -self.px(size);
                    lf.lfWeight = 400;
                    lf.lfCharSet = DEFAULT_CHARSET;
                    lf.lfQuality = CLEARTYPE_QUALITY;
                    for (d, s) in lf.lfFaceName.iter_mut().zip(face.encode_utf16()) {
                        *d = s;
                    }
                    DeleteObject(slot.replace(CreateFontIndirectW(&lf)));
                }
                SendMessageW(self.edit.get(), WM_SETFONT, self.font_input.get() as usize, 0);
            }
        }
    }

    fn height(&self) -> i32 {
        let rows = self.items.borrow().len().min(self.fit.get()) as i32;
        let body = if rows > 0 {
            rows * ROW_H + PAD * 2
        } else if !self.status.get().is_empty() {
            ROW_H
        } else {
            0
        };
        self.px(SEARCH_H) + self.px(body)
    }

    unsafe fn layout_edit(&self) {
        unsafe {
            let dc = GetDC(self.edit.get());
            let old = SelectObject(dc, self.font_input.get());
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            ReleaseDC(self.edit.get(), dc);
            let (x, h) = (self.px(56), tm.tmHeight);
            MoveWindow(
                self.edit.get(),
                x,
                (self.px(SEARCH_H) - h) / 2,
                self.px(WIDTH - 20) - x,
                h,
                1,
            );
        }
    }

    unsafe fn update_shadow(&self) {
        unsafe { self.shadow.update(self.hwnd.get(), self.colors().bg, self.dark.get(), self.dpi.get()) };
    }

    unsafe fn refresh(&self) {
        unsafe {
            let hwnd = self.hwnd.get();
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                self.px(WIDTH),
                self.height(),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            self.update_shadow();
            InvalidateRect(hwnd, null(), 0);
            SetTimer(hwnd, TIMER_ICONS, USER_TIMER_MINIMUM, None);
        }
    }

    // ---------- 查询 ----------

    unsafe fn start_query(&self) {
        unsafe {
            self.dirty.set(false);
            let text = window_text(self.edit.get()).trim().to_string();
            // 只多了空格之类的改动，结果不会变，不必再查
            if !text.is_empty() && text == *self.query.borrow() && self.status.get().is_empty() {
                self.run_deferred();
                return;
            }
            let empty = text.is_empty();
            self.query.replace(text);
            self.begin(false);
            if empty {
                self.show_results(Vec::new(), "");
            } else {
                self.send_stage();
            }
        }
    }

    unsafe fn show_recent(&self) {
        self.begin(true);
        let items = self.history.borrow().iter().filter(|i| history::exists(i)).cloned().collect();
        unsafe { self.show_results(items, NO_RECENT) };
    }

    fn begin(&self, recent: bool) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.stage.set(0);
        self.in_flight.set(true);
        self.recent.set(recent);
        self.pending.borrow_mut().clear();
    }

    fn query_id(&self) -> u32 {
        self.generation.get().wrapping_mul(4).wrapping_add(self.stage.get() as u32)
    }

    unsafe fn send_stage(&self) {
        unsafe {
            let plan = rank::plan(&self.query.borrow());
            let Some(q) = plan.get(self.stage.get()) else {
                let mut found = self.pending.take();
                let items = {
                    let (query, used) = (self.query.borrow(), self.history.borrow());
                    // 用过的项目可能被查询上限挤掉，从记录里补上
                    found.extend(used.iter().filter(|i| rank::matches(i, &query) && history::exists(i)).cloned());
                    rank::finish(found, &query, &used)
                };
                self.show_results(items, NO_RESULT);
                return;
            };
            if cfg!(feature = "trace") {
                eprintln!("query[{}]: {}", self.stage.get(), q.text);
            }
            if !everything::query(self.hwnd.get(), self.query_id(), &q.text, q.sort, q.max) {
                self.show_results(Vec::new(), NO_EVERYTHING);
            }
        }
    }

    unsafe fn show_results(&self, items: Vec<Item>, empty_status: &'static str) {
        self.status.set(if items.is_empty() { empty_status } else { "" });
        self.items.replace(items);
        self.selected.set(0);
        self.top.set(0);
        unsafe {
            self.cursor_probe();
            self.refresh();
            self.in_flight.set(false);
            self.run_deferred();
        }
    }

    unsafe fn run_deferred(&self) {
        if !self.dirty.get() && !self.in_flight.get() {
            if let Some(mode) = self.deferred.take() {
                unsafe { self.execute(mode) };
            }
        }
    }

    /// 键盘触发的执行：以当前输入对应的结果为准。
    unsafe fn submit(&self, mode: &'static str) {
        self.deferred.set(Some(mode));
        unsafe { self.run_deferred() };
    }

    /// 记录当前鼠标位置：结果刷新时鼠标没动就不应抢走选中项。
    fn cursor_probe(&self) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        self.mouse.set((p.x, p.y));
    }

    unsafe fn on_reply(&self, cds: &COPYDATASTRUCT) {
        if cds.dwData as u32 != self.query_id() || cds.lpData.is_null() {
            return;
        }
        let data = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
        let found = everything::parse(data);
        let next = self.stage.get() + 1;
        // 第一条查询没到上限，说明已包含全部匹配，后面的不必再查
        let done = next == 1 && found.len() < rank::ALL_CAP as usize;
        self.stage.set(if done && self.covers_all() { rank::LAST_STAGE } else { next });
        self.pending.borrow_mut().extend(found);
        // 先让 Everything 的 SendMessage 返回，再发下一条
        unsafe { PostMessageW(self.hwnd.get(), WM_NEXT_QUERY, self.query_id() as usize, 0) };
    }

    fn covers_all(&self) -> bool {
        rank::plan(&self.query.borrow()).first().is_some_and(|q| q.max == rank::ALL_CAP)
    }

    // ---------- 选择与执行 ----------

    unsafe fn select(&self, to: isize) {
        let n = self.items.borrow().len();
        if n == 0 {
            return;
        }
        let s = to.clamp(0, n as isize - 1) as usize;
        let old = self.selected.replace(s);
        let top = self.top.get();
        if s < top {
            self.top.set(s);
        } else if s >= top + self.fit.get() {
            self.top.set(s + 1 - self.fit.get());
        }
        self.cursor_probe();
        unsafe {
            if self.top.get() == top {
                self.repaint_row(old);
                self.repaint_row(s);
            } else {
                self.repaint_list();
            }
        }
    }

    /// 滚动视图；选中项被带着走，始终留在可见范围内。
    unsafe fn scroll(&self, by: isize) {
        let rows = self.fit.get();
        let max = self.items.borrow().len().saturating_sub(rows);
        let top = self.top.get().saturating_add_signed(by).min(max);
        if top != self.top.replace(top) {
            self.selected.set(self.selected.get().clamp(top, top + rows - 1));
            unsafe { self.repaint_list() };
        }
    }

    unsafe fn repaint_row(&self, i: usize) {
        if let Some(row) = i.checked_sub(self.top.get()) {
            let top = self.px(SEARCH_H) + self.px(PAD) + row as i32 * self.px(ROW_H);
            let rc = RECT { left: 0, top, right: self.px(WIDTH), bottom: top + self.px(ROW_H) };
            unsafe { InvalidateRect(self.hwnd.get(), &rc, 0) };
        }
    }

    unsafe fn repaint_list(&self) {
        unsafe {
            InvalidateRect(self.hwnd.get(), null(), 0);
            SetTimer(self.hwnd.get(), TIMER_ICONS, USER_TIMER_MINIMUM, None);
        }
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        let y = y - self.px(SEARCH_H + PAD);
        let row = (y >= 0).then(|| (y / self.px(ROW_H)) as usize)?;
        let i = self.top.get() + row;
        (row < self.fit.get() && i < self.items.borrow().len()).then_some(i)
    }

    fn selected_path(&self) -> Option<String> {
        self.items.borrow().get(self.selected.get()).map(Item::path)
    }

    unsafe fn execute(&self, mode: &str) {
        unsafe {
            if self.status.get() == NO_EVERYTHING {
                sys::start_everything();
                self.status.set("正在启动 Everything…");
                self.refresh();
                SetTimer(self.hwnd.get(), TIMER_QUERY, 2000, None);
            } else if let Some(path) = self.selected_path() {
                sys::spawn_self(&[mode, &path]);
                self.hide();
            }
        }
    }

    /// 返回 true 表示按键已处理，不再交给输入框。
    unsafe fn on_key(&self, vk: u16) -> bool {
        unsafe {
            let down = |k: u16| GetKeyState(k as i32) < 0;
            let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
            let sel = self.selected.get() as isize;
            let edit = self.edit.get();
            match vk {
                VK_ESCAPE => self.hide(),
                VK_DOWN if self.items.borrow().is_empty() && window_text(edit).trim().is_empty() => {
                    self.show_recent();
                }
                VK_DOWN => self.select(sel + 1),
                // 在最近使用的第一项再往上，收起列表
                VK_UP if sel == 0 && self.recent.get() => {
                    self.begin(false);
                    self.show_results(Vec::new(), "");
                }
                VK_UP => self.select(sel - 1),
                VK_NEXT => self.select(sel + self.fit.get() as isize),
                VK_PRIOR => self.select(sel - self.fit.get() as isize),
                VK_HOME if ctrl => self.select(0),
                VK_END if ctrl => self.select(isize::MAX),
                VK_RETURN if ctrl && shift => self.submit("--runas"),
                VK_RETURN if ctrl => self.submit("--reveal"),
                VK_RETURN => self.submit("--open"),
                VK_TAB => {}
                VK_A if ctrl => {
                    SendMessageW(edit, EM_SETSEL, 0, -1);
                }
                VK_C if ctrl => {
                    let (mut a, mut b) = (0u32, 0u32);
                    SendMessageW(edit, EM_GETSEL, &mut a as *mut _ as usize, &mut b as *mut _ as isize);
                    if a != b {
                        return false;
                    }
                    if let Some(p) = self.selected_path() {
                        sys::copy_text(self.hwnd.get(), &p);
                        self.hide();
                    }
                }
                VK_BACK if ctrl => {
                    let (mut a, mut b) = (0u32, 0u32);
                    SendMessageW(edit, EM_GETSEL, &mut a as *mut _ as usize, &mut b as *mut _ as isize);
                    if a == b {
                        let t: Vec<u16> = window_text(edit).encode_utf16().take(a as usize).collect();
                        let end = t.iter().rposition(|c| *c != 32).map_or(0, |i| i + 1);
                        a = t[..end].iter().rposition(|c| *c == 32).map_or(0, |i| i + 1) as u32;
                        SendMessageW(edit, EM_SETSEL, a as usize, b as isize);
                    }
                    SendMessageW(edit, EM_REPLACESEL, 1, wide("").as_ptr() as isize);
                }
                _ => return false,
            }
            true
        }
    }

    // ---------- 绘制 ----------

    unsafe fn paint(&self) {
        unsafe {
            let hwnd = self.hwnd.get();
            let mut ps: PAINTSTRUCT = zeroed();
            let screen = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            // 后备缓冲只覆盖需要重画的部分，且只在绘制期间存在
            let dirty = ps.rcPaint;
            let (w, h) = (dirty.right - dirty.left, dirty.bottom - dirty.top);
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old_bmp = SelectObject(dc, bmp);
            let old_font = SelectObject(dc, self.font_glyph.get());
            SetViewportOrgEx(dc, -dirty.left, -dirty.top, null_mut());
            self.draw(dc, &rc, &dirty);
            BitBlt(screen, dirty.left, dirty.top, w, h, dc, dirty.left, dirty.top, SRCCOPY);
            SelectObject(dc, old_font);
            SelectObject(dc, old_bmp);
            DeleteObject(bmp);
            DeleteDC(dc);
            EndPaint(hwnd, &ps);
        }
    }

    unsafe fn draw(&self, dc: HDC, rc: &RECT, dirty: &RECT) {
        unsafe {
            let c = self.colors();
            let px = |v| self.px(v);
            FillRect(dc, rc, self.brush_bg.get());
            SetBkMode(dc, TRANSPARENT as i32);
            const LINE: u32 = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;

            let search_h = px(SEARCH_H);
            text(dc, "\u{E721}", c.dim, RECT { left: 0, top: 0, right: px(56), bottom: search_h }, LINE | DT_CENTER);
            if rc.bottom <= search_h {
                return;
            }
            SetDCBrushColor(dc, c.line);
            FillRect(
                dc,
                &RECT { left: 0, top: search_h - 1, right: rc.right, bottom: search_h },
                GetStockObject(DC_BRUSH) as HBRUSH,
            );

            let items = self.items.borrow();
            if items.is_empty() {
                SelectObject(dc, self.font_name.get());
                let r = RECT { left: px(20), top: search_h, right: rc.right - px(20), bottom: rc.bottom };
                text(dc, self.status.get(), c.dim, r, LINE);
                return;
            }
            let icons = self.icons.borrow();
            let (row_h, icon) = (px(ROW_H), px(ICON));
            for (row, item) in items.iter().skip(self.top.get()).take(self.fit.get()).enumerate() {
                let top = search_h + px(PAD) + row as i32 * row_h;
                if top >= dirty.bottom || top + row_h <= dirty.top {
                    continue;
                }
                if self.top.get() + row == self.selected.get() {
                    SetDCBrushColor(dc, c.select);
                    SetDCPenColor(dc, c.select);
                    SelectObject(dc, GetStockObject(DC_BRUSH));
                    SelectObject(dc, GetStockObject(DC_PEN));
                    RoundRect(dc, px(PAD), top, rc.right - px(PAD), top + row_h, px(12), px(12));
                }
                let key = sys::icon_key(item);
                if let Some((_, h)) = icons.iter().find(|(k, _)| *k == key) {
                    DrawIconEx(dc, px(18), top + (row_h - icon) / 2, *h, icon, icon, 0, null_mut(), DI_NORMAL);
                }
                let (left, right) = (px(62), rc.right - px(20));
                // exe / lnk 的扩展名对用户没有信息量
                let shown = match item.ext().as_str() {
                    "exe" | "lnk" => item.name.rsplit_once('.').map_or(&item.name[..], |(stem, _)| stem),
                    _ => &item.name,
                };
                SelectObject(dc, self.font_name.get());
                text(
                    dc,
                    shown,
                    c.text,
                    RECT { left, top: top + px(5), right, bottom: top + px(28) },
                    LINE | DT_END_ELLIPSIS,
                );
                SelectObject(dc, self.font_path.get());
                text(
                    dc,
                    &item.dir,
                    c.dim,
                    RECT { left, top: top + px(27), right, bottom: top + px(45) },
                    LINE | DT_PATH_ELLIPSIS,
                );
            }
            // 滚动位置指示条
            let rows = self.fit.get();
            if items.len() > rows {
                let track = rows as i32 * row_h;
                let thumb = (track * rows as i32 / items.len() as i32).max(px(24));
                let travel = (track - thumb) as i64 * self.top.get() as i64 / (items.len() - rows) as i64;
                let top = search_h + px(PAD) + travel as i32;
                SetDCBrushColor(dc, c.dim);
                FillRect(
                    dc,
                    &RECT { left: rc.right - px(6), top, right: rc.right - px(3), bottom: top + thumb },
                    GetStockObject(DC_BRUSH) as HBRUSH,
                );
            }
        }
    }

    /// WM_TIMER 优先级低于键盘输入，因此加载图标不会拖慢打字。
    unsafe fn load_icons(&self) {
        unsafe {
            let mut loaded = false;
            loop {
                let next = {
                    let items = self.items.borrow();
                    let icons = self.icons.borrow();
                    items
                        .iter()
                        .skip(self.top.get())
                        .take(self.fit.get())
                        .find(|i| {
                            let k = sys::icon_key(i);
                            !icons.iter().any(|(c, _)| *c == k)
                        })
                        .cloned()
                };
                let Some(item) = next else {
                    KillTimer(self.hwnd.get(), TIMER_ICONS);
                    break;
                };
                if self.icons.borrow().len() >= 64 {
                    // 只淘汰较旧的一半，避免滚动长列表时整屏图标闪烁
                    let old: Vec<_> = self.icons.borrow_mut().drain(..32).collect();
                    for (_, icon) in old {
                        DestroyIcon(icon);
                    }
                }
                // 失败也缓存空句柄，避免反复重试
                let icon = sys::load_icon(&item, self.px(ICON));
                loaded = true;
                self.icons.borrow_mut().push((sys::icon_key(&item), icon));
                if GetQueueStatus(QS_INPUT) >> 16 != 0 {
                    break; // 有输入，下个定时器周期继续
                }
            }
            if loaded {
                InvalidateRect(self.hwnd.get(), null(), 0);
            }
        }
    }

}

unsafe fn text(dc: HDC, s: &str, color: u32, mut rc: RECT, format: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        SetTextColor(dc, color);
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, format);
    }
}

unsafe fn window_text(hwnd: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => {
                APP.composing.set(msg == WM_IME_STARTCOMPOSITION);
                InvalidateRect(hwnd, null(), 1);
            }
            _ => {}
        }
        let r = CallWindowProcW(APP.edit_proc.get(), hwnd, msg, w, l);
        if msg == WM_PAINT && !APP.composing.get() && GetWindowTextLengthW(hwnd) == 0 {
            HideCaret(hwnd);
            let dc = GetDC(hwnd);
            let old = SelectObject(dc, APP.font_input.get());
            SetBkMode(dc, TRANSPARENT as i32);
            let mut rc = zeroed();
            GetClientRect(hwnd, &mut rc);
            text(dc, "搜索软件和文件，按 ↓ 显示最近使用", APP.colors().dim, rc, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(hwnd, dc);
            ShowCaret(hwnd);
        }
        r
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let app = &APP;
    if cfg!(feature = "trace") && matches!(msg, WM_TOGGLE | WM_SHOW | WM_ACTIVATE | WM_CLOSE | WM_DESTROY | WM_SHOWWINDOW | WM_ENDSESSION) {
        eprintln!("msg={msg:#x} w={w:#x} l={l:#x}");
    }
    unsafe {
        match msg {
            WM_TOGGLE | WM_SHOW => {
                ReplyMessage(1); // 立刻放行宿主，再慢慢显示
                if msg == WM_TOGGLE && IsWindowVisible(hwnd) != 0 {
                    app.hide();
                } else {
                    app.show();
                }
                return 1;
            }
            WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => app.hide(),
            WM_SETFOCUS => {
                SetFocus(app.edit.get());
            }
            WM_COMMAND if (w >> 16) as u32 == EN_CHANGE => {
                if IsWindowVisible(hwnd) != 0 {
                    app.dirty.set(true);
                    app.deferred.set(None);
                    SetTimer(hwnd, TIMER_QUERY, 30, None);
                }
            }
            WM_TIMER if w == TIMER_QUERY => {
                KillTimer(hwnd, TIMER_QUERY);
                app.start_query();
            }
            WM_TIMER if w == TIMER_EXIT => {
                DestroyWindow(hwnd);
            }
            WM_TIMER if w == TIMER_ICONS => app.load_icons(),
            WM_COPYDATA => {
                app.on_reply(&*(l as *const COPYDATASTRUCT));
                return 1;
            }
            WM_NEXT_QUERY if w == app.query_id() as usize => app.send_stage(),
            WM_PAINT => app.paint(),
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                SetTextColor(w as HDC, app.colors().text);
                SetBkColor(w as HDC, app.colors().bg);
                return app.brush_bg.get() as isize;
            }
            WM_MOUSEMOVE => {
                let mut p = zeroed();
                GetCursorPos(&mut p);
                if (p.x, p.y) != app.mouse.get() {
                    app.mouse.set((p.x, p.y));
                    if let Some(i) = app.row_at((l >> 16) as i16 as i32) {
                        let old = app.selected.replace(i);
                        if i != old {
                            app.repaint_row(old);
                            app.repaint_row(i);
                        }
                    }
                }
            }
            // 左键打开，右键打开所在目录并选中该项
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(i) = app.row_at((l >> 16) as i16 as i32) {
                    app.selected.set(i);
                    app.execute(if msg == WM_LBUTTONUP { "--open" } else { "--reveal" });
                }
            }
            WM_MOUSEWHEEL => {
                // 触摸板会发送大量小增量，攒够一格才移动
                let total = app.wheel.get() + (w >> 16) as i16 as i32;
                let step = total / WHEEL_DELTA as i32;
                app.wheel.set(total % WHEEL_DELTA as i32);
                if step != 0 {
                    app.scroll(-(step as isize) * WHEEL_ROWS);
                }
            }
            // 松开 Alt 会触发菜单模式并吞掉下一次按键
            WM_SYSCOMMAND if w & 0xfff0 == SC_KEYMENU as usize => {}
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

pub fn run() {
    unsafe {
        let class = wide(CLASS);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let inst = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            wide("AnyRun").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            APP.shadow.create(),
            null_mut(),
            inst,
            null(),
        );
        let edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            0,
            0,
            hwnd,
            null_mut(),
            inst,
            null(),
        );
        APP.hwnd.set(hwnd);
        APP.edit.set(edit);
        let old = SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize);
        APP.edit_proc.set(std::mem::transmute::<isize, WNDPROC>(old));
        let round = DWMWCP_DONOTROUND; // 圆角和阴影由 shadow 模块绘制
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as _, 4);
        // 即使本程序以管理员运行，也能收到普通权限 Everything 的回复
        ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, null_mut());
        APP.show();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN && msg.hwnd == edit && APP.on_key(msg.wParam as u16) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if cfg!(feature = "trace") {
            eprintln!("loop end: msg={:#x} w={:#x}", msg.message, msg.wParam);
        }
    }
}
