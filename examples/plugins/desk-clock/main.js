// 桌面小组件：level 'desktop' 贴在桌面上，glass 是毛玻璃底板的圆角。位置和大小存下来，下次还在原处
const s = Object.assign({ x: 60, y: 90, k: 1 }, desk.storage.get('state'));
const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
const W = 220, H = 116;
const days = desk.lang === 'zh' ? ['周日', '周一', '周二', '周三', '周四', '周五', '周六'] : ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const two = n => String(n).padStart(2, '0');
let screen = null, timer = 0;

function draw() {
  clearTimeout(timer);
  if (!screen) return;
  const d = new Date(), k = s.k, n = (...v) => v.map(x => (x * k).toFixed(1)).join(' ');
  const day = (d.getHours() * 60 + d.getMinutes()) / 1440;
  s.x = clamp(s.x, 0, Math.max(0, screen.w - W * k));
  s.y = clamp(s.y, 0, Math.max(0, screen.h - H * k));
  desk.layer('clock', {
    x: s.x, y: s.y, w: W * k, h: H * k, level: 'desktop', glass: 22 * k,
    draw: [
      `text ${n(0, 14, W, 52, 44)} c fg ${two(d.getHours())}:${two(d.getMinutes())}`,
      `text ${n(0, 68, W, 20, 13)} c fg2 ${d.getMonth() + 1}/${d.getDate()}  ${days[d.getDay()]}`,
      `rect ${n(24, 96, W - 48, 5, 2.5)} track`,
      `rect ${n(24, 96, Math.max(5, (W - 48) * day), 5, 2.5)} accent`,
    ],
  });
  timer = setTimeout(draw, 60000 - (Date.now() % 60000) + 50);
}

let grab = null;
desk.on('layer', e => {
  if (e.type === 'wheel') { s.k = clamp(s.k + e.delta * 0.08, 0.7, 2.2); desk.storage.set('state', s); return draw(); }
  if (e.button !== 0) return;
  if (e.type === 'down') grab = { x: e.x - s.x, y: e.y - s.y };
  // 拖动时只改位置，不用重画
  if (e.type === 'move' && grab) { s.x = e.x - grab.x; s.y = e.y - grab.y; desk.layer('clock', { x: s.x, y: s.y }); }
  if (e.type === 'up' && grab) { grab = null; desk.storage.set('state', s); draw(); }
});
desk.on('space', v => { const was = screen; screen = v; if (!was || was.w !== v.w || was.h !== v.h) draw(); });
desk.on('theme', draw);
