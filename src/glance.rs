//! 预览卡片上停一下，按原来的大小和位置看一眼那个窗口。
//! 只是自己的空窗口里放系统缩略图：真窗口不激活、不移动、不还原。
use crate::tasks::hw;
use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 停多久才出现（毫秒）
pub const WAIT: u32 = 250;

pub struct Glance { pub win: isize, hwnd: HWND, thumb: isize }
impl Drop for Glance {
    fn drop(&mut self) { unsafe { if self.thumb != 0 { let _ = DwmUnregisterThumbnail(self.thumb); } let _ = DestroyWindow(self.hwnd); } }
}
impl Glance {
    /// under：放在哪个窗口下面
    pub fn new(win: isize, under: HWND) -> Result<Glance> {
        let h = hw(win);
        unsafe {
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST;
            let host = CreateWindowExW(ex, crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 1, 1, None, None, None, None)?;
            let mut g = Glance { win, hwnd: host, thumb: 0 };
            SetLayeredWindowAttributes(host, COLORREF(0), 255, LWA_ALPHA)?;
            g.thumb = DwmRegisterThumbnail(host, h)?;
            let z = DwmQueryThumbnailSourceSize(g.thumb)?;
            // 最小化的窗口按还原后的位置
            let b = if IsIconic(h).as_bool() { crate::fx::rest_box(h, None, (z.cx, z.cy)) } else { crate::fx::frame(h) }.ok_or_else(windows::core::Error::empty)?;
            let (l, t, w, d) = (b.l as i32, b.t as i32, (b.r - b.l) as i32, (b.b - b.t) as i32);
            DwmUpdateThumbnailProperties(g.thumb, &DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY, rcDestination: RECT { left: 0, top: 0, right: w, bottom: d }, opacity: 255, fVisible: true.into(), ..Default::default() })?;
            SetWindowPos(host, Some(under), l, t, w, d, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
            Ok(g)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    /// 真的建一个窗口（会在屏幕上闪一下）：cargo test live_glance -- --ignored
    #[test] #[ignore]
    fn live_glance() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            unsafe extern "system" fn p(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(p), lpszClassName: crate::GLASS_CLASS, ..Default::default() });
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(p), lpszClassName: w!("DGGlanceSrc"), hbrBackground: windows::Win32::Graphics::Gdi::CreateSolidBrush(COLORREF(0x2040C0)), ..Default::default() });
            let mk = |x| CreateWindowExW(WS_EX_NOACTIVATE, w!("DGGlanceSrc"), w!("src"), WS_OVERLAPPEDWINDOW, x, 200, 420, 320, None, None, None, None).unwrap();
            let (src, top) = (mk(300), mk(900));
            let pump = |ms| { let e = std::time::Instant::now(); let mut m = MSG::default(); while e.elapsed().as_millis() < ms { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } std::thread::sleep(std::time::Duration::from_millis(5)); } };
            let _ = ShowWindow(src, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(top, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            pump(400);
            let (front, want) = (GetForegroundWindow(), crate::fx::frame(src).unwrap());
            for min in [false, true] {
                if min { let _ = ShowWindow(src, SW_SHOWMINNOACTIVE); pump(500); }
                let g = Glance::new(src.0 as isize, top).unwrap();
                pump(200);
                let mut r = RECT::default();
                GetWindowRect(g.hwnd, &mut r).unwrap();
                let c = windows::Win32::Graphics::Gdi::GetPixel(windows::Win32::Graphics::Gdi::GetDC(None), (r.left + r.right) / 2, (r.top + r.bottom) / 2);
                println!("最小化={min} 位置 {r:?}，应为 {:?}，中间颜色 {:06X}", (want.l, want.t, want.r, want.b), c.0);
                assert!((r.left as f32 - want.l).abs() < 3.0 && (r.top as f32 - want.t).abs() < 3.0 && (r.right as f32 - want.r).abs() < 3.0 && (r.bottom as f32 - want.b).abs() < 3.0);
                assert_eq!(c.0, 0x2040C0);
                // 真窗口没有被激活或还原
                assert!(IsIconic(src).as_bool() == min && GetForegroundWindow() != src);
                let h = g.hwnd; drop(g);
                assert!(!IsWindow(Some(h)).as_bool());
            }
            println!("前台窗口没变: {}", GetForegroundWindow() == front);
            let _ = DestroyWindow(src); let _ = DestroyWindow(top);
        }
    }
}
