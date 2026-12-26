// 灵动岛上的画布：island 的 draw 是收起时的样子，w 是它的宽度，高度总是 26；bare 表示展开时不要标题，直接放面板里的内容（包括画布）
const L = (zh, en) => (desk.lang === 'zh' ? zh : en);
const list = [
  { name: L('喝水', 'Water'), color: '#64D2FF', value: 40, step: 10 },
  { name: L('走动', 'Moves'), color: '#30D158', value: 65, step: 5 },
  { name: L('专注', 'Focus'), color: '#FF9F0A', value: 20, step: 20 },
];
let pick = desk.storage.get('pick', 0);
list.forEach((x, i) => { x.value = desk.storage.get(`v${i}`, x.value); });

// 画布的宽和 w 一致，展开后点击的位置也按这个宽度算
const W = 316, H = 112, CELL = W / 3;
const ring = (x, y, r, t, v, c) => [`ring ${x} ${y} ${r} ${t} 1 track`, `ring ${x} ${y} ${r} ${t} ${v / 100} ${c}`];

function draw() {
  desk.island({
    text: L('岛上仪表', 'Gauges'), sub: list[pick].name, icon: 'E9D9', bare: true, w: 132,
    draw: ['img 12 4 18 18 5 logo.png', ...list.flatMap((x, i) => ring(52 + i * 30, 13, 9, 3, x.value, x.color))],
  });
  desk.panel([
    { tag: 'canvas', size: H, w: W, act: 'pick', draw: list.flatMap((x, i) => {
      const c = CELL * (i + 0.5);
      return [
        ...(i === pick ? [`rect ${CELL * i + 4} 2 ${CELL - 8} ${H - 8} 14 track`] : []),
        ...ring(c, 44, 28, 7, x.value, x.color),
        `text ${c - 30} 34 60 20 14 c fg ${x.value}`,
        `text ${c - 45} 80 90 18 12 c fg2 ${x.name}`,
      ];
    }) },
    { tag: 'button', text: `${list[pick].name} +${list[pick].step}`, icon: 'E710', act: 'add' },
  ]);
}

desk.on('act', ({ act, text }) => {
  // 点画布时 text 是「x,y」
  if (act === 'pick') pick = Math.min(2, Math.max(0, Math.floor(Number(text.split(',')[0]) / CELL)));
  if (act === 'add') { const x = list[pick]; x.value = x.value >= 100 ? 0 : Math.min(100, x.value + x.step); }
  desk.storage.set('pick', pick);
  desk.storage.set(`v${pick}`, list[pick].value);
  draw();
});
draw();
