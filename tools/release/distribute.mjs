// 发布之后：把两个安装包镜像到 CNB，签发更新清单。做法和出问题时怎么办见 docs/distribution.md
// node tools/release/distribute.mjs --tag v0.2.4 [--init] [--dry-run]    发布或补传
//                                   --renew                             只续签（撤下的版本也一起生效）
//                                   --mirror-only                       只补 CNB 上缺的
//                                   --gate                              只检查 release.conf 能不能发版
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { args, cmp, same, sha, ver } from './lib/util.mjs';
import { loadKey, next, open, pubHex, seal } from './lib/seal.mjs';
import { GitHub, Branch } from './lib/github.mjs';
import { Cnb } from './lib/cnb.mjs';
import { changed } from './sync.mjs';

const REPO = 'perfree/deskglaze', FILE = 'app-v1.json', CHANNEL = 'channel-v1', ARCH = ['x64', 'arm64'], MAX = 16 << 20;
const here = import.meta.dirname, root = path.resolve(here, '../..');

/** release.conf → { app_cnb, store_cnb, app: { 编号: 公钥 }, store } */
export function config(text) {
  const c = { app_cnb: '', store_cnb: '', app: {}, store: {} };
  for (const l of text.split(/\r?\n/).map(l => l.trim()).filter(l => l && !l.startsWith('#'))) {
    const i = l.indexOf('='), k = l.slice(0, i), v = l.slice(i + 1), m = v.match(/^([A-Za-z0-9-]{1,32}):([0-9a-f]{64})$/);
    if (k === 'app_cnb' || k === 'store_cnb') c[k] = v; else if ((k === 'app_key' || k === 'store_key') && m) c[k.slice(0, -4)][m[1]] = m[2]; else throw new Error(`release.conf 写错了：${l}`);
  }
  return c;
}
/** 发版前必须都配好，而且不能是测试用的密钥 */
export function gate(c, vectors) {
  const e = [], test = [vectors.app.public_key_hex, vectors.store.public_key_hex];
  for (const k of ['app_cnb', 'store_cnb']) if (!/^[A-Za-z0-9_.-]+(\/[A-Za-z0-9_.-]+)+$/.test(c[k])) e.push(`没有配置 ${k}`);
  for (const r of ['app', 'store']) {
    if (!Object.keys(c[r]).length) e.push(`没有配置 ${r}_key`);
    for (const [id, h] of Object.entries(c[r])) if (id.startsWith('test') || test.includes(h)) e.push(`${id} 是测试用的密钥`);
  }
  if (Object.values(c.app).some(h => Object.values(c.store).includes(h))) e.push('主程序和商店要用不同的密钥');
  return e;
}
/** 0.2.4 及以前的程序只显示几行：不要下载说明，有「新功能」就从那里取 */
const pick = s => {
  const v = String(s ?? '').split(/^(?=##? )/m).filter(x => !/^##? .*下载/.test(x));
  return v.find(x => /^##? .*新功能/.test(x))?.split(/\r?\n/).filter(l => /^\s*[-*] /.test(l)).join('\n') || v.join('');
};
export const notes = s => pick(s).split(/\r?\n/).filter(l => !l.trimStart().startsWith('#')).map(l => l.replace(/^[\s*-]+|[\s*-]+$/g, '').replaceAll('**', '').replaceAll('`', '')).filter(Boolean).slice(0, 5).map(l => [...l].length > 42 ? [...l].slice(0, 41).join('') + '…' : l);

/** 先写 dist-v1（提交成功序号才算数），再把同一份放到 CNB；CNB 没放成时抛出，重新运行即可补上 */
export async function distribute({ tag, renew, mirror, init, dry, gh, cnb, branch, keys, key, now, revoked, log = console.log }) {
  const kid = Object.keys(keys).find(k => keys[k] === pubHex(key));
  if (!kid) throw new Error('签名私钥与 release.conf 里的公钥不是一对');
  const was = await branch.load();
  if (!was && !init) throw new Error('还没有 dist-v1 分支。确实是第一次发布时加上 --init');
  if (was && init) throw new Error('dist-v1 已经有了，不能再次初始化');
  const old = was?.[FILE]?.toString('utf8'), state = was ? JSON.parse(was['state.json']) : { serial: 0, sha: '' }, prev = old ? open('app', keys, old, now) : null;
  if (was && (!prev || prev.doc.serial !== state.serial || prev.sha !== state.sha)) throw new Error('dist-v1 里的清单和记录对不上，先查清楚再发布');
  if (!tag && !prev) throw new Error('第一次发布要指定 --tag');
  const t = tag ?? prev.doc.tag, v = t.slice(1);
  if (t[0] !== 'v' || !ver(v)) throw new Error('标签要写成 v0.2.4 这样');
  // 撤下的只增不减
  const gone = [...new Set([...(prev?.doc.revoked ?? []), ...revoked])].sort(cmp);
  if (gone.some(x => !ver(x))) throw new Error('revoked.json 要写成 ["0.2.4"] 这样');

  let content;
  if (renew) { const { serial, issuedAt, expiresAt, ...x } = prev.doc; content = { ...x, revoked: gone }; } else {
    if (prev && cmp(v, prev.doc.version) < 0 && !gone.includes(prev.doc.version)) throw new Error(`现在的是 ${prev.doc.version}。要退回旧版本，先把有问题的写进 revoked.json`);
    if (gone.includes(v)) throw new Error(`${v} 已被撤下`);
    const rel = await gh.release(REPO, t);
    if (rel.draft || rel.prerelease || rel.tag_name !== t) throw new Error('不是正式发布');
    const assets = {};
    for (const a of ARCH) {
      const name = `DeskGlaze-${t}-${a}.zip`, f = rel.assets.find(x => x.name === name);
      if (!f || !(f.size > 0 && f.size <= MAX)) throw new Error(`GitHub 发布里没有 ${name}`);
      const b = await gh.asset(REPO, t, name, MAX), h = sha(b);
      if (b.length !== f.size || f.digest !== `sha256:${h}`) throw new Error(`${name} 与 GitHub 记的摘要不同`);
      assets[a] = { name, size: b.length, sha256: h };
      if (prev?.doc.tag === t && !same(prev.doc.assets[a], assets[a])) throw new Error(`${name} 换过内容。同一个版本不能换包，请发布新版本`);
      if (await cnb.put(t, name, b, { info: { name: `DeskGlaze ${t}`, body: `${rel.body ?? ''}\n\n官方镜像，与 GitHub 上的完全相同。`, latest: true } })) log(`${dry ? '会' : '已'}镜像 ${name}`);
    }
    content = { version: v, tag: t, publishedAt: Math.floor(Date.parse(rel.published_at) / 1000), notes: notes(rel.body), body: [...(rel.body ?? '')].slice(0, 20000).join(''), assets, revoked: gone };
    const top = (await gh.latest(REPO)).json?.tag_name;
    if (top !== t) log(`⚠ GitHub 的「最新发布」是 ${top}，旧版程序会跟着它走；请确认是不是有意的`);
  }
  const doc = mirror ? null : next('app', prev?.doc, content, now, state.serial + 1);
  if (mirror && !prev) throw new Error('还没有清单，不能只补镜像');
  let text = old;
  if (doc && dry) log(`预演：会签发序号 ${doc.serial}，版本 ${doc.version}`);
  if (doc && !dry) {
    text = seal('app', kid, doc, key);
    await branch.save({ [FILE]: Buffer.from(text), 'state.json': Buffer.from(JSON.stringify({ serial: doc.serial, sha: open('app', keys, text, now).sha }) + '\n') }, `更新清单 ${doc.serial}`);
    log(`已签发序号 ${doc.serial}，版本 ${doc.version}`);
  }
  if (!dry && await cnb.put(CHANNEL, FILE, Buffer.from(text), { over: true, info: { name: '更新清单', body: '程序读取的固定入口，自动更新，请勿手动修改' } })) log('CNB 的清单已更新');
  return { doc, text };
}

async function main() {
  const a = args(process.argv.slice(2), { tag: 1, renew: 0, 'mirror-only': 0, init: 0, 'dry-run': 0, gate: 0 }), env = process.env, read = f => fs.readFileSync(path.join(root, f), 'utf8');
  const c = config(read('release.conf')), errs = gate(c, JSON.parse(read('tests/fixtures/vectors.json'))), mod = changed();
  if (mod.length) errs.push(`tools/release/lib 被改过：${mod.join('、')}`);
  if (errs.length) throw new Error(['还不能发版，见 docs/distribution.md：', ...errs].join('\n  '));
  if (a.gate) return console.log('✓ 发布配置齐全');
  for (const k of ['APP_SIGNING_KEY_B64', 'CNB_TOKEN']) if (!env[k]) throw new Error(`没有配置 ${k}，见 docs/distribution.md`);
  const dry = !!a['dry-run'], o = { fetch, dry };
  await distribute({ tag: a.tag, renew: a.renew, mirror: a['mirror-only'], init: a.init, dry, gh: new GitHub({ ...o, token: env.GITHUB_TOKEN }), cnb: new Cnb({ ...o, repo: c.app_cnb, token: env.CNB_TOKEN, log: console.log }), branch: new Branch({ dir: root, dry }), keys: c.app, key: loadKey(env.APP_SIGNING_KEY_B64), now: Math.floor(Date.now() / 1000), revoked: JSON.parse(read('tools/release/revoked.json')) });
}
if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main().catch(e => { console.error('✗ ' + e.message); process.exitCode = 1; });
