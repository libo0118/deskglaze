// 面板上的新控件：开关、滑块、分段、分栏、画布。每次操作都收到 act，text 是新的值
const L = (zh, en) => (desk.lang === 'zh' ? zh : en);
const views = { week: L('本周', 'Week'), month: L('本月', 'Month') };
const s = Object.assign({ mins: 25, sound: true, strict: false, view: 'week', pick: 3 }, desk.storage.get('state'));
const data = { week: [40, 65, 30, 90, 75, 20, 55], month: [55, 48, 62, 80, 71, 66, 90] };

// 画布上的坐标：宽 316，和 w 一致；高度按同样的比例
const W = 316, H = 96;
function chart() {
  const v = data[s.view], step = W / v.length;
  const at = i => [(i + 0.5) * step, H - 14 - (v[i] / 100) * (H - 34)];
  const [x, y] = at(s.pick);
  return [
    ...[0, 1, 2].map(i => `line 0 ${10 + i * 28} ${W} ${10 + i * 28} 1 track`),
    `rect ${x - step / 2 + 3} 4 ${step - 6} ${H - 8} 8 track`,
    `poly 2.5 accent ${v.map((_, i) => at(i).join(' ')).join(' ')}`,
    `circle ${x} ${y} 5 accent`,
    `text ${x - 30} ${Math.max(0, y - 22)} 60 16 11 c fg ${v[s.pick]}`,
  ];
}
const dial = () => [
  'ring 70 48 40 8 1 track',
  `ring 70 48 40 8 ${s.mins / 60} accent`,
  'icon 62 20 15 E916 fg2',
  `text 30 37 80 28 22 c fg ${s.mins}`,
  `text 30 63 80 14 10 c fg2 ${L('分钟', 'min')}`,
];

function draw() {
  desk.bar({ text: `${s.mins}`, icon: 'E9F5' });
  desk.panel([
    { tag: 'title', text: L('专注', 'Focus'), right: s.strict ? L('严格', 'Strict') : '' },
    { tag: 'columns', items: [
      [{ tag: 'canvas', size: 98, w: 140, draw: dial() }],
      [
        { tag: 'switch', text: L('声音', 'Sound'), check: s.sound, act: 'sound' },
        { tag: 'switch', text: L('严格', 'Strict'), sub: L('中途不能停', 'No early stop'), check: s.strict, act: 'strict' },
      ],
    ] },
    { tag: 'slider', text: L('时长', 'Length'), min: 5, max: 60, step: 5, value: s.mins, right: `${s.mins} ${L('分钟', 'min')}`, act: 'mins' },
    { tag: 'gap' },
    { tag: 'select', options: Object.values(views), value: views[s.view], act: 'view' },
    { tag: 'canvas', size: H, w: W, draw: chart(), act: 'pick' },
  ]);
}

desk.on('act', ({ act, text }) => {
  if (act === 'sound' || act === 'strict') s[act] = text === '1';
  if (act === 'mins') s.mins = Number(text);
  if (act === 'view') s.view = Object.keys(views).find(k => views[k] === text) ?? s.view;
  if (act === 'pick') s.pick = Math.min(6, Math.max(0, Math.floor((Number(text.split(',')[0]) / W) * 7)));
  desk.storage.set('state', s);
  draw();
});
draw();
