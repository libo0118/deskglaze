//! 绘图层：Direct2D 在显卡上画好，读回内存交给分层窗口；没有显卡时用处理器模拟的那一个，再不行退回旧的软件画布（见 RENDER_*）。
//! 只重画、只提交变了的那一块。
//! 毛玻璃由下方独立窗口的系统合成器完成（DWM 模糊，本进程不参与）。
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{implement, w, Interface, Result, HSTRING, PCWSTR};
use windows::System::DispatcherQueueController;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::{ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Graphics::Direct2D::*;
use windows::Graphics::Effects::*;
use windows::Win32::System::WinRT::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl R {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> R { R { x, y, w, h } }
    pub fn has(&self, x: f32, y: f32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h }
    pub fn inset(&self, d: f32) -> R { R::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d) }
    fn d2(&self) -> D2D_RECT_F { D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h } }
}

pub type C = D2D1_COLOR_F;
pub const fn rgba(hex: u32, a: f32) -> C {
    C { r: ((hex >> 16) & 255) as f32 / 255.0, g: ((hex >> 8) & 255) as f32 / 255.0, b: (hex & 255) as f32 / 255.0, a }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Al { L, C, R }

#[cfg(feature = "shot")]
pub static CUT: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// 常规 UI 字号上限：不超过此字号增强灰度对比度（常规字用 NATURAL 纵向贴像素，粗体用 NATURAL_SYMMETRIC 保持首字母与小写粗细均匀）
const CRISP_MAX: f32 = 18.0;

/// 显卡上的画布：画好后读回内存，再照旧交给分层窗口。所有窗口轮流用同一张，只会越要越大
struct Gpu { dev: ID3D11Device, ctx: ID3D11DeviceContext, dc: ID2D1DeviceContext, pad: RefCell<Option<Pad>> }
struct Pad { w: u32, h: u32, tex: ID3D11Texture2D, back: ID3D11Texture2D, bmp: ID2D1Bitmap1 }
impl Gpu {
    unsafe fn new(d2d: &ID2D1Factory, warp: bool) -> Result<Gpu> {
        let mut dev = None;
        D3D11CreateDevice(None, if warp { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE }, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED, None, D3D11_SDK_VERSION, Some(&mut dev), None, None)?;
        let dev = dev.ok_or_else(windows::core::Error::empty)?;
        // 没装显卡驱动时系统给的也是处理器模拟的那一个，不算真显卡
        let who = dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?;
        if !warp && (who.VendorId, who.DeviceId) == (0x1414, 0x8C) { return Err(windows::core::Error::empty()); }
        let dc = d2d.cast::<ID2D1Factory1>()?.CreateDevice(&dev.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        Ok(Gpu { ctx: dev.GetImmediateContext()?, dev, dc, pad: Default::default() })
    }
    /// 至少 w×h 的画布；不够大才重建，留一点余量免得一点点涨
    unsafe fn pad(&self, w: u32, h: u32) -> Result<std::cell::RefMut<'_, Pad>> {
        let mut p = self.pad.borrow_mut();
        if p.as_ref().is_none_or(|p| p.w < w || p.h < h) {
            let (w, h) = (w.max(p.as_ref().map_or(0, |p| p.w)).div_ceil(256) * 256, h.max(p.as_ref().map_or(0, |p| p.h)).div_ceil(256) * 256);
            *p = None;
            let d = D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, CPUAccessFlags: 0, MiscFlags: 0 };
            let (mut tex, mut back) = (None, None);
            self.dev.CreateTexture2D(&d, None, Some(&mut tex))?;
            self.dev.CreateTexture2D(&D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..d }, None, Some(&mut back))?;
            let (tex, back) = (tex.ok_or_else(windows::core::Error::empty)?, back.ok_or_else(windows::core::Error::empty)?);
            let q = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, colorContext: std::mem::ManuallyDrop::new(None) };
            let bmp = self.dc.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&q))?;
            *p = Some(Pad { w, h, tex, back, bmp });
        }
        Ok(std::cell::RefMut::map(p, |p| p.as_mut().unwrap()))
    }
}

/// 画法：自动、显卡、处理器模拟的显卡（没有显卡或显卡太弱时）、旧的软件画布（前两种都不行时）
pub const RENDER_GPU: u8 = 1;
pub const RENDER_CPU: u8 = 2;
pub const RENDER_OLD: u8 = 3;

pub struct Gfx {
    dw: IDWriteFactory,
    /// 画到哪里都经过它：有显卡时是显卡上的画布，否则是软件画布
    rt: ID2D1RenderTarget,
    soft: Option<ID2D1DCRenderTarget>,
    gpu: Option<Gpu>,
    d2d: ID2D1Factory,
    /// 实际用的是哪种画法，见 RENDER_*
    pub kind: u8,
    /// 显卡上的画布坏了，等界面线程来重建
    pub lost: std::cell::Cell<bool>,
    fails: std::cell::Cell<u8>,
    brush: ID2D1SolidColorBrush,
    round_stroke: Option<ID2D1StrokeStyle>,
    /// HiDPI 清晰文字参数（常规字增强对比度、粗体略收敛防发堵）；大字和图标保持默认平滑
    p_text: IDWriteRenderingParams,
    p_bold: IDWriteRenderingParams,
    p_smooth: IDWriteRenderingParams,
    rmode: std::cell::Cell<u8>,
    fmts: RefCell<HashMap<(u32, u32, bool, Al), IDWriteTextFormat>>,
    /// 量过的文字宽度，键是 (文字, 字号, 粗细) 的散列
    widths: RefCell<HashMap<u64, f32>>,
    /// 排好版的文字，键再加上对齐和框的大小；整页重画时不必每次重排
    lines: RefCell<HashMap<u64, IDWriteTextLayout>>,
    /// 当前生效的裁剪区，完全落在外面的不画
    clips: RefCell<Vec<R>>,
    comp: Option<Compositor>,
    /// 合成器的玻璃用不了，改用亚克力（Windows 10）
    acrylic: bool,
    /// 每个线程只能建一次，关掉玻璃也要留着，否则再打开会失败
    queue: Option<DispatcherQueueController>,
    pub dark: bool,
    /// 配色方案（PALS 下标）
    pub pal: u8,
    /// 主题插件的配色，盖过 pal
    pub tones: Option<[(u32, u32); 2]>,
    pub accent: C,
    /// 边框、阴影强弱（1 为默认），字体序号
    pub edge: f32,
    pub shadow: f32,
    /// 底板的画法，见 config::FINISHES
    pub finish: std::cell::Cell<u8>,
    font: u8,
    /// (正文, 图标) 字体；Windows 10 没有 Win11 的新字体，用旧的
    fams: (PCWSTR, PCWSTR, PCWSTR),
    old_icons: bool,
    /// 当前材质：风格、底色不透明度、模糊强度
    pub style: u8,
    pub alpha: f32,
    pub blur: f32,
    /// 文字颜色覆盖：0 跟随主题 1 浅色 2 深色
    pub ink: std::cell::Cell<u8>,
    /// 液态玻璃的渐变画刷（表面、边缘），首次使用时创建
    grads: std::cell::OnceCell<Option<(ID2D1LinearGradientBrush, ID2D1LinearGradientBrush)>>,
    /// 当前表面左上角（相对主屏的物理像素）；有值时液态玻璃边缘折射壁纸
    pub origin: std::cell::Cell<Option<(i32, i32, f32)>>,
    /// 边缘折射位图，尺寸位置不变时复用
    lens: RefCell<Option<([i32; 6], ID2D1Bitmap)>>,
    /// 折射里与底板宽度无关的部分，见 wall::Bend
    bend: RefCell<crate::wall::Bend>,
    /// 测量模式：只排版不落笔
    pub dry: std::cell::Cell<bool>,
    /// 正在画的面板的材质；255 表示跟随全局
    pub look: std::cell::Cell<u8>,
    /// 当前渲染表面缩放比例（用于文字原点对齐物理像素）
    pub scale: std::cell::Cell<f32>,
}

impl Gfx {
    /// 按设置挑一种画法，不行就依次往下退：显卡 → 处理器模拟的显卡 → 旧的软件画布
    unsafe fn backend(d2d: &ID2D1Factory, mode: u8) -> Result<(ID2D1RenderTarget, Option<ID2D1DCRenderTarget>, Option<Gpu>, u8)> {
        // 自检和排查问题时用环境变量指定
        let mode = match std::env::var("DESKGLAZE_RENDER").as_deref() { Ok("gpu") => RENDER_GPU, Ok("warp") => RENDER_CPU, Ok("soft") => RENDER_OLD, _ => mode };
        for k in [RENDER_GPU, RENDER_CPU] {
            if mode > k { continue; }
            match Gpu::new(d2d, k == RENDER_CPU) {
                Ok(g) => return Ok((g.dc.cast()?, None, Some(g), k)),
                Err(e) => crate::config::log(&format!("{}不可用: {e}", if k == RENDER_GPU { "显卡绘制" } else { "处理器绘制" })),
            }
        }
        let s = d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0,
            ..Default::default()
        })?;
        Ok((s.cast()?, Some(s), None, RENDER_OLD))
    }
    /// mode：设置里选的画法（RENDER_*，0 为自动）
    pub fn new(mode: u8) -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (rt, soft, gpu, kind) = Self::backend(&d2d, mode)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let p_smooth = dw.CreateRenderingParams()?;
            // HiDPI 下用 NATURAL_SYMMETRIC + gamma 2.2 + 强化对比度，解决 175% 缩放下中文横画发虚、粗细不均
            let p_text = dw.CreateCustomRenderingParams(2.2, 1.0, 0.0, DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)?;
            let p_bold = dw.CreateCustomRenderingParams(2.2, 0.85, 0.0, DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)?;
            rt.SetTextRenderingParams(Some(&p_text));
            let brush = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
            let round_stroke = d2d.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 10.0, ..Default::default() }, None).ok();
            let mut all = None;
            let _ = dw.GetSystemFontCollection(&mut all, false);
            let has = |f: PCWSTR| all.as_ref().is_none_or(|c: &IDWriteFontCollection| { let (mut i, mut ok) = (0, Default::default()); c.FindFamilyName(f, &mut i, &mut ok).is_err() || ok.as_bool() });
            let or = |new: PCWSTR, old: PCWSTR| if has(new) { new } else { old };
            let ui_fam = or(w!("Segoe UI Variable Text"), w!("Segoe UI"));
            let pf_fam = if has(w!("PingFang SC")) { w!("PingFang SC") } else if has(w!("HarmonyOS Sans SC")) { w!("HarmonyOS Sans SC") } else { ui_fam };
            let fams = (ui_fam, or(w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")), pf_fam);
            Ok(Gfx { fams, old_icons: !has(w!("Segoe Fluent Icons")), dw, rt, soft, gpu, d2d, kind, lost: Default::default(), fails: Default::default(), brush, round_stroke, p_text, p_bold, p_smooth, rmode: std::cell::Cell::new(1), fmts: Default::default(), widths: Default::default(), lines: Default::default(), clips: Default::default(), comp: None, acrylic: false, queue: None, dark: false, pal: 0, tones: None, accent: rgba(0x0A84FF, 1.0), edge: 1.0, shadow: 1.0, finish: Default::default(), font: 0, style: 0, alpha: 0.55, blur: 1.0, ink: Default::default(), grads: Default::default(), origin: Default::default(), lens: Default::default(), bend: Default::default(), dry: std::cell::Cell::new(false), look: std::cell::Cell::new(255), scale: std::cell::Cell::new(1.0) })
        }
    }

    /// 画布坏了（显卡驱动更新、显卡被停用）：照设置重新建一套。画在旧画布上的图片、画刷都不能再用，调用的人要把自己存的图片也丢掉
    pub fn revive(&mut self, mode: u8) -> Result<()> {
        unsafe {
            // 连着坏：这一次不再碰显卡
            let mode = if self.lost.replace(false) && self.kind == RENDER_GPU && self.fails.replace(self.fails.get() + 1) >= 2 { RENDER_CPU } else { mode };
            let (rt, soft, gpu, kind) = Self::backend(&self.d2d, mode)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.SetTextRenderingParams(Some(&self.p_text));
            self.rmode.set(1);
            self.brush = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
            (self.rt, self.soft, self.gpu, self.kind) = (rt, soft, gpu, kind);
            self.grads = Default::default();
            *self.lens.borrow_mut() = None;
            self.clips.borrow_mut().clear();
        }
        Ok(())
    }
    /// 毛玻璃合成器；失败时界面自动退回半透明纯色
    pub fn enable_glass(&mut self, on: bool) {
        if !on || !crate::sys::transparency() { (self.comp, self.acrylic) = (None, false); return; }
        if self.has_glass() { return; }
        let mut mk = || -> Result<_> {
            if self.queue.is_none() {
                self.queue = Some(unsafe {
                    CreateDispatcherQueueController(DispatcherQueueOptions {
                        dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE,
                    })?
                });
            }
            let c = Compositor::new()?;
            // 合成器能建不等于玻璃能用：先试一块
            unsafe { let g = Surface::make_glass(&c, GetModuleHandleW(None)?.into(), None)?; let _ = DestroyWindow(g.hwnd); }
            Ok(c)
        };
        match mk() {
            Ok(c) => self.comp = Some(c),
            // 都不行就退回不透明底色，字才看得清
            Err(e) => match Acrylic::new() {
                Ok(_) => self.acrylic = true,
                Err(a) => crate::config::log(&format!("毛玻璃不可用: {e}；{a}")),
            },
        }
    }
    pub fn has_glass(&self) -> bool { self.comp.is_some() || self.acrylic }
    /// 真正的液态玻璃要靠合成器，Windows 10 上没有
    pub fn can_lens(&self) -> bool { self.comp.is_some() }

    // 主题色
    pub fn lit(&self) -> bool { match self.ink.get() { 1 => true, 2 => false, _ => self.dark } }
    /// 当前配色的 (底色, 文字)
    fn duo(&self) -> (u32, u32) { if let Some([d, l]) = self.tones { return if self.dark { d } else { l }; } let p = &crate::config::PALS[self.pal as usize]; if self.dark { p.dark } else { p.light } }
    pub fn base(&self, a: f32) -> C { rgba(self.duo().0, a) }
    pub fn fg(&self) -> C { if self.pal > 0 && self.ink.get() == 0 { return rgba(self.duo().1, 0.98); } if self.lit() { rgba(0xFFFFFF, 0.98) } else { rgba(0x0D0D0F, 0.98) } }
    pub fn fg2(&self) -> C { if self.pal > 0 && self.ink.get() == 0 { return rgba(self.duo().1, 0.64); } if self.lit() { rgba(0xFFFFFF, 0.60) } else { rgba(0x000000, 0.64) } }
    pub fn tint(&self, style: u8, alpha: f32) -> C {
        use crate::config::*;
        let a = match style {
            // 系统关闭了透明效果时没有模糊，提高不透明度保证可读
            FROST | LIQUID if !self.has_glass() => alpha.max(0.96),
            SOLID => alpha.max(0.9),
            _ => alpha,
        };
        if self.pal > 0 { return self.base(a); }
        rgba(match (self.dark, style == SOLID) { (true, false) => 0x1E1E20, (true, true) => 0x242426, (false, false) => 0xF6F6F8, _ => 0xF2F2F4 }, a)
    }
    /// 面板里字多，再通透的风格也要保证能看清
    pub fn panel(&self) -> (u8, f32) {
        use crate::config::*;
        // 只托住最低限度，其余完全跟随设置，才看得出材质的区别
        let low = |d: f32, l: f32| self.alpha.max(if self.dark { d } else { l });
        match self.style { LIQUID => (LIQUID, low(0.24, 0.30)), SOLID => (SOLID, self.alpha), CLEAR => (CLEAR, low(0.42, 0.55)), _ => (FROST, low(0.45, 0.58)) }
    }
    fn now(&self) -> u8 { match self.look.get() { 255 => self.style, k => k } }
    pub fn now_style_is_liquid(&self) -> bool { self.now() == crate::config::LIQUID }
    /// 面板里的卡片：液态、透明材质下更薄，让背景透得出来
    pub fn card(&self) -> C {
        let thin = matches!(self.now(), crate::config::LIQUID | crate::config::CLEAR);
        if self.dark { rgba(0xFFFFFF, if thin { 0.12 } else { 0.10 }) } else { rgba(0xFFFFFF, if thin { 0.36 } else { 0.55 }) }
    }
    /// 控件凹槽：滑轨、分段、输入框
    pub fn track(&self) -> C { if self.lit() { rgba(0xFFFFFF, 0.15) } else { rgba(0x000000, 0.085) } }
    /// 白色滑块
    pub fn knob(&self, r: R) {
        let rad = r.h / 2.0;
        for (d, a) in [(1.6, 0.05), (0.7, 0.10)] { self.fill(R::new(r.x - d, r.y - d + 0.8, r.w + 2.0 * d, r.h + 2.0 * d), rad + d, rgba(0, a)); }
        self.fill(r, rad, if self.dark { rgba(0xD6D6DA, 1.0) } else { rgba(0xFFFFFF, 1.0) });
    }
    /// 拿在手里的东西：不透光的底板加一圈影子，盖得住从下面滑过的；k 是拿起来的程度
    pub fn lifted(&self, r: R, rad: f32, k: f32) {
        if k <= 0.0 { return; }
        for (d, a) in [(3.0, 0.05), (1.4, 0.08)] { self.fill(R::new(r.x - d, r.y - d + 1.0, r.w + 2.0 * d, r.h + 2.0 * d), rad + d, rgba(0, a * k)); }
        // 底色跟着上面的文字走
        let c = if self.pal > 0 && self.ink.get() == 0 { self.duo().0 } else if self.lit() { 0x323235 } else { 0xFAFAFC };
        self.fill(r, rad, rgba(c, 0.97 * k));
        self.stroke(r.inset(0.4), rad - 0.4, if self.lit() { rgba(0xFFFFFF, 0.16 * k) } else { rgba(0, 0.08 * k) }, 0.8);
    }
    pub fn on_knob(&self) -> C { rgba(0x1C1C1E, 1.0) }
    /// 液态玻璃的控件更圆
    pub fn soft(&self, r: f32) -> f32 { if self.now() == crate::config::LIQUID { r * 1.45 } else { r } }
    /// 自上而下淡出，让透明顶栏的文字在花哨壁纸上仍清楚
    pub fn fade(&self, r: R, c: C, up: bool) {
        for i in 0..8 { self.fill(R::new(r.x, r.y + r.h * i as f32 / 8.0, r.w, r.h / 8.0), 0.0, C { a: c.a * (if up { i as f32 + 0.5 } else { 7.5 - i as f32 }) / 8.0, ..c }); }
    }
    pub fn hover(&self) -> C { if self.lit() { rgba(0xFFFFFF, 0.14) } else { rgba(0x000000, 0.08) } }
    pub fn line(&self) -> C { if self.lit() { rgba(0xFFFFFF, 0.14) } else { rgba(0x000000, 0.10) } }

    fn br(&self, c: C) -> &ID2D1SolidColorBrush { unsafe { self.brush.SetColor(&c) }; &self.brush }

    pub fn fill(&self, r: R, rad: f32, c: C) {
        if self.dry.get() || r.w <= 0.0 || r.h <= 0.0 || self.out(r, 1.0) { return; }
        unsafe {
            if rad <= 0.0 { self.rt.FillRectangle(&r.d2(), self.br(c)) }
            else { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, self.br(c)) }
        }
    }
    pub fn stroke(&self, r: R, rad: f32, c: C, w: f32) {
        if self.dry.get() || self.out(r, w) { return; }
        unsafe { self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, self.br(c), w, None) }
    }
    pub fn circle(&self, x: f32, y: f32, r: f32, c: C) {
        if self.dry.get() || self.out(R::new(x - r, y - r, 2.0 * r, 2.0 * r), 1.0) { return; }
        unsafe { self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: r, radiusY: r }, self.br(c)) }
    }
    pub fn image(&self, b: &ID2D1Bitmap, r: R, op: f32) {
        if self.dry.get() { return; }
        unsafe { self.rt.DrawBitmap(b, Some(&r.d2()), op, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) }
    }
    /// 动作图里的一格画进 r。b 是补成正方形的整张图，按格子的长宽比算出图真正占的那一块；deg 为绕中心顺时针角度
    pub fn sprite(&self, b: &ID2D1Bitmap, r: R, (cols, rows, n): (u32, u32, u32), flip: bool, deg: f32) {
        if self.dry.get() || r.w <= 0.0 || r.h <= 0.0 { return; }
        unsafe {
            let z = b.GetSize().width;
            let (w, h) = (r.w * cols as f32, r.h * rows as f32);
            let k = z / w.max(h);
            let (cw, ch) = (r.w * k, r.h * k);
            let (sx, sy) = ((z - w * k) / 2.0 + (n % cols) as f32 * cw, (z - h * k) / 2.0 + (n / cols) as f32 * ch);
            let src = D2D_RECT_F { left: sx, top: sy, right: sx + cw, bottom: sy + ch };
            let rot = deg.rem_euclid(360.0);
            let xform = flip || rot > 0.01 && rot < 359.99;
            let mut old = Matrix3x2::default();
            if xform {
                self.rt.GetTransform(&mut old);
                let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                let (rad, s) = (rot.to_radians(), if flip { -1.0 } else { 1.0 });
                let (c, sn) = (rad.cos(), rad.sin());
                let (m11, m12, m21, m22) = (s * c, s * sn, -sn, c);
                let (m31, m32) = (cx - cx * m11 - cy * m21, cy - cx * m12 - cy * m22);
                self.rt.SetTransform(&Matrix3x2 {
                    M11: m11 * old.M11 + m12 * old.M21,
                    M12: m11 * old.M12 + m12 * old.M22,
                    M21: m21 * old.M11 + m22 * old.M21,
                    M22: m21 * old.M12 + m22 * old.M22,
                    M31: m31 * old.M11 + m32 * old.M21 + old.M31,
                    M32: m31 * old.M12 + m32 * old.M22 + old.M32,
                });
            }
            self.rt.DrawBitmap(b, Some(&r.d2()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
            if xform { self.rt.SetTransform(&old); }
        }
    }
    /// 正方形画布里居中放着的宽图：按宽度铺进 r，上下空白不画
    pub fn image_wide(&self, b: &ID2D1Bitmap, r: R, rad: f32) { self.image_in(b, r, rad, 1.0) }
    pub fn image_in(&self, b: &ID2D1Bitmap, r: R, rad: f32, op: f32) { let n = r.w; self.image_part(b, R::new(r.x, r.y + (r.h - n) / 2.0, n, n), r, rad, op); }
    /// 2:1 的图片铺满 r，多出来的裁掉
    pub fn image_fill(&self, b: &ID2D1Bitmap, r: R, rad: f32, op: f32) { let n = r.w.max(r.h * 2.0); self.image_part(b, R::new(r.x + (r.w - n) / 2.0, r.y + (r.h - n) / 2.0, n, n), r, rad, op); }
    /// 加载占位：底色上一道流光，t 为 0..1
    pub fn shine(&self, r: R, rad: f32, t: f32) {
        self.fill(r, rad, self.track());
        if self.dry.get() { return; }
        let (w, c) = (r.w * 0.55, if self.lit() { rgba(0xFFFFFF, 0.13) } else { rgba(0xFFFFFF, 0.95) });
        // 浅色面板上底色要深一点，流光才看得见
        if !self.lit() { self.fill(r, rad, rgba(0x000000, 0.05)); }
        let x = r.x - w + (r.w + 2.0 * w) * t;
        unsafe {
            let s: Vec<_> = [(0.0, 0.0), (0.5, 1.0), (1.0, 0.0)].iter().map(|&(position, a)| D2D1_GRADIENT_STOP { position, color: C { a: c.a * a, ..c } }).collect();
            let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: x - w / 2.0, Y: r.y }, endPoint: Vector2 { X: x + w / 2.0, Y: r.y + r.h * 0.35 } };
            if let Ok(b) = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).and_then(|s| self.rt.CreateLinearGradientBrush(&p, None, &s)) {
                self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, &b);
            }
        }
    }
    /// 圆角图片
    pub fn image_round(&self, b: &ID2D1Bitmap, r: R, rad: f32) { self.image_part(b, r, r, rad, 1.0); }
    /// 图片铺在 r，只露出圆角框 q 里的部分
    pub fn image_part(&self, b: &ID2D1Bitmap, r: R, q: R, rad: f32, opacity: f32) {
        if self.dry.get() { return; }
        unsafe {
            let z = b.GetSize();
            let p = D2D1_BRUSH_PROPERTIES { opacity, transform: Matrix3x2 { M11: r.w / z.width, M12: 0.0, M21: 0.0, M22: r.h / z.height, M31: r.x, M32: r.y } };
            let m = D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
            if let Ok(br) = self.rt.CreateBitmapBrush(b, Some(&m), Some(&p)) {
                self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: q.d2(), radiusX: rad, radiusY: rad }, &br);
            }
        }
    }
    /// 贴着上沿的「刘海」：两肩内凹 s，底角外凸 b；open 时只要侧面和底边的轮廓线
    pub fn notch(&self, r: R, s: f32, b: f32, open: bool) -> Option<ID2D1Geometry> {
        if self.dry.get() { return None; }
        let v = |x: f32, y: f32| Vector2 { X: x, Y: y };
        let (l, t, e, d) = (r.x, r.y, r.x + r.w, r.y + r.h);
        // 比圆弧更柔和的连续曲率：控制点离角更近
        let k = 0.36;
        unsafe {
            let p = self.rt.GetFactory().ok()?.CreatePathGeometry().ok()?;
            let o = p.Open().ok()?;
            let c = |a: Vector2, b: Vector2, c: Vector2| o.AddBezier(&D2D1_BEZIER_SEGMENT { point1: a, point2: b, point3: c });
            o.BeginFigure(v(l - s, t), if open { D2D1_FIGURE_BEGIN_HOLLOW } else { D2D1_FIGURE_BEGIN_FILLED });
            c(v(l - s * k, t), v(l, t + s * k), v(l, t + s));
            o.AddLine(v(l, d - b));
            c(v(l, d - b * k), v(l + b * k, d), v(l + b, d));
            o.AddLine(v(e - b, d));
            c(v(e - b * k, d), v(e, d - b * k), v(e, d - b));
            o.AddLine(v(e, t + s));
            c(v(e, t + s * k), v(e + s * k, t), v(e + s, t));
            o.EndFigure(if open { D2D1_FIGURE_END_OPEN } else { D2D1_FIGURE_END_CLOSED });
            o.Close().ok()?;
            p.cast().ok()
        }
    }
    pub fn round(&self, r: R, rad: f32) -> Option<ID2D1Geometry> {
        if self.dry.get() { return None; }
        unsafe { self.rt.GetFactory().ok()?.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }).ok()?.cast().ok() }
    }
    pub fn d2d(&self) -> &ID2D1Factory { &self.d2d }
    pub fn path(&self, p: &ID2D1Geometry, c: C) { if self.dry.get() { return; } unsafe { self.rt.FillGeometry(p, self.br(c), None) } }
    pub fn line_path(&self, p: &ID2D1Geometry, c: C, w: f32) { if self.dry.get() { return; } unsafe { self.rt.DrawGeometry(p, self.br(c), w, None) } }
    pub fn line_round(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: C, w: f32) {
        if self.dry.get() { return; }
        unsafe { self.rt.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, self.br(c), w, self.round_stroke.as_ref()); }
    }
    pub fn stroke_path_round(&self, p: &ID2D1Geometry, c: C, w: f32) { if self.dry.get() { return; }
        if self.dry.get() { return; }
        unsafe { self.rt.DrawGeometry(p, self.br(c), w, self.round_stroke.as_ref()); }
    }
    pub fn arc_round(&self, cx: f32, cy: f32, rad: f32, a0_deg: f32, a1_deg: f32, c: C, w: f32) {
        if self.dry.get() || rad <= 0.1 { return; }
        let (a0, a1) = (a0_deg.to_radians(), a1_deg.to_radians());
        let p0 = Vector2 { X: cx + rad * a0.cos(), Y: cy + rad * a0.sin() };
        let p1 = Vector2 { X: cx + rad * a1.cos(), Y: cy + rad * a1.sin() };
        let large = (a1_deg - a0_deg).abs() > 180.0;
        let sweep = if a1_deg >= a0_deg { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE };
        unsafe {
            let Ok(path) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p1,
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: sweep,
                arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                if let Ok(geo) = path.cast::<ID2D1Geometry>() {
                    self.stroke_path_round(&geo, c, w);
                }
            }
        }
    }
    /// 折线
    pub fn poly(&self, v: &[(f32, f32)], c: C, w: f32) {
        if self.dry.get() || v.len() < 2 { return; }
        let at = |p: &(f32, f32)| Vector2 { X: p.0, Y: p.1 };
        unsafe {
            let Some((p, o)) = self.rt.GetFactory().ok().and_then(|f| f.CreatePathGeometry().ok()).and_then(|p| Some((p.clone(), p.Open().ok()?))) else { return };
            o.BeginFigure(at(&v[0]), D2D1_FIGURE_BEGIN_HOLLOW);
            for q in &v[1..] { o.AddLine(at(q)); }
            o.EndFigure(D2D1_FIGURE_END_OPEN);
            if o.Close().is_ok() { if let Ok(p) = p.cast::<ID2D1Geometry>() { self.line_path(&p, c, w); } }
        }
    }
    /// 圆弧，从正上方顺时针走 v 圈（0..1）；大小不限，边缘平滑
    pub fn arc(&self, at: (f32, f32), rad: f32, v: f32, c: C, w: f32) {
        if v >= 0.999 { return self.stroke(R::new(at.0 - rad, at.1 - rad, 2.0 * rad, 2.0 * rad), rad, c, w); }
        let n = (v * 96.0).ceil().max(1.0);
        let p: Vec<_> = (0..=n as usize).map(|i| { let a = v * i as f32 / n * std::f32::consts::TAU; (at.0 + rad * a.sin(), at.1 - rad * a.cos()) }).collect();
        self.poly(&p, c, w);
        for q in [p[0], p[p.len() - 1]] { self.circle(q.0, q.1, w / 2.0, c); }
    }
    /// 之后的内容按形状裁剪、整体半透明，直到 unlayer
    pub fn layer(&self, r: R, p: &ID2D1Geometry, op: f32) {
        let mut q = D2D1_LAYER_PARAMETERS { contentBounds: r.d2(), geometricMask: std::mem::ManuallyDrop::new(Some(p.clone())), maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, maskTransform: Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 }, opacity: op, opacityBrush: std::mem::ManuallyDrop::new(None), layerOptions: D2D1_LAYER_OPTIONS_NONE };
        unsafe { self.rt.PushLayer(&q, None); std::mem::ManuallyDrop::drop(&mut q.geometricMask); }
    }
    /// f 里画的东西绕 (x, y) 整体放大 k 倍
    pub fn zoom(&self, (x, y): (f32, f32), k: f32, f: impl FnOnce()) {
        if self.dry.get() || (k - 1.0).abs() < 0.0005 { return f(); }
        let mut o = Matrix3x2::default();
        unsafe {
            self.rt.GetTransform(&mut o);
            let (dx, dy) = (x - x * k, y - y * k);
            self.rt.SetTransform(&Matrix3x2 { M11: o.M11 * k, M12: o.M12 * k, M21: o.M21 * k, M22: o.M22 * k, M31: dx * o.M11 + dy * o.M21 + o.M31, M32: dx * o.M12 + dy * o.M22 + o.M32 });
            f();
            self.rt.SetTransform(&o);
        }
    }
    /// 之后画在 r 里的内容整体半透明，直到 unlayer
    pub fn sheer(&self, r: R, op: f32) {
        let q = D2D1_LAYER_PARAMETERS { contentBounds: r.d2(), geometricMask: std::mem::ManuallyDrop::new(None), maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED, maskTransform: Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 }, opacity: op, opacityBrush: std::mem::ManuallyDrop::new(None), layerOptions: D2D1_LAYER_OPTIONS_NONE };
        unsafe { self.rt.PushLayer(&q, None); }
    }
    /// 自上而下的渐变
    pub fn wash(&self, r: R, rad: f32, c: &[C]) {
        if self.dry.get() || r.w <= 0.0 || r.h <= 0.0 || self.out(r, 1.0) { return; }
        let n = (c.len() - 1).max(1) as f32;
        let s: Vec<_> = c.iter().enumerate().map(|(i, &color)| D2D1_GRADIENT_STOP { position: i as f32 / n, color }).collect();
        let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: r.x, Y: r.y }, endPoint: Vector2 { X: r.x, Y: r.y + r.h } };
        unsafe {
            if let Ok(b) = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).and_then(|s| self.rt.CreateLinearGradientBrush(&p, None, &s)) {
                self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, &b);
            }
        }
    }
    pub fn unlayer(&self) { unsafe { self.rt.PopLayer() } }
    /// 形状里的一团柔光，向外渐隐
    pub fn glow(&self, r: &ID2D1Geometry, (x, y): (f32, f32), size: f32, c: C) {
        if self.dry.get() { return; }
        unsafe {
            let s: Vec<_> = [(0.0, 1.0), (0.35, 0.62), (0.7, 0.2), (1.0, 0.0)].iter().map(|&(position, a)| D2D1_GRADIENT_STOP { position, color: C { a: c.a * a, ..c } }).collect();
            let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { X: x, Y: y }, gradientOriginOffset: Vector2::default(), radiusX: size, radiusY: size };
            if let Ok(b) = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).and_then(|s| self.rt.CreateRadialGradientBrush(&p, None, &s)) {
                self.rt.FillGeometry(r, &b, None);
            }
        }
    }
    /// 环形进度，v 为 0..1，从正上方顺时针
    pub fn ring(&self, x: f32, y: f32, rad: f32, w: f32, v: f32, c: C) {
        if self.dry.get() { return; }
        // 用小圆点连成弧：点距小于线宽，看起来连续，不必创建几何对象
        let n = (v.clamp(0.0, 1.0) * 72.0).round() as i32;
        for i in 0..=n {
            let a = i as f32 / 72.0 * std::f32::consts::TAU;
            self.circle(x + rad * a.sin(), y - rad * a.cos(), w / 2.0, c);
        }
    }
    /// 在裁剪区外，画了也看不见；pad 是笔画、字形可能超出 r 的部分
    /// 显卡上的画布出了问题（驱动更新、显卡被拔掉）
    fn lost(&self, e: &windows::core::Error) { if !self.lost.replace(true) { crate::config::log(&format!("显卡绘制失败，重新建立画布: {e}")); } }
    /// 自检用：假装显卡坏了
    #[cfg(feature = "shot")]
    pub fn lose(&self) { self.lost.set(true); }
    /// 自检计时用：把攒着的绘制指令马上做完
    #[cfg(feature = "shot")]
    pub fn flush(&self) { unsafe { let _ = self.rt.Flush(None, None); } }
    pub fn out(&self, r: R, pad: f32) -> bool {
        self.clips.borrow().last().is_some_and(|c| r.x - pad > c.x + c.w || r.x + r.w + pad < c.x || r.y - pad > c.y + c.h || r.y + r.h + pad < c.y)
    }
    pub fn clip(&self, r: Option<R>) {
        if self.dry.get() { return; }
        let mut v = self.clips.borrow_mut();
        match r {
            Some(r) => {
                let c = match v.last() { Some(c) => { let (x, y) = (r.x.max(c.x), r.y.max(c.y)); R::new(x, y, ((r.x + r.w).min(c.x + c.w) - x).max(0.0), ((r.y + r.h).min(c.y + c.h) - y).max(0.0)) } None => r };
                v.push(c);
            }
            None => { v.pop(); }
        }
        drop(v);
        unsafe { match r { Some(r) => self.rt.PushAxisAlignedClip(&r.d2(), D2D1_ANTIALIAS_MODE_ALIASED), None => self.rt.PopAxisAlignedClip() } }
    }

    pub fn set_font(&mut self, f: u8) { if self.font != f { self.font = f; self.fmts.borrow_mut().clear(); self.widths.borrow_mut().clear(); self.lines.borrow_mut().clear(); } }
    fn fmt(&self, size: f32, weight: u32, icon: bool, al: Al) -> Option<IDWriteTextFormat> {
        let k = ((size * 4.0) as u32, weight, icon, al);
        if let Some(f) = self.fmts.borrow().get(&k) { return Some(f.clone()); }
        unsafe {
            let fam = if icon { self.fams.1 } else { [self.fams.0, w!("Microsoft YaHei UI"), w!("DengXian"), w!("SimSun"), w!("KaiTi"), self.fams.2][self.font as usize % 6] };
            let f = self.dw.CreateTextFormat(fam, None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("zh-CN")).ok()?;
            let _ = f.SetTextAlignment(match al { Al::L => DWRITE_TEXT_ALIGNMENT_LEADING, Al::C => DWRITE_TEXT_ALIGNMENT_CENTER, Al::R => DWRITE_TEXT_ALIGNMENT_TRAILING });
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                let _ = f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 }, &sign);
            }
            self.fmts.borrow_mut().insert(k, f.clone());
            Some(f)
        }
    }
    fn set_rmode(&self, m: u8) {
        if self.rmode.replace(m) != m {
            let p = match m { 1 => &self.p_text, 2 => &self.p_bold, _ => &self.p_smooth };
            unsafe { self.rt.SetTextRenderingParams(Some(p)); }
        }
    }
    pub fn text(&self, s: &str, r: R, size: f32, bold: bool, al: Al, c: C) {
        if self.dry.get() || s.is_empty() { return; }
        #[cfg(feature = "shot")]
        { let n = self.width(s, size, bold); if n > r.w + 0.5 { CUT.lock().unwrap().insert(format!("{s} ({n:.0} > {:.0})", r.w)); } }
        if self.out(r, 1.0) { return; }
        use std::hash::{Hash, Hasher};
        let mut k = std::hash::DefaultHasher::new();
        (s, size.to_bits(), bold, al, r.w.to_bits(), r.h.to_bits()).hash(&mut k);
        let k = k.finish();
        let old = self.lines.borrow().get(&k).cloned();
        let l = old.or_else(|| {
            let f = self.fmt(size, if bold { 600 } else { 400 }, false, al)?;
            let u: Vec<u16> = s.encode_utf16().collect();
            let l = unsafe { self.dw.CreateTextLayout(&u, &f, r.w.max(0.0), r.h.max(0.0)) }.ok()?;
            let mut m = self.lines.borrow_mut();
            // 够放下一两页；时钟、网速这些一直在变，满了就重来
            if m.len() >= 400 { m.clear(); }
            m.insert(k, l.clone());
            Some(l)
        });
        let Some(l) = l else { return };
        self.set_rmode(if bold || size > CRISP_MAX { 2 } else { 1 });
        let s = self.scale.get().max(1.0);
        let (sx, sy) = ((r.x * s).round() / s, (r.y * s).round() / s);
        unsafe { self.rt.DrawTextLayout(Vector2 { X: sx, Y: sy }, &l, self.br(c), D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) }
    }
    /// Segoe Fluent Icons（Win10 为 Segoe MDL2 Assets）字形，居中于 r
    pub fn glyph(&self, code: u32, r: R, size: f32, c: C) {
        // 旧字体里唯一缺的一个：划掉的眼睛，用锁代替
        let code = if code == 0xED1A && self.old_icons { 0xE72E } else { code };
        if self.dry.get() || self.out(r, size) { return; }
        let Some(f) = self.fmt(size, 400, true, Al::C) else { return };
        self.set_rmode(0);
        let mut b = [0u16; 2];
        let u = char::from_u32(code).unwrap_or(' ').encode_utf16(&mut b);
        unsafe { self.rt.DrawText(u, &f, &r.d2(), self.br(c), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL) }
    }
    pub fn width(&self, s: &str, size: f32, bold: bool) -> f32 {
        if s.is_empty() { return 0.0; }
        use std::hash::{Hash, Hasher};
        let mut k = std::hash::DefaultHasher::new();
        (s, size.to_bits(), bold).hash(&mut k);
        let k = k.finish();
        if let Some(w) = self.widths.borrow().get(&k) { return *w; }
        let w = self.measure(s, size, bold);
        let mut m = self.widths.borrow_mut();
        // 时钟、网速这些一直在变
        if m.len() > 1500 { m.clear(); }
        m.insert(k, w);
        w
    }
    fn measure(&self, s: &str, size: f32, bold: bool) -> f32 {
        let Some(f) = self.fmt(size, if bold { 600 } else { 400 }, false, Al::L) else { return 0.0 };
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.dw.CreateTextLayout(&u, &f, 4000.0, 100.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
    }

    pub fn bitmap(&self, size: u32, px: &[u8]) -> Option<ID2D1Bitmap> {
        let p = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0,
        };
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: size, height: size }, Some(px.as_ptr() as _), size * 4, &p).ok() }
    }
    pub fn bitmap_wh(&self, w: u32, h: u32, px: &[u8]) -> Option<ID2D1Bitmap> {
        if w == 0 || h == 0 || px.len() < (w * h * 4) as usize { return None; }
        let p = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0,
        };
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as _), w * 4, &p).ok() }
    }

    fn grads(&self) -> Option<&(ID2D1LinearGradientBrush, ID2D1LinearGradientBrush)> {
        self.grads.get_or_init(|| unsafe {
            let mk = |s: &[(f32, f32)]| -> Result<ID2D1LinearGradientBrush> {
                let s: Vec<_> = s.iter().map(|&(position, a)| D2D1_GRADIENT_STOP { position, color: rgba(0xFFFFFF, a) }).collect();
                let c = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                self.rt.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(), None, &c)
            };
            let body = mk(&[(0.0, 0.20), (0.12, 0.07), (0.5, 0.0), (0.88, 0.02), (1.0, 0.10)]).ok()?;
            let rim = mk(&[(0.0, 0.92), (0.22, 0.42), (0.55, 0.20), (0.82, 0.26), (1.0, 0.62)]).ok()?;
            Some((body, rim))
        }).as_ref()
    }
    /// 液态玻璃的表面光泽：顶部高光、极细的亮边、外侧加深的轮廓
    pub fn liquid(&self, r: R, rad: f32) {
        if self.dry.get() || r.w <= 0.0 || r.h <= 0.0 || self.out(r, 4.0) { return; }
        let Some((body, rim)) = self.grads() else { return };
        let k = if self.dark { 0.62 } else { 1.0 };
        unsafe {
            body.SetStartPoint(Vector2 { X: r.x, Y: r.y });
            body.SetEndPoint(Vector2 { X: r.x, Y: r.y + r.h });
            body.SetOpacity(k);
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, body);
            for (d, a) in [(1.5, 0.13), (2.6, 0.06)] { self.stroke(r.inset(d), (rad - d).max(0.0), rgba(0xFFFFFF, a * k * self.edge), 1.2); }
            let q = r.inset(0.5);
            rim.SetStartPoint(Vector2 { X: r.x, Y: r.y });
            rim.SetEndPoint(Vector2 { X: r.x, Y: r.y + r.h });
            rim.SetOpacity((if self.dark { 0.75 } else { 1.0 } * self.edge).min(1.0));
            self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: q.d2(), radiusX: (rad - 0.5).max(0.0), radiusY: (rad - 0.5).max(0.0) }, rim, 1.0, None);
        }
        self.stroke(r.inset(-0.4), rad + 0.4, rgba(0, if self.dark { 0.50 } else { 0.20 }), 0.8);
    }
    /// 玻璃边缘的折射：把壁纸按凸透镜弧度向内弯折，只处理最外一圈
    fn refract(&self, r: R, rad: f32) {
        let (Some((ox, oy, s)), Some(w)) = (self.origin.get(), crate::wall::get()) else { return };
        // 真玻璃自己会折射
        if self.dry.get() || r.w < 8.0 || r.h < 8.0 || crate::lens::on() { return; }
        let (x0, y0) = ((r.x * s).floor(), (r.y * s).floor());
        let (pw, ph) = ((r.w * s).ceil() as i32 + 1, (r.h * s).ceil() as i32 + 1);
        let key = [x0 as i32 + ox, y0 as i32 + oy, pw, ph, (rad * s) as i32, std::sync::Arc::as_ptr(&w) as usize as i32];
        let mut c = self.lens.borrow_mut();
        if c.as_ref().is_none_or(|c| c.0 != key) {
            let o = self.bend.borrow_mut().draw(&w, [r.x * s, r.y * s, r.w * s, r.h * s], rad * s, s, (ox, oy));
            let p = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            *c = unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: pw as u32, height: ph as u32 }, Some(o.as_ptr() as _), pw as u32 * 4, &p) }.ok().map(|b| (key, b));
        }
        if let Some((_, b)) = &*c { self.image(b, R::new(x0 / s, y0 / s, pw as f32 / s, ph as f32 / s), 1.0); }
    }

    /// 从左到右的强调色渐变，叠在底色上
    fn blend(&self, r: R, rad: f32) {
        if self.dry.get() || r.w <= 0.0 || r.h <= 0.0 || self.out(r, 1.0) { return; }
        let a = self.accent;
        // 面板里有强调色的字和按钮，大块的淡一些才看得清
        let k = if r.w.min(r.h) > 120.0 { 0.45 } else { 1.0 };
        // 色相转过去一截，单一强调色也能过渡出两种颜色
        let b = C { r: (a.r + a.b) / 2.0, g: (a.g + a.r) / 2.0 * 0.6, b: (a.b + a.g) / 2.0, a: 1.0 };
        let s = [(0.0, C { a: 0.50 * k, ..a }), (0.5, C { a: 0.26 * k, ..b }), (1.0, C { a: 0.50 * k, ..b })].map(|(position, color)| D2D1_GRADIENT_STOP { position, color });
        let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: r.x, Y: r.y }, endPoint: Vector2 { X: r.x + r.w, Y: r.y + r.h } };
        unsafe {
            if let Ok(b) = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).and_then(|s| self.rt.CreateLinearGradientBrush(&p, None, &s)) {
                self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2(), radiusX: rad, radiusY: rad }, &b);
            }
        }
    }
    /// 浅色下这几种画法的底板垫一层强调色：图标多半是白底的，放在白板上看不清。面板里字多，不动
    pub fn wear(&self, r: R, t: C) -> C {
        use crate::config::*;
        if self.dark || r.w.min(r.h) > 120.0 || !matches!(self.finish.get(), BOLD | NEON | FLAT | TILES) { return t; }
        let (a, k) = (self.accent, 0.30);
        C { r: t.r + (a.r - t.r) * k, g: t.g + (a.g - t.g) * k, b: t.b + (a.b - t.b) * k, a: t.a }
    }
    /// 贴边满宽的顶栏没有整圈边框，只在朝里的一侧收个边。a 是底色浓度
    pub fn trim(&self, r: R, low: bool, a: f32) {
        use crate::config::*;
        let k = self.finish.get();
        if k == BLEND { self.blend(r, 0.0); }
        let (h, c) = match k {
            BOLD => (2.0, C { a: 1.0, ..self.fg() }),
            NEON => (1.6, self.accent),
            WIRE => (1.2, C { a: 0.7, ..self.fg() }),
            FLAT => (2.0, self.accent),
            _ => (0.6, self.line()),
        };
        if k == NEON { self.fade(R::new(r.x, if low { r.y } else { r.y + r.h - 9.0 }, r.w, 9.0), C { a: 0.22 * a.max(0.4), ..self.accent }, !low); }
        self.fill(R::new(r.x, if low { r.y } else { r.y + r.h - h }, r.w, h), 0.0, c);
    }
    /// 底板：画法由 finish 决定，0 是一直以来的玻璃板
    pub fn plate(&self, r: R, rad: f32, (style, alpha): (u8, f32)) {
        use crate::config::*;
        let t = self.wear(r, self.tint(style, alpha));
        let halo = |n: usize, step: f32, dy: f32, c: C| for i in 0..n {
            let (d, k) = (i as f32 * step + 0.6, 1.0 - i as f32 / n as f32);
            self.stroke(R::new(r.x - d, r.y - d + dy, r.w + 2.0 * d, r.h + 2.0 * d), rad + d, C { a: (c.a * k * k * self.shadow).min(1.0), ..c }, step + 0.15);
        };
        match self.finish.get() {
            BOLD => {
                let ink = C { a: 1.0, ..self.fg() };
                // 底色透的时候影子会从里面透出来，干脆不画
                if t.a > 0.85 && self.shadow > 0.0 { self.fill(R::new(r.x + 3.0, r.y + 3.0, r.w, r.h), rad, if self.dark { self.accent } else { ink }); }
                self.fill(r, rad, t);
                self.stroke(r.inset(1.0), (rad - 1.0).max(0.0), ink, 2.0);
            }
            NEON => {
                halo(8, 1.35, 0.0, C { a: 0.34, ..self.accent });
                self.fill(r, rad, t);
                self.stroke(r.inset(2.2), (rad - 2.2).max(0.0), C { a: 0.22, ..self.accent }, 2.0);
                self.stroke(r.inset(0.75), (rad - 0.75).max(0.0), self.accent, 1.5);
            }
            BLEND => {
                halo(8, 1.35, 1.2, rgba(0, 0.075));
                self.fill(r, rad, t);
                self.blend(r, rad);
                self.stroke(r.inset(0.5), (rad - 0.5).max(0.0), rgba(0xFFFFFF, (0.30 * self.edge).min(1.0)), 1.0);
            }
            WIRE => {
                self.fill(r, rad, t);
                self.stroke(r.inset(0.6), (rad - 0.6).max(0.0), C { a: (0.75 * self.edge).min(1.0), ..self.fg() }, 1.2);
            }
            LIFT => {
                halo(9, 1.3, 2.0, rgba(0, 0.17));
                self.fill(r, rad, t);
            }
            FLAT => {
                self.fill(r, rad, t);
                // 圆角的面板接不上直线，改成一圈淡边；竖着的 Dock 由它自己画在朝里的一侧
                if rad > 0.0 { self.stroke(r.inset(0.5), (rad - 0.5).max(0.0), self.line(), 1.0); }
                else if r.w >= r.h { self.fill(R::new(r.x, r.y, r.w, 2.0), 0.0, self.accent); }
            }
            _ => self.glass_plate(r, rad, (style, alpha)),
        }
    }
    /// 玻璃板：阴影、底色、描边
    fn glass_plate(&self, r: R, rad: f32, (style, alpha): (u8, f32)) {
        if style == crate::config::CLEAR {
            self.fill(r, rad, self.tint(style, alpha));
            return;
        }
        // 柔和的投影：越往外越淡
        for i in 0..8 {
            let d = i as f32 * 1.35 + 0.6;
            let k = 1.0 - i as f32 / 8.0;
            self.stroke(R::new(r.x - d, r.y - d + 1.2, r.w + 2.0 * d, r.h + 2.0 * d), rad + d, rgba(0, 0.075 * k * k * self.shadow), 1.5);
        }
        self.fill(r, rad, self.wear(r, self.tint(style, alpha)));
        if style == crate::config::LIQUID { self.refract(r, rad); return self.liquid(r, rad); }
        self.stroke(r.inset(0.5), rad - 0.5, rgba(0xFFFFFF, (if self.dark { 0.20 } else { 0.65 } * self.edge).min(1.0)), 1.0);
        self.stroke(r.inset(-0.4), rad + 0.4, rgba(0, (if self.dark { 0.45 } else { 0.14 } * self.edge).min(1.0)), 0.8);
    }
}

/// 提高模糊背景的饱和度：macOS 毛玻璃鲜亮通透的关键。由系统合成器在显卡上完成
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Vivid(IGraphicsEffectSource);
impl IGraphicsEffect_Impl for Vivid_Impl {
    fn Name(&self) -> Result<HSTRING> { Ok(HSTRING::new()) }
    fn SetName(&self, _: &HSTRING) -> Result<()> { Ok(()) }
}
impl IGraphicsEffectSource_Impl for Vivid_Impl {}
impl IGraphicsEffectD2D1Interop_Impl for Vivid_Impl {
    fn GetEffectId(&self) -> Result<windows::core::GUID> { Ok(CLSID_D2D1Saturation) }
    fn GetNamedPropertyMapping(&self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> { Err(E_INVALIDARG.into()) }
    fn GetPropertyCount(&self) -> Result<u32> { Ok(1) }
    fn GetProperty(&self, _: u32) -> Result<windows::Foundation::IPropertyValue> { windows::Foundation::PropertyValue::CreateSingle(1.7)?.cast() }
    fn GetSource(&self, _: u32) -> Result<IGraphicsEffectSource> { Ok(self.0.clone()) }
    fn GetSourceCount(&self) -> Result<u32> { Ok(1) }
}
fn vivid(c: &Compositor) -> Result<CompositionBrush> {
    let back = c.CreateHostBackdropBrush()?;
    let mk = || -> Result<CompositionBrush> {
        let n = HSTRING::from("b");
        let e: IGraphicsEffect = Vivid(CompositionEffectSourceParameter::Create(&n)?.cast()?).into();
        let b = c.CreateEffectFactory(&e)?.CreateBrush()?;
        b.SetSourceParameter(&n, &back)?;
        b.cast()
    };
    match mk() { Ok(b) => Ok(b), Err(e) => { crate::config::log(&format!("增强饱和度不可用: {e}")); back.cast() } }
}

/// Windows 10 的毛玻璃。那里没有 RectangleClip，系统背景画刷画出来也可能是纯黑，
/// 所以改用系统的亚克力模糊（未公开的 SetWindowCompositionAttribute，1803 起），圆角靠窗口区域裁
struct Acrylic { hwnd: HWND, /** 上次的形状 [左, 上, 右, 下, 圆角直径] 与不透明度 */ last: RefCell<(Vec<[i32; 5]>, u8)> }
impl Acrylic {
    fn new() -> Result<Acrylic> {
        use windows::Win32::System::LibraryLoader::GetProcAddress;
        #[repr(C)]
        struct Accent { state: u32, flags: u32, color: u32, anim: u32 }
        #[repr(C)]
        struct Data { attr: u32, data: *mut Accent, size: usize }
        const WCA_ACCENT_POLICY: u32 = 19;
        const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
        // 没有它，模糊会铺满整个窗口矩形，不理会窗口区域
        const ACCENT_USE_WINDOW_REGION: u32 = 0x10;
        unsafe {
            let f = GetProcAddress(GetModuleHandleW(w!("user32.dll"))?, windows::core::s!("SetWindowCompositionAttribute")).ok_or_else(windows::core::Error::from_thread)?;
            let f: unsafe extern "system" fn(HWND, *mut Data) -> windows::core::BOOL = std::mem::transmute(f);
            let hwnd = glass_window(GetModuleHandleW(None)?.into())?;
            // 底色由内容窗口画，这里只要模糊；完全透明会让系统关掉模糊，留 1/255
            let mut a = Accent { state: ACCENT_ENABLE_ACRYLICBLURBEHIND, flags: ACCENT_USE_WINDOW_REGION, color: 0x0100_0000, anim: 0 };
            if let Err(e) = f(hwnd, &mut Data { attr: WCA_ACCENT_POLICY, data: &mut a, size: size_of::<Accent>() }).ok() { let _ = DestroyWindow(hwnd); return Err(e); }
            let g = Acrylic { hwnd, last: RefCell::new((vec![[0; 5]], 255)) };
            g.set(&[], 1.0, 1.0);
            Ok(g)
        }
    }
    /// 只在这些圆角矩形（逻辑坐标）里模糊；op 小于 1 时与清晰的背景混合
    fn set(&self, v: &[(R, f32)], op: f32, s: f32) {
        let v: Vec<[i32; 5]> = v.iter().map(|(r, k)| [r.x * s, r.y * s, (r.x + r.w) * s, (r.y + r.h) * s, k * s * 2.0].map(|n| n.round() as i32)).collect();
        let a = (op.clamp(0.0, 1.0) * 255.0) as u8;
        let mut l = self.last.borrow_mut();
        unsafe {
            if l.1 != a { let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), a, LWA_ALPHA); }
            if l.0 != v {
                let all = CreateRectRgn(0, 0, 0, 0);
                for &[x, y, r, b, d] in &v {
                    let one = CreateRoundRectRgn(x, y, r + 1, b + 1, d, d);
                    CombineRgn(Some(all), Some(all), Some(one), RGN_OR);
                    let _ = DeleteObject(one.into());
                }
                // 成功后区域归系统所有
                if SetWindowRgn(self.hwnd, Some(all), true) == 0 { let _ = DeleteObject(all.into()); }
            }
        }
        *l = (v, a);
    }
}
impl Acrylic {
    /// 形状不变，只改不透明度
    fn fade(&self, op: f32) {
        let a = (op.clamp(0.0, 1.0) * 255.0) as u8;
        let mut l = self.last.borrow_mut();
        if l.1 != a { l.1 = a; unsafe { let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), a, LWA_ALPHA); } }
    }
}
impl Drop for Acrylic { fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.hwnd); } } }

/// 垫在内容下面的玻璃窗口
unsafe fn glass_window(hi: HINSTANCE) -> Result<HWND> {
    let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_LAYERED;
    let hwnd = CreateWindowExW(ex, crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None)?;
    let on: i32 = 1;
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as _, 4);
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
    Ok(hwnd)
}

struct Glass { hwnd: HWND, _target: DesktopWindowTarget, clip: RectangleClip, visual: SpriteVisual, opacity: std::cell::Cell<f32>, brush: CompositionBrush, /** 真·液态玻璃：画布与画刷；当前是否在用 */ pane: Option<(crate::lens::Pane, CompositionBrush)>, live: std::cell::Cell<bool>, /** 多张分离的玻璃卡片 */ cards: RefCell<Vec<(SpriteVisual, RectangleClip)>> }

/// 一块屏幕表面 = 内容分层窗口 + 可选的毛玻璃窗口
pub struct Surface {
    pub hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scale: f32,
    glass: Option<Glass>,
    /// Windows 10 上代替 glass
    acrylic: Option<Acrylic>,
    /// 普通窗口不置顶
    top: std::cell::Cell<bool>,
    /// 贴着桌面，在所有窗口下面
    deep: std::cell::Cell<bool>,
    /// 材质是液态玻璃：打开了「真正的液态玻璃」时用显卡折射代替系统模糊
    pub liquid: std::cell::Cell<bool>,
    #[cfg(feature = "shot")]
    last: std::cell::Cell<(R, f32, f32)>,
    #[cfg(feature = "shot")]
    kin: RefCell<Vec<(R, f32)>>,
    pub shown: std::cell::Cell<bool>,
    /// 打开、关闭动画：(不透明度, 横向偏移, 纵向偏移)，见 fade.rs
    pub fx: std::cell::Cell<(f32, i32, i32)>,
    /// 玻璃自己的不透明度，再乘上动画的
    base: std::cell::Cell<f32>,
}

/// 本该落在整像素上、只差浮点误差的，对齐过去
pub fn snap(v: f32) -> f32 { let n = v.round(); if (v - n).abs() < 0.01 { n } else { v } }

pub fn in_rect(c: POINT, r: RECT) -> bool { c.x >= r.left && c.x < r.right && c.y >= r.top && c.y < r.bottom }

pub fn transient(class: &str) -> bool {
    crate::view::is_shell(class) || matches!(class, "#32768" | "IME" | "MSCTFIME UI" | "Xaml_WindowedPopupClass")
}

pub(crate) fn overlaps(a: RECT, b: RECT) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

fn intercepts(area: RECT, r: RECT, ex: u32) -> bool {
    ex & WS_EX_TRANSPARENT.0 == 0 && overlaps(area, r)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Coverage { Clear, Covered, SkipRaise }

/// 无关窗口不占用遮挡判断的预算。窗口链在遍历中可能改变，另设硬上限。
fn scan_above<T: Copy>(mut windows: impl Iterator<Item = Result<T>>, relevant: impl Fn(T) -> Option<RECT>,
    temporary: impl Fn(T) -> bool, mut counts: impl FnMut(T, RECT) -> bool) -> Coverage {
    let mut checked = 0;
    let mut covered = false;
    for _ in 0..1024 {
        let window = match windows.next() {
            Some(Ok(h)) => h,
            Some(Err(e)) if e.code() != S_OK => return Coverage::SkipRaise,
            _ => return if covered { Coverage::Covered } else { Coverage::Clear },
        };
        let Some(r) = relevant(window) else { continue };
        // 只有指定的遮挡能触发恢复，但所有相交的临时窗口都要避让。
        if checked == 48 || temporary(window) { return Coverage::SkipRaise; }
        covered |= counts(window, r);
        checked += 1;
    }
    Coverage::SkipRaise
}

/// 只画一块时从哪个像素开始：往前挪到 8 个逻辑像素的整倍数。
/// 文字落在半个像素上时往哪边取整，与画布的起点有关；起点随便取的话，过渡时文字和图标会上下跳一个像素
fn grid(v: i32, s: f32) -> i32 { let n = 8.0 * s; if n >= 1.0 && n.fract() == 0.0 { v - v % n as i32 } else { v } }

impl Surface {
    /// 玻璃窗口，两种实现至多有一个
    fn under(&self) -> Option<HWND> { self.glass.as_ref().map(|g| g.hwnd).or(self.acrylic.as_ref().map(|a| a.hwnd)) }
    pub fn new(g: &Gfx, class: PCWSTR, activate: bool, scale: f32) -> Result<Surface> { Self::make(Some(g), class, activate, scale, true) }
    /// 设置窗口用：别的玻璃要能折射到它，所以不从捕获中排除，自己也只用系统模糊
    pub fn plain(g: &Gfx, class: PCWSTR, scale: f32) -> Result<Surface> { Self::make(Some(g), class, true, scale, false) }
    /// 不带毛玻璃的表面
    pub fn bare(class: PCWSTR, activate: bool, scale: f32) -> Result<Surface> { Self::make(None, class, activate, scale, true) }
    /// 鼠标穿透（只用于装饰性叠加层）
    pub fn pass(&self) { unsafe { SetWindowLongW(self.hwnd, GWL_EXSTYLE, GetWindowLongW(self.hwnd, GWL_EXSTYLE) | WS_EX_TRANSPARENT.0 as i32); } }
    /// 改为普通窗口（设置窗口用），不再置顶
    pub fn normal(&self) {
        self.top.set(false);
        for h in self.under().into_iter().chain([self.hwnd]) { unsafe { let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }
    }
    /// 改为贴着桌面：在所有窗口下面、桌面图标上面
    pub fn sink(&self) { self.normal(); self.deep.set(true); self.raise(); }
    /// 按 Win+D 时桌面会升到最上面，把贴着它的窗口盖住：跟上去，仍旧在它前面一点点
    pub fn follow(&self) {
        if !self.deep.get() || !self.shown.get() { return; }
        unsafe {
            let (mut h, mut desk) = (self.hwnd, None);
            while let Ok(p) = GetWindow(h, GW_HWNDPREV) {
                if IsWindowVisible(p).as_bool() && matches!(crate::tasks::class_of(p).as_str(), "Progman" | "WorkerW") { desk = Some(p); }
                h = p;
            }
            let Some(d) = desk else { return };
            let f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(self.hwnd, Some(GetWindow(d, GW_HWNDPREV).unwrap_or(HWND_TOP)), 0, 0, 0, 0, f);
            if let Some(g) = self.under() { let _ = SetWindowPos(g, Some(self.hwnd), 0, 0, 0, 0, f); }
        }
    }
    /// 提到同层最前，玻璃紧跟在内容后面
    pub fn raise(&self) {
        #[cfg(feature = "shot")]
        if !crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) { return; }
        let f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(if self.deep.get() { HWND_BOTTOM } else if self.top.get() { HWND_TOPMOST } else { HWND_TOP }), 0, 0, 0, 0, f);
            if let Some(g) = self.under() { let _ = SetWindowPos(g, Some(self.hwnd), 0, 0, 0, 0, f); }
        }
    }
    pub fn bounds(&self) -> RECT {
        let POINT { x, y } = self.pos();
        RECT { left: x, top: y, right: x + self.w, bottom: y + self.h }
    }
    /// 几何不变时不重画。只有首次显示才会改变 Z 序，调用方据此恢复弹层。
    pub fn show_sensor(&mut self, g: &Gfx, q: (i32, i32, i32, i32)) -> bool {
        let shown = self.shown.get();
        if q.2 <= 0 || q.3 <= 0 {
            if shown { self.show(false); }
            return false;
        }
        if shown && (self.x, self.y, self.w, self.h) == q { return false; }
        self.place(q.0, q.1, q.2, q.3);
        let r = R::new(0.0, 0.0, q.2 as f32 / self.scale, q.3 as f32 / self.scale);
        self.draw(g, |g| g.fill(r, 0.0, rgba(0, 0.02)));
        !shown && self.shown.get()
    }
    pub(crate) fn coverage(&self, area: RECT, counts: impl FnMut(HWND, RECT) -> bool) -> Coverage {
        if !self.shown.get() { return Coverage::SkipRaise; }
        if area.left >= area.right || area.top >= area.bottom { return Coverage::Clear; }
        #[cfg(feature = "shot")]
        if !crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) { return Coverage::SkipRaise; }
        let mut cur = self.hwnd;
        let windows = std::iter::from_fn(|| unsafe {
            // GetWindow 返回 NULL 时，只有错误码仍为零才是正常到顶。
            SetLastError(WIN32_ERROR(0));
            match GetWindow(cur, GW_HWNDPREV) {
                Ok(h) if !h.0.is_null() => { cur = h; Some(Ok(h)) }
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            }
        });
        scan_above(windows, |p| unsafe {
            let mut r = RECT::default();
            (IsWindowVisible(p).as_bool() && GetWindowRect(p, &mut r).is_ok()
                && intercepts(area, r, GetWindowLongW(p, GWL_EXSTYLE) as u32)
                && crate::tasks::cloaked(p) == 0).then_some(r)
        }, |p| transient(&crate::tasks::class_of(p)), counts)
    }
    /// 只检查需要接收输入的区域，不把透明的标签留白算成遮挡。
    pub fn covered_by(&self, area: RECT, ignore: impl Fn(HWND) -> bool) -> bool {
        self.coverage(area, |h, _| !ignore(h)) == Coverage::Covered
    }
    /// 目标当前范围上方存在临时系统界面或无法确认安全时，应避让本次提顶。
    pub fn blocked_by_transient(&self) -> bool {
        self.coverage(self.bounds(), |_, _| true) == Coverage::SkipRaise
    }
    /// 每个恢复目标独立避让系统菜单和输入法，按含动画偏移的实际窗口范围判断。
    pub fn raise_unless_transient(&self) -> bool {
        if self.blocked_by_transient() { return false; }
        self.raise();
        true
    }
    /// 只移动，不重绘
    pub fn shift(&mut self, x: i32, y: i32) {
        (self.x, self.y) = (x, y);
        let POINT { x, y } = self.pos();
        for h in self.under().into_iter().chain([self.hwnd]) { unsafe { let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER); } }
    }
    fn make(g: Option<&Gfx>, class: PCWSTR, activate: bool, scale: f32, lens: bool) -> Result<Surface> {
        let lens = lens && crate::lens::on();
        unsafe {
            let hi: HINSTANCE = GetModuleHandleW(None)?.into();
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | if activate { WINDOW_EX_STYLE(0) } else { WS_EX_NOACTIVATE };
            let glass = g.and_then(|g| g.comp.as_ref()).and_then(|c| Self::make_glass(c, hi, lens.then_some(scale)).map_err(|e| crate::config::log(&format!("glass: {e}"))).ok());
            let acrylic = g.filter(|g| g.acrylic).and_then(|_| Acrylic::new().map_err(|e| crate::config::log(&format!("acrylic: {e}"))).ok());
            let hwnd = match CreateWindowExW(ex, class, w!("DeskGlaze"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None) {
                Ok(h) => h,
                // 玻璃窗口已经建好：一起收掉
                Err(e) => { if let Some(g) = &glass { let _ = DestroyWindow(g.hwnd); } return Err(e); }
            };
            let on: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as _, 4);
            // 玻璃折射的画面里不能有我们自己
            if lens { for h in glass.iter().map(|g| g.hwnd).chain([hwnd]) { crate::lens::hide(h, true); } }
            // Win+D / Aero Peek 时不隐藏
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
            Ok(Surface { hwnd, dc: CreateCompatibleDC(None), bmp: HBITMAP::default(), x: 0, y: 0, w: 0, h: 0, scale, glass, acrylic, top: std::cell::Cell::new(true), deep: Default::default(), liquid: Default::default(), #[cfg(feature = "shot")] last: Default::default(), #[cfg(feature = "shot")] kin: Default::default(), shown: std::cell::Cell::new(false), fx: std::cell::Cell::new((1.0, 0, 0)), base: std::cell::Cell::new(1.0) })
        }
    }

    unsafe fn make_glass(c: &Compositor, hi: HINSTANCE, lens: Option<f32>) -> Result<Glass> {
        let hwnd = glass_window(hi)?;
        // 半路失败时窗口要收掉，不然每次重试都多留一个
        Self::fill_glass(c, hwnd, lens).inspect_err(|_| { let _ = DestroyWindow(hwnd); })
    }
    unsafe fn fill_glass(c: &Compositor, hwnd: HWND, lens: Option<f32>) -> Result<Glass> {
        let on: i32 = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4)?;
        let target = c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;
        let s = c.CreateSpriteVisual()?;
        s.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
        let brush = vivid(c)?;
        s.SetBrush(&brush)?;
        let clip = c.CreateRectangleClip()?;
        s.SetClip(&clip)?;
        target.SetRoot(&s)?;
        let pane = lens.and_then(crate::lens::Pane::new).and_then(|p| {
            let mk = || -> Result<CompositionBrush> {
                let b = c.CreateSurfaceBrushWithSurface(&c.cast::<ICompositorInterop>()?.CreateCompositionSurfaceForSwapChain(&p.chain)?)?;
                b.SetStretch(CompositionStretch::None)?;
                b.SetHorizontalAlignmentRatio(0.0)?;
                b.SetVerticalAlignmentRatio(0.0)?;
                b.cast()
            };
            match mk() { Ok(b) => Some((p, b)), Err(e) => { crate::config::log(&format!("液态玻璃画刷: {e}")); None } }
        });
        Ok(Glass { pane, live: Default::default(), hwnd, _target: target, clip, visual: s, opacity: std::cell::Cell::new(1.0), brush, cards: Default::default() })
    }

    /// 物理像素位置与大小；尺寸变化才重建位图
    pub fn place(&mut self, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            if (w, h) != (self.w, self.h) || self.bmp.is_invalid() {
                let bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                if let Ok(b) = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    SelectObject(self.dc, b.into());
                    if !self.bmp.is_invalid() { let _ = DeleteObject(self.bmp.into()); }
                    self.bmp = b;
                }
            }
            (self.x, self.y, self.w, self.h) = (x, y, w, h);
            let POINT { x, y } = self.pos();
            if let Some(h0) = self.under() { let _ = SetWindowPos(h0, None, x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER); }
            if let Some(gl) = &self.glass {
                if let Some((p, _)) = &gl.pane { p.place(x, y, w, h); }
            }
        }
    }

    /// 玻璃区域（逻辑坐标）；None 表示无玻璃
    /// op 是模糊强度：小于 1 时与清晰的背景混合，看起来更通透
    pub fn glass(&self, r: Option<R>, rad: f32, op: f32) {
        #[cfg(feature = "shot")]
        self.last.set((r.unwrap_or_default(), rad, op));
        if let Some(a) = &self.acrylic { self.base.set(op); return a.set(r.map(|r| (r, rad)).as_slice(), op * self.fx.get().0, self.scale); }
        let Some(gl) = &self.glass else { return };
        let s = self.scale;
        let op = self.lens(gl, r.map(|r| (r, rad)).as_slice(), op);
        self.base.set(op);
        self.dim(gl);
        let r = r.unwrap_or_default();
        let v = Vector2 { X: rad * s, Y: rad * s };
        let c = &gl.clip;
        let _ = c.SetLeft(snap(r.x * s));
        let _ = c.SetTop(snap(r.y * s));
        let _ = c.SetRight(snap((r.x + r.w) * s));
        let _ = c.SetBottom(snap((r.y + r.h) * s));
        let _ = c.SetTopLeftRadius(v);
        let _ = c.SetTopRightRadius(v);
        let _ = c.SetBottomLeftRadius(v);
        let _ = c.SetBottomRightRadius(v);
    }

    /// 首帧提交前沿用系统模糊，提交后通知界面线程重画。
    pub fn defer_lens(&self, note: usize, once: bool) {
        if let Some((p, _)) = self.glass.as_ref().and_then(|gl| gl.pane.as_ref()) {
            p.notify_on_present(note, once);
        }
    }

    /// 真玻璃开着时把形状交给它，并在两种画刷之间切换；返回图层应有的不透明度
    fn lens(&self, gl: &Glass, v: &[(R, f32)], op: f32) -> f32 {
        let Some((p, b)) = &gl.pane else { return op };
        let (liquid, s) = (self.liquid.get(), self.scale);
        let shapes = if liquid {
            v.iter().map(|(r, k)| ([r.x * s, r.y * s, r.w * s, r.h * s], k * s)).collect()
        } else { vec![] };
        let ready = p.shapes(shapes, op);
        let live = liquid && ready;
        if gl.live.replace(live) != live {
            let b = if live { b } else { &gl.brush };
            let _ = gl.visual.SetBrush(b);
            for (x, _) in gl.cards.borrow().iter() { let _ = x.SetBrush(b); }
        }
        if live { 1.0 } else { op }
    }

    /// 多块互相分离的玻璃：底层透明，每块是一个带圆角裁剪的子图层
    pub fn glass_cards(&self, v: &[(R, f32)], op: f32) {
        #[cfg(feature = "shot")]
        { *self.kin.borrow_mut() = v.to_vec(); self.last.set((R::default(), 0.0, op)); }
        if let Some(a) = &self.acrylic { self.base.set(op); return a.set(v, op * self.fx.get().0, self.scale); }
        let Some(gl) = &self.glass else { return };
        let s = self.scale;
        let op = self.lens(gl, v, op);
        let brush = match &gl.pane { Some((_, b)) if gl.live.get() => b, _ => &gl.brush };
        let clip = |k: &RectangleClip, r: R, rad: f32| -> Result<()> {
            k.SetLeft(r.x * s)?;
            k.SetTop(r.y * s)?;
            k.SetRight((r.x + r.w) * s)?;
            k.SetBottom((r.y + r.h) * s)?;
            let q = Vector2 { X: rad * s, Y: rad * s };
            k.SetTopLeftRadius(q)?;
            k.SetTopRightRadius(q)?;
            k.SetBottomLeftRadius(q)?;
            k.SetBottomRightRadius(q)
        };
        let set = || -> Result<()> {
            gl.visual.SetBrush(None)?;
            clip(&gl.clip, R::new(0.0, 0.0, self.w as f32 / s, self.h as f32 / s), 0.0)?;
            let kids = gl.visual.Children()?;
            let mut c = gl.cards.borrow_mut();
            while c.len() > v.len() { if let Some(x) = c.pop() { kids.Remove(&x.0)?; } }
            while c.len() < v.len() {
                let m = gl.visual.Compositor()?;
                let (x, k) = (m.CreateSpriteVisual()?, m.CreateRectangleClip()?);
                x.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
                x.SetBrush(brush)?;
                x.SetClip(&k)?;
                kids.InsertAtTop(&x)?;
                c.push((x, k));
            }
            for ((x, k), (r, rad)) in c.iter().zip(v) { x.SetOpacity(op)?; clip(k, *r, *rad)?; }
            Ok(())
        };
        if let Err(e) = set() { crate::config::log(&format!("卡片玻璃: {e}")); }
        // 每张卡片各有自己的强度，外层只管动画
        self.base.set(1.0);
        self.dim(gl);
    }
    fn dim(&self, gl: &Glass) {
        let op = self.base.get() * self.fx.get().0;
        if gl.opacity.replace(op) != op { let _ = gl.visual.SetOpacity(op); }
    }
    /// 底下是实时折射的玻璃：它跟着窗口挪一步就要重画一次
    pub fn refracts(&self) -> bool { self.liquid.get() && self.glass.as_ref().is_some_and(|g| g.pane.is_some()) }
    /// 现在实际所在的位置
    fn pos(&self) -> POINT { let (_, dx, dy) = self.fx.get(); POINT { x: self.x + dx, y: self.y + dy } }
    fn blend(&self, alpha: u8) -> BLENDFUNCTION { BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (alpha as f32 * self.fx.get().0).round() as u8, AlphaFormat: AC_SRC_ALPHA as u8 } }
    /// 动画的一帧：整个表面（连同玻璃）变淡、挪开一点，内容不重画
    pub fn pose(&self, a: f32, dx: i32, dy: i32) {
        let was = self.fx.replace((a, dx, dy));
        if was == (a, dx, dy) || self.w <= 0 || self.h <= 0 { return; }
        crate::lens::hush();
        let at = self.pos();
        unsafe {
            if (was.1, was.2) != (dx, dy) {
                if let Some(h) = self.under() { let _ = SetWindowPos(h, None, at.x, at.y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER); }
                if let Some((p, _)) = self.glass.as_ref().and_then(|g| g.pane.as_ref()) { p.place(at.x, at.y, self.w, self.h); }
            }
            if let Some(g) = &self.glass { self.dim(g); }
            if let Some(g) = &self.acrylic { g.fade(self.base.get() * a); }
            // 像素没变，只报一个点，免得每帧把整张图再交一遍
            let (b, size, from, dirty) = (self.blend(255), SIZE { cx: self.w, cy: self.h }, POINT::default(), RECT { left: 0, top: 0, right: 1, bottom: 1 });
            let u = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, pptDst: &at, psize: &size, hdcSrc: self.dc, pptSrc: &from, pblend: &b, dwFlags: ULW_ALPHA, prcDirty: &dirty, ..Default::default() };
            #[cfg(feature = "shot")] let lap = std::time::Instant::now();
            let _ = UpdateLayeredWindowIndirect(self.hwnd, &u);
            #[cfg(feature = "shot")] crate::shot::lap(5, lap);
        }
    }
    /// 窗口马上要销毁：把画面和玻璃移到一个鼠标穿透、不抢焦点的新窗口上，自己只剩空壳
    pub fn ghost(&mut self) -> Option<Surface> {
        if self.w <= 0 || self.h <= 0 || self.bmp.is_invalid() { return None; }
        unsafe {
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(ex, crate::GLASS_CLASS, w!("DeskGlaze"), WS_POPUP, 0, 0, 0, 0, None, None, Some(GetModuleHandleW(None).ok()?.into()), None).ok()?;
            let on: i32 = 1;
            for k in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] { let _ = DwmSetWindowAttribute(hwnd, k, &on as *const _ as _, 4); }
            if self.glass.as_ref().is_some_and(|g| g.pane.is_some()) { crate::lens::hide(hwnd, true); }
            let g = Surface {
                hwnd, dc: std::mem::take(&mut self.dc), bmp: std::mem::take(&mut self.bmp), x: self.x, y: self.y, w: self.w, h: self.h, scale: self.scale,
                glass: self.glass.take(), acrylic: self.acrylic.take(), top: std::cell::Cell::new(true), deep: Default::default(), liquid: self.liquid.clone(),
                #[cfg(feature = "shot")] last: Default::default(), #[cfg(feature = "shot")] kin: Default::default(),
                shown: std::cell::Cell::new(true), fx: self.fx.clone(), base: self.base.clone(),
            };
            let _ = UpdateLayeredWindow(hwnd, None, Some(&g.pos()), Some(&SIZE { cx: g.w, cy: g.h }), Some(g.dc), Some(&POINT::default()), COLORREF(0), Some(&g.blend(255)), ULW_ALPHA);
            #[cfg(feature = "shot")]
            if !crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) { return Some(g); }
            // 紧贴在原窗口下面出现，原窗口随后销毁，中间没有空档。设置窗口不置顶：放到最上面，免得被接过焦点的窗口盖住
            let f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd, Some(if self.top.get() { self.hwnd } else { HWND_TOPMOST }), 0, 0, 0, 0, f | SWP_SHOWWINDOW);
            if let Some(u) = g.under() { let _ = SetWindowPos(u, Some(hwnd), 0, 0, 0, 0, f); }
            Some(g)
        }
    }

    pub fn draw(&self, g: &Gfx, f: impl FnOnce(&Gfx)) {
        self.draw_a(g, 255, f)
    }

    pub fn draw_a(&self, g: &Gfx, alpha: u8, f: impl FnOnce(&Gfx)) { self.draw_in(g, alpha, None, f) }
    /// part 有值时只重画这一块，其余留着上一帧的；窗口软件绘制，耗时与面积成正比
    pub fn draw_in(&self, g: &Gfx, alpha: u8, part: Option<R>, f: impl FnOnce(&Gfx)) { self.draw_then(g, alpha, part, f, |_, _, _| {}) }
    /// f 画完、交给系统之前，由 then 再直接改一遍像素；f 返回的东西转交给 then，见 bits
    pub fn draw_then<T>(&self, g: &Gfx, alpha: u8, part: Option<R>, f: impl FnOnce(&Gfx) -> T, then: impl FnOnce(T, &mut [u8], (i32, i32))) {
        if self.w <= 0 || self.h <= 0 { return; }
        unsafe {
            // 对齐到整像素，边上才不会留下半透明的缝
            let s = self.scale;
            let all = RECT { left: 0, top: 0, right: self.w, bottom: self.h };
            // 只画一块时，画布也只绑这一块：绑定和收尾都要把绑住的像素整个过一遍，绑整窗的话画得再少也省不下来
            let px = part.map_or(all, |r| RECT { left: ((r.x * s).floor() as i32).max(0), top: ((r.y * s).floor() as i32).max(0), right: (((r.x + r.w) * s).ceil() as i32).min(self.w), bottom: (((r.y + r.h) * s).ceil() as i32).min(self.h) });
            let px = RECT { left: grid(px.left, s), top: grid(px.top, s), ..px };
            if px.left >= px.right || px.top >= px.bottom { return; }
            let part = part.map(|_| R::new(px.left as f32 / s, px.top as f32 / s, (px.right - px.left) as f32 / s, (px.bottom - px.top) as f32 / s));
            #[cfg(feature = "shot")] let lap = std::time::Instant::now();
            let (pw, ph) = ((px.right - px.left) as u32, (px.bottom - px.top) as u32);
            let pad = match (&g.gpu, &g.soft) {
                (Some(u), _) => { let Ok(p) = u.pad(pw, ph) else { return }; u.dc.SetTarget(&p.bmp); Some((u, p)) }
                (_, Some(d)) => { if d.BindDC(self.dc, &px).is_err() { return; } None }
                _ => return,
            };
            g.rt.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            g.scale.set(self.scale);
            g.rt.BeginDraw();
            g.rt.SetTransform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: -px.left as f32 / s, M32: -px.top as f32 / s });
            // 显卡上的画布比窗口大，整窗重画时也要圈住
            let ring = part.or(pad.is_some().then(|| R::new(0.0, 0.0, self.w as f32 / s, self.h as f32 / s)));
            if ring.is_some() { g.clip(ring); }
            g.rt.Clear(Some(&rgba(0, 0.0)));
            #[cfg(feature = "shot")] let lap = { g.flush(); crate::shot::lap(7, lap) };
            let t = f(g);
            if ring.is_some() { g.clip(None); }
            #[cfg(feature = "shot")] let lap = { g.flush(); crate::shot::lap(1, lap) };
            let done = g.rt.EndDraw(None, None);
            if let Some((u, p)) = pad {
                u.dc.SetTarget(None);
                if let Err(e) = &done { g.lost(e); return; }
                // 读回这一块，写进窗口的位图
                u.ctx.CopySubresourceRegion(&p.back, 0, 0, 0, 0, &p.tex, 0, Some(&D3D11_BOX { left: 0, top: 0, front: 0, right: pw, bottom: ph, back: 1 }));
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                if let Err(e) = u.ctx.Map(&p.back, 0, D3D11_MAP_READ, 0, Some(&mut m)) { g.lost(&e); return; }
                let (x0, y0, w, n) = (px.left as usize, px.top as usize, self.w as usize, pw as usize * 4);
                self.bits(|to, _| for y in 0..ph as usize { to[((y0 + y) * w + x0) * 4..][..n].copy_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), n)); });
                u.ctx.Unmap(&p.back, 0);
            }
            #[cfg(feature = "shot")] let lap = crate::shot::lap(8, lap);
            self.bits(|px, size| then(t, px, size));
            #[cfg(feature = "shot")] let lap = crate::shot::lap(2, lap);
            // 也只把这一块交给系统
            let (b, at, size, from) = (self.blend(alpha), self.pos(), SIZE { cx: self.w, cy: self.h }, POINT::default());
            let u = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, pptDst: &at, psize: &size, hdcSrc: self.dc, pptSrc: &from, pblend: &b, dwFlags: ULW_ALPHA, prcDirty: if part.is_some() { &px } else { std::ptr::null() }, ..Default::default() };
            let _ = UpdateLayeredWindowIndirect(self.hwnd, &u);
            #[cfg(feature = "shot")] { crate::shot::lap(3, lap); crate::shot::count(4); }
        }
        if !self.shown.get() { self.show(true); }
    }

    /// 直接读写像素（预乘 BGRA）和窗口的宽高；没有位图，或者换大小时新的没建成、手里还是旧的，返回假
    fn bits(&self, f: impl FnOnce(&mut [u8], (i32, i32))) -> bool {
        let mut bm = BITMAP::default();
        unsafe {
            if self.w <= 0 || self.h <= 0 || GetObjectW(self.bmp.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) == 0 || bm.bmBits.is_null() || (bm.bmWidth, bm.bmHeight) != (self.w, self.h) { return false; }
            let _ = GdiFlush();
            f(std::slice::from_raw_parts_mut(bm.bmBits as *mut u8, (self.w * self.h * 4) as usize), (self.w, self.h));
        }
        true
    }
    /// 只改一小块（物理像素），其余留着上一帧的，也只把这一块交给系统
    pub fn patch(&self, r: RECT, f: impl FnOnce(&mut [u8], (i32, i32))) {
        let r = RECT { left: r.left.max(0), top: r.top.max(0), right: r.right.min(self.w), bottom: r.bottom.min(self.h) };
        if r.left >= r.right || r.top >= r.bottom || !self.bits(f) { return; }
        let b = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (size, from) = (SIZE { cx: self.w, cy: self.h }, POINT::default());
        let u = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, psize: &size, hdcSrc: self.dc, pptSrc: &from, pblend: &b, dwFlags: ULW_ALPHA, prcDirty: &r, ..Default::default() };
        unsafe { let _ = UpdateLayeredWindowIndirect(self.hwnd, &u); }
    }

    /// 很小又每帧都变的图层：直接写像素（预乘 BGRA），不经过显卡再读回来，快几十倍
    pub fn poke(&self, f: impl FnOnce(&mut [u8], i32, i32)) {
        if !self.bits(|px, (w, h)| { px.fill(0); f(px, w, h); }) { return; }
        unsafe {
            let b = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(self.hwnd, None, Some(&POINT { x: self.x, y: self.y }), Some(&SIZE { cx: self.w, cy: self.h }), Some(self.dc), Some(&POINT::default()), COLORREF(0), Some(&b), ULW_ALPHA);
        }
        if !self.shown.get() { self.show(true); }
    }

    pub fn show(&self, on: bool) {
        self.shown.set(on);
        if let Some((p, _)) = self.glass.as_ref().and_then(|g| g.pane.as_ref()) { p.show(on); }
        #[cfg(feature = "shot")]
        if !crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) { return; }
        unsafe {
            let cmd = if on { SW_SHOWNOACTIVATE } else { SW_HIDE };
            if let Some(g) = self.under() { let _ = ShowWindow(g, cmd); }
            let _ = ShowWindow(self.hwnd, cmd);
            if on {
                if !self.top.get() {
                    self.raise();
                } else if !self.raise_unless_transient() {
                    if let Some(g) = self.under() {
                        let _ = SetWindowPos(g, Some(self.hwnd), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
            }
        }
    }

    /// 自检用：存为带透明度的 BMP，玻璃参数写在旁边的 txt，由脚本合成到壁纸上
    #[cfg(feature = "shot")]
    pub fn save(&self, path: &std::path::Path) {
        let mut bm = BITMAP::default();
        let n = (self.w * self.h * 4) as usize;
        let px = unsafe {
            if GetObjectW(self.bmp.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) == 0 || bm.bmBits.is_null() { return; }
            std::slice::from_raw_parts(bm.bmBits as *const u8, n)
        };
        let mut o = Vec::with_capacity(n + 54);
        o.extend_from_slice(b"BM");
        for v in [n as u32 + 54, 0, 54, 40, self.w as u32, -self.h as u32, 1 | 32 << 16, 0, n as u32, 0, 0, 0, 0] { o.extend_from_slice(&v.to_le_bytes()); }
        for (i, p) in px.chunks_exact(4).enumerate() {
            let _ = i;
            o.extend_from_slice(p);
        }
        let _ = std::fs::write(path, o);
        let (r, rad, op) = self.last.get();
        let s = self.scale;
        let _ = std::fs::write(path.with_extension("txt"), format!("{} {} {} {} {} {} {} {} {}", self.x, self.y, r.x * s, r.y * s, r.w * s, r.h * s, rad * s, op, self.shown.get() as u8) + &self.kin.borrow().iter().map(|(r, k)| format!("\n{} {} {} {} {}", r.x * s, r.y * s, r.w * s, r.h * s, k * s)).collect::<String>());
        let gp = path.with_extension("glass");
        let _ = std::fs::remove_file(&gp);
        if let Some((w, h, px)) = self.glass.as_ref().filter(|g| g.live.get()).and_then(|g| g.pane.as_ref()).and_then(|p| p.0.read()) {
            let _ = std::fs::write(gp, [&w.to_le_bytes()[..], &h.to_le_bytes()[..], &px].concat());
        }
    }

    /// 自检用：本窗口所在区域的屏幕像素，只在内存里比较
    #[cfg(feature = "shot")]
    pub fn peek(&self) -> Vec<u8> { Self::peek_at((self.x, self.y, self.w, self.h)) }
    #[cfg(feature = "shot")]
    pub fn peek_at((x, y, w, h): (i32, i32, i32, i32)) -> Vec<u8> {
        unsafe {
            let (sd, md) = (GetDC(None), CreateCompatibleDC(None));
            let b = CreateCompatibleBitmap(sd, w, h);
            let old = SelectObject(md, b.into());
            let _ = BitBlt(md, 0, 0, w, h, Some(sd), x, y, SRCCOPY | CAPTUREBLT);
            SelectObject(md, old);
            let v = dib_bits(b).map(|x| x.2.to_vec()).unwrap_or_default();
            let _ = DeleteObject(b.into());
            let _ = DeleteDC(md);
            ReleaseDC(None, sd);
            v
        }
    }

    /// 自检用：截取屏幕上本窗口所在的区域
    #[cfg(feature = "shot")]
    pub fn save_screen(&self, path: &std::path::Path) {
        unsafe {
            let (sd, md) = (GetDC(None), CreateCompatibleDC(None));
            let b = CreateCompatibleBitmap(sd, self.w, self.h);
            let old = SelectObject(md, b.into());
            let _ = BitBlt(md, 0, 0, self.w, self.h, Some(sd), self.x, self.y, SRCCOPY | CAPTUREBLT);
            SelectObject(md, old);
            if let Some((w, h, px)) = dib_bits(b) {
                let mut o = b"BM".to_vec();
                for v in [px.len() as u32 + 54, 0, 54, 40, w as u32, -h as u32, 1 | 32 << 16, 0, px.len() as u32, 0, 0, 0, 0] { o.extend_from_slice(&v.to_le_bytes()); }
                o.extend_from_slice(&px);
                let _ = std::fs::write(path, o);
            }
            let _ = DeleteObject(b.into());
            let _ = DeleteDC(md);
            ReleaseDC(None, sd);
        }
    }

    /// 供 DWM 缩略图使用的窗口（在内容之下）
    pub fn to_logical(&self, x: i32, y: i32) -> (f32, f32) { (x as f32 / self.scale, y as f32 / self.scale) }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            for h in self.under().into_iter().chain([self.hwnd]) { crate::lens::hide(h, false); }
            let _ = DestroyWindow(self.hwnd);
            if let Some(g) = &self.glass { let _ = DestroyWindow(g.hwnd); }
            let _ = DeleteDC(self.dc);
            if !self.bmp.is_invalid() { let _ = DeleteObject(self.bmp.into()); }
        }
    }
}

// ---------- 图标 → 预乘 BGRA 像素 ----------

pub unsafe fn dib_bits(hb: HBITMAP) -> Option<(i32, i32, Vec<u8>)> { dib_any(hb, 1024) }
pub unsafe fn dib_any(hb: HBITMAP, max: i32) -> Option<(i32, i32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    if GetObjectW(hb.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _)) == 0 { return None; }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 || w > max || h > max { return None; }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
        ..Default::default()
    };
    let mut v = vec![0u8; (w * h * 4) as usize];
    let dc = GetDC(None);
    let n = GetDIBits(dc, hb, 0, h as u32, Some(v.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    (n > 0).then_some((w, h, v))
}

/// 预乘 alpha（BGRA）
fn premultiply(v: &mut [u8]) {
    for p in v.chunks_exact_mut(4) {
        let a = p[3] as u32;
        for c in &mut p[..3] { *c = (*c as u32 * a / 255) as u8; }
    }
}
fn premultiply_if_straight(v: &mut [u8]) {
    if v.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
        premultiply(v);
    }
}

/// Shell 图标位图（部分来源为非预乘 BGRA，按需预乘）转为正方形像素
pub fn hbitmap_pixels(hb: HBITMAP) -> Option<(u32, Vec<u8>)> {
    let (w, h, mut v) = unsafe { dib_bits(hb) }?;
    premultiply_if_straight(&mut v);
    Some(square(w, h, v))
}

pub fn square(w: i32, h: i32, v: Vec<u8>) -> (u32, Vec<u8>) {
    if w == h { return (w as u32, v); }
    let n = w.max(h);
    let mut o = vec![0u8; (n * n * 4) as usize];
    let (dx, dy) = ((n - w) / 2, (n - h) / 2);
    for y in 0..h {
        let s = (y * w * 4) as usize;
        let d = (((y + dy) * n + dx) * 4) as usize;
        o[d..d + (w * 4) as usize].copy_from_slice(&v[s..s + (w * 4) as usize]);
    }
    (n as u32, o)
}

pub fn hicon_pixels(hi: HICON) -> Option<(u32, Vec<u8>)> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(hi, &mut ii).ok()?;
        let r = (|| {
            let (w, h, mut v) = dib_bits(ii.hbmColor)?;
            let opaque = v.chunks_exact(4).all(|p| p[3] == 0);
            if opaque {
                // 老图标没有 alpha，用掩码生成
                let m = dib_bits(ii.hbmMask).map(|m| m.2);
                for (i, p) in v.chunks_exact_mut(4).enumerate() {
                    let on = m.as_ref().is_none_or(|m| m.get(i * 4).copied().unwrap_or(0) == 0);
                    if on { p[3] = 255 } else { p.fill(0) }
                }
            } else {
                premultiply(&mut v);
            }
            Some(square(w, h, v))
        })();
        let _ = DeleteObject(ii.hbmColor.into());
        let _ = DeleteObject(ii.hbmMask.into());
        r
    }
}

/// 把边长 size 的方图缩放成边长 n，叠到 (x, y)；两边都是预乘的 BGRA，(w, h) 是 px 的宽高。
/// 给动画用：不必每帧新建位图、再画一遍它下面的东西
pub fn lay(px: &mut [u8], (w, h): (i32, i32), (x, y, n): (i32, i32, i32), size: u32, src: &[u8]) {
    let (n0, k) = (size as usize, size as f32 / n.max(1) as f32);
    if n <= 0 || n0 == 0 || src.len() < n0 * n0 * 4 { return; }
    // 每个目标像素从第几个源像素取起、各占多少：放大时按远近混合相邻两个，缩小时盖到的都算上
    let wide = k.max(1.0);
    let taps: Vec<(usize, Vec<f32>)> = (0..n).map(|i| {
        let c = (i as f32 + 0.5) * k - 0.5;
        let (a, b) = ((c - wide).ceil().max(0.0) as usize, ((c + wide).floor() as usize).min(n0 - 1));
        let v: Vec<f32> = (a..=b).map(|j| (1.0 - (j as f32 - c).abs() / wide).max(0.0)).collect();
        let sum = v.iter().sum::<f32>().max(1e-6);
        (a, v.iter().map(|t| t / sum).collect())
    }).collect();
    // 先横着缩放每一行，再竖着合成
    let rows: Vec<[f32; 4]> = (0..n0).flat_map(|j| taps.iter().map(move |(a, v)| std::array::from_fn(|c| v.iter().enumerate().map(|(i, t)| src[(j * n0 + a + i) * 4 + c] as f32 * t).sum()))).collect();
    for (j, (a, v)) in taps.iter().enumerate().filter(|(j, _)| (0..h).contains(&(y + *j as i32))) {
        for i in (0..n).filter(|i| (0..w).contains(&(x + i))) {
            let c: [f32; 4] = std::array::from_fn(|c| v.iter().enumerate().map(|(k, t)| rows[(a + k) * n as usize + i as usize][c] * t).sum());
            let p = &mut px[(((y + j as i32) * w + x + i) * 4) as usize..][..4];
            for (p, q) in p.iter_mut().zip(c) { *p = (q + *p as f32 * (1.0 - c[3] / 255.0) + 0.5).min(255.0) as u8; }
        }
    }
}

#[allow(dead_code)]
pub fn h(s: &str) -> HSTRING { HSTRING::from(s) }

#[cfg(test)]
mod tests {
    use super::*;

    fn scan<T: Copy>(windows: impl Iterator<Item = T>, relevant: impl Fn(T) -> bool, temporary: impl Fn(T) -> bool) -> Coverage {
        scan_above(windows.map(Ok), |h| relevant(h).then(RECT::default), temporary, |_, _| true)
    }

    #[test]
    fn interrupted_walk_vetoes_even_an_already_covered_target() {
        let walk = |code| {
            let end = Err(windows::core::Error::from_hresult(code));
            scan_above([Ok(1), end].into_iter(), |_| Some(RECT::default()), |_| false, |_, _| true)
        };
        assert_eq!(walk(S_OK), Coverage::Covered);
        assert_eq!(walk(ERROR_INVALID_WINDOW_HANDLE.to_hresult()), Coverage::SkipRaise);
    }

    #[test]
    fn only_selected_windows_count_but_any_transient_vetoes() {
        let check = |source, menu| scan_above([Ok(1), Ok(2)].into_iter(), |_| Some(RECT::default()),
            |h| h == menu, |h, _| h == source);
        assert_eq!(check(3, 0), Coverage::Clear);
        assert_eq!(check(1, 0), Coverage::Covered);
        assert_eq!(check(1, 2), Coverage::SkipRaise);
    }

    #[test]
    fn remote_overlay_and_adjacent_windows_do_not_block_sensor() {
        let screen = RECT { left: -1920, top: -80, right: 0, bottom: 1000 };
        let edge = RECT { left: -1200, top: 992, right: -720, bottom: 1000 };
        assert!(!intercepts(edge, screen, WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0));
        assert!(intercepts(edge, screen, WS_EX_TOPMOST.0));
        assert!(!intercepts(edge, RECT { bottom: 992, ..screen }, 0));
        assert!(!intercepts(edge, RECT { left: -720, ..screen }, 0));
        assert!(intercepts(edge, RECT { bottom: 993, ..screen }, 0));
    }

    #[test]
    fn unrelated_windows_do_not_use_the_coverage_budget() {
        assert_eq!(scan(0..200, |_| false, |_| unreachable!()), Coverage::Clear);
        assert_eq!(scan(0..200, |i| i == 150, |_| false), Coverage::Covered);
        // 第 48 个真正相交的窗口是菜单，不能在看到普通遮挡后提前提顶。
        assert_eq!(scan(0..192, |i| i % 4 == 3, |i| i == 191), Coverage::SkipRaise);
    }

    #[test]
    fn transient_priority_is_checked_per_target() {
        let left = RECT { left: -800, top: 0, right: 0, bottom: 6 };
        let right = RECT { left: 0, top: 0, right: 800, bottom: 6 };
        let toolbar = RECT { left: -100, top: 0, right: 100, bottom: 40 };
        let menu = RECT { left: 60, top: 0, right: 350, bottom: 300 };
        let above = [(toolbar, "RemoteToolbar"), (menu, "#32768")];
        let check = |area| scan(above.into_iter(), |(r, _)| intercepts(area, r, 0), |(_, class)| transient(class));
        assert_eq!(check(left), Coverage::Covered);
        assert_eq!(check(right), Coverage::SkipRaise);
    }

    #[test]
    fn coverage_walk_is_bounded_even_if_window_order_cycles() {
        let mut raw = 0;
        let windows = std::iter::repeat(()).inspect(|_| raw += 1);
        assert_eq!(scan(windows, |_| false, |_| unreachable!()), Coverage::SkipRaise);
        assert_eq!(raw, 1024);
        let checked = std::cell::Cell::new(0);
        assert_eq!(scan(0..100, |_| true, |_| { checked.set(checked.get() + 1); false }), Coverage::SkipRaise);
        assert_eq!(checked.get(), 48);
    }

    #[test]
    fn laying() {
        // 大小一样就是原样；透明的地方不动，半透明的和底下混合
        let src = [[0u8, 0, 0, 0], [10, 20, 30, 255], [64, 0, 0, 128], [0, 0, 200, 255]].concat();
        let back = [100u8, 100, 100, 255];
        let mut px = back.repeat(4 * 3);
        lay(&mut px, (4, 3), (1, 0, 2), 2, &src);
        let at = |px: &[u8], x: usize, y: usize| <[u8; 4]>::try_from(&px[(y * 4 + x) * 4..][..4]).unwrap();
        assert_eq!((at(&px, 1, 0), at(&px, 2, 0), at(&px, 2, 1)), (back, [10, 20, 30, 255], [0, 0, 200, 255]));
        assert_eq!(at(&px, 1, 1), [114, 50, 50, 255]);
        assert_eq!((at(&px, 0, 0), at(&px, 3, 1), at(&px, 1, 2)), (back, back, back));
        // 纯色怎么缩放都还是纯色，边上不发虚，也不写到外面
        for (size, n) in [(16, 21), (32, 20), (48, 13), (7, 64), (1, 5)] {
            let mut px = vec![0u8; 80 * 80 * 4];
            lay(&mut px, (80, 80), (3, 5, n), size, &[9, 90, 200, 255].repeat((size * size) as usize));
            for (i, p) in px.chunks_exact(4).enumerate() {
                let (x, y) = (i as i32 % 80, i as i32 / 80);
                assert_eq!(p, if (3..3 + n).contains(&x) && (5..5 + n).contains(&y) { [9, 90, 200, 255] } else { [0; 4] }, "{size}→{n} ({x},{y})");
            }
        }
        // 伸出窗口的部分不画
        lay(&mut px, (4, 3), (-3, -3, 5), 2, &src);
        lay(&mut px, (4, 3), (3, 2, 9), 2, &src);
        lay(&mut px, (4, 3), (9, 9, 4), 2, &src);
        lay(&mut px, (4, 3), (0, 0, 0), 2, &src);
    }

    /// 换大小时新位图没建成，手里还是旧的：照新的大小读写就越界了
    #[test]
    fn stale_bitmap() {
        let mut s = Surface::bare(w!("STATIC"), false, 1.0).unwrap();
        let got = |s: &Surface| { let mut n = None; assert_eq!(s.bits(|px, size| n = Some((px.len(), size))), n.is_some()); n };
        assert_eq!(got(&s), None);
        s.place(0, 0, 8, 4);
        assert_eq!(got(&s), Some((8 * 4 * 4, (8, 4))));
        for wrong in [(16, 4), (8, 40), (4, 4)] {
            (s.w, s.h) = wrong;
            assert_eq!(got(&s), None, "{wrong:?}");
        }
        s.place(0, 0, 16, 40);
        assert_eq!(got(&s), Some((16 * 40 * 4, (16, 40))));
    }

    /// 要有桌面、开着透明效果，只手动运行：cargo test live_glass -- --ignored
    #[test]
    #[ignore]
    fn live_glass() {
        unsafe {
            unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: hi, lpszClassName: crate::GLASS_CLASS, ..Default::default() });
            let mut g = Gfx::new(0).unwrap();
            g.enable_glass(true);
            assert!(g.has_glass());
            // Windows 11 用合成器的玻璃，Windows 10 用亚克力，字体也跟着系统走
            println!("合成器={} 亚克力={} 正文={} 图标={}", g.can_lens(), g.acrylic, g.fams.0.to_string().unwrap(), g.fams.1.to_string().unwrap());
            assert_ne!(g.can_lens(), g.acrylic);
            assert_eq!(g.can_lens(), !g.old_icons);
            assert!(Acrylic::new().is_ok());
        }
    }

    #[test]
    fn text_rendering_params_and_width() {
        let g = Gfx::new(0).expect("gfx");
        assert_eq!(g.width("", 12.5, false), 0.0);
        let w_base = g.width("Google Chrome 设置", 12.5, false);
        let w_space = g.width("Google Chrome 设置 ", 12.5, false);
        assert!(w_base > 0.0);
        assert!(w_space > w_base, "尾随空格宽度应计入，保证输入框光标对齐");
        assert!(g.width("24px 大字标题", 24.0, true) > 0.0);
    }

    #[test]
    fn light_liquid_panel_and_secondary_contrast() {
        let mut g = Gfx::new(0).expect("gfx");
        g.dark = false;
        g.style = crate::config::LIQUID;
        g.alpha = 0.24;
        assert!(g.panel().1 >= 0.30 - 1e-6);
        assert!(g.fg2().a >= 0.64 - 1e-6);
        g.dark = true;
        assert!(g.panel().1 >= 0.24 - 1e-6);
    }

    #[test]
    fn premultiply_alpha() {
        // 非预乘像素（B=255 > A=64）：应被预乘
        let mut straight = [255, 128, 64, 64, 10, 20, 30, 255, 0, 0, 0, 0];
        premultiply_if_straight(&mut straight);
        assert!(straight.chunks_exact(4).all(|p| p[..3].iter().all(|c| *c <= p[3])));
        assert_eq!(&straight[..4], &[64, 32, 16, 64]);
        assert_eq!(&straight[4..], &[10, 20, 30, 255, 0, 0, 0, 0]);
        // 已预乘像素：不应二次预乘
        let mut pm = [64, 32, 16, 128, 255, 255, 255, 255];
        let orig = pm;
        premultiply_if_straight(&mut pm);
        assert_eq!(pm, orig);
    }
}
