// 顶栏显示时间，专注时显示剩余；点一下开始或停止
const L = (zh, en) => (desk.lang === 'zh' ? zh : en);
const two = n => String(n).padStart(2, '0');
let mins = desk.storage.get('mins', 25), end = 0;

function draw() {
  const d = new Date(), left = Math.ceil((end - d) / 1000);
  if (end && left <= 0) { end = 0; desk.notify({ title: L('时间到', 'Time is up') }); return draw(); }
  const text = end ? `${two(Math.floor(left / 60))}:${two(left % 60)}` : `${two(d.getHours())}:${two(d.getMinutes())}`;
  desk.bar({ text, icon: end ? 'E916' : '', act: 'toggle' });
  // 写了 value（0 到 100）就是滑块
  desk.control({ text: L(`${mins} 分钟`, `${mins} min`), value: mins, act: 'mins' });
}
desk.on('act', ({ act, text }) => {
  if (act === 'toggle') end = end ? 0 : Date.now() + mins * 60000;
  if (act === 'mins') desk.storage.set('mins', mins = Math.max(1, Number(text)));
  draw();
});
setInterval(draw, 1000);
draw();
