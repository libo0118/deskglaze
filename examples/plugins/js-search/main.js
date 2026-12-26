// 处理函数返回一个数组（也可以是 async），每条：text sub icon，加上 open / act / copy 之一
// 清单里写 search_key=js 的话，就只在输入「js 内容」时才会被问到
const zh = desk.lang === 'zh';

// 自己解析算式：+ - * / % ^ 括号，不执行输入的内容
function calc(s) {
  let i = 0;
  const next = c => (s[i] === c ? ((i += 1), true) : false);
  const atom = () => {
    if (next('-')) return -power();
    if (next('+')) return power();
    if (next('(')) {
      const v = sum();
      if (!next(')')) throw 0;
      return v;
    }
    const m = /^(\d+\.?\d*|\.\d+)/.exec(s.slice(i));
    if (!m) throw 0;
    i += m[0].length;
    return Number(m[0]);
  };
  const power = () => {
    const v = atom();
    return next('^') ? v ** power() : v;
  };
  const product = () => {
    let v = power();
    for (;;) {
      if (next('*')) v *= power();
      else if (next('/')) v /= power();
      else if (next('%')) v %= power();
      else return v;
    }
  };
  const sum = () => {
    let v = product();
    for (;;) {
      if (next('+')) v += product();
      else if (next('-')) v -= product();
      else return v;
    }
  };
  const v = sum();
  if (i < s.length || !Number.isFinite(v)) throw 0;
  return v;
}

desk.on('search', ({ q }) => {
  const s = q.replace(/\s|,/g, '').replace(/×/g, '*').replace(/÷/g, '/').replace(/（/g, '(').replace(/）/g, ')');
  // 只有一个数字的不算算式
  if (!/\d.*[-+*/%^]/.test(s)) return [];
  try {
    const v = String(Number(calc(s).toPrecision(12)));
    return [{ text: v, sub: zh ? `${q} = · 回车复制` : `${q} = · Enter to copy`, copy: v }];
  } catch {
    return [];
  }
});
