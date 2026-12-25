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

/// 记录悬停相关事件的先后
pub fn trace(e: &Ev) {
    if let Ev::Timer(t @ (app::T_PLUG | app::T_PANEL)) = e { TICKS[(*t == app::T_PANEL) as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    if !SHOW.load(std::sync::atomic::Ordering::Relaxed) { return; }
    if matches!(e, Ev::Move(..) | Ev::Leave(_) | Ev::Timer(app::T_HOVER | app::T_LEAVE) | Ev::FullScreen) { config::log(&format!("{:?} {e:?}", START.elapsed())); }
}
static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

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
        if let Some(p) = &a.prefs { p.surf.save(&out.join(format!("{n}-set.bmp"))); }
        if let Some(p) = &a.pop { p.surf.save(&out.join(format!("{n}-pop.bmp"))); }
        // 横幅和右键菜单不会同时出现，存在同一层
        if let Some(p) = a.sub.as_ref().or(a.toast.as_ref()) { p.surf.save(&out.join(format!("{n}-sub.bmp"))); }
    });
    for s in std::env::args().skip(2) {
        let (k, v) = s.split_once(':').unwrap_or((&s, ""));
        match k {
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
            "usermenu" => { with(|a| { let r = a.bar.rect(&bar::Hit::User); a.bar_click(0, ((r.x + 4.0) * a.scale) as i32, 10); }); pump(300); }
            // 点固定的文件夹
            "stack" => { with(|a| if let Some(i) = a.dock.items.iter().position(|i| i.pinned && std::path::Path::new(&i.target).is_dir()) { a.dock_click(i); } else { say(format!("没有文件夹 {:?}", a.dock.items.iter().map(|i| i.target.clone()).collect::<Vec<_>>())); }); pump(500); }
            "plugmenu" => { with(|a| if let Some(k) = a.plugins.list.iter().position(|p| p.id == v) { let m = a.plugin_menu(k); let w = (a.screen.right - a.screen.left) as f32 / a.scale; a.toggle(popup::Kind::Menu(m), popup::At::Below(w / 2.0 - 60.0)); }); pump(500); }
            // 商店：选分类、输入搜索词
            "storetab" => { with(|a| a.in_prefs(|a| a.run(popup::Act::StoreTab(v.parse().unwrap_or(0))))); pump(200); }
            "storefind" => { with(|a| a.in_prefs(|a| { a.run(popup::Act::PlugFocus("find".into())); for c in v.encode_utf16() { a.pop_char(c); } })); pump(200); }
            // 插件面板：打开、执行动作、输入文字后回车
            "ui" => { with(|a| { let w = (a.screen.right - a.screen.left) as f32 / a.scale; a.open_panel(v, popup::At::Mid(w / 2.0)); }); uiwait(); }
            "uiact" => { with(|a| a.run(popup::Act::Ui(v.into()))); uiwait(); }
            "uitype" => { with(|a| for c in v.encode_utf16() { a.pop_char(c); }); pump(60); }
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
            "tuck" => { with(|a| { a.bar.tucked = v == "1"; a.draw_bar(); a.plug_tick(); }); pump(50); }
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
            "storesrc" => { with(|a| a.in_prefs(|a| a.run(popup::Act::PlugSet("source".into(), v.into())))); pump(100); }
            "storeget" => { let t = std::time::Instant::now(); with(|a| a.in_prefs(|a| a.run(popup::Act::StoreGet(v.into())))); storewait(60); say(format!("安装 {v} 用时 {} ms", t.elapsed().as_millis())); }
            "storeon" => { with(|a| a.in_prefs(|a| a.run(popup::Act::Plug(v.into())))); pump(2500); with(|a| say(format!("{v}: {:?}", a.plugins.list.iter().find(|p| p.id == v).map(|p| (p.on, p.bar.text.clone(), p.err.clone()))))); }
            // 模拟主人改过文件
            "storeedit" => { let f = plugin::user_dir().join(v).join("plugin.ini"); let s = std::fs::read_to_string(&f).unwrap_or_default(); let _ = std::fs::write(&f, s + "\n# x\n"); store::scan(); pump(100); storewait(1); }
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
            // 完全透明、不接收鼠标的窗口放到不同位置，检查 Dock 是否判定被挡
            "cover" => unsafe {
                let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let mut s = String::new();
                with(|a| {
                    a.cfg.autohide = true;
                    let (q, d) = (a.screen, a.dock_area());
                    a.wins = vec![tasks::Win { hwnd: h.0 as isize, key: "t".into(), exe: String::new(), aumid: String::new(), title: "t".into(), mon: a.mon }];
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
            "clips" => { with(|a| { a.isle.clips = vec!["https://example.com/a/very/long/path?query=1".into(), "第一行\n    第二行，带缩进".into(), "短".into(), "四".into(), "五".into()]; if v == "2" { a.isle.shelf = (1..6).map(|i| format!("C:\\文件夹\\文件 {i}.txt")).collect(); } a.island_update(); }); pump(500); }
            "islesize" => with(|a| if let Some(i) = &a.island { say(format!("岛窗口 {:.0} x {:.0}", i.surf.w as f32 / a.scale, i.surf.h as f32 / a.scale)); }),
            "mon" => {
                let s = monitor::SNAP.lock().unwrap().clone().unwrap_or_default();
                say(format!("监视: cpu {:?} 核心 {} 内存 {:.0}% 显卡 {:?} 显存 {} 网 {:?} 读写 {:.0}/{:.0} 磁盘 {} 进程 {}/{} 电池 {:?}", s.cpu.back(), s.cores.len(), s.mem.back().unwrap_or(&0.0), s.gpu.back(), monitor::size(s.vram), s.down.back(), s.read, s.write, s.disks.iter().map(|d| d.0).collect::<String>(), s.count, s.procs.len(), sys::battery_info().map(|b| (b.pct, b.note(), b.watt))));
                with(|a| if let Some(p) = &a.pop { say(format!("面板 {:?} 高 {:.0}", p.kind.id(), p.surf.h as f32 / a.scale)); });
            }
            "pinfake" => { with(|a| { a.cfg.pins = ["notepad", "calc", "mspaint", "cmd"].map(|n| config::Pin { name: n.into(), target: format!("C:\\Windows\\System32\\{n}.exe"), ..Default::default() }).to_vec(); a.sync_dock(); a.draw_bar(); }); pump(200); }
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
                if k == "live" { pump(4000); } else { wifi::fake(k); }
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
            "ipage" => { with(|a| a.isle_page(v.parse().unwrap_or(0))); pump(600); }
            "vol" => { with(|a| a.island_flash(island::Flash::Volume(0.62, false))); pump(500); }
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
            // 动画自检，只作用于标题为 DeskGlazeProbe 的测试窗口：fx:min fx:restore fx:drag fx:close
            "fx" => {
                let Ok(h) = (unsafe { FindWindowW(None, windows::core::w!("DeskGlazeProbe")) }) else { say("没有测试窗口".into()); continue };
                let id = h.0 as isize;
                let s = crate::fx::Spot { x: 1280.0, y: 1500.0, w: 80.0 };
                let v = if let Some(x) = v.strip_suffix('!') { crate::fx::probe::EVERY.store(4, std::sync::atomic::Ordering::Relaxed); x } else { crate::fx::probe::EVERY.store(0, std::sync::atomic::Ordering::Relaxed); v };
                *crate::fx::probe::NAME.lock().unwrap() = v.into();
                crate::fx::probe::TIMES.lock().unwrap().clear();
                let t0 = Instant::now();
                let test = windows::core::w!("DeskGlaze.Test");
                if v == "drag" { unsafe { let _ = SetPropW(h, test, Some(HANDLE(1 as _))); } }
                let _ = crate::fx::send(match v { "min" => crate::fx::Cmd::Min(id, s), "restore" => crate::fx::Cmd::Restore(id, s), "open" => crate::fx::Cmd::Open(id, s), "drag" => crate::fx::Cmd::Drag(id), _ => crate::fx::Cmd::Close(id, s) });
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
            "save" => save(v),
            "open" => { with(|a| a.open_by_code(v.parse().unwrap_or(4))); pump(400); }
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
