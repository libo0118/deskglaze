//! 离屏自检（cargo build --features shot，然后 deskglaze --shot 场景…）：
//! 完整走一遍真实的界面代码，但所有窗口都不显示，结果存为图片并统计耗时、内存和 CPU。
//! 用 APPDATA 环境变量指向临时目录，不碰主人的配置。
use crate::*;
use std::time::{Duration, Instant};

/// 真正显示窗口（只在验证系统合成效果时短暂打开）
pub static SHOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 插件定时器、面板定时器各响了几次
static TICKS: [std::sync::atomic::AtomicU32; 2] = [const { std::sync::atomic::AtomicU32::new(0) }; 2];
/// 假装每块屏都有全屏程序
pub static FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 假装在别的虚拟桌面上的窗口
static AWAY: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(vec![]);
pub fn away(h: HWND) -> bool { AWAY.lock().unwrap().contains(&(h.0 as isize)) }

/// 记录悬停相关事件的先后
pub fn trace(e: &Ev) {
    if let Ev::Timer(t @ (app::T_PLUG | app::T_PANEL)) = e { TICKS[(*t == app::T_PANEL) as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    if !SHOW.load(std::sync::atomic::Ordering::Relaxed) { return; }
    if matches!(e, Ev::Move(..) | Ev::Leave(_) | Ev::Timer(app::T_HOVER | app::T_LEAVE) | Ev::FullScreen) { config::log(&format!("{:?} {e:?}", START.elapsed())); }
}
static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

thread_local! {
    /// 耗时探针（毫秒）：0 排版 1 绘制 2 取像素 3 提交 4 画了几次 5 只挪位置的提交 6 其中底板 7 绑定画布 8 收尾
    pub static LAP: std::cell::Cell<[f32; 9]> = const { std::cell::Cell::new([0.0; 9]) };
}
pub fn lap(i: usize, t: Instant) -> Instant { let mut v = LAP.get(); v[i] += t.elapsed().as_secs_f32() * 1000.0; LAP.set(v); Instant::now() }
pub fn count(i: usize) { let mut v = LAP.get(); v[i] += 1.0; LAP.set(v); }

fn pump(ms: u64) -> (Duration, Duration) {
    let end = Instant::now() + Duration::from_millis(ms);
    let (mut worst, mut sum) = (Duration::ZERO, Duration::ZERO);
    while Instant::now() < end {
        let mut m = MSG::default();
        let t = Instant::now();
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
        }
        APP.with(|a| if let Some(a) = a.borrow_mut().as_mut() { if a.animating() { a.tick(); } });
        let t = t.elapsed();
        worst = worst.max(t);
        sum += t;
        // 空闲时像正式版一样阻塞，测出的 CPU 才有意义
        unsafe { MsgWaitForMultipleObjects(None, false, 10.min(end.saturating_duration_since(Instant::now()).as_millis() as u32), QS_ALLINPUT); }
    }
    (worst, sum)
}

/// 等插件脚本跑完，最多 20 秒
fn uiwait() {
    let t = Instant::now();
    pump(120);
    let busy = || { let mut b = false; with(|a| if let Some(id) = a.panel_id() { b = a.plugins.list.iter().any(|p| p.id == id && p.waiting()); }); b };
    while busy() && t.elapsed() < Duration::from_secs(20) { pump(50); }
    pump(100);
    with(|a| { let id = a.panel_id(); config::log(&format!("面板 {id:?} 用时 {} ms，{:?}", t.elapsed().as_millis(), a.plugins.list.iter().find(|p| Some(&p.id) == id.as_ref()).map(|p| (p.els().len(), p.bar.text.clone(), p.err.clone())))); });
}
fn cpu() -> Duration {
    use windows::Win32::System::Threading::*;
    let mut t = [FILETIME::default(); 4];
    let [a, b, k, u] = &mut t;
    unsafe { let _ = GetProcessTimes(GetCurrentProcess(), a, b, k, u); }
    let n = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    Duration::from_nanos((n(&t[2]) + n(&t[3])) * 100)
}

/// 转圈的角标，一圈 12 帧：深色圆底，上面一段黄弧
fn spinner(k: usize) -> isize {
    let px: Vec<u8> = (0..16 * 16).flat_map(|i| {
        let (x, y) = ((i % 16) as f32 - 7.5, (i / 16) as f32 - 7.5);
        let (d, a) = (x.hypot(y), (y.atan2(x) / std::f32::consts::TAU + 1.0 - k as f32 / 12.0).rem_euclid(1.0));
        if d > 7.8 { [0; 4] } else if (4.0..6.4).contains(&d) && a < 0.7 { [0x26, 0xD0, 0xFF, 0xFF] } else { [0x30, 0x28, 0x20, 0xFF] }
    }).collect();
    unsafe { CreateIcon(None, 16, 16, 1, 32, [0u8; 32].as_ptr(), px.as_ptr()) }.map_or(0, |h| h.0 as isize)
}

fn with(f: impl FnOnce(&mut app::App)) { APP.with(|a| if let Some(a) = a.borrow_mut().as_mut() { f(a) }) }

pub fn run() {
    let out = config::dir();
    let say = |s: String| { config::log(&s); };
    pump(1500);
    let save = |n: &str| with(|a| {
        a.tick();
        a.draw_bar();
        a.bar.surf.save(&out.join(format!("{n}-bar.bmp")));
        a.dock.surf.save(&out.join(format!("{n}-dock.bmp")));
        if let Some(i) = &a.island { i.surf.save(&out.join(format!("{n}-island.bmp"))); }
        for l in &a.layers { l.surf.save(&out.join(format!("{n}-layer-{}.bmp", l.name))); }
        if let Some(p) = &a.prefs { p.surf.save(&out.join(format!("{n}-set.bmp"))); }
        if let Some(p) = &a.pop { p.surf.save(&out.join(format!("{n}-pop.bmp"))); }
        // 横幅和右键菜单不会同时出现，存在同一层；若有级联二级菜单一并保存
        if let Some(p) = a.sub.as_ref().or(a.toast.as_ref()) {
            p.surf.save(&out.join(format!("{n}-sub.bmp")));
            if let Some(c) = p.child.as_deref() { c.surf.save(&out.join(format!("{n}-child.bmp"))); }
        } else if let Some(c) = a.pop.as_ref().and_then(|p| p.child.as_deref()) {
            c.surf.save(&out.join(format!("{n}-child.bmp")));
        }
    });
    for s in std::env::args().skip(2) {
        let (k, v) = s.split_once(':').unwrap_or((&s, ""));
        match k {
            // 开始菜单固定的应用，和用快捷键打开指定样式
            "startpins" => {
                let was = { let mut n = 0; with(|a| n = a.cfg.apps_view); n };
                let state = || { let mut s = String::new(); with(|a| s = format!("开着={} 样式={} 设置里={}", matches!(a.pop, Some(popup::Popup { kind: popup::Kind::Apps, .. })), a.view(), a.cfg.apps_view)); s };
                with(|a| a.command(":apps:3", ""));
                pump(300);
                say(format!("Dock 固定的: {}", state()));
                save("start-dock");
                with(|a| a.command(":apps:3", ""));
                say(format!("同一个快捷键再按: {}", state()));
                with(|a| { a.cfg.start_pins = 1; a.command(":apps:3", ""); });
                pump(100);
                say(format!("刚打开: {:?}", startpins::list().map(|v| v.len())));
                save("start-first");
                let t = Instant::now();
                while startpins::list().is_err() && t.elapsed().as_secs() < 20 { pump(50); }
                say(format!("读到 {:?} 项，用了 {} 毫秒，按快捷方式打开的 {} 项", startpins::list().map(|v| v.len()), t.elapsed().as_millis(), startpins::extras().len()));
                pump(3000);
                save("start-menu");
                with(|a| a.command(":apps:6", ""));
                pump(300);
                say(format!("换成聚焦搜索: {}", state()));
                save("start-spot");
                with(|a| a.command(":apps", ""));
                pump(300);
                say(format!("再按打开应用面板: {}", state()));
                with(|a| a.command(":apps", ""));
                say(format!("关掉: {}", state()));
                with(|a| { a.command(":apps:9", ""); assert_eq!(a.cfg.apps_view, was); });
                say(format!("没有的样式: {}", state()));
            }
            // 拖应用面板的滚动条，v 是面板样式；日志里是按下前、拖到底、拖回顶时滚到哪
            "rail" => {
                with(|a| { a.cfg.apps_view = v.parse().unwrap_or(0); a.cfg.apps_tab = 2; a.open_by_code(3); });
                pump(2500);
                if v == "3" { with(|a| a.run(popup::Act::Tab(1))); pump(300); }
                let mut at = None;
                with(|a| at = a.apps_geo.borrow().rail.zip(a.pop.as_ref().map(|p| (p.surf.hwnd.0 as isize, a.scale))));
                let Some((r, (h, k))) = at else { say(format!("样式 {v}：没有滚动条")); with(|a| a.close_pop()); continue };
                let now = || { let mut o = (0.0, 0.0, false); with(|a| if let Some(p) = &a.pop { o = (p.scroll, p.max, p.grip.is_some()) }); o };
                let (x, t) = (((r.x + 2.0) * k) as i32, r.thumb());
                let y = |y: f32| (y * k) as i32;
                let was = now();
                emit(Ev::Move(h, x, y(t.y + 8.0))); emit(Ev::Down(h, 0, x, y(t.y + 8.0))); pump(50);
                let held = now();
                emit(Ev::Move(h, x - 200, y((r.top + r.bot) / 2.0))); pump(50);
                let mid = now();
                save(&format!("rail{v}"));
                emit(Ev::Move(h, x, y(r.bot + 300.0))); pump(50);
                let end = now();
                emit(Ev::Move(h, x, y(r.top - 300.0))); pump(50);
                let top = now();
                emit(Ev::Up(h, 0, x, y(r.top + 4.0))); pump(100);
                emit(Ev::Move(h, x, y(r.bot))); pump(50);
                say(format!("样式 {v}：按下前 {was:?} 按住 {held:?} 中间 {mid:?} 到底 {end:?} 到顶 {top:?} 松开后再动 {:?}", now()));
                with(|a| a.close_pop());
                pump(300);
            }
            // 给 Dock 上的应用安排 1、2、3、5 个窗口，看运行指示画几个点
            "dots" => {
                with(|a| {
                    a.cfg.dot_style = v.parse().unwrap_or(0);
                    let mut n = [1usize, 2, 3, 5].into_iter().cycle();
                    for i in a.dock.items.iter_mut().filter(|i| i.k == dock::K::App) { i.wins = (0..n.next().unwrap_or(1)).map(|k| 900000 + k as isize).collect(); }
                    a.dock.dirty = true;
                });
                with(|a| a.tick());
                save(&format!("dots{v}"));
            }
            // 应用列表：打开耗时、图标到达期间界面线程最长卡顿
            "apps" => for n in 1..=2 {
                let t = Instant::now();
                with(|a| a.open_by_code(3));
                let open = t.elapsed();
                let (worst, sum) = pump(3500);
                save(&format!("apps{n}"));
                let t = Instant::now();
                with(|a| a.close_pop());
                say(format!("应用列表第 {n} 次: 打开 {open:?} 最长卡顿 {worst:?} 界面线程合计 {sum:?} 关闭 {:?}", t.elapsed()));
                pump(300);
            },
            // 点击后鼠标仍停在图标上：预览应能再次弹出（用中键「无」动作，不影响主人的窗口）
            "again" => {
                let mut p = None;
                with(|a| { a.cfg.middle = 2; if let Some(i) = a.dock.items.iter().position(|i| !i.wins.is_empty()) { p = Some((a.dock.center(i), a.dock.surf.h as f32 / a.scale - 24.0, a.scale, a.dock.surf.hwnd.0 as isize)); } });
                let Some((x, y, s, h)) = p else { continue };
                let at = |d: i32| ((x * s) as i32 + d, (y * s) as i32);
                for d in 0..3 { let p = at(d); emit(Ev::Move(h, p.0, p.1)); pump(30); }
                let p = at(0);
                emit(Ev::Down(h, 2, p.0, p.1));
                emit(Ev::Up(h, 2, p.0, p.1));
                for d in 0..40 { let p = at(d % 3); emit(Ev::Move(h, p.0, p.1)); pump(30); }
                with(|a| { say(format!("点击后继续悬停: {:?}", a.pop.as_ref().map(|p| p.kind.id()))); a.close_pop(); });
            }
            "isle" => {
                island::FRAMES.lock().unwrap().clear();
                with(|a| if let Some(i) = &mut a.island { i.open = v == "1"; a.island_update(); });
                pump(900);
                let mut f = std::mem::take(&mut *island::FRAMES.lock().unwrap());
                f.sort_by(f32::total_cmp);
                if let Some(m) = f.last() { say(format!("岛动画 {} 帧，每帧中位 {:.1} ms 最慢 {m:.1} ms", f.len(), f[f.len() / 2])); }
            }
            // 虚拟桌面：假装切到只有这几个程序的桌面（exe 文件名，逗号分隔；a.exe/1 是只有它的第一个窗口在这里），不写就是都在这里。
            // 报告每块屏的 Dock 列了什么、顶栏认为最前面的是谁。用 flip:desk_here 切换「只显示当前虚拟桌面的窗口」
            "vdesk" => {
                let mut here: Vec<(String, usize)> = v.to_lowercase().split(',').map(|s| s.split_once('/').map_or((s.into(), 99), |(e, n)| (e.into(), n.parse().unwrap_or(99)))).collect();
                with(|a| *AWAY.lock().unwrap() = a.wins.iter().filter(|w| !v.is_empty() && !here.iter_mut().any(|(e, n)| *n > 0 && w.exe.to_lowercase().ends_with(e.as_str()) && { *n -= 1; true })).map(|w| w.hwnd).collect());
                emit(Ev::Timer(app::T_REFRESH));
                let show = |i: &dock::Item| format!("{}×{}", i.name, i.wins.len());
                with(|a| {
                    // 隐藏桌面上没有前台窗口，当作都用过
                    if a.mru.is_empty() { a.mru = a.wins.iter().map(|w| w.hwnd).collect(); }
                    a.each(|a| {
                        let apps: Vec<_> = a.dock.items.iter().filter(|i| i.k == dock::K::App).collect();
                        let bare = apps.iter().filter(|i| a.icons.get(&i.icon_key(), if i.icon.is_empty() { &i.target } else { &i.icon }, i.wins.first().copied().unwrap_or(0), 64).is_none()).count();
                        say(format!("虚拟桌面 [{v}] 屏 {} 列出 {:?} 不列 {:?} 最前面 {:?} 刚切过来时缺图标 {bare} 个", a.at.map_or(1, |i| i + 2), apps.into_iter().map(show).collect::<Vec<_>>(), a.dock.others.iter().map(show).collect::<Vec<_>>(), a.active().map(|w| a.name_of(w))));
                    });
                });
                pump(700);
                save(&format!("vdesk-{}", v.replace([',', '/', '.'], "_")));
            }
            // 这个程序的窗口闪烁提醒；flash:程序/0 是切到它、不再闪
            "flash" => {
                let (e, on) = v.split_once('/').unwrap_or((v, "1"));
                let mut h = 0;
                with(|a| h = a.wins.iter().find(|w| w.exe.to_lowercase().ends_with(&e.to_lowercase())).map_or(0, |w| w.hwnd));
                emit(Ev::Shell(if on == "0" { 4 } else { 0x8006 }, h));
                pump(300);
                with(|a| say(format!("闪烁 [{v}] 之后列出 {:?}", a.dock.items.iter().filter(|i| i.k == dock::K::App).map(|i| format!("{}×{}", i.name, i.wins.len())).collect::<Vec<_>>())));
                save(&format!("flash-{on}"));
            }
            // 图标闪烁记入通知中心：alert:程序路径
            "alert" => {
                with(|a| { a.fg = 0; a.alert(v); });
                pump(600);
                say(format!("代记 {:?} 红点={}", notify::LIST.lock().unwrap().iter().filter(|n| n.aumid == v).map(|n| (n.app.clone(), n.title.clone())).collect::<Vec<_>>(), notify::waiting(v)));
            }
            "seen" => { notify::seen(v); pump(600); say(format!("看过之后还剩 {}", notify::LIST.lock().unwrap().iter().filter(|n| n.aumid == v).count())); }
            // 托盘：几个图标，逐个指定常驻 / 收起；trayset:2/weixin.exe 是同一程序开了几份
            "trayset" => {
                let (v, one) = v.split_once('/').unwrap_or((v, ""));
                let mk = |k: u32| tray::Icon {
                    hwnd: 1000 + k as isize, uid: k, tip: if one.is_empty() { format!("图标 {k}") } else { "微信".into() }, promoted: k == 1, px: Some((16, (0..256).flat_map(|_| [(k * 70) as u8, 160, 250 - (k * 60) as u8, 255]).collect())),
                    rev: 880000 + k as u64, exe: if one.is_empty() { format!("C:\\x\\t{k}.exe") } else { format!("C:\\x\\{one}") }, seat: tray::Seat { n: if one.is_empty() { 1 } else { k as u8 }, ..Default::default() }, ..Default::default()
                };
                *tray::ICONS.lock().unwrap() = (1..=v.parse().unwrap_or(3)).map(mk).collect();
                with(|a| { a.draw_bar(); say(format!("托盘 直接显示/收起 {:?}", a.cfg.tray_split(&tray::snap(|_| true)))); });
            }
            // 托盘：替这些窗口（十六进制句柄，逗号分隔）登记同名图标，看各自坐几号；分几次运行可检查重启后号码是否不变
            // 托盘用图标包：traypack:QQ.exe,Weixin.exe 登记这些程序，图都是纯色的
            "traypack" => {
                *tray::ICONS.lock().unwrap() = v.split(',').enumerate().map(|(k, f)| {
                    let mut i = tray::Icon { hwnd: 2000 + k as isize, uid: 1, tip: f.into(), promoted: true, exe: format!("C:\\x\\{f}"), seat: tray::Seat { n: 1, ..Default::default() }, ..Default::default() };
                    i.show((16, [40, 40, 250, 255].repeat(256)));
                    i
                }).collect();
                with(|a| a.draw_bar());
                pump(600);
                with(|a| a.draw_bar());
            }
            // 全部换一张图，像来了消息；trayflip:back 换回来
            "trayflip" => {
                for i in tray::ICONS.lock().unwrap().iter_mut() { i.show((16, if v == "back" { [40, 40, 250, 255] } else { [40, 220, 40, 255] }.repeat(256))); }
                with(|a| a.draw_bar());
            }
            "trayreg" => {
                if tray::ICONS.lock().unwrap().is_empty() { tray::load_seats(); }
                for h in v.split(',').filter_map(|h| isize::from_str_radix(h, 16).ok()) { tray::enlist(h, "微信"); }
                tray::save_seats();
                with(|a| { a.draw_bar(); let ic = tray::snap(|_| true); say(format!("登记后 {:?} 直接显示/收起 {:?}", ic.iter().map(|i| (tray::label(i, &ic), i.own(), i.seat.pid)).collect::<Vec<_>>(), a.cfg.tray_split(&ic))); });
            }
            "traykeep" => with(|a| {
                let (k, on) = v.split_once('/').unwrap_or((v, "1"));
                a.run(popup::Act::TrayKeep(k.into(), on == "1"));
                say(format!("托盘 {v} 之后 {:?} 配置 {:?}", a.cfg.tray_split(&tray::snap(|_| true)), a.cfg.trays));
            }),
            "trayedit" => with(|a| a.run(popup::Act::TrayEdit)),
            // 托盘拖拽：开启开关后测顶栏排序、拖离顶栏收起、溢出面板内排序、从溢出面板拖回顶栏并存图
            "traydrag" => {
                let snap_order = || {
                    let mut r = (vec![], vec![]);
                    with(|a| {
                        let ic = tray::snap(|_| true);
                        let (s, o) = a.cfg.tray_view(&ic);
                        r = (s.into_iter().map(|i| ic[i].uid).collect::<Vec<_>>(), o.into_iter().map(|i| ic[i].uid).collect::<Vec<_>>());
                    });
                    r
                };
                with(|a| { a.cfg.tray_drag = true; a.cfg.trays.clear(); a.cfg.tray_order.clear(); a.draw_bar(); });
                let r0 = snap_order();
                // 1) 顶栏内把最左的图标拖到最右
                let mut p = None;
                with(|a| {
                    let v: Vec<_> = a.bar.hits.iter().filter(|h| matches!(h.1, bar::Hit::Tray(..))).cloned().collect();
                    if v.len() >= 3 {
                        let s = a.scale;
                        p = Some((a.bar.surf.hwnd.0 as isize, ((v[0].0.x + v[0].0.w / 2.0) * s) as i32, (v[0].0.h / 2.0 * s) as i32, ((v.last().unwrap().0.x + v.last().unwrap().0.w) * s) as i32));
                    }
                });
                if let Some((bh, x0, y0, x1)) = p {
                    emit(Ev::Down(bh, 0, x0, y0));
                    emit(Ev::Move(bh, x1, y0));
                    with(|a| { a.bar.surf.save(&out.join("traydrag-bar-mid.bmp")); if let Some(g) = a.tray_drag.as_ref().and_then(|d| d.ghost.as_ref()) { g.save(&out.join("traydrag-ghost-mid.bmp")); } });
                    emit(Ev::Up(bh, 0, x1, y0));
                }
                let r1 = snap_order();
                // 2) 从顶栏垂直拖离收进「更多」（依次收起 2 个，方便测面板内排序和拖回）
                for step in 0..2 {
                    let mut q = None;
                    with(|a| {
                        if let Some((r, _)) = a.bar.hits.iter().find(|h| matches!(h.1, bar::Hit::Tray(..))) {
                            let s = a.scale;
                            q = Some((a.bar.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, (r.h / 2.0 * s) as i32, ((r.h + 44.0) * s) as i32));
                        }
                    });
                    if let Some((bh, x0, y0, y1)) = q {
                        emit(Ev::Down(bh, 0, x0, y0));
                        emit(Ev::Move(bh, x0, y1));
                        if step == 1 {
                            with(|a| { a.bar.surf.save(&out.join("traydrag-collapse-bar.bmp")); if let Some(g) = a.tray_drag.as_ref().and_then(|d| d.ghost.as_ref()) { g.save(&out.join("traydrag-collapse-ghost.bmp")); } });
                        }
                        emit(Ev::Up(bh, 0, x0, y1));
                    }
                }
                let r2 = snap_order();
                // 3) 打开溢出面板，在面板内把第 1 个拖到第 2 个
                with(|a| { let r = a.bar.rect(&bar::Hit::More); a.bar_click(0, ((r.x + r.w / 2.0) * a.scale) as i32, 10); });
                pump(100);
                let mut pm = None;
                with(|a| if let Some(p) = &a.pop {
                    let s = a.scale;
                    pm = Some((p.surf.hwnd.0 as isize, ((popup::M + 30.0) * s) as i32, ((popup::M + 30.0) * s) as i32, ((popup::M + 72.0) * s) as i32));
                });
                if let Some((ph, x0, y0, x1)) = pm {
                    emit(Ev::Down(ph, 0, x0, y0));
                    emit(Ev::Move(ph, x1, y0));
                    with(|a| if let Some(p) = &a.pop { p.surf.save(&out.join("traydrag-pop-mid.bmp")); });
                    emit(Ev::Up(ph, 0, x1, y0));
                }
                let r3 = snap_order();
                // 4) 把溢出面板里的第 1 个拖到顶栏最左侧常驻
                let mut back = None;
                with(|a| if let Some(p) = &a.pop {
                    if let Some((tr, _)) = a.bar.hits.iter().find(|h| matches!(h.1, bar::Hit::Tray(..))) {
                        let s = a.scale;
                        let (tx, ty) = (a.bar.surf.x + ((tr.x + 2.0) * s) as i32 - p.surf.x, a.bar.surf.y + (tr.h / 2.0 * s) as i32 - p.surf.y);
                        back = Some((p.surf.hwnd.0 as isize, ((popup::M + 30.0) * s) as i32, ((popup::M + 30.0) * s) as i32, tx, ty));
                    }
                });
                if let Some((ph, x0, y0, tx, ty)) = back {
                    emit(Ev::Down(ph, 0, x0, y0));
                    emit(Ev::Move(ph, tx, ty));
                    with(|a| { a.bar.surf.save(&out.join("traydrag-pin-bar.bmp")); if let Some(p) = &a.pop { p.surf.save(&out.join("traydrag-pin-pop.bmp")); } if let Some(g) = a.tray_drag.as_ref().and_then(|d| d.ghost.as_ref()) { g.save(&out.join("traydrag-pin-ghost.bmp")); } });
                    emit(Ev::Up(ph, 0, tx, ty));
                }
                let r4 = snap_order();
                say(format!("托盘拖拽: 初始={r0:?} 顶栏重排={r1:?} 拖出收起={r2:?} 面板重排={r3:?} 拖回常驻={r4:?}"));
            }
            // 应用面板：鼠标移到第 v 个应用上，隔几帧存图，报告每帧耗时
            "applift" => {
                let (k, most) = v.split_once('/').map(|(a, b)| (a.parse().unwrap_or(0usize), b.parse().unwrap_or(60))).unwrap_or((v.parse().unwrap_or(0), 60));
                with(|a| { let Some(p) = &mut a.pop else { return }; let c = p.apps_at(k); p.mouse = c; a.draw_pop(); });
                let mut t = vec![];
                for _ in 0..most {
                    let mut go = false;
                    with(|a| { go = a.animating(); if go { let s = std::time::Instant::now(); a.tick(); t.push(s.elapsed().as_secs_f32() * 1000.0); } });
                    std::thread::sleep(std::time::Duration::from_millis(12));
                    if !go { break; }
                }
                let n = t.len();
                t.sort_by(f32::total_cmp);
                with(|a| say(format!("悬浮动画 {n} 帧，每帧中位 {:.1} ms 最慢 {:.1} ms，停稳后格子 {:?}", t.get(n / 2).unwrap_or(&0.0), t.last().unwrap_or(&0.0), a.lift.borrow().iter().map(|l| l.x).collect::<Vec<_>>())));
            }
            "userflip" => { with(|a| a.flip("user")); pump(500); }
            // 给所有窗口报告进度，job:状态/百分比，隔一会儿存两张
            "job" => {
                let (st, p) = v.split_once('/').unwrap_or((v, "0"));
                with(|a| { let mut t = tray::TASKS.lock().unwrap(); for w in &a.wins { t.insert(w.hwnd, tray::Task { state: st.parse().unwrap_or(0), progress: p.parse::<u32>().unwrap_or(0) * 65534 / 100, ..Default::default() }); } });
                emit(Ev::Note(NOTE_TASKS));
                for n in 0..2 { pump(350); save(&format!("job{st}-{n}")); with(|a| { a.dock.sweep.save(&out.join(format!("job{st}-{n}-sweep.bmp"))); a.bar.sweep.save(&out.join(format!("job{st}-{n}-barsweep.bmp"))); }); }
                let c = cpu();
                pump(2000);
                say(format!("状态 {st}：2 秒里用了 {} ms CPU", (cpu() - c).as_millis()));
            }
            // 角标动画：badge:on 画应用给的图，badge:off 只画点；统计 2 秒里整条重画、只补角标各几次。
            // 自己扮演应用，每 47 毫秒给所有窗口换一帧；加 /live 就不扮演，等真的应用来设（要开 tray_host）
            "badge" => {
                let (on, live, name) = (v.starts_with("on"), v.ends_with("/live"), v.replace('/', "-"));
                with(|a| { let old = a.cfg.clone(); a.cfg.badges = on; a.apply(&old); });
                pump(600);
                let mut wins = vec![];
                with(|a| wins = a.wins.iter().map(|w| w.hwnd).collect::<Vec<_>>());
                let spin: Vec<isize> = (0..12).map(spinner).collect();
                // 每次设角标，托盘线程取图、界面补画各花了多少微秒
                let took = std::cell::RefCell::new([vec![], vec![]]);
                let set = |icon: isize| if !live { for w in &wins {
                    let t = Instant::now();
                    let n = tray::heed(*w, 79, icon);
                    took.borrow_mut()[0].push(t.elapsed().as_micros());
                    let t = Instant::now();
                    if let Some(n) = n { emit(Ev::Note(n)); }
                    took.borrow_mut()[1].push(t.elapsed().as_micros());
                } };
                let count = || [0, 1].map(|i| dock::DRAWN[i].swap(0, std::sync::atomic::Ordering::Relaxed));
                set(spin[0]);
                pump(300);
                count();
                let mut busy = Duration::ZERO;
                for n in 0..42 { set(spin[n % 12]); busy += pump(47).1; }
                let [whole, part] = count();
                say(format!("角标 {v}：{} 个窗口，2 秒里整条重画 {whole} 次，只补角标 {part} 次，界面循环共 {:.1} ms", wins.len(), busy.as_secs_f32() * 1000.0));
                if !live { let mid = |i: usize| { let mut v = took.borrow()[i].clone(); v.sort(); (v.get(v.len() / 2).copied(), v.last().copied()) }; say(format!("  微秒（中位, 最慢）：取图 {:?}，补画 {:?}", mid(0), mid(1))); }
                for n in 0..2 { save(&format!("badge-{name}-{n}")); set(spin[n * 5 + 4]); pump(170); }
                set(0);
                pump(200);
                save(&format!("badge-{name}-none"));
            }
            // hosted 列出 Java / Python 程序；hosted:pin 先把能固定的都固定
            "hosted" => {
                if v == "pin" { with(|a| { let k: Vec<String> = a.dock.items.iter().filter(|i| i.hosted() && !i.pinned && i.can_open()).map(|i| i.key.clone()).collect(); for k in k { a.run(popup::Act::Pin(k)); } }); }
                if v == "open" { with(|a| for i in a.dock.items.clone().iter().filter(|i| i.hosted() && i.pinned) { a.start_app(i); }); pump(2500); }
                pump(1500);
                with(|a| for i in a.dock.items.iter().filter(|i| i.hosted()) { say(format!("{} 名称={} 目标={} 参数={} 固定={} 窗口={} 可固定={} 图标={}", i.key, i.name, i.target, i.args, i.pinned, i.wins.len(), i.can_open(), i.icon)); });
                save(&format!("hosted-{v}"));
            }
            // 数字变化时插件的宽度
            "barw" => for t in ["↓0K/s  ↑0K/s", "↓9K/s  ↑1K/s", "↓120K/s  ↑35K/s", "↓88.8M/s  ↑12.5M/s"] {
                with(|a| { for p in a.plugins.list.iter_mut().filter(|p| p.on && !p.wide.is_empty()) { p.bar.text = t.into(); } a.draw_bar(); say(format!("{t}: {:?}", a.plugins.list.iter().enumerate().filter(|p| p.1.on && !p.1.wide.is_empty()).map(|(i, _)| a.bar.rect(&bar::Hit::Plug(i)).w).collect::<Vec<_>>())); });
            },
            "usermenu" => { with(|a| { let r = a.bar.rect(&bar::Hit::User); a.bar_click(0, ((r.x + 4.0) * a.scale) as i32, 10); }); pump(300); }
            // 点固定的文件夹
            "stack" => { with(|a| if let Some(i) = a.dock.items.iter().position(|i| i.pinned && std::path::Path::new(&i.target).is_dir()) { a.dock_click(i); } else { say(format!("没有文件夹 {:?}", a.dock.items.iter().map(|i| i.target.clone()).collect::<Vec<_>>())); }); pump(500); }
            "plugmenu" => { with(|a| if let Some(k) = a.plugins.list.iter().position(|p| p.id == v) { let m = a.plugin_menu(k); let w = (a.screen.right - a.screen.left) as f32 / a.scale; a.toggle(popup::Kind::Menu(m), popup::At::Below(w / 2.0 - 60.0)); }); pump(500); }
            // 商店：选分类、输入搜索词
            "storetab" => { with(|a| a.in_prefs(|a| a.run(popup::Act::StoreTab(v.into())))); pump(200); }
            "plugkind" => { with(|a| a.in_prefs(|a| a.run(popup::Act::PlugKind(v.into())))); pump(200); }
            "storefind" => { with(|a| a.in_prefs(|a| { a.run(popup::Act::PlugFocus("find".into())); for c in v.encode_utf16() { a.pop_char(c); } })); pump(200); }
            // 插件面板：打开、执行动作、输入文字后回车
            "ui" => { with(|a| { let w = (a.screen.right - a.screen.left) as f32 / a.scale; a.open_panel(v, popup::At::Mid(w / 2.0)); }); uiwait(); }
            "uiact" => { with(|a| a.run(popup::Act::Ui(v.into()))); uiwait(); }
            // 真的用鼠标点、拖面板控件：uiclick:动作/第几个/横向位置，uislide:动作/拖到哪（0..1）；拖到一半时存一张 slide 图
            "uiclick" | "uislide" => {
                let mut q = v.split('/');
                let (act, n) = (q.next().unwrap_or(""), q.next().and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0));
                let k2 = q.next().and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.5);
                let mut found = None;
                with(|a| { let s = a.scale; if let Some(p) = &a.pop {
                    let all: Vec<_> = p.hits.iter().filter(|h| match &h.1 { popup::Act::UiSet(x, _) | popup::Act::UiSlide(x) | popup::Act::UiAt(x, ..) => x == act, _ => false }).collect();
                    found = all.get(if k == "uiclick" { n as usize } else { 0 }).map(|h| (p.surf.hwnd.0 as isize, h.0, s));
                } });
                let Some((h, r, s)) = found else { say(format!("没找到 {act}")); continue };
                let at = |k: f32| (((r.x + r.w * k) * s) as i32, ((r.y + r.h / 2.0) * s) as i32);
                if k == "uiclick" { let p = at(k2); emit(Ev::Move(h, p.0, p.1)); emit(Ev::Down(h, 0, p.0, p.1)); emit(Ev::Up(h, 0, p.0, p.1)); }
                else {
                    let (a, b) = (at(0.1), at(n));
                    emit(Ev::Move(h, a.0, a.1)); emit(Ev::Down(h, 0, a.0, a.1));
                    for i in 1..=20 { emit(Ev::Move(h, a.0 + (b.0 - a.0) * i / 20, a.1)); pump(20); }
                    save("slide");
                    emit(Ev::Up(h, 0, b.0, b.1));
                }
                uiwait();
            }
            "uitype" => { with(|a| for c in v.encode_utf16() { a.pop_char(c); }); pump(60); }
            // 面板里按一个键（虚拟键码）；打开的是应用面板时说说选中了什么
            "uikey" => { with(|a| { a.pop_key(v.parse().unwrap_or(0)); let g = a.apps_geo.borrow(); say(format!("按键 {v}：选中 {:?}，共 {} 项 {:?}", a.pop.as_ref().map(|p| p.sel), g.nav.len(), g.nav.last().map(|n| n.act.clone()))); }); pump(300); }
            "uienter" => { with(|a| a.pop_key(13)); uiwait(); }
            // 插件的倒计时、唤醒、提醒：盯着 v 毫秒，记下变化和定时器次数
            "plugrun" => {
                use std::sync::atomic::Ordering::Relaxed;
                let t = Instant::now();
                for k in &TICKS { k.store(0, Relaxed); }
                let (mut was, c0) = (String::new(), cpu());
                while t.elapsed() < Duration::from_millis(v.parse().unwrap_or(3000)) {
                    pump(40);
                    let mut s = String::new();
                    with(|a| {
                        for p in a.plugins.list.iter().filter(|p| p.on) { s += &format!("{}=「{}」{} ", p.id, p.bar.text, p.err); }
                        if let Some(popup::Popup { kind: popup::Kind::Toast(n), .. }) = &a.toast { s += &format!("横幅[{} | {} | {}]", n.app, n.title, n.body); }
                        if let Some(island::Flash::Msg(_, _, t, b, _)) = a.island.as_ref().and_then(|i| i.flash.as_ref()).map(|f| &f.0) { s += &format!("岛[{t} | {b}]"); }
                    });
                    if s != was { say(format!("  {:>5} ms {s}", t.elapsed().as_millis())); was = s; }
                }
                say(format!("盯了 {} ms：插件定时器 {} 次，面板定时器 {} 次，处理器 {:?}", t.elapsed().as_millis(), TICKS[0].load(Relaxed), TICKS[1].load(Relaxed), cpu() - c0));
            }
            "plugfull" => { FULL.store(v == "1", std::sync::atomic::Ordering::Relaxed); pump(1200); with(|a| say(format!("全屏={}", a.all_full()))); }
            "plugon" => { let (id, on) = v.split_once('/').unwrap_or((v, "1")); with(|a| { let on: Vec<String> = if on == "1" { vec![id.into()] } else { vec![] }; a.plugins.sync(&on, false); a.plug_sync(); }); pump(100); }
            "tuck" => {
                let on = v == "1";
                with(|a| {
                    a.cfg.bar_autohide = on;
                    a.cfg.bar_hide_when = 0;
                    a.bar.mouse = false;
                    a.bar.hide = if on { 1.0 } else { 0.0 };
                    a.draw_bar();
                    a.plug_tick();
                });
                pump(50);
            }
            // 顶栏收起后把鼠标移到边缘的感应条上：先 tuck:1
            "peek" => {
                let mut h = 0;
                with(|a| { let (q, s) = (&a.bar.sensor, a.screen); h = q.hwnd.0 as isize; say(format!("感应条 显示={} 位置 {:?}，离屏幕右边 {}", q.shown.get(), (q.x, q.y, q.w, q.h), s.right - q.x - q.w)); });
                emit(Ev::Move(h, 50, 1));
                pump(350);
                with(|a| say(format!("移上去后 收起={:.2} 顶栏显示={} 感应条显示={}", a.bar.hide, a.bar.surf.shown.get(), a.bar.sensor.shown.get())));
                pump(1200);
                with(|a| say(format!("离开后 收起={:.2} 感应条显示={}", a.bar.hide, a.bar.sensor.shown.get())));
            }
            // 插件的图层都在哪、多大
            "layers" => with(|a| say(format!("图层 {:?}", a.layers.iter().map(|l| (l.name.clone(), l.at, l.surf.w, l.surf.h, l.surf.shown.get())).collect::<Vec<_>>()))),
            // 对插件做一个动作：plugact:标识/动作
            "plugact" => { let (id, x) = v.split_once('/').unwrap_or((v, "")); with(|a| a.plugins.act(a.ctl, id, x, "")); pump(900); }
            // 图层收滚轮：layerwheel:名字/格数
            "layerwheel" => { let (n, d) = v.split_once('/').unwrap_or((v, "1")); let mut h = 0; with(|a| h = a.layers.iter().find(|l| l.name == n).map_or(0, |l| l.surf.hwnd.0 as isize)); emit(Ev::Wheel(h, d.parse::<i32>().unwrap_or(1) * 120)); pump(400); }
            "sleep" => { std::thread::sleep(Duration::from_millis(v.parse().unwrap_or(3000))); emit(Ev::Power); }
            "opt" => with(|a| match v { "dnd" => a.cfg.dnd ^= true, "own" => a.cfg.own_toasts ^= true, _ => {} }),
            // 应用通知排队，再看插件的提醒会不会影响它们
            "fresh" => with(|a| { let mut f = notify::FRESH.lock().unwrap(); for i in 0..v.parse().unwrap_or(1) { f.push(notify::Note { id: update::NOTE_SEE, app: "DeskGlaze".into(), aumid: String::new(), title: format!("应用通知 {i}"), body: "t".into(), time: 0 }); } drop(f); a.next_toast(); }),
            // 真实点击横幅：0 正文 1 关闭
            "toastclick" => {
                let mut p = None;
                with(|a| if let Some(w) = &mut a.toast { w.mouse = (popup::M + 50.0, popup::M + 30.0); });
                with(|a| { a.draw_toast(); if let Some(w) = &a.toast { let (x, y) = if v == "1" { (322.0, 16.0) } else { (100.0, 40.0) }; p = Some((w.surf.hwnd.0 as isize, ((popup::M + x) * a.scale) as i32, ((popup::M + y) * a.scale) as i32)); } });
                let Some((h, x, y)) = p else { say("没有横幅".into()); continue };
                emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y));
                pump(100);
                with(|a| say(format!("点横幅后: 横幅={} 面板={:?}", a.toast.is_some(), a.panel_id())));
            }
            "isleclick" => { with(|a| a.isle_do(island::Do::Go)); pump(100); with(|a| say(format!("点岛后: 面板={:?}", a.panel_id()))); }
            // 音乐条停在好看的高度
            "level" => { with(|a| { a.level = std::array::from_fn(|i| [0.5, 0.9, 0.65, 1.0, 0.45, 0.7, 0.35][i % 7]); a.island_draw(); a.draw_bar(); }); }
            // 在线更新：0 检查 1 下载，等到结束；假的新版本（1 有校验值）和它的横幅；点横幅
            "upd" => { with(|a| a.update_do(v.parse().unwrap_or(0), true)); let t = Instant::now(); let mut s = (true, String::new()); while s.0 && t.elapsed() < Duration::from_secs(200) { pump(100); with(|a| s = a.update_state(None)); } say(format!("{} 用时 {} ms", s.1, t.elapsed().as_millis())); }
            "updfake" => { with(|a| { a.update_state(Some(v == "1")); a.update_note(); }); pump(300); with(|a| { if let Some(p) = &a.toast { p.surf.save(&out.join("upd-toast.bmp")); } let s = a.update_state(None).1; say(s); }); }
            "updopen" => { with(|a| a.update_open(update::NOTE_SEE)); pump(300); }
            // 在线安装：等清单或下载结束，最多 v 秒
            "store" => {
                with(|a| { a.open_prefs(); a.run(popup::Act::PlugPage(store::PAGE.into())); });
                storewait(v.parse().unwrap_or(30));
            }
            // 停在商店页时最小化再打开，应当自动取一次；隔 v 秒
            "storeback" => {
                pump(v.parse::<u64>().unwrap_or(6) * 1000);
                with(|a| { if let Some(p) = &mut a.prefs { p.minimize(); } });
                pump(500);
                with(|a| { a.open_prefs(); say(format!("重新打开后在取: {}", store::SHOP.lock().unwrap().loading)); });
                storewait(30);
            }
            // 有更新时留在通知中心：假的主程序新版本，清掉后再来一次不应回来
            "updhold" => {
                let own = || notify::LIST.lock().unwrap().iter().filter(|n| update::own_note(n.id)).map(|n| format!("{}｜{}", n.title, n.body)).collect::<Vec<_>>();
                let id = || notify::LIST.lock().unwrap().iter().find(|n| update::own_note(n.id)).map(|n| n.id);
                with(|a| { a.cfg.update = true; a.update_state(Some(true)); a.update_note(); });
                pump(1500);
                say(format!("有新版本: {:?}", own()));
                with(|a| { a.cfg.own_toasts = false; a.cfg.dnd = true; a.update_note(); });
                pump(800);
                say(format!("勿扰时再查一次: {:?}", own()));
                if v == "clear" { if let Some(i) = id() { with(|a| a.run(popup::Act::NoteDel(i))); } pump(1200); say(format!("清掉后: {:?}", own())); with(|a| a.update_note()); pump(1200); say(format!("再查一次: {:?}", own())); }
            }
            // 后台看一次插件目录：有更新时弹横幅，点了进商店
            "plugnote" => {
                with(|a| { a.cfg.update = true; a.cfg.own_toasts = true; a.update_tick(); });
                pump(300);
                storewait(30);
                pump(400);
                with(|a| { say(format!("插件提醒: 横幅={:?}", a.toast.as_ref().map(|p| format!("{:?}", p.kind)))); if let Some(p) = &a.toast { p.surf.save(&out.join("plugnote.bmp")); } });
                with(|a| { a.update_open(update::NOTE_PLUGS); say(format!("点了之后: 页={:?}", a.prefs.as_ref().and_then(|p| p.page.clone()))); });
                storewait(30);
            }
            "storesrc" => { with(|a| a.in_prefs(|a| a.run(popup::Act::PlugSet("source".into(), v.into())))); pump(100); }
            "storeget" => { let t = std::time::Instant::now(); with(|a| a.in_prefs(|a| a.run(popup::Act::StoreGet(v.into())))); storewait(60); say(format!("安装 {v} 用时 {} ms", t.elapsed().as_millis())); }
            "storeon" => { with(|a| a.in_prefs(|a| a.run(popup::Act::Plug(v.into())))); pump(2500); with(|a| say(format!("{v}: {:?}", a.plugins.list.iter().find(|p| p.id == v).map(|p| (p.on, p.bar.text.clone(), p.err.clone()))))); }
            // 目录里还没有精选和安装次数时，先放几个假的看样子
            "storehot" => { for (i, e) in store::SHOP.lock().unwrap().list.iter_mut().enumerate() { e.installs = (i as u64 * 7919) % 23_000; e.best = ["island", "lyrics", "weather", "todo"].iter().position(|x| *x == e.id); } with(|a| a.draw_prefs()); pump(200); }
            // 模拟主人改过文件
            "storeedit" => { let f = plugin::user_dir().join(v).join("plugin.ini"); let s = std::fs::read_to_string(&f).unwrap_or_default(); let _ = std::fs::write(&f, s + "\n# x\n"); store::scan(0); pump(1500); storewait(1); }
            "storedrop" => { with(|a| a.in_prefs(|a| a.run(popup::Act::PlugDrop(v.into())))); pump(300); storewait(1); say(format!("卸载 {v}: 还在={} 旧文件夹 {}", plugin::user_dir().join(v).exists(), std::fs::read_dir(config::dir().join("plugins-old")).map(|d| d.count()).unwrap_or(0))); }
            // 拖动进度条到 v%，松手前后各报告一次
            "idrag" => with(|a| {
                let Some(q) = a.island.as_ref().and_then(|i| i.hits.iter().find(|h| h.1 == island::Do::Seek).map(|h| h.0)) else { say("没有可拖的进度条".into()); return };
                let s = a.scale;
                let to = v.parse::<f32>().unwrap_or(50.0) / 100.0;
                let (y, x) = (((q.y + q.h / 2.0) * s) as i32, |k: f32| ((q.x + q.w * k) * s) as i32);
                let p0 = media::get(|n| n.position());
                a.island_down(0, x(0.1), y);
                a.island_move(x(0.5 * to), y + 60);
                a.island_leave();
                a.island_settle();
                a.island_move(x(to), y + 90);
                let (d, p1) = (a.island.as_ref().and_then(|i| i.drag), media::get(|n| n.position()));
                a.island_up(0, x(to), y + 90);
                let i = a.island.as_ref().unwrap();
                say(format!("拖动: 之前 {p0:.1?} 拖着时 {d:?} 位置未变 {p1:.1?} 松手后 {:.1?} 仍展开 {} 拖动结束 {}", media::get(|n| n.position()), i.open, i.drag.is_none()));
            }),
            // 把展开 / 收起过程隔几帧存下来
            "islefilm" => {
                with(|a| if let Some(i) = &mut a.island { i.open = v.starts_with('o'); a.island_update(); });
                for k in 0..10 { pump(38); with(|a| if let Some(i) = &a.island { i.surf.save(&out.join(format!("{v}{k}-island.bmp"))); }); }
                pump(400);
            }
            // 灵动岛的各种活动：act:timer|watch|jobs|shelf|mic|msg|all
            "wall" => {
                let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
                if let Some(px) = wall::picture(w, h) { let _ = std::fs::write(out.join("wall.raw"), [&w.to_le_bytes()[..], &h.to_le_bytes()[..], &px].concat()); }
            }
            // 分组的文件夹视图：卡片、正给一个改名时打开另一个
            "folder" => {
                use launcher::Do;
                with(|a| {
                    (a.cfg.apps_view, a.cfg.apps_tab, a.cfg.apps_group_view) = (0, 4, 0);
                    a.apply(&a.cfg.clone());
                    a.open_by_code(3);
                });
                pump(2500);
                let v: Vec<String> = app::APPS.lock().unwrap().iter().filter(|i| i.tier == 0).take(12).map(|i| i.target.clone()).collect();
                let (x, y) = v.split_at(v.len() * 2 / 3);
                with(|a| {
                    a.cfg.groups = [("甲", x), ("乙", y)].map(|(n, t)| config::Group { name: n.into(), items: t.to_vec(), fold: false }).to_vec();
                    a.draw_pop();
                });
                pump(500);
                save("folder-grid");
                with(|a| { a.run(popup::Act::Group(Do::Rename("甲".into()))); a.run(popup::Act::Group(Do::OpenFolder("乙".into()))); });
                pump(400);
                save("folder-open");
                with(|a| {
                    let p = a.pop.as_ref().unwrap();
                    assert!(p.page.is_none() && p.query.is_empty() && p.folder.as_deref() == Some("乙"));
                    say(format!("文件夹视图通过，共 {} 个应用", v.len()));
                });
            }
            // 在按钮最后一行点击，模拟弹层出现后顶栏收到离开和重新移入。
            "menu-edge" => {
                with(|a| {
                    let h = a.bar.surf.hwnd.0 as isize;
                    let logo = a.bar.rect(&bar::Hit::Logo);
                    let x = ((logo.x + logo.w / 2.0) * a.scale) as i32;
                    let y = ((logo.y + logo.h) * a.scale) as i32 - 1;
                    a.on_move(h, x, y);
                    a.bar_down(0, x, y, false);
                    a.bar_up(0, x, y);
                    let menu = a.pop.as_ref().unwrap().surf.hwnd;
                    a.on_leave(h);
                    a.on_move(h, x, y);
                    assert_eq!(a.pop.as_ref().unwrap().surf.hwnd, menu);
                    let app = a.bar.rect(&bar::Hit::App);
                    let next = ((app.x + app.w / 2.0) * a.scale) as i32;
                    a.on_move(h, next, y);
                    assert!(a.pop.as_ref().is_some_and(|p| p.at == popup::At::Below(app.x)));
                    a.on_move(h, x, y);
                    assert!(a.pop.as_ref().is_some_and(|p| p.at == popup::At::Below(logo.x)));
                    a.bar_down(0, x, y, false);
                    a.bar_up(0, x, y);
                    assert!(a.pop.is_none());
                    say("菜单边缘重入、相邻切换、再次点击通过".into());
                });
            }
            // 多显示器（先设 DESKGLAZE_SCREENS=1）：各屏的位置和内容、面板开在哪、开关、换主位
            "screens" => {
                let inside = |s: RECT, f: &gfx::Surface| f.x >= s.left - 40 && f.y >= s.top - 40 && f.x + f.w <= s.right + 40 && f.y + f.h <= s.bottom + 40;
                let list = |t: &str| with(|a| a.each(|a| say(format!("{t} 屏={:?} 主位={} {:?} x{} 顶栏={} {:?} Dock={} {:?} 项={} 窗口={} 图标缺={} 壁纸={}", a.at, !a.away(), a.screen, a.scale, a.bar.surf.shown.get(), (a.bar.surf.x, a.bar.surf.y, a.bar.surf.w, a.bar.surf.h), a.dock.surf.shown.get(), (a.dock.surf.x, a.dock.surf.y, a.dock.surf.w, a.dock.surf.h), a.dock.items.len(), a.dock.items.iter().map(|i| i.wins.len()).sum::<usize>(), a.dock.items.iter().filter(|i| i.k == dock::K::App && a.icons.get(&i.icon_key(), &i.target, 0, 64).is_none()).count(), wall::get().is_some()))));
                pump(1500);
                list("初始");
                with(|a| { let mut n = 0; a.each(|a| { a.draw_bar(); a.bar.surf.save(&out.join(format!("s{n}-bar.bmp"))); a.dock.surf.save(&out.join(format!("s{n}-dock.bmp"))); n += 1; }); });
                with(|a| for i in std::iter::once(None).chain((0..a.rest.len()).map(Some)).collect::<Vec<_>>() {
                    for k in [1, 2, 3, 6, 9, 10] {
                        a.at_view(i, |a| a.open_by_code(k));
                        let open = |a: &app::App| a.pop.is_some() as usize + a.rest.iter().filter(|v| v.pop.is_some()).count();
                        let n = open(a);
                        a.at_view(i, |a| { let p = a.pop.as_ref(); say(format!("面板 {k} 屏={i:?} 在屏内={:?} 同时开着={n}", p.map(|p| inside(a.screen, &p.surf)))); if let (Some(p), 1) = (p, k) { p.surf.save(&out.join(format!("s{}-pop.bmp", i.map(|i| i + 1).unwrap_or(0)))); } });
                    }
                    // 从别的屏收起
                    a.close_others();
                    a.on_pop(|a| a.close_pop());
                });
                with(|a| { let id = a.rest.first().map(|v| v.id.clone()); if let Some(id) = id { a.setting(popup::Act::Screen(id.clone(), true)); a.setting(popup::Act::Screen(id, false)); } });
                pump(200);
                list("副屏全关");
                with(|a| { let id = a.rest.first().map(|v| v.id.clone()); if let Some(id) = id { a.setting(popup::Act::Screen(id.clone(), true)); a.setting(popup::Act::Screen(id.clone(), false)); a.setting(popup::Act::Home(id)); } });
                pump(1500);
                list("换主位");
                with(|a| a.setting(popup::Act::Home(String::new())));
                pump(1500);
                list("换回");
                with(|a| { a.flip("wins_here"); });
                pump(200);
                list("列出全部窗口");
            }
            // 双屏（先设 DESKGLAZE_SCREENS=1）：横幅重画后还在主位；在主位最大化、普通位置在副屏的窗口，最小化后归属不变。只用自己建的窗口
            "stray" => with(|a| {
                let Some(o) = a.rest.first().map(|v| v.screen) else { return say("只有一块屏".into()) };
                notify::FRESH.lock().unwrap().push(notify::Note { id: update::NOTE_SEE, app: "DeskGlaze".into(), aumid: String::new(), title: "t".into(), body: "t".into(), time: 0 });
                a.next_toast();
                let at = |a: &app::App| a.toast.as_ref().map(|p| (p.surf.x, p.surf.y));
                let was = at(a);
                a.note(NOTE_GLASS);
                say(format!("横幅 {was:?} 重画后 {:?} 不变={}", at(a), was.is_some() && was == at(a)));
                a.toast = None;
                unsafe {
                    let Ok(h) = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("stray"), WS_OVERLAPPEDWINDOW, o.left + 200, o.top + 200, 500, 400, None, None, None, None) else { return };
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(h, SW_MAXIMIZE);
                    let _ = SetWindowPos(h, None, a.screen.left + 100, a.screen.top + 100, 800, 600, SWP_NOZORDER | SWP_NOACTIVATE);
                    let id = h.0 as isize;
                    let was = view::note_mon(id);
                    let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                    let sys = windows::Win32::Graphics::Gdi::MonitorFromWindow(h, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST).0 as isize;
                    say(format!("窗口 主位={} 最小化前={was} 系统说={sys} 我们说={} 正确={}", a.mon, view::mon_of(id), was == a.mon && view::note_mon(id) == a.mon));
                    let _ = DestroyWindow(h);
                }
            }),
            // 上次 cut 以来被裁掉的文字
            "cut" => { let v: Vec<String> = std::mem::take(&mut *gfx::CUT.lock().unwrap()).into_iter().collect(); say(format!("被裁 {}: {v:?}", v.len()).chars().take(6000).collect()); }
            // 面板里每个应用的图标状态
            "icons" => with(|a| {
                let all = app::APPS.lock().unwrap();
                let (mut n, mut miss) = ([0; 3], vec![]);
                for i in all.iter().filter(|i| i.tier == 0) { match a.icons.app(&a.g, &i.target) { app::AppIcon::Ready(_) => n[0] += 1, app::AppIcon::Wait => n[1] += 1, app::AppIcon::Missing => { n[2] += 1; miss.push(i.name.clone()); } } }
                say(format!("应用图标: 有 {} 等待 {} 无 {} {miss:?}", n[0], n[1], n[2]));
            }),
            // 上屏约 1 秒：捕获里应该看不到我们自己（只比较像素差，不保存画面）
            "self" => {
                let peek = || { let mut v = vec![]; with(|a| v = a.dock.surf.peek()); v };
                let diff = |a: &[u8], b: &[u8]| a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 12)).count() * 100 / (a.len() / 4).max(1);
                let a0 = peek();
                pump(300);
                let a1 = peek();
                SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                with(|a| { a.dock.surf.show(false); a.dock.surf.show(true); });
                pump(900);
                let b = peek();
                with(|a| a.dock.surf.show(false));
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
                say(format!("真玻璃={} 自然变化 {}% 显示 Dock 后截图变化 {}%", lens::on(), diff(&a0, &a1), diff(&a1, &b)));
            }
            "state" => with(|a| say(format!("面板={:?} 子菜单={} 设置={:?} 样式={} 可撤销={}", a.pop.as_ref().map(|p| p.kind.id()), a.sub.is_some(), a.prefs.as_ref().map(|p| p.tab), a.cfg.apps_view, a.undo.is_some()))),
            // 拖顶栏模块：mod:第几个/横,竖（逻辑像素，都是 0 就是点一下）
            "mod" => {
                let (m, d) = v.split_once('/').unwrap_or((v, "0,0"));
                let (m, d): (u8, Vec<f32>) = (m.parse().unwrap_or(0), d.split(',').filter_map(|x| x.parse().ok()).collect());
                let mut q = None;
                with(|a| if let Some(w) = &a.prefs { if let Some(r) = w.find(&|x| matches!(x, popup::Act::ModGrip(k) if *k == m)) { q = Some((w.surf.hwnd.0 as isize, r.x + r.w / 2.0, r.y + r.h / 2.0, a.scale)); } });
                let Some((h, x, y, k)) = q else { say("没有这个模块".into()); continue };
                let at = |t: f32| (((x + d[0] * t) * k) as i32, ((y + d[1] * t) * k) as i32);
                let p = at(0.0);
                emit(Ev::Move(h, p.0, p.1)); emit(Ev::Down(h, 0, p.0, p.1));
                let zones = || { let mut z = Default::default(); with(|a| z = a.cfg.zones.clone()); z };
                let mut seen: Vec<[Vec<u8>; 3]> = vec![zones()];
                if d != [0.0, 0.0] { for i in 1..=30 {
                    let p = at(i as f32 / 30.0);
                    emit(Ev::Move(h, p.0, p.1));
                    with(|a| if a.animating() { a.tick(); });
                    pump(10);
                    let z = zones();
                    if seen.last() != Some(&z) { seen.push(z); }
                } }
                pump(300); save(&format!("mod{m}-hold"));
                let p = at(1.0);
                emit(Ev::Up(h, 0, p.0, p.1)); pump(600); save(&format!("mod{m}-end"));
                with(|a| say(format!("拖模块 {m}: {seen:?} 已存盘={} 菜单={} 还在画={}", config::Config::load().zones == a.cfg.zones, matches!(a.pop, Some(popup::Popup { kind: popup::Kind::Menu(_), .. })), a.animating())));
            }
            "place" => { let (m, z) = v.split_once(',').unwrap_or((v, "0")); with(|a| a.run(popup::Act::Place(m.parse().unwrap_or(0), z.parse().unwrap_or(0)))); pump(300); with(|a| say(format!("选位置后 {:?} 面板={}", a.cfg.zones, a.pop.is_some()))); }
            // 往反馈的描述框里打字，| 是回车
            "bug" => {
                let mut h = 0;
                with(|a| { a.in_prefs(|a| a.setting(popup::Act::PlugFocus(feedback::FOCUS.into()))); h = a.prefs.as_ref().map_or(0, |p| p.surf.hwnd.0 as isize); });
                for c in v.encode_utf16() { if c == '|' as u16 { emit(Ev::Key(h, 13)); emit(Ev::Char(h, 13)); } else { emit(Ev::Char(h, c)); } }
                pump(200);
                say(format!("反馈描述 {:?}", feedback::DRAFT.lock().unwrap().text));
            }
            "ctl" => { with(|a| a.in_prefs(|a| a.run(popup::Act::Ctl(v.parse().unwrap_or(0))))); pump(400); }
            "goto" => { with(|a| a.run(popup::Act::Goto(v.parse().unwrap_or(0)))); pump(300); }
            "view" => { with(|a| a.run(popup::Act::AppsView(v.parse().unwrap_or(0)))); pump(300); }
            // 真实点击子菜单里的「分栏」
            "pickview" => {
                let mut p = None;
                with(|a| if let Some(w) = &a.sub { if let Some(r) = w.find(&|a| matches!(a, popup::Act::AppsView(4))) { p = Some((w.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h / 2.0) * a.scale) as i32)); } });
                if let Some((h, x, y)) = p { emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y)); pump(300); } else { say("没有子菜单".into()); }
            }
            // 像真实鼠标一样悬停在灵动岛上
            "islehover" => {
                let mut p = None;
                with(|a| if let Some(i) = &a.island { p = Some((i.surf.hwnd.0 as isize, i.surf.w / 2, i.surf.h / 2, i.surf.shown.get())); });
                let Some((h, x, y, on)) = p else { say("没有岛".into()); continue };
                for d in 0..4 { emit(Ev::Move(h, x + d, y)); pump(30); }
                pump(400);
                let mut o = false;
                with(|a| o = a.island.as_ref().is_some_and(|i| i.open));
                pump(500);
                with(|a| say(format!("岛 可见={on} 悬停后展开={o} 稍后仍展开={}", a.island.as_ref().is_some_and(|i| i.open))));
            }
            // 取屏幕一行的颜色：只输出数字
            "row" => with(|a| say(format!("取色 {:?}", [2, 40, 200, 700].map(|y| wall::row(a.screen.left, y, a.screen.right - a.screen.left).map(|c| format!("{c:06X}")))))),
            // 真实的按下、松开，点两次应用按钮
            "appstwice" => {
                let mut s = String::new();
                for _ in 0..4 {
                    let mut p = None;
                    with(|a| if let Some(i) = a.dock.items.iter().position(|i| i.k == dock::K::Apps) { p = Some((a.dock.surf.hwnd.0 as isize, (a.dock.center(i) * a.scale) as i32, a.dock.surf.h - (30.0 * a.scale) as i32)); });
                    let Some((h, x, y)) = p else { break };
                    emit(Ev::Move(h, x, y)); pump(300);
                    emit(Ev::Down(h, 0, x, y)); pump(60); emit(Ev::Up(h, 0, x, y)); pump(200);
                    with(|a| s += &format!("{:?} ", a.pop.as_ref().map(|p| p.kind.id())));
                }
                say(format!("连点应用按钮: {s}"));
            }
            // 把任务栏上第一个按钮拖到第三个的位置：drag:t 图标 drag:w 窗口
            "drag" => {
                let list = || { let mut l = vec![]; with(|a| l = a.bar.hits.iter().filter(|h| match &h.1 { bar::Hit::Task(_) => v != "w", bar::Hit::Win(_) => v == "w", _ => false }).cloned().collect::<Vec<_>>()); l };
                let l = list();
                if l.len() < 3 { say(format!("按钮不够: {}", l.len())); continue }
                let (mut h, mut k) = (0, 1.0); with(|a| { h = a.bar.surf.hwnd.0 as isize; k = a.scale; });
                let at = |r: &gfx::R| (((r.x + r.w / 2.0) * k) as i32, ((r.y + r.h / 2.0) * k) as i32);
                let (a, b) = (at(&l[0].0), at(&l[2].0));
                emit(Ev::Move(h, a.0, a.1)); emit(Ev::Down(h, 0, a.0, a.1));
                for i in 1..=12 { emit(Ev::Move(h, a.0 + (b.0 - a.0) * i / 12, a.1)); pump(15); }
                emit(Ev::Up(h, 0, b.0, b.1)); pump(150);
                let n = list();
                with(|x| say(format!("拖动: 原第1个 → 第 {:?} 个；原第2个 → 第 {:?} 个；面板={}；固定项={:?}", n.iter().position(|z| z.1 == l[0].1).map(|p| p + 1), n.iter().position(|z| z.1 == l[1].1).map(|p| p + 1), x.pop.is_some(), x.cfg.pins.iter().take(4).map(|p| p.name.clone()).collect::<Vec<_>>())));
            }
            // 把第一个插件拖到最后：plugdrag:bar 顶栏（之后原地点一下最前面的） plugdrag:dock 小组件 plugdrag:pins Dock 上的应用 plugdrag:set 设置列表。
            // 后面加 /2 在第二块屏上做，加 /lost 是拖到一半鼠标被抢走，加 /leave 是刚松手鼠标就离开
            "plugdrag" => {
                let (v, how) = v.split_once('/').unwrap_or((v, ""));
                let on = |f: &mut dyn FnMut(&mut app::App)| with(|a| { let to = (how == "2" && !a.rest.is_empty()).then_some(0); a.at_view(to, |a| f(a)) });
                // Dock 内部的坐标 → 窗口里的位置
                let flip = |a: &app::App, x: f32, y: f32| match a.cfg.dock_pos { 0 => (x, y), 1 => (a.dock.surf.w as f32 / a.scale - y, x), _ => (y, x) };
                let list = || { let mut l: Vec<(String, gfx::R)> = vec![]; on(&mut |a| l = match v {
                    "dock" | "pins" => a.dock.items.iter().enumerate().filter(|i| i.1.k == if v == "pins" { dock::K::App } else { dock::K::Plug }).map(|(i, it)| { let p = flip(a, a.dock.center(i), a.dock.plate.y + a.dock.plate.h / 2.0); (it.name.clone(), gfx::R::new(p.0, p.1, 0.0, 0.0)) }).collect(),
                    "set" => { let mut l: Vec<_> = a.cfg.plugins.iter().filter_map(|id| Some((id.clone(), a.prefs.as_ref()?.find(&|x| matches!(x, popup::Act::PlugGrip(p) if p == id))?))).collect(); l.sort_by(|a, b| a.1.y.total_cmp(&b.1.y)); l }
                    _ => a.bar.hits.iter().filter_map(|(r, h)| match h { bar::Hit::Plug(i) => Some((a.plugins.list[*i].id.clone(), *r)), _ => None }).collect(),
                }); l };
                let names = |l: &[(String, gfx::R)]| l.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(",");
                let l = list();
                if l.len() < 2 { say(format!("插件不够: {}", names(&l))); continue }
                let (mut h, mut k) = (0, 1.0);
                on(&mut |a| { h = match v { "dock" | "pins" => a.dock.surf.hwnd, "set" => a.prefs.as_ref().unwrap().surf.hwnd, _ => a.bar.surf.hwnd }.0 as isize; k = a.scale; });
                let at = |r: &gfx::R| (((r.x + r.w / 2.0) * k) as i32, ((r.y + r.h / 2.0) * k) as i32);
                let (a, b) = (at(&l[0].1), at(&l[l.len() - 1].1));
                let mut seen = vec![names(&l)];
                emit(Ev::Move(h, a.0, a.1)); emit(Ev::Down(h, 0, a.0, a.1));
                let busy = || { let mut b = false; with(|a| b = a.animating()); b };
                let mut cost = vec![];
                for i in 1..=48 {
                    emit(Ev::Move(h, a.0 + (b.0 - a.0) * i / 48, a.1 + (b.1 - a.1) * i / 48));
                    // 一帧里又动了几次，也只该画一次
                    for d in [1, 0] { emit(Ev::Move(h, a.0 + (b.0 - a.0) * i / 48 + d, a.1 + (b.1 - a.1) * i / 48)); }
                    let t = Instant::now();
                    with(|a| if a.animating() { a.tick(); });
                    cost.push(t.elapsed().as_secs_f32() * 1000.0);
                    pump(12);
                    let n = names(&list());
                    if seen.last() != Some(&n) { seen.push(n); }
                    if i % 12 == 0 { save(&format!("plugdrag-{v}-{i}")); if how == "2" { on(&mut |a| a.bar.surf.save(&out.join(format!("plugdrag-{v}-{i}-bar2.bmp")))); } }
                }
                // 拿着不动：滑完以后不该再逐帧画
                pump(500);
                let still = busy();
                if how == "lost" {
                    emit(Ev::Cancel(h));
                    let now = names(&list());
                    // 放下了，鼠标再动也不跟着走
                    for i in 1..=10 { emit(Ev::Move(h, b.0 + (a.0 - b.0) * i / 10, b.1 + (a.1 - b.1) * i / 10)); pump(8); }
                    let same = names(&list()) == now;
                    pump(300);
                    on(&mut |a| say(format!("鼠标被抢走: 已放下={} 先后没再变={same}", a.bar.hold.is_none() && a.dock.drag.is_none() && a.bar.carry.is_none() && a.dock.carry.is_none())));
                }
                emit(Ev::Up(h, 0, b.0, b.1));
                let t = Instant::now();
                if how == "leave" { emit(Ev::Leave(h)); }
                pump(50); save(&format!("plugdrag-{v}-drop"));
                while busy() && t.elapsed() < Duration::from_secs(2) { pump(8); }
                let rest = t.elapsed().as_millis();
                pump(300); save(&format!("plugdrag-{v}-end"));
                if how == "leave" { on(&mut |a| say(format!("刚松手就离开: 高亮还留着={}", a.bar.hover.is_some() || a.dock.mouse.is_some()))); }
                let disk = config::Config::load().plugins;
                cost.sort_by(f32::total_cmp);
                say(format!("拖动插件 {v}: 每帧中位 {:.1} ms 最慢 {:.1} ms；拿着不动还在画={still}；松手 {rest} ms 后停稳，之后还在画={}", cost[cost.len() / 2], cost.last().unwrap(), busy()));
                with(|a| say(format!("拖动插件 {v}: {} 配置={:?} 已存盘={} 面板={}", seen.join(" → "), a.cfg.plugins, disk == a.cfg.plugins, a.pop.is_some())));
                if v == "bar" {
                    let p = at(&list()[0].1);
                    emit(Ev::Move(h, p.0, p.1)); emit(Ev::Down(h, 0, p.0, p.1));
                    let mut s = (false, false);
                    on(&mut |a| s.0 = a.pop.is_some());
                    emit(Ev::Up(h, 0, p.0, p.1)); pump(300);
                    on(&mut |a| { s.1 = a.pop.is_some(); say(format!("点插件: 按下时面板={} 松开后={} 先后没变={}", s.0, s.1, disk == a.cfg.plugins)); a.close_pop(); });
                }
            }
            // 把 Dock 上第二个固定的应用向上拖出去：移除，旁边的滑过来补上
            "dockout" => {
                let (mut h, mut p, mut k) = (0, (0.0, 0.0), 1.0);
                with(|a| if let Some(i) = (0..a.dock.items.len()).filter(|i| a.dock.items[*i].k == dock::K::App).nth(1) { (h, p, k) = (a.dock.surf.hwnd.0 as isize, (a.dock.center(i), a.dock.plate.y + a.dock.plate.h / 2.0), a.scale); });
                let at = |up: f32| ((p.0 * k) as i32, ((p.1 - up) * k) as i32);
                let pins = || { let mut v = vec![]; with(|a| v = a.cfg.pins.iter().map(|p| p.name.clone()).collect::<Vec<_>>()); v };
                let was = pins();
                emit(Ev::Move(h, at(0.0).0, at(0.0).1)); emit(Ev::Down(h, 0, at(0.0).0, at(0.0).1));
                for i in 1..=20 { let q = at(i as f32 * 5.0); emit(Ev::Move(h, q.0, q.1)); pump(12); }
                save("dockout-up");
                let q = at(100.0);
                emit(Ev::Up(h, 0, q.0, q.1));
                for i in 1..=3 { pump(45); save(&format!("dockout-{i}")); }
                pump(500); save("dockout-end");
                let mut b = false; with(|a| b = a.animating());
                say(format!("拖出 Dock: {was:?} → {:?}，之后还在画={b}", pins()));
            }
            // 给当前打开的插件设置页选网卡，等几次采样后看顶栏文字
            "nic" => {
                with(|a| a.in_prefs(|a| a.run(popup::Act::PlugSet(plugin::NIC.into(), v.into()))));
                pump(3500);
                with(|a| say(format!("网卡 {v:?}: {:?} 设置={:?}", a.plugins.list.iter().filter(|p| p.nic.is_some()).map(|p| (p.id.clone(), p.nic.clone(), p.bar.text.clone())).collect::<Vec<_>>(), a.cfg.sets)));
            }
            // 岛与顶栏的上下关系
            "ztop" => with(|a| if let Some(i) = &a.island {
                let mut h = i.surf.hwnd;
                let mut above = false;
                while let Ok(n) = unsafe { GetWindow(h, GW_HWNDNEXT) } { if n.0.is_null() { break; } if n == a.bar.surf.hwnd { above = true; break; } h = n; }
                say(format!("岛在顶栏上面: {above}"));
            }),
            "fit" => with(|a| say(format!("Dock 区域 {:?} 被挡={} 隐藏时机={}", a.dock_area(), a.dock.blocked, a.cfg.hide_when))),
            // 托盘：应用收到的消息必须跟着真实的按下、松开走；随后出现的菜单窗口不做动画
            "trayseq" => unsafe {
                let h = CreateWindowExW(Default::default(), w!("Static"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
                let id = h.0 as isize;
                const CB: u32 = WM_APP + 77;
                let got = || { let mut v = vec![]; let mut m = MSG::default(); while PeekMessageW(&mut m, Some(h), CB, CB, PM_REMOVE).as_bool() { v.push(format!("{:#x}", m.lParam.0)); } v.join(",") };
                *tray::ICONS.lock().unwrap() = vec![tray::Icon { hwnd: id, uid: 5, guid: None, cbmsg: CB, version: 0, tip: "测试".into(), hidden: false, promoted: true, px: Some((1, vec![255; 4])), rev: 990001, exe: "c:\\t.exe".into(), ..Default::default() }];
                with(|a| a.draw_bar());
                let mut p = None;
                with(|a| { let r = a.bar.rect(&bar::Hit::Tray(id, 5)); p = Some((a.bar.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, (r.h / 2.0 * a.scale) as i32, r.w)); });
                let (b, x, y, w) = p.unwrap();
                emit(Ev::Down(b, 1, x, y)); let d = got();
                emit(Ev::Up(b, 1, x, y)); let u = got();
                emit(Ev::Down(b, 0, x, y)); emit(Ev::Up(b, 0, x, y)); let l = got();
                emit(Ev::Dbl(b, x, y)); let dd = got(); emit(Ev::Up(b, 0, x, y)); let du = got();
                emit(Ev::Down(b, 1, x, y)); let _ = got(); emit(Ev::Up(b, 1, x - 900, y)); let away = got();
                say(format!("图标宽 {w}；右键按下 [{d}] 松开 [{u}]；左键 [{l}]；双击 [{dd}] [{du}]；移开松手 [{away}]"));
                emit(Ev::Down(b, 1, x, y)); emit(Ev::Up(b, 1, x, y));
                emit(Ev::Shell(1, id));
                let mut on = false; with(|a| on = a.no_fx.contains(&id));
                with(|a| a.tray_at = None);
                emit(Ev::Shell(1, id));
                let mut off = true; with(|a| off = a.no_fx.contains(&id));
                say(format!("托盘菜单跳过动画={on}；之后的普通窗口跳过={off}；测试窗口像菜单={}", fx::menuish(h)));
                let _ = DestroyWindow(h);
            },
            // 拖着文件停在图标上：最小化的两个窗口应先后还原；中途离开就不动。会切换前台窗口，要在隐藏桌面上运行
            "spring" => unsafe {
                let mk = || CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
                let v = [mk(), mk()];
                for h in v { let _ = ShowWindow(h, SW_SHOWMINNOACTIVE); }
                let icons = || v.map(|h| IsIconic(h).as_bool());
                let mut p = None;
                with(|a| if let Some(i) = a.dock.items.iter().position(|i| i.k == dock::K::App) {
                    a.dock.items[i].wins = v.iter().map(|h| h.0 as isize).collect();
                    p = Some((a.dock.surf.hwnd.0 as isize, (a.dock.center(i) * a.scale) as i32, ((a.dock.surf.h as f32 / a.scale - 24.0) * a.scale) as i32));
                });
                let Some((h, x, y)) = p else { say("Dock 上没有应用".into()); continue };
                let hold = |ms: u64| for _ in 0..ms / 50 { emit(Ev::Over(h, x, y)); pump(50); };
                hold(250); emit(Ev::Out(h)); pump(700);
                let left = icons();
                hold(350); let early = icons();
                hold(400); let one = icons();
                hold(1200); let two = icons();
                emit(Ev::Out(h));
                say(format!("拖着悬停，最小化状态: 提前离开 {left:?} 不到时间 {early:?} 停够 {one:?} 接着停 {two:?}"));
                for h in v { let _ = DestroyWindow(h); }
            },
            // 面板的打开、关闭动画，真实上屏几秒：fade:1,3,4 是 open_by_code 的编号。
            // 每帧截屏，与「完全显示」「没有面板」两张比较，得出显现了百分之几；再不截屏走一遍，统计每帧耗时
            "fade" => for k in v.split(',').filter_map(|k| k.parse::<usize>().ok()) {
                with(|a| a.cfg.panel_fx = true);
                SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                let shut = || with(|a| { a.close_pop(); a.pop_fx(); a.prefs = None; });
                let mut at = (0, 0, 1, 1);
                with(|a| a.open_by_code(k));
                pump(900);
                with(|a| if let Some(p) = a.pop.as_ref().or(a.prefs.as_ref()) { at = (p.surf.x, p.surf.y, p.surf.w.min(700), p.surf.h.min(500)); });
                let full = gfx::Surface::peek_at(at);
                shut();
                pump(500);
                let bare = gfx::Surface::peek_at(at);
                let diff = |a: &[u8], b: &[u8]| a.iter().zip(b).step_by(7).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>().max(1);
                let all = diff(&full, &bare);
                let film = |ms: u128| {
                    let (t, mut v) = (Instant::now(), vec![]);
                    while t.elapsed().as_millis() < ms {
                        with(|a| if a.animating() { a.tick(); });
                        crate::vsync();
                        let p = gfx::Surface::peek_at(at);
                        v.push(format!("{}:{}", t.elapsed().as_millis(), diff(&p, &bare) * 100 / all));
                    }
                    v.join(" ")
                };
                with(|a| a.open_by_code(k));
                let up = film(450);
                shut();
                let down = film(300);
                say(format!("动画 {k} 打开 毫秒:显现% {up}"));
                say(format!("动画 {k} 关闭 毫秒:显现% {down}；残影没收干净={}", fade::busy()));
                let mut cost = vec![];
                for open in [true, false] {
                    if open { with(|a| a.open_by_code(k)); } else { shut(); }
                    for _ in 0..16 {
                        let t = Instant::now();
                        with(|a| if a.animating() { a.tick(); });
                        cost.push(t.elapsed().as_secs_f32() * 1000.0);
                        crate::vsync();
                    }
                }
                cost.sort_by(f32::total_cmp);
                say(format!("动画 {k} 每帧 中位 {:.2} ms 最慢 {:.2} ms", cost[cost.len() / 2], cost[cost.len() - 1]));
                pump(300);
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
            },
            // 假装显卡坏了：画布和图片应当自动重建，画面照旧
            "lose" => { with(|a| a.g.lose()); pump(400); with(|a| say(format!("画布重建后用的是 {}，还标着坏={}", a.g.kind, a.g.lost.get()))); }
            // 设置窗口和面板的逐帧耗时，真实上屏、按正式主循环的节奏走：perf 或 perf:只统计名字里带这个词的
            "perf" => {
                SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                with(|a| a.cfg.panel_fx = true);
                let run = |name: &str, ms: u128, act: &mut dyn FnMut()| {
                    if !v.is_empty() && !name.contains(v) { act(); pump(ms as u64); return; }
                    LAP.set([0.0; 9]);
                    let t0 = Instant::now();
                    act();
                    let (first, l0) = (t0.elapsed().as_secs_f32() * 1000.0, LAP.get());
                    let (mut cost, mut gap, mut msg, mut wait, mut last) = (vec![], vec![], vec![], vec![], Instant::now());
                    while t0.elapsed().as_millis() < ms {
                        let mut m = MSG::default();
                        let t = Instant::now();
                        unsafe { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } }
                        let ms_msg = t.elapsed().as_secs_f32() * 1000.0;
                        let (mut busy, t) = (false, Instant::now());
                        with(|a| if a.animating() { busy = true; a.tick(); });
                        let c = t.elapsed().as_secs_f32() * 1000.0;
                        let t = Instant::now();
                        crate::vsync();
                        if busy { cost.push(c); gap.push(last.elapsed().as_secs_f32() * 1000.0); msg.push(ms_msg); wait.push(t.elapsed().as_secs_f32() * 1000.0); }
                        last = Instant::now();
                    }
                    let (l, n) = (LAP.get(), cost.len());
                    let late = gap.iter().filter(|g| **g > 20.0).count();
                    for v in [&mut cost, &mut gap, &mut msg, &mut wait] { v.sort_by(f32::total_cmp); }
                    let at = |v: &[f32], k: f32| v.get(((v.len() as f32 * k) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0);
                    say(format!("性能 {name}: 动作 {first:.1} ms（排版 {:.1} 绑定 {:.1} 绘制 {:.1} 其中底板 {:.1} 收尾 {:.1} 提交 {:.1}，画 {} 次）；之后 {n} 帧，帧间隔 中位 {:.1} P95 {:.1} 最长 {:.1}，超过 20 ms 的 {late} 帧；每帧 动画 中位 {:.1} 最慢 {:.1}，消息 中位 {:.1} 最慢 {:.1}，等合成 中位 {:.1} 最慢 {:.1}；这段时间合计 排版 {:.1} 绑定 {:.1} 绘制 {:.1}（底板 {:.1}）收尾 {:.1} 提交 {:.1} 挪位置 {:.1}，共画 {} 次",
                        l0[0], l0[7], l0[1], l0[6], l0[8], l0[3], l0[4], at(&gap, 0.5), at(&gap, 0.95), at(&gap, 1.0), at(&cost, 0.5), at(&cost, 1.0), at(&msg, 0.5), at(&msg, 1.0), at(&wait, 0.5), at(&wait, 1.0),
                        l[0] - l0[0], l[7] - l0[7], l[1] - l0[1], l[6] - l0[6], l[8] - l0[8], l[3] - l0[3], l[5], l[4] - l0[4]));
                };
                let spot = |f: &dyn Fn(&popup::Act) -> bool| { let mut p = None; with(|a| if let Some(w) = &a.prefs { if let Some(r) = w.find(f) { p = Some((w.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h / 2.0) * a.scale) as i32)); } }); p };
                let click = |f: &dyn Fn(&popup::Act) -> bool| if let Some((h, x, y)) = spot(f) { emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y)); };
                pump(600);
                for n in 1..=2 {
                    run(&format!("打开设置{n}"), 600, &mut || with(|a| a.open_prefs()));
                    for i in [1usize, 2, 4, 0] { run(&format!("切到第{i}页"), 450, &mut || click(&|a| matches!(a, popup::Act::Tab(t) if *t == i))); }
                    run("切小节", 450, &mut || click(&|a| matches!(a, popup::Act::Sec(1))));
                    let mut h = 0;
                    with(|a| h = a.prefs.as_ref().map(|p| p.surf.hwnd.0 as isize).unwrap_or(0));
                    // 找最长的一页来滚
                    let (mut long, mut most) = (0usize, 0.0f32);
                    for i in (0..11usize).flat_map(|i| [i, i + 100]) { with(|a| a.in_prefs(|a| a.setting(popup::Act::Tab(i)))); pump(260); with(|a| if let Some(p) = &a.prefs { if p.max > most { (long, most) = (i, p.max); } }); }
                    with(|a| a.in_prefs(|a| a.setting(popup::Act::Tab(long))));
                    pump(400);
                    run(&format!("滚轮（第{long}页，可滚 {most:.0}）"), 700, &mut || for _ in 0..3 { emit(Ev::Wheel(h, -120)); });
                    run("滚回", 700, &mut || for _ in 0..3 { emit(Ev::Wheel(h, 120)); });
                    // 找一个无害的开关：角标、农历、秒
                    let safe = |a: &popup::Act| matches!(a, popup::Act::Toggle("badges" | "lunar" | "secs" | "clock_lunar" | "stack" | "glance" | "tray_drag"));
                    for i in (0..11usize).flat_map(|i| [i, i + 100, i + 200]) { if spot(&safe).is_some() { break; } with(|a| a.in_prefs(|a| a.setting(popup::Act::Tab(i)))); pump(260); }
                    for k in ["开关", "开关还原"] { run(k, 500, &mut || click(&safe)); }
                    // 鼠标在页面上划过：每次移动的处理耗时
                    let (mut sz, mut mv) = ((0, 0), vec![]);
                    with(|a| if let Some(p) = &a.prefs { sz = (p.surf.w, p.surf.h); });
                    LAP.set([0.0; 9]);
                    for i in 0..60 { let t = Instant::now(); emit(Ev::Move(h, sz.0 * 2 / 3, sz.1 / 6 + i * sz.1 / 90)); mv.push(t.elapsed().as_secs_f32() * 1000.0); pump(8); }
                    mv.sort_by(f32::total_cmp);
                    say(format!("性能 鼠标划过 {}x{}: 每次移动 中位 {:.1} ms 最慢 {:.1} ms，60 次移动画了 {} 次", sz.0, sz.1, mv[30], mv[59], LAP.get()[4]));
                    run(&format!("关闭设置{n}"), 500, &mut || click(&|a| matches!(a, popup::Act::Win(0))));
                }
                for k in [1usize, 2, 3] {
                    run(&format!("打开面板{k}"), 600, &mut || with(|a| a.open_by_code(k)));
                    run(&format!("关闭面板{k}"), 450, &mut || with(|a| { a.close_pop(); a.pop_fx(); }));
                }
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
            },
            // 开始菜单压住时，鼠标在 Dock 上也要收起；关掉后回来
            "duck" => {
                with(|a| { a.cfg.autohide = true; a.cfg.hide_when = 1; a.dock.mouse = Some((a.dock.center(0), a.dock.top())); a.dock.dirty = true; });
                let mut s = vec![];
                for on in [false, true, false] {
                    with(|a| { a.dock.duck = on; a.dock.dirty = true; });
                    pump(900);
                    with(|a| s.push((on, a.dock.hidden())));
                }
                say(format!("开始菜单压住 / Dock 收起: {s:?}"));
            }
            // 自动隐藏的 Dock、顶栏收起再唤出，数各用了几帧：hidefx:0 关掉滑动，hidefx:1 打开
            "hidefx" => {
                with(|a| { (a.cfg.autohide, a.cfg.hide_when, a.cfg.bar_autohide, a.cfg.bar_hide_when, a.cfg.slide_fx) = (true, 0, true, 0, v == "1"); });
                for show in [true, false, true] {
                    with(|a| { a.dock.mouse = show.then(|| (a.dock.center(0), a.dock.top())); a.bar.mouse = show; a.dock.dirty = true; });
                    let to = if show { 0.0 } else { 1.0 };
                    let (mut n, mut end) = (0, false);
                    while n < 200 && !end { with(|a| { a.tick(); end = a.dock.hide == to && a.bar.hide == to; }); n += 1; std::thread::sleep(Duration::from_millis(8)); }
                    say(format!("滑动={v} {}：{n} 帧", if show { "唤出" } else { "收起" }));
                }
            }
            // 设置窗口、Dock 的缩放和占位
            "geo" => with(|a| say(format!("缩放 {} 底边可见占用 {:.0} 可预留 {} 设置窗口 {:?} Dock 窗口 {:?}", a.scale, a.floor(true), a.cfg.dock_room(), a.prefs.as_ref().map(|p| (p.surf.x, p.surf.y, p.surf.w, p.surf.h)), (a.dock.surf.w, a.dock.surf.h)))),
            // 自动隐藏：鼠标离开后先等一会儿再收，中途回来就不收
            "stay" => {
                let mut h = 0;
                let enter = |a: &mut app::App| { a.dock.mouse = Some((a.dock.center(0), a.dock.top())); a.dock.dirty = true; };
                with(|a| { a.cfg.autohide = true; a.cfg.hide_when = 0; h = a.dock.surf.hwnd.0 as isize; enter(a); });
                pump(700);
                let mut s = vec![];
                let mut look = |n: &str| with(|a| s.push(format!("{n} {}", if a.dock.risen() { "露着" } else if a.dock.hidden() { "收起" } else { "半路" })));
                look("鼠标在上面");
                emit(Ev::Leave(h)); pump(250); look("离开 0.25 秒");
                with(enter); pump(900); look("回来 0.9 秒");
                emit(Ev::Leave(h)); pump(1200); look("离开 1.2 秒");
                say(format!("Dock 等待收起: {}", s.join("；")));
            }
            // 自动隐藏的 Dock 收起、唤出、又收起时，边缘感应条在不在、有没有伸到底板外面
            "edge" => {
                with(|a| { a.cfg.autohide = true; a.cfg.hide_when = 0; a.dock.mouse = None; a.dock.dirty = true; });
                pump(1200);
                let look = |n: &str| with(|a| {
                    let (q, d) = (&a.dock.sensor, a.dock_area());
                    say(format!("{n}: Dock 收起={:.2} 感应条 显示={} {:?} 底板 {:?}", a.dock.hide, q.shown.get(), (q.x, q.y, q.w, q.h), (d.left, d.top, d.right, d.bottom)));
                });
                look("收起");
                let mut h = 0;
                with(|a| h = a.dock.sensor.hwnd.0 as isize);
                emit(Ev::Move(h, 60, 1)); pump(300); look("碰到边缘");
                pump(2000); look("鼠标不在 Dock 上，过了 2 秒");
            }
            // 顶栏在窗口最大化时加深：前台是桌面，后面没有窗口、有普通窗口、有铺满的窗口
            "desktop" => unsafe {
                let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let desk = FindWindowW(w!("Progman"), None).map_or(0, |h| h.0 as isize);
                let mut s = vec![];
                with(|a| {
                    a.cfg.bar_max = 1;
                    let q = a.screen;
                    for (n, some, b) in [("没有窗口", false, 300), ("普通窗口", true, 300), ("铺满的窗口", true, q.bottom - q.top)] {
                        let _ = SetWindowPos(h, None, q.left, if b == 300 { q.top + 200 } else { q.top }, q.right - q.left, b, SWP_NOACTIVATE | SWP_NOZORDER);
                        a.wins = if some { vec![tasks::Win { hwnd: h.0 as isize, key: "t".into(), title: "t".into(), mon: a.mon, ..Default::default() }] } else { vec![] };
                        (a.fg, a.mru) = (0, vec![]);
                        a.fit();
                        (a.fg, a.mru) = (desk, vec![desk, h.0 as isize]);
                        a.fit();
                        s.push(format!("{n} {}", if a.bar.over.is_some() { "加深" } else { "不变" }));
                    }
                });
                say(format!("点了桌面（窗口 {desk:#x}）后顶栏: {}", s.join("；")));
                let _ = DestroyWindow(h);
            },
            // 灵动岛上去掉、恢复正在播放的应用。先用 fake:1 假装在播放
            "hush" => {
                let mut s = vec![];
                for _ in 0..3 {
                    with(|a| s.push(a.isle_now().0));
                    with(|a| a.run(popup::Act::IsleHush(false, "QQMusic.exe".into(), "QQ 音乐".into())));
                    pump(300);
                }
                say(format!("去掉 / 恢复播放器后岛的主活动: {s:?}"));
            }
            // 完全透明、不接收鼠标的窗口放到不同位置，检查 Dock 是否判定被挡
            "cover" => unsafe {
                let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let mut s = String::new();
                with(|a| {
                    a.cfg.autohide = true;
                    let (q, d) = (a.screen, a.dock_area());
                    a.wins = vec![tasks::Win { hwnd: h.0 as isize, key: "t".into(), exe: String::new(), aumid: String::new(), title: "t".into(), mon: a.mon, ..Default::default() }];
                    for (n, r) in [("全屏", (q.left, q.top, q.right, q.bottom)), ("压住一角", (d.left - 200, d.top - 200, d.left + 60, d.top + 40)), ("在上方", (d.left, d.top - 300, d.right, d.top - 5))] {
                        let _ = SetWindowPos(h, None, r.0, r.1, r.2 - r.0, r.3 - r.1, SWP_NOACTIVATE | SWP_NOZORDER);
                        for m in 1..=2 { a.cfg.hide_when = m; a.fit(); s += &format!("{n}/{} {}；", if m == 1 { "最大化时" } else { "挡住时" }, a.dock.blocked); }
                    }
                });
                say(format!("自动隐藏: {s}"));
                let _ = DestroyWindow(h);
            },
            // 剪贴板：换到隔离的窗口站，不碰主人的剪贴板
            "clipbox" => unsafe {
                #[link(name = "user32")]
                unsafe extern "system" { fn CreateWindowStationW(n: *const u16, f: u32, a: u32, s: *const u8) -> isize; fn SetProcessWindowStation(h: isize) -> i32; fn GetProcessWindowStation() -> isize; }
                use windows::Win32::System::DataExchange::*;
                let old = GetProcessWindowStation();
                let st = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
                if st == 0 || SetProcessWindowStation(st) == 0 { say("建不了隔离的窗口站，跳过".into()); continue }
                tasks::copy_text("第一行\r\n第二行 ✓");
                let a = tasks::clip_note();
                tasks::copy_files(&["C:\\a b.txt".into(), "D:\\中文.png".into()]);
                let b = tasks::clip_note();
                let mut v = vec![];
                let _ = OpenClipboard(None);
                if let Ok(h) = GetClipboardData(15) { let d = HDROP(h.0); for i in 0..DragQueryFileW(d, u32::MAX, None) { let mut b = [0u16; 260]; let k = DragQueryFileW(d, i, Some(&mut b)); v.push(String::from_utf16_lossy(&b[..k as usize])); } }
                let _ = CloseClipboard();
                SetProcessWindowStation(old);
                say(format!("文字往返 {a:?}；放文件后文字 {b:?}；文件往返 {v:?}"));
            },
            // 灵动岛的通知页：islenotes 有内容，islenotes:0 空的；最后一条是弹过后被系统收走的
            "islenotes" => {
                notify::FAKE.store(true, std::sync::atomic::Ordering::Relaxed);
                pump(300);
                let t = notify::now_filetime();
                let n = |id, app: &str, aumid: &str, title: &str, body: &str, m: i64| notify::Note { id, app: app.into(), aumid: aumid.into(), title: title.into(), body: body.into(), time: t - m * 600_000_000 };
                *notify::LIST.lock().unwrap() = if v == "0" { vec![] } else { vec![
                    n(1, "示例聊天", "Chrome", "小明", "晚上一起吃饭吗？我订了七点的位置，地址稍后发你", 0),
                    n(4, "示例邮件", "", "本周周报", "各位好，附件是本周的工作进展，请在周五下班前补充各自负责的部分。如有问题随时联系，谢谢大家的配合与支持，辛苦了！下周一上午十点开会，会议室另行通知", 42),
                    n(5, "旧程序", "", "下载完成", "", 130),
                    n(6, "示例日历", "", "一个特别特别特别特别特别特别特别特别特别特别特别特别长的标题", "第一行\n第二行\n第三行", 1500),
                    n(7, "太旧的", "", "不该出现", "", 9000),
                ] };
                if v != "0" { notify::remember(&n(3, "示例下载", "", "已被系统收走", "弹过之后就不在通知中心里了", 9)); }
                with(|a| { a.isle_do(island::Do::Page(island::A::Notes)); if let Some(i) = &mut a.island { i.open = true; } a.island_update(); });
                pump(700);
                with(|a| say(format!("岛通知页: {:?}", a.isle_now())));
            }
            "clips" => { with(|a| { a.isle.clips = vec!["https://example.com/a/very/long/path?query=1".into(), "第一行\n    第二行，带缩进".into(), "短".into(), "四".into(), "五".into()]; if v == "2" { a.isle.shelf = (1..6).map(|i| format!("C:\\文件夹\\文件 {i}.txt")).collect(); } a.island_update(); }); pump(500); }
            "islesize" => with(|a| if let Some(i) = &a.island { say(format!("岛窗口 {:.0} x {:.0}", i.surf.w as f32 / a.scale, i.surf.h as f32 / a.scale)); }),
            "mon" => {
                let s = monitor::SNAP.lock().unwrap().clone().unwrap_or_default();
                say(format!("监视: cpu {:?} 核心 {} 内存 {:.0}% 显卡 {:?} 显存 {} 网 {:?} 读写 {:.0}/{:.0} 磁盘 {} 进程 {}/{} 电池 {:?}", s.cpu.back(), s.cores.len(), s.mem.back().unwrap_or(&0.0), s.gpu.back(), monitor::size(s.vram), s.down.back(), s.read, s.write, s.disks.iter().map(|d| d.0).collect::<String>(), s.count, s.procs.len(), sys::battery_info().map(|b| (b.pct, b.note(), b.watt))));
                with(|a| if let Some(p) = &a.pop { say(format!("面板 {:?} 高 {:.0}", p.kind.id(), p.surf.h as f32 / a.scale)); });
            }
            "pinfake" => { with(|a| { a.cfg.pins = ["notepad", "calc", "mspaint", "cmd"].map(|n| config::Pin { name: n.into(), target: format!("C:\\Windows\\System32\\{n}.exe"), ..Default::default() }).to_vec(); a.sync_dock(); a.draw_bar(); }); pump(200); }
            // 藏起来的 Dock 收到最小化的窗口时探出来，过一会儿再藏回去；窗口是假的
            "peekdock" => {
                with(|a| { a.dock.mouse = None; a.cfg.autohide = true; a.cfg.hide_when = 0; if let Some(i) = a.dock.items.iter_mut().find(|i| i.k == dock::K::App) { i.wins = vec![0x7FFF1]; } a.dock.dirty = true; });
                let at = |t: &str| with(|a| say(format!("{t}: 收起={:.2} 探头={}", a.dock.hide, a.dock.peek)));
                pump(1500); at("自动隐藏后");
                emit(Ev::Peek(0x7FFF2)); pump(400); at("不在 Dock 上的窗口");
                with(|a| if let Some(i) = a.dock.items.iter_mut().find(|i| i.k == dock::K::App) { i.wins = vec![0x7FFF1]; });
                emit(Ev::Peek(0x7FFF1)); pump(400); at("收到窗口 0.4 秒");
                pump(2500); at("2.9 秒");
            }
            // 分组：dockgroup:make 前三个合成一组并展开，dockgroup:folder 展开文件夹，dockgroup:menu 右键菜单，dockgroup:drag 真的拖一次
            "dockgroup" => {
                match v {
                    "drag" => {
                        let (mut h, mut p, mut k) = (0, vec![], 1.0);
                        with(|a| { a.dock.drag = None; h = a.dock.surf.hwnd.0 as isize; k = a.scale; p = a.dock.items.iter().enumerate().filter(|i| i.1.k == dock::K::App).map(|(i, _)| (a.dock.center(i), a.dock.plate.y + a.dock.plate.h / 2.0)).collect::<Vec<_>>(); });
                        if p.len() < 2 { say("图标不够".into()); continue }
                        let at = |i: usize, d: f32| (((p[i].0 + d) * k) as i32, (p[i].1 * k) as i32);
                        let names = || { let mut s = vec![]; with(|a| s = a.dock.items.iter().filter(|i| matches!(i.k, dock::K::App | dock::K::Group)).map(|i| i.name.clone()).collect::<Vec<_>>()); s };
                        say(format!("拖之前 {:?}", names()));
                        let (a, b) = (at(0, 0.0), at(1, 0.0));
                        emit(Ev::Move(h, a.0, a.1)); emit(Ev::Down(h, 0, a.0, a.1));
                        for i in 1..=12 { emit(Ev::Move(h, a.0 + (b.0 - a.0) * i / 12, a.1)); pump(12); }
                        pump(500);
                        save("group-over");
                        emit(Ev::Up(h, 0, b.0, b.1));
                        pump(400);
                        say(format!("停住松手后 {:?}", names()));
                        with(|a| say(format!("固定项 {:?}", a.cfg.pins.iter().map(|p| (p.name.clone(), p.group.clone())).collect::<Vec<_>>())));
                    }
                    // 从展开的分组里拖一个：pull 放进 Dock，back 放回去，away 放到别处，lost 收不到松手的消息
                    "pull" | "back" | "away" | "lost" => {
                        let (mut from, mut to, mut k) = (None, (0, 0, 0), 1.0);
                        with(|a| {
                            if a.pop.is_none() { if let Some(i) = a.dock.items.iter().position(|i| i.k == dock::K::Group) { a.dock_click(i); } }
                            k = a.scale;
                            from = a.pop.as_ref().and_then(|p| Some((p.surf.hwnd.0 as isize, p.surf.x, p.surf.y, p.find(&|x| matches!(x, popup::Act::Kid(_)))?)));
                            let last = a.dock.items.iter().rposition(|i| i.k == dock::K::App).unwrap_or(0);
                            to = (a.dock.surf.hwnd.0 as isize, a.dock.surf.x + (a.dock.center(last) * k) as i32, a.dock.surf.y + ((a.dock.plate.y + a.dock.plate.h / 2.0) * k) as i32);
                        });
                        pump(400);
                        let Some((h, px, py, r)) = from else { say("分组没展开".into()); continue };
                        let (x, y) = (px + ((r.x + r.w - 24.0) * k) as i32, py + ((r.y + 24.0) * k) as i32);
                        let at = |t: &str| with(|a| say(format!("{v} {t}: 浮着={} Dock 接手={} 面板开着={} {:?}", a.pop.as_ref().and_then(|p| p.pull.as_ref()).is_some_and(|q| q.on), a.dock.drag.is_some(), a.pop.is_some(), a.dock.items.iter().filter(|i| !i.name.is_empty()).map(|i| i.name.clone()).collect::<Vec<_>>())));
                        // 谁拿着鼠标就发给谁，坐标是它自己的
                        let go = |x: i32, y: i32, up: bool| {
                            let mut e = None;
                            with(|a| e = Some(if a.dock.drag.is_some() { (to.0, x - a.dock.surf.x, y - a.dock.surf.y) } else { (h, x - px, y - py) }));
                            if let Some((h, x, y)) = e { emit(if up { Ev::Up(h, 0, x, y) } else { Ev::Move(h, x, y) }); }
                        };
                        emit(Ev::Move(h, x - px, y - py)); emit(Ev::Down(h, 0, x - px, y - py));
                        go(x + 3, y, false); at("手抖 3 像素");
                        for i in 1..=5 { go(x + i * 6, y - i * 2, false); pump(12); }
                        at("拖开一点"); save(&format!("pull-{v}"));
                        let end = match v { "pull" => (to.1, to.2), "away" => (x + 700, y - 300), _ => (x + 40, y - 10) };
                        for i in 1..=20 { go(x + 30 + (end.0 - x - 30) * i / 20, y + (end.1 - y) * i / 20, false); pump(12); }
                        at("到了地方"); save(&format!("pull2-{v}"));
                        if v == "lost" { SHOW.store(true, std::sync::atomic::Ordering::Relaxed); pump(200); SHOW.store(false, std::sync::atomic::Ordering::Relaxed); } else { go(end.0, end.1, true); }
                        pump(400); at("松手后");
                        with(|a| a.close_pop());
                    }
                    "menu" => with(|a| if let Some(i) = a.dock.items.iter().position(|i| i.k == dock::K::Group) { let (m, at) = (a.dock_menu(i), a.above(i)); a.open(popup::Kind::Menu(m), at); }),
                    "undo" => { with(|a| if let Some(k) = a.dock.items.iter().find(|i| i.k == dock::K::Group).map(|i| i.key.clone()) { a.run(popup::Act::Ungroup(k)); }); with(|a| say(format!("解散后 {:?}", a.dock.items.iter().map(|i| i.name.clone()).collect::<Vec<_>>()))); }
                    _ => with(|a| {
                        if v == "make" { for p in a.cfg.pins.iter_mut().take(3) { p.group = "1".into(); } a.sync_dock(); a.draw_dock(); }
                        if v == "folder" { a.cfg.pins.push(config::Pin { name: "文件夹".into(), target: std::env::var("FAN").unwrap_or_default(), ..Default::default() }); a.sync_dock(); a.draw_dock(); }
                        let i = a.dock.items.iter().position(|i| if v == "folder" { i.folder() } else { i.k == dock::K::Group });
                        if let Some(i) = i { a.dock_click(i); } else { say("没有可展开的".into()); }
                    }),
                }
                pump(900);
            }
            "slots" => with(|a| {
                a.setting(popup::Act::Slot(1, true));
                let i = a.cfg.icon;
                a.cfg.icon = 70.0;
                a.setting(popup::Act::Slot(1, false));
                let u = a.undo.as_ref().map(|u| u.icon);
                say(format!("方案套用还原={} 可撤销到 {u:?}", a.cfg.icon == i));
            }),
            "close" => with(|a| a.close_pop()),
            // 无线局域网面板：live 读真实的列表（只读）并核对关闭后线程退出，其余是假数据；逗号后可再跟要输入的密码
            "wifi" => {
                let (k, key) = v.split_once(',').unwrap_or((v, ""));
                with(|a| a.run(popup::Act::Wlan(wifi::Do::Open)));
                if k == "live" {
                    // 每一小段界面线程最长停多久、面板多高、有几个网络
                    let (t, mut was) = (Instant::now(), (0, 0));
                    while t.elapsed() < Duration::from_secs(8) {
                        let n0 = LAP.get()[4];
                        let (worst, _) = pump(50);
                        let mut h = 0;
                        with(|a| h = a.pop.as_ref().map_or(0, |p| p.surf.h));
                        let now = (wifi::STATE.lock().unwrap().nets.len(), h);
                        if now != was || worst.as_millis() > 12 { say(format!("  {:?} 网络 {} 高 {} 最长停顿 {worst:?} 画了 {}", t.elapsed(), now.0, now.1, LAP.get()[4] - n0)); }
                        was = now;
                    }
                } else { wifi::fake(k); }
                with(|a| {
                    a.wifi_tick();
                    if !key.is_empty() { a.run(popup::Act::Wlan(wifi::Do::Pick(b"Neighbor".to_vec()))); for c in key.encode_utf16() { a.pop_char(c); } }
                    if k == "many" { a.pop_wheel(-240); }
                    let s = wifi::STATE.lock().unwrap();
                    say(format!("无线 {k}: 开={:?} 网络 {} 已连接 {} 原因 {:?} 高 {:?}", s.on, s.nets.len(), s.nets.iter().filter(|n| n.on).count(), s.why, a.pop.as_ref().map(|p| p.surf.h as f32 / a.scale)));
                });
                if k == "live" {
                    let n = || wifi::LIVE.load(std::sync::atomic::Ordering::SeqCst);
                    let was = n();
                    with(|a| a.close_pop());
                    pump(1000);
                    say(format!("无线线程 开着时 {was} 关闭 1 秒后 {}", n()));
                } else { save(&format!("wifi-{k}")); }
            }
            // 新建分组（名字在冒号后）：起名、建好、分组菜单各存一张图
            "group" => {
                use launcher::Do;
                with(|a| { if a.pop.is_none() { a.open_by_code(3); } a.run(popup::Act::Group(Do::New(String::new()))); for c in v.encode_utf16() { a.pop_char(c); } });
                pump(1500);
                save("group-name");
                with(|a| a.pop_key(VK_RETURN.0));
                pump(300);
                save("group-done");
                with(|a| a.run(popup::Act::Group(Do::Menu(v.into()))));
                pump(300);
                save("group-menu");
                // 勾选应用：点第二个，再搜 chrome 按回车
                with(|a| { a.sub = None; a.run(popup::Act::Group(Do::Apps(v.into()))); });
                pump(1200);
                with(|a| { let t = a.pop.as_ref().and_then(|p| p.find(&|x| matches!(x, popup::Act::Group(Do::Put(..))))); say(format!("第一个可选的格子 {}", t.is_some())); });
                with(|a| { for c in "chrome".encode_utf16() { a.pop_char(c); } });
                pump(200);
                save("group-find");
                with(|a| a.pop_key(VK_RETURN.0));
                pump(200);
                with(|a| if let Some(popup::Act::Group(d @ Do::Put(..))) = a.pick_first("").map(|t| popup::Act::Group(Do::Put(v.into(), t))) { a.run(popup::Act::Group(d)); });
                pump(200);
                save("group-pick");
                with(|a| a.pop_key(VK_RETURN.0));
                pump(300);
                save("group-end");
                with(|a| { say(format!("分组 {:?}", a.cfg.groups)); a.sub = None; a.close_pop(); });
            }
            "sub" => { with(|a| a.run(popup::Act::AppsViews)); pump(200); }
            "act" => { with(|a| island::stage_for(a, v)); pump(700); }
            "layout" => { with(|a| a.in_prefs(|a| a.setting(popup::Act::Layout(v.parse().unwrap_or(0))))); pump(400); }
            "plug" => { with(|a| a.setting(popup::Act::Plug(v.into()))); pump(500); }
            // 玻璃实际重画频率：真实捕获屏幕，但不保存任何画面
            "lens" => {
                let n = |x: &std::sync::atomic::AtomicU32| x.load(std::sync::atomic::Ordering::Relaxed);
                pump(1500);
                let (a, b, c) = (n(&lens::SEEN), n(&lens::DREW), cpu());
                pump(5000);
                say(format!("液态玻璃: 开={} 5 秒内捕获 {} 帧, 重画 {} 次, CPU {:?}, 私有内存 {:.1} MB", lens::on(), n(&lens::SEEN) - a, n(&lens::DREW) - b, cpu() - c, private() as f64 / 1048576.0));
            }
            // 灵动岛：点插件页里第几个按钮；右键菜单；现在有哪些活动
            "isleel" => { with(|a| a.isle_do(island::Do::El(v.parse().unwrap_or(0)))); pump(2500); }
            // 按坐标点插件页里第几个按钮；-1 是标题
            "isleclickel" => {
                let mut p = None;
                with(|a| if let Some(i) = &a.island { let n = v.parse::<usize>().ok(); p = i.hits.iter().find(|h| match h.1 { island::Do::El(k) => Some(k) == n, island::Do::Panel(_) => n.is_none(), _ => false }).map(|h| (i.surf.hwnd.0 as isize, ((h.0.x + 30.0) * a.scale) as i32, ((h.0.y + 10.0) * a.scale) as i32)); });
                let Some((h, x, y)) = p else { say(format!("没有第 {v} 个按钮")); continue };
                emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y));
                pump(2500);
            }
            "islemenu" => { with(|a| if let Some(m) = a.isle_now().0.first().and_then(|k| a.isle_menu(*k)) { a.toggle(popup::Kind::Menu(m), popup::At::Point(500.0, 60.0)); }); pump(400); }
            "isles" => with(|a| say(format!("岛 {v}: {:?} 面板={:?}", a.isle_now(), a.panel_id()))),
            "isleset" => { with(|a| { let (k, x) = v.split_once('=').unwrap_or((v, "")); let (id, k) = k.split_once('/').unwrap_or((k, "")); let old = a.cfg.clone(); a.cfg.put(id, k, x.into()); a.apply(&old); }); pump(2500); }
            "ipage" => { with(|a| a.isle_page(v.parse().unwrap_or(0))); pump(600); }
            "vol" => { with(|a| a.island_flash(island::Flash::Volume(0.62, false))); pump(500); }
            // 滚轮调音量时的音量条：osd:62，osd:-1 是静音
            "osd" => {
                let n = v.parse::<f32>().unwrap_or(62.0);
                with(|a| { a.volume_osd((n.max(0.0) / 100.0, n < 0.0)); if let Some(o) = &a.osd { o.save(&out.join(format!("osd{v}.bmp"))); } });
                pump(1500);
                with(|a| say(format!("音量条自己消失了: {}", a.osd.is_none())));
            }
            // 输入法没有图标时写名字：imename:搜狗拼音
            "imename" => { with(|a| { (a.st.ime, a.st.ime_pic, a.st.ime_name) = ("中".into(), String::new(), v.into()); a.draw_bar(); a.bar.surf.save(&out.join("imename-bar.bmp")); }); }
            "fake" => { media::fake(v == "1"); pump(700); }
            "media" => { pump(1500); say(format!("正在播放: {:?}", media::get(|n| (n.name(), n.playing, n.position(), n.dur, n.cover.is_some(), n.lyric().0.map(String::from))))); }
            // 点设置窗口的某处（逻辑坐标）：tap:580,165
            "tap" => {
                let (x, y) = v.split_once(',').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))).unwrap_or_default();
                let mut p = None;
                with(|a| if let Some(q) = &a.prefs { p = Some((q.surf.hwnd.0 as isize, (x * a.scale) as i32, (y * a.scale) as i32)); });
                if let Some((h, x, y)) = p { emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y)); pump(300); }
            }
            "page" => { with(|a| a.run(popup::Act::PlugPage(v.into()))); pump(200); }
            "zoom" => { with(|a| a.in_prefs(|a| a.run(popup::Act::Win(2)))); pump(200); }
            // 真实上屏约 1.5 秒，截取设置窗口与 Dock 所在区域，核对系统合成效果
            "live" => {
                SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                with(|a| { a.open_prefs(); a.dock.surf.show(true); if let Some(p) = &a.prefs { p.surf.show(true); } });
                pump(1500);
                with(|a| {
                    a.dock.surf.save_screen(&out.join("live.dock.bmp"));
                    if let Some(p) = &a.prefs { p.surf.save_screen(&out.join("live.set.bmp")); }
                    a.prefs = None;
                    a.dock.surf.show(false);
                });
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            // 顶栏变色：over:2,FFFFFF
            "over" => with(|a| { let (k, c) = v.split_once(',').unwrap_or((v, "0")); a.bar.over = Some((k.parse().unwrap_or(1), u32::from_str_radix(c, 16).unwrap_or(0))); }),
            "point" => { with(|a| { let x: f32 = v.parse().unwrap_or(0.0); a.dock.mouse = Some((a.dock.surf.w as f32 / a.scale * x, a.dock.surf.h as f32 / a.scale - 24.0)); a.dock.dirty = true; }); pump(600); }
            // 完整走一遍设置窗口的点击、输入、最小化、还原、关闭
            "drive" => {
                let click = |f: &dyn Fn(&popup::Act) -> bool| {
                    let mut p = None;
                    with(|a| if let Some(w) = &a.prefs { if let Some(r) = w.find(f) { p = Some((w.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h / 2.0) * a.scale) as i32)); } });
                    let Some((h, x, y)) = p else { return false };
                    emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y)); pump(120);
                    true
                };
                let state = || { let mut s = String::new(); with(|a| s = format!("窗口={:?} Dock图标={}", a.prefs.as_ref().map(|p| (p.min, p.zoom, p.tab, p.page.clone())), a.dock.items.iter().any(|i| i.k == dock::K::Prefs))); s };
                with(|a| a.open_prefs());
                say(format!("打开: {}", state()));
                click(&|a| matches!(a, popup::Act::Tab(settings::PLUG)));
                say(format!("点插件页={} {}", click(&|a| matches!(a, popup::Act::PlugPage(p) if p == "links")), state()));
                say(format!("点输入框={}", click(&|a| matches!(a, popup::Act::PlugFocus(_)))));
                let mut h = 0;
                with(|a| h = a.prefs.as_ref().map(|p| p.surf.hwnd.0 as isize).unwrap_or(0));
                for _ in 0..12 { emit(Ev::Key(h, 8)); }
                for c in "测试ab".encode_utf16() { emit(Ev::Char(h, c)); }
                emit(Ev::Key(h, 13));
                with(|a| say(format!("保存的设置: {:?}", a.cfg.sets)));
                click(&|a| matches!(a, popup::Act::Win(1)));
                say(format!("最小化: {}", state()));
                with(|a| a.prefs_click());
                say(format!("还原: {}", state()));
                click(&|a| matches!(a, popup::Act::Win(2)));
                say(format!("最大化: {}", state()));
                emit(Ev::Blur(h));
                say(format!("点别处: {}", state()));
                click(&|a| matches!(a, popup::Act::Win(0)));
                say(format!("关闭: {}", state()));
            }
            // 改设置：set:apps_view=2
            "set" => { let (k, v) = v.split_once('=').unwrap_or((v, "1")); with(|a| { let old = a.cfg.clone(); if let Some(x) = a.cfg.pick(k) { *x.0 = v.parse().unwrap_or(0); } if let Some(x) = a.cfg.num(k) { *x.0 = v.parse().unwrap_or(0.0); } if let Some(x) = a.cfg.flag(k) { *x = v == "1"; } a.apply(&old); }); pump(200); }
            // 激活面板后键盘焦点应在面板上，输入应进入搜索框
            "type" => {
                let mut h = 0;
                with(|a| h = a.pop.as_ref().map(|p| p.surf.hwnd.0 as isize).unwrap_or(0));
                unsafe { SendMessageW(HWND(h as _), WM_ACTIVATE, Some(WPARAM(1)), Some(LPARAM(0))); say(format!("键盘焦点在面板上: {}", GetFocus().0 as isize == h)); }
                for c in v.encode_utf16() { unsafe { SendMessageW(HWND(h as _), WM_CHAR, Some(WPARAM(c as usize)), Some(LPARAM(0))); } }
                pump(200);
                with(|a| { let q = a.pop.as_ref().map(|p| p.query.clone()).unwrap_or_default(); say(format!("搜索 {q:?} → {:?}", a.apps_first(&q))); });
            }
            // 在第一个应用上点右键：菜单打开，面板仍在
            "rclick" => {
                let mut p = None;
                with(|a| if let Some(w) = &a.pop { if let Some(r) = w.find(&|a| matches!(a, popup::Act::App(_) | popup::Act::NoteOpen(..) | popup::Act::NoteGroup(_))) { p = Some((w.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h / 2.0) * a.scale) as i32)); } });
                let Some((h, x, y)) = p else { say("没有可点的项目".into()); continue };
                emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 1, x, y)); emit(Ev::Up(h, 1, x, y));
                pump(200);
                with(|a| {
                    say(format!("右键后: 面板={:?} 菜单={}", a.pop.as_ref().map(|p| p.kind.id()), a.sub.is_some()));
                    if let Some(p) = &a.sub { p.surf.save(&out.join("sub.bmp")); }
                });
                emit(Ev::Down(h, 0, 30, 30)); emit(Ev::Up(h, 0, 30, 30));
                with(|a| say(format!("点面板别处: 面板={:?} 菜单={}", a.pop.as_ref().map(|p| p.kind.id()), a.sub.is_some())));
            }
            // 用真的鼠标点指定窗口（DG_REAL，内容是一片红）自带的最小化按钮，逐帧看闪不闪。
            // click:max,0,40 = 先最大化，移过去停 0 毫秒、按住 40 毫秒；不写 max 就是普通大小
            "click" => {
                use windows::Win32::UI::Input::KeyboardAndMouse::*;
                let Some(id) = real() else { say("没有指定窗口".into()); continue };
                let h = tasks::hw(id);
                let (big, v2) = match v.strip_prefix("max,") { Some(x) => (true, x), None => (false, &v[..]) };
                unsafe { let _ = ShowWindowAsync(h, if big { SW_MAXIMIZE } else { SW_RESTORE }); }
                pump(1500);
                let (hover, hold) = v2.split_once(',').map(|x| (x.0.parse().unwrap_or(0), x.1.parse().unwrap_or(40))).unwrap_or((0, 40));
                // 等眼线程接手
                { let t = Instant::now(); while t.elapsed().as_secs() < 6 && unsafe { GetPropW(h, windows::core::w!("DeskGlaze.Calm")).0.is_null() } { pump(100); } }
                pump(400);
                let Some(f) = crate::fx::frame(h) else { say("取不到位置".into()); continue };
                let zoom = unsafe { IsZoomed(h) }.as_bool();
                let k = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) } as f32 / 96.0;
                let q = |x: f32, y: f32| ((f.l + (f.r - f.l) * x) as i32, (f.t + (f.b - f.t) * y) as i32);
                // 正中、左边、右边、左上、下边
                let p = [q(0.5, 0.5), q(0.02, 0.5), q(0.98, 0.5), q(0.02, 0.2), q(0.5, 0.88)];
                let at = (( f.r - 46.0 * 2.5 * k) as i32, (f.t + 14.0 * k) as i32);
                crate::fx::probe::EVERY.store(std::env::var("DG_SAVE").ok().and_then(|x| x.parse().ok()).unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
                *crate::fx::probe::NAME.lock().unwrap() = format!("click-{}", v.replace(',', "-"));
                crate::fx::probe::TIMES.lock().unwrap().clear();
                let run = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                let r2 = run.clone();
                let t0 = Instant::now();
                let eye = std::thread::spawn(move || unsafe { watch_red(&p, &r2) }.unwrap_or_else(|e| (vec![(format!("出错 {e}"), 0)], 0)));
                pump(150);
                let mut old = POINT::default();
                let key = |f| unsafe { SendInput(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: f, ..Default::default() } } }], size_of::<INPUT>() as i32); };
                unsafe { let _ = GetCursorPos(&mut old); let _ = SetCursorPos(at.0, at.1); }
                key(MOUSEEVENTF_MOVE);
                // 点之前确认按钮上确实是它，免得点到主人别的窗口
                let mine = unsafe { GetAncestor(WindowFromPoint(POINT { x: at.0, y: at.1 }), GA_ROOT) == h };
                if mine { pump(hover); key(MOUSEEVENTF_LEFTDOWN); pump(hold); key(MOUSEEVENTF_LEFTUP); }
                let up = t0.elapsed().as_millis();
                while t0.elapsed().as_millis() < up + 800 && !unsafe { IsIconic(h) }.as_bool() { std::thread::sleep(std::time::Duration::from_millis(1)); }
                let gone = t0.elapsed().as_millis();
                let first = crate::fx::probe::TIMES.lock().unwrap().first().map(|x| x.saturating_duration_since(t0).as_millis());
                unsafe { let _ = SetCursorPos(old.x, old.y); }
                pump(1200);
                run.store(false, std::sync::atomic::Ordering::Relaxed);
                let (seen, _) = eye.join().unwrap_or_default();
                let n = crate::fx::probe::TIMES.lock().unwrap().len();
                say(format!("{v}: 开始最大化={zoom} 点到={mine} 松手 {up} 收起 {gone} 首帧 {first:?} 动画 {n} 帧 最小化={} 画面 {seen:?}", unsafe { IsIconic(h) }.as_bool()));
                unsafe { let _ = ShowWindowAsync(h, SW_RESTORE); }
                pump(1300);
            }
            // 照 Dock 点击的真实步骤反复收起、还原一个指定的窗口（环境变量 DG_REAL = 窗口句柄），看大小变不变
            "real" => {
                let Some(id) = real() else { say("没有指定窗口".into()); continue };
                let h = tasks::hw(id);
                let size = || unsafe {
                    let (mut r, mut w) = (RECT::default(), WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() });
                    let _ = GetWindowRect(h, &mut r); let _ = GetWindowPlacement(h, &mut w);
                    let n = w.rcNormalPosition;
                    format!("{},{} {}x{} 最大化={} 普通={}x{}", r.left, r.top, r.right - r.left, r.bottom - r.top, IsZoomed(h).as_bool(), n.right - n.left, n.bottom - n.top)
                };
                unsafe { let _ = ShowWindowAsync(h, if v == "max" { SW_MAXIMIZE } else { SW_RESTORE }); }
                pump(2600);
                let first = size();
                say(format!("{v} 开始 {first}"));
                let s = crate::fx::Spot { x: 1280.0, y: 1500.0, w: 80.0, side: 0, off: 0.0 };
                for i in 0..6 {
                    // 轮流：Dock 收起、外部收起；最后两轮不等动画播完就还原
                    if i % 2 == 0 { let _ = crate::fx::send(crate::fx::Cmd::Min(id, s)); } else { unsafe { let _ = ShowWindowAsync(h, SW_MINIMIZE); } }
                    pump(if i < 4 { 900 } else { 250 });
                    let _ = crate::fx::send(crate::fx::Cmd::Restore(id, s));
                    pump(1100);
                    let now = size();
                    let (fg, ex) = unsafe { (GetForegroundWindow(), GetWindowLongW(h, GWL_EXSTYLE) as u32) };
                    // 屏幕上它正中间那一点，最上面是不是它
                    let seen = unsafe { let mut r = RECT::default(); let _ = GetWindowRect(h, &mut r); GetAncestor(WindowFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }), GA_ROOT) == h };
                    if fg != h { say(format!("  前台是 [{}] 键鼠 {} 毫秒前动过", tasks::class_of(fg), crate::sys::last_input().1)); }
                    say(format!("  第 {} 轮 前台={} 看得见={seen} 置顶={} 仍透明={} 大小{} {}", i + 1, fg == h, ex & WS_EX_TOPMOST.0 != 0, crate::fx::is_faded(h), if now == first { "不变" } else { "变了" }, if now == first { String::new() } else { now }));
                }
            }
            // 不经过我们的操作，看每一帧闪不闪。窗口是红的，盯着它中间一点，只记「红 / 不红」的变化：
            // eye:out 外部最小化 eye:back 外部还原 eye:f4 外部关闭（走 Alt+F4 那条路） eye:flip 收到一半又还原 eye:min / eye:restore 我们自己发起
            "eye" => {
                // 名字后加 ~：不采样，排除读屏的干扰
                let (v, look) = match v.strip_suffix('~') { Some(x) => (x, false), None => (v, true) };
                let mut all: Vec<isize> = vec![];
                unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL { if tasks::title_of(h) == "DeskGlazeProbe" { (*(l.0 as *mut Vec<isize>)).push(h.0 as isize); } true.into() }
                unsafe { let _ = EnumWindows(Some(cb), LPARAM(&mut all as *mut _ as isize)); }
                let Some(&id) = all.first() else { say("没有测试窗口".into()); continue };
                let h = tasks::hw(id);
                // 等眼线程接手
                { let t = Instant::now(); while t.elapsed().as_secs() < 7 && !all.iter().all(|x| unsafe { IsIconic(tasks::hw(*x)).as_bool() && crate::fx::is_faded(tasks::hw(*x)) || !GetPropW(tasks::hw(*x), windows::core::w!("DeskGlaze.Calm")).0.is_null() }) { pump(100); } }
                pump(300);
                let zero = Instant::now();
                crate::fx::probe::EVERY.store(0, std::sync::atomic::Ordering::Relaxed);
                crate::fx::probe::TIMES.lock().unwrap().clear();
                let at = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                let run = at.clone();
                let f = crate::fx::rest_box(h, None, { let mut w = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() }; unsafe { let _ = GetWindowPlacement(h, &mut w); } let r = w.rcNormalPosition; (r.right - r.left - 14, r.bottom - r.top - 7) });
                let Some(f) = f else { say("取不到位置".into()); continue };
                let p = (((f.l + f.r) / 2.0) as i32, ((f.t + f.b) / 2.0) as i32);
                let eye = std::thread::spawn(move || if look { unsafe { watch_red(&[p], &run) }.unwrap_or_else(|e| (vec![(format!("出错 {e}"), 0)], 0)) } else { (vec![], 0) });
                pump(100);
                let s = crate::fx::Spot { x: 1280.0, y: 1500.0, w: 80.0, side: 0, off: 0.0 };
                let show = |c| for x in &all { unsafe { let _ = ShowWindowAsync(tasks::hw(*x), c); } };
                match v {
                    "out" => show(SW_SHOWMINNOACTIVE),
                    "back" => show(SW_SHOWNOACTIVATE),
                    "flip" => { show(SW_SHOWMINNOACTIVE); pump(260); show(SW_SHOWNOACTIVATE); }
                    "min" => { let _ = crate::fx::send(crate::fx::Cmd::Min(id, s)); }
                    "restore" => { let _ = crate::fx::send(crate::fx::Cmd::Restore(id, s)); }
                    _ => { let _ = crate::fx::send(crate::fx::Cmd::Warm(id)); pump(150); let _ = crate::fx::send(crate::fx::Cmd::Press(id, s)); pump(15); unsafe { let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)); } }
                }
                pump(1500);
                at.store(false, std::sync::atomic::Ordering::Relaxed);
                let (seen, n) = eye.join().unwrap_or_default();
                let t = crate::fx::probe::TIMES.lock().unwrap().clone();
                let gaps: Vec<f32> = t.windows(2).map(|w| (w[1] - w[0]).as_secs_f32() * 1000.0).collect();
                let slow: Vec<String> = t.windows(2).filter(|w| (w[1] - w[0]).as_millis() > 20).map(|w| format!("{}→{}", (w[0] - zero).as_millis(), (w[1] - zero).as_millis())).collect();
                say(format!("  慢帧: {slow:?}"));
                say(format!("{v} ×{}: {} 帧, 最长间隔 {:.1}ms, 采样 {n} 次, 红: {:?}, 仍透明={}", all.len(), t.len(), gaps.iter().fold(0.0f32, |a, b| a.max(*b)), seen, all.iter().filter(|x| crate::fx::is_faded(tasks::hw(**x))).count()));
            }
            // 动画自检，只作用于标题为 DeskGlazeProbe 的测试窗口：fx:min fx:min2（连点两次） fx:restore fx:drag fx:close
            "fx" => {
                let Ok(h) = (unsafe { FindWindowW(None, windows::core::w!("DeskGlazeProbe")) }) else { say("没有测试窗口".into()); continue };
                let id = h.0 as isize;
                let s = crate::fx::Spot { x: 1280.0, y: 1500.0, w: 80.0, side: 0, off: 0.0 };
                let v = if let Some(x) = v.strip_suffix('!') { crate::fx::probe::EVERY.store(4, std::sync::atomic::Ordering::Relaxed); x } else { crate::fx::probe::EVERY.store(0, std::sync::atomic::Ordering::Relaxed); v };
                *crate::fx::probe::NAME.lock().unwrap() = v.into();
                crate::fx::probe::TIMES.lock().unwrap().clear();
                let t0 = Instant::now();
                let test = windows::core::w!("DeskGlaze.Test");
                if v == "drag" { unsafe { let _ = SetPropW(h, test, Some(HANDLE(1 as _))); } }
                let _ = crate::fx::send(match v { "min" | "min2" => crate::fx::Cmd::Min(id, s), "restore" => crate::fx::Cmd::Restore(id, s), "open" => crate::fx::Cmd::Open(id, s), "drag" => crate::fx::Cmd::Drag(id), _ => crate::fx::Cmd::Close(id, s) });
                // 连点：前台窗口还没更新时 Dock 会再发一次最小化，动画不该因此丢掉
                if v == "min2" { pump(30); let _ = crate::fx::send(crate::fx::Cmd::Min(id, s)); }
                if v == "drag" {
                    // 左右快速拖动，再停下
                    pump(120);
                    let mut r = RECT::default();
                    unsafe { let _ = GetWindowRect(h, &mut r); }
                    for i in 0..60 {
                        let x = (i as f32 / 60.0 * std::f32::consts::TAU).sin() * 400.0;
                        unsafe { let _ = SetWindowPos(h, None, r.left + x as i32, r.top + (x / 8.0) as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); }
                        pump(16);
                    }
                    unsafe { let _ = RemovePropW(h, test); }
                }
                pump(1100);
                let t = crate::fx::probe::TIMES.lock().unwrap().clone();
                if let (Some(a), Some(b)) = (t.first(), t.last()) {
                    let gaps: Vec<f32> = t.windows(2).map(|w| (w[1] - w[0]).as_secs_f32() * 1000.0).collect();
                    say(format!("{v}: 首帧 {:.0}ms, {} 帧 {:.0}ms, 平均间隔 {:.1}ms, 最长 {:.1}ms", (*a - t0).as_secs_f32() * 1000.0, t.len(), (*b - *a).as_secs_f32() * 1000.0, gaps.iter().sum::<f32>() / gaps.len().max(1) as f32, gaps.iter().fold(0.0f32, |a, b| a.max(*b))));
                }
                unsafe { say(format!("{v} 后: 存在={} 最小化={} 仍透明={}", IsWindow(Some(h)).as_bool(), IsIconic(h).as_bool(), !GetPropW(h, windows::core::w!("DeskGlaze.Fade")).0.is_null())); }
            }
            // 只清除标题为 DeskGlazeProbe 的测试通知
            "clear" => {
                notify::send(notify::Cmd::Sync);
                pump(800);
                let n = |t: &str| notify::LIST.lock().unwrap().iter().filter(|n| n.title == t).map(|n| n.id).collect::<Vec<_>>();
                let (ids, all) = (n("DeskGlazeProbe"), notify::LIST.lock().unwrap().len());
                notify::send(notify::Cmd::RemoveMany(ids.clone()));
                pump(800);
                say(format!("清除测试通知: 找到 {}，清除后剩 {}；总数 {all} → {}", ids.len(), n("DeskGlazeProbe").len(), notify::LIST.lock().unwrap().len()));
            }
            // 只统计数量，不输出内容
            "count" => { pump(800); say(format!("通知权限={} 数量={}", notify::allowed(), notify::LIST.lock().unwrap().len())); }
            // 用编造的通知检查界面，不碰真实通知
            "notes" => {
                let t = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + 11_644_473_600) * 10_000_000;
                let n = |id, app: &str, aumid: &str, title: &str, body: &str, m: i64| notify::Note { id, app: app.into(), aumid: aumid.into(), title: title.into(), body: body.into(), time: t - m * 600_000_000 };
                with(|a| a.open_notes());
                pump(400);
                *notify::LIST.lock().unwrap() = vec![
                    n(1, "示例聊天", "Chrome", "小明", "晚上一起吃饭吗？我订了七点的位置，地址稍后发你", 0), n(2, "示例聊天", "Chrome", "小红", "好的", 3), n(3, "示例聊天", "Chrome", "项目群", "[图片]", 9),
                    n(4, "示例邮件", "Microsoft.Office.WINWORD.EXE.15", "本周周报", "各位好，附件是本周的工作进展，请在周五下班前补充各自负责的部分。如有问题随时联系，谢谢大家的配合与支持，辛苦了！", 42),
                    n(5, "旧程序", "", "下载完成", "", 130),
                ];
                // 通知自带的头像：DG_AVATAR 指向一张图片时，第一条裁圆、第四条保持方形
                if let Ok(f) = std::env::var("DG_AVATAR") { notify::fake_logo(1, &f, true); notify::fake_logo(4, &f, false); }
                with(|a| { a.wraps.borrow_mut().clear(); if v == "open" { a.run(popup::Act::NoteGroup("Chrome".into())); } a.draw_pop(); });
                pump(500);
            }
            "tray" => for i in tray::ICONS.lock().unwrap().iter() { say(format!("托盘 {} 隐藏={} 始终显示={} 有图={}", i.exe.rsplit('\\').next().unwrap_or(""), i.hidden, i.promoted, i.px.is_some())); },
            "wait" => { pump(v.parse().unwrap_or(1000)); }
            // 鼠标移到面板里的某处：popat:横,竖（逻辑像素）
            "popat" => {
                let (x, y) = v.split_once(',').map(|(x, y)| (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0))).unwrap_or((0.0, 0.0));
                let mut at = None;
                with(|a| if let Some(p) = &a.pop { at = Some((p.surf.hwnd.0 as isize, (x * a.scale) as i32, (y * a.scale) as i32)); });
                if let Some((h, x, y)) = at { emit(Ev::Move(h, x, y)); }
                pump(100);
            }
            // 开关图标插件：iconpack:标识 打开，iconpack: 全部关掉。报告 Dock 上各应用的图标、存下的固定项里有没有混进插件的图标
            "iconpack" => {
                let t = Instant::now();
                with(|a| { let old = a.cfg.clone(); a.cfg.plugins = v.split(',').filter(|s| !s.is_empty()).map(String::from).collect(); if a.plugins.list.is_empty() { a.plugins.load(&old, false); } a.apply(&old); });
                let took = t.elapsed();
                pump(1200);
                with(|a| {
                    a.save_pins();
                    let f = |s: &str| s.rsplit('\\').next().unwrap_or("").to_string();
                    let on: Vec<_> = dock::flat(&a.dock.items).filter(|i| i.k == dock::K::App && i.pinned).map(|i| format!("{}={} 可恢复={}", i.name, f(&i.icon), a.icon_own(i))).collect();
                    say(format!("图标插件「{v}」{took:?}：{on:?} 铃铛={} 存进配置的={:?} 错误={:?}", a.builtin("#bell").is_some(), a.cfg.pins.iter().map(|p| f(&p.icon)).collect::<Vec<_>>(), a.plugins.list.iter().map(|p| p.err.clone()).collect::<Vec<_>>()));
                    a.draw_bars();
                });
                pump(300);
            }
            "save" => save(v),
            // 鼠标停在设置窗口的某处：setpoint:x,y
            "setpoint" => with(|a| { let (x, y) = v.split_once(',').unwrap_or((v, "0")); if let Some(p) = &mut a.prefs { p.mouse = (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0)); } a.draw_prefs(); }),
            // 当前输入法和它的图标
            "ime" => with(|a| say(format!("输入法「{}」图标={} 名字={} {:?}", a.st.ime, a.st.ime_pic, a.st.ime_name, a.st.tip))),
            "open" => { with(|a| a.open_by_code(v.parse().unwrap_or(4))); pump(400); }
            // 切换左侧菜单，把过渡的每一帧存下来：tabfilm:从,到
            "tabfilm" => {
                let (from, to) = v.split_once(',').map(|(a, b)| (a.parse().unwrap_or(0usize), b.parse().unwrap_or(1usize))).unwrap_or((0, 1));
                with(|a| { if a.prefs.is_none() { a.open_prefs(); } a.in_prefs(|a| a.setting(popup::Act::Tab(from))); });
                pump(700);
                let shot = |k: usize| with(|a| if let Some(p) = &a.prefs { p.surf.save(&out.join(format!("tab{from}-{to}-{k:02}.bmp"))); });
                shot(0);
                let t = Instant::now();
                with(|a| a.in_prefs(|a| a.setting(popup::Act::Tab(to))));
                say(format!("切到第{to}页 {:.1} ms", t.elapsed().as_secs_f32() * 1000.0));
                shot(1);
                for k in 2..12 { std::thread::sleep(Duration::from_millis(12)); with(|a| if a.animating() { a.tick(); }); shot(k); }
                pump(500);
                shot(98);
                // 整个重画一遍，应该和过渡停下来时一模一样
                with(|a| a.draw_prefs());
                shot(99);
            }
            // 鼠标真的移到设置窗口的某处再移开：记下每一帧多慢，停稳后和整个重画的比，应该一模一样。hover:横,竖
            "hover" => {
                let (x, y) = v.split_once(',').map(|(x, y)| (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0))).unwrap_or((0.0f32, 0.0f32));
                let shot = |n: &str| with(|a| if let Some(p) = &a.prefs { p.surf.save(&out.join(format!("hover-{n}.bmp"))); });
                let same = |n: &str| { shot("1"); with(|a| a.draw_prefs()); shot("2"); let f = |k: &str| std::fs::read(out.join(format!("hover-{k}.bmp"))).unwrap_or_default(); let (a, b) = (f("1"), f("2")); say(format!("{n}：与整个重画{}", if a == b { "一致".to_string() } else { format!("差 {} 字节", a.iter().zip(&b).filter(|(a, b)| a != b).count()) })); };
                let run = |n: &str| {
                    let (mut ms, t) = (vec![], Instant::now());
                    while t.elapsed().as_millis() < 900 { let t = Instant::now(); let mut go = false; with(|a| { go = a.prefs_moving(); if go { a.tick(); } }); if !go { break; } ms.push(t.elapsed().as_secs_f32() * 1000.0); std::thread::sleep(Duration::from_millis(6)); }
                    say(format!("{n}：{} 帧，平均 {:.1} ms，最慢 {:.1} ms", ms.len(), ms.iter().sum::<f32>() / ms.len().max(1) as f32, ms.iter().copied().fold(0.0, f32::max)));
                };
                let to = |x: f32, y: f32| { let mut e = None; with(|a| e = a.prefs.as_ref().map(|p| (p.surf.hwnd.0 as isize, a.scale))); if let Some((h, s)) = e { emit(Ev::Move(h, (x * s) as i32, (y * s) as i32)); } };
                to(x, y); run("移上去"); same("移上去");
                to(x + 220.0, y); run("移到旁边"); same("移到旁边");
                to(300.0, 60.0); run("移开"); same("移开");
            }
            "tab" => { with(|a| if a.prefs.is_none() { a.open_prefs(); }); with(|a| a.in_prefs(|a| a.setting(popup::Act::Tab(v.parse().unwrap_or(0))))); pump(200); }
            "find" => { with(|a| a.in_prefs(|a| { a.setting(popup::Act::PlugFocus(settings::FIND.into())); a.edit(|s| *s = v.into()); })); pump(200); with(|a| say(format!("搜索 {v} → {:?}", a.prefs.as_ref().map(|p| p.found.iter().map(|f| f.name.clone()).collect::<Vec<_>>())))); }
            // 拖设置窗口：pull:边,横,竖（边 0 是标题栏）。鼠标不动，改起点来模拟
            "pull" => {
                let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                let mut q = None;
                with(|a| if let Some(w) = &a.prefs { if let Some(r) = w.find(&|a| match a { popup::Act::WinMove => n[0] == 0, popup::Act::WinSize(e) => *e as i32 == n[0], _ => false }) { q = Some((w.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h.min(6.0) / 2.0) * a.scale) as i32)); } });
                let state = || { let mut s = String::new(); with(|a| if let Some(p) = &a.prefs { s = format!("位置 {},{} 大小 {}x{} 存 {:?} 最大化 {}", p.surf.x, p.surf.y, p.surf.w, p.surf.h, a.cfg.win, p.zoom); }); s };
                let Some((h, x, y)) = q else { return say("没有这条边".into()) };
                let was = state();
                emit(Ev::Down(h, 0, x, y));
                with(|a| if let Some(p) = &mut a.prefs { p.grab.0 -= n[1]; p.grab.1 -= n[2]; });
                emit(Ev::Move(h, x, y)); emit(Ev::Up(h, 0, x, y)); pump(100);
                say(format!("拖 {v}: {was} → {}", state()));
            }
            // 按键送到设置窗口：keys:^F abc 等。↓↑⏎⎋⌫ 是方向键、回车、Esc、退格，^ 是 Ctrl+F
            "keys" => {
                let mut h = 0;
                with(|a| h = a.prefs.as_ref().map_or(0, |p| p.surf.hwnd.0 as isize));
                for c in v.chars() {
                    match c { '↓' => emit(Ev::Key(h, 40)), '↑' => emit(Ev::Key(h, 38)), '⏎' => emit(Ev::Key(h, 13)), '⎋' => emit(Ev::Key(h, 27)), '⌫' => emit(Ev::Key(h, 8)), '^' => emit(Ev::Char(h, 6)), c => emit(Ev::Char(h, c as u32 as u16)) }
                }
                pump(150);
                with(|a| if let Some(p) = &a.prefs { say(format!("按 {v}: 词 {:?} 焦点 {:?} 结果 {} 选中 {} 在看结果 {} 页 {}/{} 滚动 {:.0}", p.find, p.focus, p.found.len(), p.sel, p.finding, p.tab, p.sec, p.scroll)); });
            }
            "jump" => { with(|a| a.in_prefs(|a| a.setting(popup::Act::Jump(v.parse().unwrap_or(0))))); pump(300); }
            "size" => { let (w, h) = v.split_once('x').unwrap_or(("960", "720")); with(|a| { a.cfg.win = (w.parse().unwrap_or(960.0), h.parse().unwrap_or(720.0)); a.draw_prefs(); }); pump(100); }
            "scroll" => { with(|a| if a.prefs.is_some() { a.in_prefs(|a| a.pop_wheel(-v.parse::<i32>().unwrap_or(0))) } else { a.pop_wheel(-v.parse::<i32>().unwrap_or(0)) }); }
            "preset" => { with(|a| a.setting(popup::Act::Preset(v.parse().unwrap_or(0)))); pump(300); }
            "flip" => { with(|a| a.flip(v)); pump(300); }
            // 鼠标停在第 n 个运行中的应用上，检查预览
            // 打开控制中心；center:插件标识 再点一下它，center:插件标识/40 把滑块拖到 40%
            "center" => {
                with(|a| if !matches!(a.pop, Some(popup::Popup { kind: popup::Kind::Control, .. })) { a.command(":control", ""); });
                pump(500);
                let (id, to) = v.split_once('/').map_or((v, None), |(a, b)| (a, b.parse::<f32>().ok()));
                let mut q = None;
                with(|a| if let Some(p) = &a.pop { q = p.find(&|x| matches!(x, popup::Act::PlugCtl(k) | popup::Act::CtlSlide(k) if k == id)).map(|r| (p.surf.hwnd.0 as isize, r, a.scale)); });
                if let Some((h, r, s)) = q.filter(|_| !id.is_empty()) {
                    let (x, y) = (((r.x + 13.0 + (r.w - 26.0) * to.unwrap_or(50.0) / 100.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32);
                    emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y));
                    pump(500);
                }
                with(|a| say(format!("控制中心 {v}：找到={} 内容={:?}", q.is_some(), a.plugins.list.iter().find(|p| p.id == id).and_then(|p| p.ctl.as_ref()).map(|c| (c.text.clone(), c.value.clone(), c.on)))));
            }
            // 点顶栏上的插件
            "barplug" => {
                let mut q = None;
                with(|a| if let Some(i) = a.plugins.list.iter().position(|p| p.id == v) { let r = a.bar.rect(&bar::Hit::Plug(i)); if r.w > 0.0 { q = Some((a.bar.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * a.scale) as i32, ((r.y + r.h / 2.0) * a.scale) as i32)); } });
                if let Some((h, x, y)) = q { emit(Ev::Move(h, x, y)); emit(Ev::Down(h, 0, x, y)); emit(Ev::Up(h, 0, x, y)); pump(600); }
                with(|a| say(format!("点顶栏插件 {v}：在={} 现在显示「{}」", q.is_some(), a.plugins.list.iter().find(|p| p.id == v).map_or("", |p| &p.bar.text))));
            }
            "hover" => {
                let mut p = None;
                with(|a| if let Some(i) = a.dock.items.iter().position(|i| !i.wins.is_empty()) { p = Some((a.dock.center(i), a.dock.surf.h as f32 / a.scale - 24.0, a.scale, a.dock.surf.hwnd.0 as isize)); });
                let Some((x, y, s, h)) = p else { say("没有运行中的应用".into()); continue };
                for d in 0..6 { emit(Ev::Move(h, ((x + d as f32) * s) as i32, (y * s) as i32)); pump(30); }
                pump(900);
                with(|a| say(format!("悬停后弹出: {:?}", a.pop.as_ref().map(|p| p.kind.id()))));
                save("hover");
            }
            // 真机验证窗口缩略图：预览标题以 v 开头的窗口，短暂显示并截取面板所在的那一小块屏幕
            "thumb" => {
                let mut ok = false;
                with(|a| if let Some(k) = a.wins.iter().find(|w| w.title.starts_with(v)).map(|w| w.key.clone()) {
                    if let Some(i) = a.dock.items.iter().position(|i| i.key == k) {
                        let at = a.above(i);
                        SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                        a.open(popup::Kind::Preview(k), at);
                        ok = true;
                    }
                });
                if !ok { say(format!("没找到窗口 {v}")); continue; }
                pump(900);
                with(|a| if let Some(p) = &a.pop { p.surf.save_screen(&out.join("thumb.bmp")); });
                with(|a| a.close_pop());
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            // 真实鼠标悬停：等主人停手 5 秒后借用光标约 2 秒，随后放回原位
            "real" => {
                use windows::Win32::UI::Input::KeyboardAndMouse::*;
                use windows::Win32::System::SystemInformation::GetTickCount;
                let idle = || { let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 }; unsafe { let _ = GetLastInputInfo(&mut l); GetTickCount().wrapping_sub(l.dwTime) } };
                let t = Instant::now();
                while idle() < 5000 && t.elapsed().as_secs() < 40 { pump(200); }
                if idle() < 5000 { say("主人正在使用电脑，放弃".into()); continue; }
                SHOW.store(true, std::sync::atomic::Ordering::Relaxed);
                let mut p = None;
                with(|a| {
                    a.dock.surf.show(true);
                    if let Some(i) = a.dock.items.iter().position(|i| !i.wins.is_empty()) { p = Some((a.dock.surf.x + (a.dock.center(i) * a.scale) as i32, a.dock.surf.y + a.dock.surf.h - (22.0 * a.scale) as i32)); }
                });
                let Some((x, y)) = p else { continue };
                let mut old = POINT::default();
                unsafe { let _ = GetCursorPos(&mut old); }
                for d in 0..8 { unsafe { let _ = SetCursorPos(x, y - 60 + d * 8); } pump(25); }
                pump(1300);
                with(|a| say(format!("真实悬停后弹出: {:?} mouse={:?}", a.pop.as_ref().map(|p| p.kind.id()), a.dock.mouse)));
                unsafe { let _ = SetCursorPos(old.x, old.y); }
                pump(700);
                with(|a| { say(format!("移开后: {:?}", a.pop.as_ref().map(|p| p.kind.id()))); a.close_pop(); a.dock.surf.show(false); });
                SHOW.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            // 应用面板交互自检：分组标题栏、加号/更多菜单、长名悬停气泡、组内/跨组/分组拖拽、重命名全选、方向键、分栏与浅色模式
            "appsux" => {
                use launcher::Item;
                // 先打开一次等真实应用列表扫描结束，再追加一条超长名样例，避免中途被异步扫描覆盖
                with(|a| {
                    a.cfg.theme = 2; // 深色
                    a.cfg.apps_view = 0;
                    a.cfg.apps_tab = 4;
                    a.apply(&a.cfg.clone());
                    a.open_by_code(3);
                });
                pump(2200);
                let mut picked: Vec<String> = {
                    let mut list = app::APPS.lock().unwrap();
                    let long_demo = Item::new("Cheat Engine (64-bit) — Full Name Tooltip Verification", "demo.ce64!App", "", "");
                    if !list.iter().any(|i| i.target == long_demo.target) { list.push(long_demo.clone()); }
                    let mut v: Vec<String> = list.iter().filter(|i| i.tier == 0 && i.target != long_demo.target).take(17).map(|i| i.target.clone()).collect();
                    if v.len() >= 2 { v.insert(2, long_demo.target); } else { v.push(long_demo.target); }
                    v
                };
                while picked.len() < 18 {
                    let idx = picked.len();
                    let extra = Item::new(&format!("Demo App {idx}"), &format!("demo.app{idx}!App"), "", "");
                    picked.push(extra.target.clone());
                    app::APPS.lock().unwrap().push(extra);
                }
                with(|a| {
                    a.cfg.groups = vec![
                        config::Group { name: "AI 与 Agent".into(), items: picked[0..8].to_vec(), fold: false },
                        config::Group { name: "娱乐".into(), items: picked[8..14].to_vec(), fold: false },
                        config::Group { name: "工具".into(), items: vec![picked[14].clone()], fold: true },
                        config::Group { name: "影音与系统".into(), items: picked[15..18].to_vec(), fold: false },
                    ];
                    a.draw_pop();
                });
                pump(400);
                // 1) 分组正常视图（展开 + 折叠 + 真实图标）
                save("appsux-groups");

                // 2) 悬停长名称条目，等气泡弹出
                let mut pt = None;
                with(|a| if let Some(p) = &a.pop {
                    if let Some(c) = a.apps_geo.borrow().cells.get(2) {
                        let s = a.scale;
                        pt = Some((p.surf.hwnd.0 as isize, ((c.rect.x + c.rect.w / 2.0) * s) as i32, ((c.rect.y + c.rect.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x, y)) = pt {
                    emit(Ev::Move(h, x, y));
                    pump(320);
                    save("appsux-tip-name");
                }

                // 3) 悬停 ＋ 按钮气泡，再点开 ＋ 添加菜单
                let mut add_pt = None;
                with(|a| if let Some(p) = &a.pop {
                    if let Some(r) = p.find(&|act| matches!(act, popup::Act::Group(launcher::Do::AddMenu(n)) if n == "娱乐")) {
                        let s = a.scale;
                        add_pt = Some((p.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x, y)) = add_pt {
                    emit(Ev::Move(h, x, y));
                    pump(80);
                    save("appsux-tip-add");
                    emit(Ev::Down(h, 0, x, y));
                    emit(Ev::Up(h, 0, x, y));
                    pump(80);
                    save("appsux-addmenu");
                    with(|a| { a.sub = None; a.draw_pop(); });
                }

                // 4) 点开 ··· 管理菜单 + 悬停「排序 ›」验证级联二级菜单在侧边展开且不覆盖父菜单
                let mut more_pt = None;
                with(|a| if let Some(p) = &a.pop {
                    if let Some(r) = p.find(&|act| matches!(act, popup::Act::Group(launcher::Do::ManageMenu(n)) if n == "娱乐")) {
                        let s = a.scale;
                        more_pt = Some((p.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x, y)) = more_pt {
                    emit(Ev::Move(h, x, y));
                    emit(Ev::Down(h, 0, x, y));
                    emit(Ev::Up(h, 0, x, y));
                    pump(80);
                    save("appsux-moremenu");
                    // 悬停到「排序 ›」项，等待 110ms 级联展开二级菜单
                    let mut sort_row = None;
                    with(|a| if let Some(sub) = &a.sub {
                        if let Some(r) = sub.find(&|act| matches!(act, popup::Act::Group(launcher::Do::SortMenu(_)))) {
                            let s = a.scale;
                            sort_row = Some((sub.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32));
                        }
                    });
                    if let Some((sh, sx, sy)) = sort_row {
                        emit(Ev::Move(sh, sx, sy));
                        pump(180);
                        with(|a| if let Some(sub) = &a.sub {
                            let c = sub.child.as_deref().map(|c| (c.surf.x, c.surf.x + c.surf.w, c.surf.y));
                            say(format!("级联二级菜单: 父菜单 x={}..{} y={} 子菜单={c:?}", sub.surf.x, sub.surf.x + sub.surf.w, sub.surf.y));
                        });
                        save("appsux-cascade");
                        // 在二级菜单里点「按名称（Z → A）」，验证排序生效且父/子菜单一并收起、主面板保留
                        let mut pick_pt = None;
                        with(|a| if let Some(c) = a.sub.as_ref().and_then(|s| s.child.as_deref()) {
                            if let Some(r) = c.find(&|act| matches!(act, popup::Act::Group(launcher::Do::Sort(_, launcher::Sort::NameDesc)))) {
                                let s = a.scale;
                                pick_pt = Some((c.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32));
                            }
                        });
                        if let Some((ch, cx, cy)) = pick_pt {
                            emit(Ev::Move(ch, cx, cy));
                            emit(Ev::Down(ch, 0, cx, cy));
                            emit(Ev::Up(ch, 0, cx, cy));
                            pump(80);
                            with(|a| say(format!("点击级联项后: 菜单已关={} 面板仍在={}", a.sub.is_none(), a.pop.is_some())));
                        }
                    }
                    with(|a| { a.sub = None; a.draw_pop(); });
                }

                // 5) 组内拖拽：把 AI 与 Agent 第 1 项拖到第 4 项右侧
                let mut drag_pts = None;
                with(|a| if let Some(p) = &a.pop {
                    let g = a.apps_geo.borrow();
                    if let (Some(c0), Some(c3)) = (g.cells.get(0), g.cells.get(3)) {
                        let s = a.scale;
                        drag_pts = Some((p.surf.hwnd.0 as isize, ((c0.rect.x + c0.rect.w / 2.0) * s) as i32, ((c0.rect.y + c0.rect.h / 2.0) * s) as i32, ((c3.rect.x + c3.rect.w * 0.8) * s) as i32, ((c3.rect.y + c3.rect.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x0, y0, x1, y1)) = drag_pts {
                    emit(Ev::Down(h, 0, x0, y0));
                    emit(Ev::Move(h, x1, y1));
                    pump(60);
                    save("appsux-drag-item");
                    emit(Ev::Up(h, 0, x1, y1));
                    pump(60);
                    with(|a| say(format!("组内拖拽后第0项变第3项: {:?}", a.cfg.groups[0].items.len())));
                }

                // 6) 跨组拖拽到已折叠的「工具」标题栏上
                let mut cross_pts = None;
                with(|a| if let Some(p) = &a.pop {
                    let g = a.apps_geo.borrow();
                    let src = g.cells.iter().find(|c| c.group == "AI 与 Agent");
                    let dst = g.groups.iter().find(|s| s.name == "工具");
                    if let (Some(c), Some(t)) = (src, dst) {
                        let s = a.scale;
                        cross_pts = Some((p.surf.hwnd.0 as isize, ((c.rect.x + c.rect.w / 2.0) * s) as i32, ((c.rect.y + c.rect.h / 2.0) * s) as i32, ((t.header.x + 80.0) * s) as i32, ((t.header.y + t.header.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x0, y0, x1, y1)) = cross_pts {
                    emit(Ev::Down(h, 0, x0, y0));
                    emit(Ev::Move(h, x1, y1));
                    pump(60);
                    save("appsux-drag-cross");
                    emit(Ev::Up(h, 0, x1, y1));
                    pump(60);
                    with(|a| say(format!("跨组拖拽后工具组数量: {} (AI与Agent剩 {})", a.cfg.groups[2].items.len(), a.cfg.groups[0].items.len())));
                }

                // 7) 分组标题拖拽：把「工具」拖到最顶部
                let mut gdrag_pts = None;
                with(|a| if let Some(p) = &a.pop {
                    let g = a.apps_geo.borrow();
                    let src = g.groups.iter().find(|s| s.name == "工具");
                    let top_g = g.groups.first();
                    if let (Some(s0), Some(t0)) = (src, top_g) {
                        let sc = a.scale;
                        gdrag_pts = Some((p.surf.hwnd.0 as isize, ((s0.header.x + 60.0) * sc) as i32, ((s0.header.y + s0.header.h / 2.0) * sc) as i32, ((t0.header.x + 60.0) * sc) as i32, ((t0.header.y + 8.0) * sc) as i32));
                    }
                });
                if let Some((h, x0, y0, x1, y1)) = gdrag_pts {
                    emit(Ev::Down(h, 0, x0, y0));
                    emit(Ev::Move(h, x1, y1));
                    pump(60);
                    save("appsux-drag-group");
                    emit(Ev::Up(h, 0, x1, y1));
                    pump(60);
                    with(|a| say(format!("分组重排后顺序: {:?}", a.cfg.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>())));
                }

                // 7b) Esc 取消拖拽后再在分组标题上松手，验证不会误折叠该分组
                let mut esc_pt = None;
                let mut fold_before = false;
                with(|a| if let Some(p) = &a.pop {
                    if let Some(s0) = a.apps_geo.borrow().groups.first() {
                        let sc = a.scale;
                        fold_before = a.cfg.groups.first().is_some_and(|g| g.fold);
                        esc_pt = Some((p.surf.hwnd.0 as isize, ((s0.header.x + 60.0) * sc) as i32, ((s0.header.y + s0.header.h / 2.0) * sc) as i32));
                    }
                });
                if let Some((h, x, y)) = esc_pt {
                    emit(Ev::Down(h, 0, x, y));
                    emit(Ev::Move(h, x, y + 36));
                    emit(Ev::Key(h, VK_ESCAPE.0));
                    emit(Ev::Up(h, 0, x, y));
                    pump(40);
                    with(|a| {
                        let fold_after = a.cfg.groups.first().is_some_and(|g| g.fold);
                        say(format!("Esc 取消拖拽后松手未误折叠: {}", fold_before == fold_after));
                    });
                }

                // 8) 滚动到下方分组并原地重命名（验证不跳回顶部、搜索栏保持待机、打字/退格均不回弹）
                with(|a| {
                    if let Some(p) = &mut a.pop { p.scroll = p.max; }
                    a.draw_pop();
                });
                pump(60);
                let mut scroll_before = 0.0f32;
                let mut scroll_after_open = 0.0f32;
                let mut scroll_after_type = 0.0f32;
                with(|a| {
                    scroll_before = a.pop.as_ref().map(|p| p.scroll).unwrap_or(0.0);
                    a.run(popup::Act::Group(launcher::Do::Rename("影音与系统".into())));
                    scroll_after_open = a.pop.as_ref().map(|p| p.scroll).unwrap_or(0.0);
                });
                pump(60);
                save("appsux-rename");
                // 验证打字和退格也不重置滚动位置
                with(|a| {
                    a.pop_char('新' as u16);
                    a.pop_key(VK_BACK.0);
                    scroll_after_type = a.pop.as_ref().map(|p| p.scroll).unwrap_or(0.0);
                    a.run(popup::Act::Group(launcher::Do::NameCancel));
                });
                say(format!("原地重命名滚动保持: 打开前={scroll_before:.1} 打开后={scroll_after_open:.1} 输入退格后={scroll_after_type:.1}"));

                // 8b) 原地新建分组输入框
                with(|a| a.run(popup::Act::Group(launcher::Do::New(String::new()))));
                pump(60);
                save("appsux-new-inline");
                with(|a| {
                    a.run(popup::Act::Group(launcher::Do::NameCancel));
                    if let Some(p) = &mut a.pop { p.scroll = 0.0; }
                    a.draw_pop();
                });

                // 9) 方向键选中高亮
                let mut ph = 0isize;
                with(|a| if let Some(p) = &a.pop { ph = p.surf.hwnd.0 as isize; });
                emit(Ev::Key(ph, 0x28)); // VK_DOWN
                emit(Ev::Key(ph, 0x27)); // VK_RIGHT
                pump(60);
                save("appsux-kb");

                // 9b) 「全部」页排序栏 + 排序下拉菜单
                with(|a| {
                    a.run(popup::Act::AppsTab(1));
                    a.run(popup::Act::AppsSort(2)); // 使用频率
                });
                pump(80);
                let mut sort_pt = None;
                with(|a| if let Some(p) = &a.pop {
                    if let Some(r) = p.find(&|act| matches!(act, popup::Act::AppsSortMenu)) {
                        let s = a.scale;
                        sort_pt = Some((p.surf.hwnd.0 as isize, ((r.x + r.w / 2.0) * s) as i32, ((r.y + r.h / 2.0) * s) as i32));
                    }
                });
                if let Some((h, x, y)) = sort_pt {
                    emit(Ev::Move(h, x, y));
                    emit(Ev::Down(h, 0, x, y));
                    emit(Ev::Up(h, 0, x, y));
                    pump(80);
                    save("appsux-all-sort");
                    with(|a| { a.sub = None; a.draw_pop(); });
                }

                // 10) 分栏模式 + 浅色主题（选中 AI 与 Agent）+ 侧栏原地重命名 + 全部排序栏
                with(|a| {
                    a.cfg.theme = 1; // 浅色
                    a.cfg.apps_view = 4;
                    a.cfg.apps_tab = 4;
                    a.apply(&a.cfg.clone());
                    let idx = a.cfg.groups.iter().position(|g| g.name == "AI 与 Agent").unwrap_or(0);
                    if let Some(p) = &mut a.pop { p.tab = 2 + idx; p.sel = 0; }
                    a.draw_pop();
                });
                pump(100);
                save("appsux-split-light");
                // 验证分栏模式移动未选中分组后，当前选中分组仍保持为「AI 与 Agent」
                with(|a| {
                    a.run(popup::Act::Group(launcher::Do::Shift("影音与系统".into(), -1)));
                    let cur = a.pop.as_ref().and_then(|p| p.tab.checked_sub(2)).and_then(|i| a.cfg.groups.get(i)).map(|g| g.name.clone());
                    say(format!("分栏移动未选中分组后当前分组仍为 AI 与 Agent: {}", cur.as_deref() == Some("AI 与 Agent")));
                    a.run(popup::Act::Group(launcher::Do::Shift("影音与系统".into(), 1)));
                });
                with(|a| a.run(popup::Act::Group(launcher::Do::Rename("影音与系统".into()))));
                pump(60);
                save("appsux-split-rename");
                with(|a| {
                    a.run(popup::Act::Group(launcher::Do::NameCancel));
                    if let Some(p) = &mut a.pop { p.tab = 1; p.sel = 0; } // 切到分栏的「全部」
                    a.draw_pop();
                });
                pump(80);
                save("appsux-split-all");
                let mem_open = private() as f64 / 1048576.0;
                with(|a| a.close_pop());
                pump(300);
                let mem_closed = private() as f64 / 1048576.0;
                say(format!("应用面板私有内存: 展开含全部/分组/排序={mem_open:.1} MB 关闭后={mem_closed:.1} MB"));
            }
            "idle" => {
                let ms: u64 = v.parse().unwrap_or(15000);
                let c = cpu();
                pump(ms);
                let c = cpu() - c;
                say(format!("空闲 {ms} ms 用 CPU {c:?}（单核 {:.2}%），私有内存 {:.1} MB", c.as_secs_f64() * 100_000.0 / ms as f64, private() as f64 / 1048576.0));
            }
            _ => say(format!("未知场景 {s}")),
        }
    }
}

fn private() -> usize {
    use windows::Win32::System::ProcessStatus::*;
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe { let _ = GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m as *mut _ as _, size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32); }
    m.PrivateUsage
}

fn storewait(secs: u64) {
    let t = std::time::Instant::now();
    loop {
        pump(50);
        let s = store::SHOP.lock().unwrap();
        if !s.loading && s.busy.is_none() || t.elapsed().as_secs() >= secs {
            config::log(&format!("清单 {:?} 错误 {:?} 忙 {}", s.list.iter().map(|e| (e.id.as_str(), e.have)).collect::<Vec<_>>(), s.err, s.loading || s.busy.is_some()));
            break;
        }
    }
    pump(100);
}

/// 自检「真实步骤」时指定的窗口
pub fn real() -> Option<isize> { std::env::var("DG_REAL").ok()?.parse().ok() }

/// 用桌面复制逐帧看屏幕上一点的颜色（只读这一个像素），记下变化：(颜色, 毫秒)。
/// 拿到的是系统合成好的每一帧，不像 GetPixel 那样会拖慢合成器
unsafe fn watch_red(ps: &[(i32, i32)], run: &std::sync::atomic::AtomicBool) -> windows::core::Result<(Vec<(String, u128)>, usize)> {
    use windows::core::Interface;
    use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*, Dxgi::*};
    let p = ps[0];
    let f: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut hit = None;
    let mut i = 0;
    while let Ok(a) = f.EnumAdapters1(i) {
        i += 1;
        let mut k = 0;
        while let Ok(o) = a.EnumOutputs(k) {
            k += 1;
            let r = o.GetDesc()?.DesktopCoordinates;
            if p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom { hit = Some((a.clone(), o, r)); }
        }
    }
    let (a, o, r) = hit.ok_or_else(windows::core::Error::empty)?;
    let (mut dev, mut ctx) = (None, None);
    D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), Default::default(), None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
    let dup = o.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev)?;
    let d = D3D11_TEXTURE2D_DESC { Width: ps.len() as u32, Height: 1, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
    let mut st = None;
    dev.CreateTexture2D(&d, None, Some(&mut st))?;
    let st = st.unwrap();
    let (t, mut v, mut n) = (Instant::now(), Vec::<(String, u128)>::new(), 0);
    while run.load(std::sync::atomic::Ordering::Relaxed) {
        let (mut fi, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        match dup.AcquireNextFrame(50, &mut fi, &mut res) { Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue, x => x? }
        // 只有鼠标动了的不算一帧
        if fi.LastPresentTime != 0 {
            let src: ID3D11Texture2D = res.unwrap().cast()?;
            for (i, p) in ps.iter().enumerate() {
                let (x, y) = ((p.0 - r.left) as u32, (p.1 - r.top) as u32);
                ctx.CopySubresourceRegion(&st, 0, i as u32, 0, 0, &src, 0, Some(&D3D11_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 }));
            }
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let px = std::slice::from_raw_parts(m.pData as *const [u8; 4], ps.len()).to_vec();
            ctx.Unmap(&st, 0);
            n += 1;
            // 不是红色的只记「别的」，不留下主人桌面的内容
            let c: String = px.iter().map(|b| if b[2] > 180 && b[1] < 70 && b[0] < 70 { "红" } else if b[0] > 180 && b[1] < 70 && b[2] < 70 { "蓝" } else if b[..3].iter().all(|x| *x > 235) { "白" } else if b[..3].iter().all(|x| *x < 20) { "黑" } else if ps.len() == 1 { "别的" } else { "?" }).collect();
            if v.last().is_none_or(|l| l.0 != c) { v.push((c, t.elapsed().as_millis())); }
        }
        dup.ReleaseFrame()?;
    }
    Ok((v, n))
}
