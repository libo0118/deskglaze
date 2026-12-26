// 界面就是数据：状态变了调用 draw()，没变的内容不会重复发送
const L = (zh, en) => (desk.lang === 'zh' ? zh : en);
const day = () => new Date().toDateString();
const secs = () => Number(desk.settings.mins || 25) * 60;
const clock = s => `${String(Math.floor(s / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`;

// 截止时刻存下来，重启后接着走
let end = desk.storage.get('end', 0);
let count = desk.storage.get('count', { day: day(), n: 0 });
let notes = desk.storage.get('notes', []);
let timer = 0;

const left = () => Math.max(0, Math.ceil((end - Date.now()) / 1000));

function draw() {
  const n = count.day === day() ? count.n : 0;
  const pct = String(Math.round((left() * 100) / secs()));
  desk.bar({ text: end ? clock(left()) : `${n}`, icon: 'E916' });
  desk.island(end ? { text: clock(left()), sub: L('专注中', 'Focusing'), icon: 'E916', value: pct } : null);
  desk.panel([
    { tag: 'title', text: L('计时', 'Timer'), right: L(`今天 ${n} 次`, `${n} today`) },
    { tag: 'big', text: clock(end ? left() : secs()) },
    { tag: 'bar', text: L('剩余', 'Left'), value: end ? pct : '0' },
    end ? { tag: 'button', text: L('停止', 'Stop'), act: 'stop' } : { tag: 'button', text: L('开始', 'Start'), act: 'start', check: true },
    { tag: 'title', text: L('备注', 'Notes') },
    { tag: 'input', text: L('写一条，按回车', 'Type a note, press Enter'), act: 'note' },
    ...notes.map((t, i) => ({ tag: 'row', text: t, right: L('删除', 'Delete'), act: `del:${i}` })),
  ]);
}

function run(to) {
  end = to;
  desk.storage.set('end', end);
  clearInterval(timer);
  timer = end ? setInterval(tick, 1000) : 0;
}

function tick() {
  if (end && !left()) {
    count = { day: day(), n: (count.day === day() ? count.n : 0) + 1 };
    desk.storage.set('count', count);
    run(0);
    desk.notify({ title: L('时间到，休息一下', 'Time is up, take a break'), icon: 'E916' });
  }
  draw();
}

desk.on('act', ({ act, text }) => {
  if (act === 'start') run(Date.now() + secs() * 1000);
  if (act === 'stop') run(0);
  if (act === 'note' && text) notes = [text, ...notes].slice(0, 8);
  if (act.startsWith('del:')) notes = notes.filter((_, i) => i !== Number(act.slice(4)));
  desk.storage.set('notes', notes);
  draw();
});
desk.on('set', draw);

if (end) run(end);
tick();
