// 联网。fetch 由外面传进来，测试和 --offline 时换成假的，绝不会碰到真实网络
export class Fail extends Error { constructor(m, status = 0, wait = 0) { super(m); this.status = status; this.wait = wait; } }
const CNB = ['cnb.cool', 'asset.cnb.cool'], GITHUB = ['github.com', 'raw.githubusercontent.com', 'objects.githubusercontent.com', 'release-assets.githubusercontent.com'];
export const HOSTS = { cnb: CNB, github: GITHUB };
const sleep = ms => new Promise(r => setTimeout(r, ms));
/** 地址只留主机和阶段：路径和参数里可能有预签名的凭据 */
const where = u => { try { return new URL(u).host; } catch { return '?'; } };

async function read(r, max) {
  const v = [];
  let n = 0;
  for await (const b of r.body ?? []) { if ((n += b.length) > max) throw new Fail('内容太大'); v.push(b); }
  return Buffer.concat(v);
}

/** 发一次请求，返回 { status, headers, body }。不自动跳转 */
export async function once(fetch, url, { method = 'GET', headers = {}, body, max = 32 << 20, secs = 60 } = {}) {
  if (!url.startsWith('https://')) throw new Fail('只允许 https');
  try {
    const r = await fetch(url, { method, headers: { 'User-Agent': 'deskglaze-release', ...headers }, body, redirect: 'manual', signal: AbortSignal.timeout(secs * 1000) });
    return { status: r.status, headers: r.headers, body: await read(r, max) };
  } catch (e) { throw e instanceof Fail ? e : new Fail(`${where(url)} 连不上：${e.name}`, 0); }
}
/** 限流和临时故障最多再试两次，按对方说的时间等。pause 供测试缩短等待 */
export async function retry(f, pause = 1000) {
  for (let i = 0; ; i++) try { return await f(); } catch (e) { if (i >= 2 || !(e instanceof Fail) || !(e.status === 0 || e.status === 429 || e.status >= 500) || e.wait > 60) throw e; await sleep(Math.max(e.wait * 1000, pause * 2 ** i)); }
}
/** 不带任何凭据下载：每一跳都要是 https 和认可的主机。与用户的程序拿到的是同一份东西 */
export async function pull(fetch, url, hosts, { max, pause } = {}) {
  return retry(async () => {
    let u = url;
    for (let i = 0; i < 6; i++) {
      if (!hosts.includes(new URL(u).host)) throw new Fail(`跳转到了不认可的主机 ${where(u)}`, 403);
      const r = await once(fetch, u, { max });
      if (r.status === 200) return r.body;
      if (r.status < 300 || r.status > 399) throw new Fail(`${where(u)} 返回 ${r.status}`, r.status, Number(r.headers.get('retry-after')) || 0);
      u = new URL(r.headers.get('location') ?? '', u).href;
    }
    throw new Fail('跳转太多', 400);
  }, pause);
}
