// CNB 的发布附件。接口见 https://api.cnb.cool/swagger.json（2026-12-26 核对）
// 实测：公开仓库的接口也要令牌（不带是 401）；下载地址对不存在的附件同样先回 302，跳过去才是 404
import { Fail, HOSTS, once, pull, retry } from './net.mjs';
import { sha } from './util.mjs';

const API = 'https://api.cnb.cool';
export class Cnb {
  constructor({ repo, token, fetch, dry = false, pause = 1000, log = () => {} }) {
    if (!/^[A-Za-z0-9_.-]+(\/[A-Za-z0-9_.-]+)+$/.test(repo)) throw new Error('CNB 仓库名不对');
    Object.assign(this, { repo, token, fetch, dry, pause, log, made: new Map() });
    this.root = `/${repo.split('/').map(encodeURIComponent).join('/')}/-/releases`;
  }
  url(tag, name) { return `https://cnb.cool${this.root}/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`; }
  /** 不登录下载；没有就是 null，其他错误照样抛出 */
  async read(tag, name, max = 32 << 20) { try { return await pull(this.fetch, this.url(tag, name), HOSTS.cnb, { max, pause: this.pause }); } catch (e) { if (e.status === 404) return null; throw e; } }

  async api(method, url, body) {
    return retry(async () => {
      const r = await once(this.fetch, url, { method, body: body && JSON.stringify(body), headers: { Accept: 'application/json', Authorization: `Bearer ${this.token}`, ...(body ? { 'Content-Type': 'application/json' } : {}) }, max: 4 << 20 });
      if (r.status < 200 || r.status > 299) throw new Fail(`CNB ${method} 返回 ${r.status}`, r.status, Number(r.headers.get('retry-after')) || 0);
      return r.body.length ? JSON.parse(r.body.toString('utf8')) : null;
    }, this.pause);
  }
  /** 只有明确的 404 才当作没有这个发布，限流、没权限都不算 */
  async release(tag) { try { return await this.api('GET', `${API}${this.root}/tags/${encodeURIComponent(tag)}`); } catch (e) { if (e.status === 404) return null; throw e; } }
  /** 同一个标签的几个附件会同时传，发布只能建一次 */
  ensure(tag, info) {
    if (!this.made.has(tag)) this.made.set(tag, this.make(tag, info).catch(e => { this.made.delete(tag); throw e; }));
    return this.made.get(tag);
  }
  async make(tag, { name, body, latest = false }) {
    return await this.release(tag) ?? await this.api('POST', `${API}${this.root}`, { tag_name: tag, target_commitish: 'main', name, body, draft: false, prerelease: !latest, make_latest: latest ? 'true' : 'false' });
  }

  /** 放一个附件并不登录读回来核对。一样的跳过；不一样的，只有 over 时才覆盖。返回有没有上传 */
  async put(tag, name, data, { over = false, info = {} } = {}) {
    const old = await this.read(tag, name);
    if (old && sha(old) === sha(data)) return false;
    if (old && !over) throw new Fail(`CNB 上的 ${tag}/${name} 内容不同，同一个版本不能换包，请发布新版本`, 409);
    if (this.dry) { this.log(`预演：上传 ${tag}/${name}（${data.length} 字节）`); return true; }
    const r = await this.ensure(tag, { name: tag, body: '', ...info });
    if (typeof r?.id !== 'string' || !/^[\w-]+$/.test(r.id)) throw new Fail('CNB 没有给出发布编号', 502);
    let up;
    for (let i = 0; ; i++) try {
      up = await this.api('POST', `${API}${this.root}/${r.id}/asset-upload-url`, { asset_name: name, size: data.length, overwrite: over, ttl: 0 });
      const ok = this.confirm(up.verify_url, r.id);
      const p = await once(this.fetch, up.upload_url, { method: 'PUT', body: data, headers: { 'Content-Length': String(data.length) }, secs: 300 });
      if (p.status < 200 || p.status > 299) throw new Fail(`上传返回 ${p.status}`, p.status);
      await this.api('POST', ok);
      break;
    } catch (e) {
      // 可能其实已经传上去了：先读回来看，确实没有再传
      const now = await this.read(tag, name).catch(() => null);
      if (now && sha(now) === sha(data)) break;
      // 刚建好的发布，CNB 偶尔要过一会儿才认得，这时是 404
      if (i >= 2 || !(e.status === 0 || e.status === 404 || e.status === 429 || e.status >= 500)) throw e;
      await new Promise(r => setTimeout(r, this.pause * 2 ** i));
    }
    // 刚覆盖时可能还读到旧的，等一等
    for (let i = 0; ; i++) { const b = await this.read(tag, name).catch(() => null); if (b && sha(b) === sha(data)) return true; if (i >= 4) throw new Fail(`${tag}/${name} 传上去了，但不登录读回来的内容不对`, 502); await new Promise(r => setTimeout(r, this.pause * (i + 1))); }
  }
  /** 确认时要带令牌，所以不直接用 CNB 给的地址：只取出 upload_token 和 asset_path，其余用自己的，令牌只会发到这个仓库、这个发布的接口 */
  confirm(s, id) {
    let u; try { u = new URL(s, API); } catch { throw new Fail('CNB 给的确认地址不对，已停止', 403); }
    const [, token, file] = u.pathname.match(/\/asset-upload-confirmation\/([^/]+)\/(.+)$/) ?? [];
    let ok = false;
    try { ok = !!file && [token, ...file.split('/')].every(x => !decodeURIComponent(x).split(/[\\/]/).some(y => y === '.' || y === '..')); } catch { /* 编码不对 */ }
    // 只说格式，不写出其中的凭据
    if (!ok) throw new Fail(`CNB 给的确认地址不对，已停止（${u.host} ${u.pathname.split('/').map(x => /^[a-z-]{1,30}$/.test(x) ? x : x && '*').join('/')}）`, 403);
    return `${API}${this.root}/${id}/asset-upload-confirmation/${token}/${file}?ttl=0`;
  }
}
