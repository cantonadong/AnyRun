//! 自绘阴影与圆角。系统可能关闭了窗口阴影或圆角（性能选项、ExplorerPatcher 等），
//! 所以不依赖 DWM：在主窗口下方垫一个分层窗口，画阴影和抗锯齿的圆角底板，
//! 主窗口用区域裁出圆角，锯齿边缘正好落在同色底板上。

use crate::sys::wide;
use std::{
    cell::Cell,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

// 96 DPI 下的像素；MARGIN >= BLUR + DROP
const MARGIN: i32 = 40;
const BLUR: i32 = 30;
const DROP: i32 = 10;
const RADIUS: i32 = 12;

pub struct Shadow {
    hwnd: Cell<HWND>,
    /// 已渲染的 (宽, 高, 底色, dpi)；不变时只移动，不重画。
    drawn: Cell<(i32, i32, u32, i32)>,
}

impl Shadow {
    pub const fn new() -> Self {
        Shadow { hwnd: Cell::new(null_mut()), drawn: Cell::new((0, 0, 0, 0)) }
    }

    /// 返回的窗口应作为主窗口的 owner，这样它始终位于主窗口下方。
    pub unsafe fn create(&self) -> HWND {
        unsafe {
            let class = wide("AnyRunShadow");
            let mut wc: WNDCLASSW = zeroed();
            wc.lpfnWndProc = Some(DefWindowProcW);
            wc.hInstance = GetModuleHandleW(null());
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                wc.hInstance,
                null(),
            );
            self.hwnd.set(hwnd);
            hwnd
        }
    }

    pub unsafe fn hide(&self) {
        unsafe { ShowWindow(self.hwnd.get(), SW_HIDE) };
    }

    pub unsafe fn show(&self) {
        unsafe { ShowWindow(self.hwnd.get(), SW_SHOWNA) };
    }

    /// 让阴影和圆角与主窗口当前的位置、大小一致。
    pub unsafe fn update(&self, main: HWND, bg: u32, dark: bool, dpi: i32) {
        unsafe {
            let mut rc: RECT = zeroed();
            GetWindowRect(main, &mut rc);
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            let px = |v: i32| v * dpi / 96;
            let margin = px(MARGIN);
            let pos = POINT { x: rc.left - margin, y: rc.top - margin };
            if self.drawn.replace((w, h, bg, dpi)) == (w, h, bg, dpi) {
                SetWindowPos(self.hwnd.get(), null_mut(), pos.x, pos.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                return;
            }
            // 半径略大一点，保证裁剪边缘完全落在底板之内
            let d = px(RADIUS) * 2 + 2;
            SetWindowRgn(main, CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d), 1);

            let size = SIZE { cx: w + margin * 2, cy: h + margin * 2 };
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = size.cx;
            info.bmiHeader.biHeight = -size.cy;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !bmp.is_null() && !bits.is_null() {
                let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size.cx * size.cy) as usize);
                render(pixels, (size.cx, size.cy), bg, if dark { 0.55 } else { 0.32 }, dpi);
                let old = SelectObject(dc, bmp);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let origin = POINT { x: 0, y: 0 };
                UpdateLayeredWindow(self.hwnd.get(), null_mut(), &pos, &size, dc, &origin, 0, &blend, ULW_ALPHA);
                SelectObject(dc, old);
            }
            // 内容已交给 DWM，本进程不保留位图
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}

/// 预乘 ARGB。图形左右对称、中段各行相同，只需逐像素计算四角附近。
fn render(out: &mut [u32], (w, h): (i32, i32), bg: u32, strength: f32, dpi: i32) {
    let px = |v: i32| (v * dpi / 96) as f32;
    let (margin, blur, drop, radius) = (px(MARGIN), px(BLUR), px(DROP), px(RADIUS));
    let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
    // 到圆角矩形边缘的有符号距离，外部为正
    let dist = |x: f32, y: f32| {
        let qx = (x - hw).abs() - (hw - margin - radius);
        let qy = (y - hh).abs() - (hh - margin - radius);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    };
    let [r, g, b, _] = bg.to_le_bytes();
    let pixel = |x: i32, y: i32| {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let card = (0.5 - dist(x, y)).clamp(0.0, 1.0);
        let fade = (1.0 - dist(x, y - drop).max(0.0) / blur).clamp(0.0, 1.0);
        let shade = strength * fade * fade * (1.0 - card);
        let ch = |c: u8| (c as f32 * card + 0.5) as u32;
        (((card + shade) * 255.0 + 0.5) as u32) << 24 | ch(r) << 16 | ch(g) << 8 | ch(b)
    };
    let edge = ((margin + radius) as i32 + 1).min(w / 2);
    let (flat_top, flat_bottom) = ((margin + radius + drop) as i32 + 1, h - (margin + radius) as i32 - 1);
    let stride = w as usize;
    for y in 0..h {
        let start = y as usize * stride;
        if y > flat_top && y < flat_bottom {
            out.copy_within(start - stride..start, start);
            continue;
        }
        let row = &mut out[start..start + stride];
        for x in 0..edge {
            let p = pixel(x, y);
            row[x as usize] = p;
            row[(w - 1 - x) as usize] = p;
        }
        row[edge as usize..(w - edge) as usize].fill(pixel(w / 2, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_shape() {
        for dpi in [96, 144, 240] {
            let px = |v: i32| v * dpi / 96;
            for body in [60, 110, 576] {
                let (w, h) = (px(680) + px(MARGIN) * 2, px(body) + px(MARGIN) * 2);
                let mut buf = vec![0u32; (w * h) as usize];
                render(&mut buf, (w, h), 0x0010_2030, 0.4, dpi);
                let alpha = |x: i32, y: i32| buf[(y * w + x) as usize] >> 24;
                assert!(alpha(0, 0) == 0 && alpha(w / 2, h - 1) <= 1, "外缘必须透明，不能有硬边");
                assert_eq!(buf[((h / 2) * w + w / 2) as usize], 0xFF30_2010, "中央是不透明底色");
                let below = h - px(MARGIN) + 2;
                assert!(alpha(w / 2, below) > alpha(w / 2, below + px(12)), "向外渐隐");
                // 预乘格式要求颜色分量不超过 alpha
                assert!(buf.iter().all(|p| p.to_le_bytes()[..3].iter().all(|c| *c <= p.to_le_bytes()[3])));
            }
        }
    }
}
