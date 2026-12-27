// 假的 GitHub 和 CNB 都在内存里，绝不联网：node --test tools/release/
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { config, distribute, gate, notes } from './distribute.mjs';
import { changed } from './sync.mjs';
import { Cnb } from './lib/cnb.mjs';
import { GitHub } from './lib/github.mjs';
import { loadKey, newKey, open } from './lib/seal.mjs';
import { sha } from './lib/util.mjs';

const root = path.resolve(import.meta.dirname, '../..'), vectors = JSON.parse(fs.readFileSync(path.join(root, 'tests/fixtures/vectors.json'), 'utf8')), K = newKey(), NOW = 1798264900;
class World {
  constructor() { Object.assign(this, { rel: {}, cnb: {}, up: {}, n: 0, top: null, files: null, down: null, serials: 0 }); }
  publish(tag, more = {}) {
    const files = Object.fromEntries(['x64', 'arm64'].map(a => [`DeskGlaze-${tag}-${a}.zip`, Buffer.from(`${tag} ${a}`)]));
    this.rel[tag] = { files, json: { tag_name: tag, draft: false, prerelease: false, published_at: '2026-12-26T00:00:00Z', body: '## 新\n- **一**\n- 二', assets: Object.entries(files).map(([name, b]) => ({ name, size: b.length, digest: 'sha256:' + sha(b) })), ...more } };
    this.top = tag;
  }
  fetch = async (url, { method = 'GET', body, headers = {} } = {}) => {
    const u = new URL(url), p = decodeURIComponent(u.pathname), r = (s, b = '', h) => new Response(b, { status: s, headers: h }), js = o => r(200, JSON.stringify(o));
    if (this.down && url.includes(this.down)) return r(503);
    if (headers.Authorization && !['api.github.com', 'api.cnb.cool'].includes(u.host)) throw new Error('把令牌发给了别的主机');
    let m;
    if (u.host === 'api.github.com') { if (p.endsWith('/latest')) return js(this.rel[this.top].json); m = p.match(/tags\/(.+)$/); return this.rel[m[1]] ? js(this.rel[m[1]].json) : r(404); }
    if (u.host === 'github.com') { m = p.match(/download\/([^/]+)\/(.+)$/); return r(200, this.rel[m[1]].files[m[2]]); }
    if (u.host === 'cnb.cool') { m = p.match(/download\/(.+)$/); return r(302, '', { location: 'https://asset.cnb.cool/' + m[1] }); }
    if (u.host === 'asset.cnb.cool') { const b = this.cnb[p.slice(1).split('/')[0]]?.files[p.split('/')[2]]; return b ? r(200, b) : r(404); }
    if (u.host === 'up.example.com') { this.up[p.slice(1)].data = Buffer.from(body); return r(200); }
    if (u.host === 'api.cnb.cool') {
      const o = body && JSON.parse(body);
      if ((m = p.match(/tags\/(.+)$/))) return this.cnb[m[1]] ? js({ id: this.cnb[m[1]].id }) : r(404, '{}');
      if (p.endsWith('/releases')) { this.cnb[o.tag_name] = { id: 'r' + ++this.n, latest: o.make_latest, files: {} }; return js({ id: 'r' + this.n }); }
      if ((m = p.match(/^(.+)\/asset-upload-url$/))) { const t = 'u' + ++this.n; this.up[t] = { r: Object.values(this.cnb).find(x => x.id === m[1].split('/').at(-1)), name: o.asset_name }; return js({ upload_url: 'https://up.example.com/' + t, verify_url: `https://api.cnb.cool${m[1]}/asset-upload-confirmation/${t}/x` }); }
      if ((m = p.match(/confirmation\/([^/]+)/))) { const x = this.up[m[1]]; x.r.files[x.name] = x.data; return r(200); }
    }
    throw new TypeError('fetch failed');
  };
  branch = { load: async () => this.files, save: async f => { this.files = f; this.serials++; } };
  go(o = {}) { const x = { fetch: this.fetch, pause: 0, dry: o.dry }; return distribute({ gh: new GitHub(x), cnb: new Cnb({ ...x, repo: 'org/app', token: 't' }), branch: this.branch, keys: { 'app-01': K.hex }, key: loadKey(K.b64), now: NOW, revoked: [], log: () => {}, ...o }); }
  get live() { return open('app', { 'app-01': K.hex }, this.cnb['channel-v1'].files['app-v1.json'].toString(), NOW + 60 * 86400).doc; }
}

test('首发、重跑、发新版', async () => {
  const w = new World(); w.publish('v0.2.4');
  await assert.rejects(w.go({ tag: 'v0.2.4' }), /--init/);
  await w.go({ tag: 'v0.2.4', init: true });
  assert.deepEqual([w.live.version, w.live.serial, w.live.notes, w.live.body, w.cnb['v0.2.4'].latest, Object.keys(w.cnb['v0.2.4'].files).length], ['0.2.4', 1, ['一', '二'], w.rel['v0.2.4'].json.body, 'true', 2]);
  // 重跑什么都不变
  const n = w.n; await w.go({ tag: 'v0.2.4' }); assert.deepEqual([w.n, w.serials], [n, 1]);
  w.publish('v0.2.5'); await w.go({ tag: 'v0.2.5' }); assert.deepEqual([w.live.version, w.live.serial], ['0.2.5', 2]);
  await assert.rejects(w.go({ tag: 'v0.2.4' }), /revoked/);
  // 撤下后可以指回旧版本；撤下的记录续签时不会丢
  await w.go({ tag: 'v0.2.4', revoked: ['0.2.5'] }); assert.deepEqual([w.live.version, w.live.revoked, w.live.serial], ['0.2.4', ['0.2.5'], 3]);
  await w.go({ renew: true, now: NOW + 60 * 86400 }); assert.deepEqual([w.live.revoked, w.live.serial], [['0.2.5'], 4]);
});
test('CNB 中断后重跑，补上同一份', async () => {
  const w = new World(); w.publish('v0.2.4'); w.down = 'channel-v1';
  await assert.rejects(w.go({ tag: 'v0.2.4', init: true }));
  assert.equal(w.serials, 1);
  w.down = null; await w.go({ mirror: true });
  assert.deepEqual([w.serials, w.cnb['channel-v1'].files['app-v1.json'].equals(w.files['app-v1.json'])], [1, true]);
});
test('不对的都停下', async () => {
  const bad = async (more, re, f = () => {}) => { const w = new World(); w.publish('v0.2.4', more); f(w); await assert.rejects(w.go({ tag: 'v0.2.4', init: true }), re); assert.deepEqual([w.files, w.cnb['channel-v1']], [null, undefined]); };
  await bad({ prerelease: true }, /正式/); await bad({ assets: [] }, /没有/);
  await bad({}, /摘要/, w => { w.rel['v0.2.4'].files['DeskGlaze-v0.2.4-arm64.zip'] = Buffer.from('v0.2.4 armXX'); });
  const w = new World(); w.publish('v0.2.4'); await w.go({ tag: 'v0.2.4', init: true });
  w.rel['v0.2.4'].files['DeskGlaze-v0.2.4-x64.zip'] = Buffer.from('v0.2.4 xXX'); w.rel['v0.2.4'].json.assets[0].digest = 'sha256:' + sha(Buffer.from('v0.2.4 xXX'));
  await assert.rejects(w.go({ tag: 'v0.2.4' }), /换过内容/);
  await assert.rejects(w.go({ tag: 'v0.2.4', key: loadKey(newKey().b64) }), /不是一对/);
  w.files['state.json'] = Buffer.from('{"serial":9,"sha":""}'); await assert.rejects(w.go({ renew: true }), /对不上/);
});
test('预演什么都不写', async () => { const w = new World(); w.publish('v0.2.4'); await w.go({ tag: 'v0.2.4', init: true, dry: true }); assert.deepEqual([w.files, w.cnb], [null, {}]); });
test('发版前的检查', () => {
  const h = c => c.repeat(64), ok = `app_cnb=o/a\nstore_cnb=o/b\napp_key=app-01:${h('a')}\nstore_key=store-01:${h('b')}\n`;
  assert.deepEqual(gate(config(ok), vectors), []);
  assert.equal(gate(config('app_cnb=\nstore_cnb=\n'), vectors).length, 4);
  assert.ok(gate(config(ok.replace(h('a'), vectors.app.public_key_hex)), vectors).length && gate(config(ok.replace(h('b'), h('a'))), vectors).length);
  assert.throws(() => config('what=1'));
  config(fs.readFileSync(path.join(root, 'release.conf'), 'utf8'));
  assert.deepEqual(notes('# a\r\n\r\n- **x**：`y`\n* ' + '长'.repeat(50)), ['x：y', '长'.repeat(41) + '…']);
  assert.deepEqual(notes('简介\n\n## 下载哪一个\n- x64\n\n## 新功能\n\n**界面**\n\n- **缩放**：放大\n- 乙\n\n## 修复\n- 丙'), ['缩放：放大', '乙']);
  assert.deepEqual(notes('简介\n\n## 下载哪一个\n- x64\n\n## 修复\n- 丙'), ['简介', '丙']);
});
test('副本与插件仓库的一致', () => assert.deepEqual(changed(), []));
