// 只读 GitHub 的公开信息。令牌只为了不被限流，下载文件时从不带上
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { Fail, HOSTS, once, pull, retry } from './net.mjs';

export class GitHub {
  constructor({ fetch, token, pause = 1000 }) { Object.assign(this, { fetch, token, pause, left: Infinity }); }
  /** 返回 { status, json, etag }；304 时 json 为空 */
  async api(path, etag) {
    return retry(async () => {
      const r = await once(this.fetch, `https://api.github.com${path}`, { max: 4 << 20, headers: { Accept: 'application/vnd.github+json', 'X-GitHub-Api-Version': '2022-11-28', ...(this.token ? { Authorization: `Bearer ${this.token}` } : {}), ...(etag ? { 'If-None-Match': etag } : {}) } });
      const left = r.headers.get('x-ratelimit-remaining');
      if (left !== null) this.left = Number(left);
      if (r.status === 304) return { status: 304 };
      // 额度用完时说清楚要等到什么时候；太久就留到下一轮
      const reset = Number(r.headers.get('x-ratelimit-reset')) * 1000 - Date.now();
      if (r.status !== 200) throw new Fail(`GitHub 返回 ${r.status}`, r.status === 403 && left === '0' ? 429 : r.status, Number(r.headers.get('retry-after')) || (left === '0' ? Math.max(1, reset / 1000) : 0));
      return { status: 200, json: JSON.parse(r.body.toString('utf8')), etag: r.headers.get('etag') };
    }, this.pause);
  }
  async repo(repo) { const { json: j } = await this.api(`/repos/${repo}`); return { id: j.id, owner: j.owner.id, name: j.full_name, open: !j.private }; }
  latest(repo, etag) { return this.api(`/repos/${repo}/releases/latest`, etag); }
  async release(repo, tag) { return (await this.api(`/repos/${repo}/releases/tags/${encodeURIComponent(tag)}`)).json; }
  /** 标签最终指向的提交；附注标签要再查一层 */
  async commit(repo, tag) {
    let { object: o } = (await this.api(`/repos/${repo}/git/ref/tags/${encodeURIComponent(tag)}`)).json;
    for (let i = 0; o.type === 'tag' && i < 3; i++) o = (await this.api(`/repos/${repo}/git/tags/${o.sha}`)).json.object;
    if (o.type !== 'commit' || !/^[0-9a-f]{40}$/.test(o.sha)) throw new Fail('标签没有指向提交', 422);
    return o.sha;
  }
  asset(repo, tag, name, max) { return pull(this.fetch, `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`, HOSTS.github, { max, pause: this.pause }); }
}

/** 只放清单和状态的 dist-v1 分支。一次提交写完，从不强推：别人抢先了就失败，由调用者重来 */
export class Branch {
  constructor({ dir, name = 'dist-v1', remote = 'origin', dry = false }) { Object.assign(this, { dir, name, remote, dry, head: null }); }
  async git(args, input) {
    const p = promisify(execFile)('git', ['-C', this.dir, ...args], { encoding: 'buffer', maxBuffer: 64 << 20 });
    if (input !== undefined) p.child.stdin.end(input);
    return (await p).stdout;
  }
  /** { 文件名: Buffer }；还没有这个分支时是 null，查不到（断网、没权限）则抛出 */
  async load() {
    const s = (await this.git(['ls-remote', this.remote, `refs/heads/${this.name}`])).toString().trim();
    if (!s) return this.head = null;
    this.head = s.split(/\s/)[0];
    await this.git(['fetch', '-q', this.remote, `refs/heads/${this.name}`]);
    const o = {};
    for (const n of (await this.git(['ls-tree', '--name-only', this.head])).toString().split('\n').filter(Boolean)) o[n] = await this.git(['cat-file', 'blob', `${this.head}:${n}`]);
    return o;
  }
  async save(files, msg) {
    if (this.dry) return;
    const rows = [];
    for (const [n, b] of Object.entries(files)) rows.push(`100644 blob ${(await this.git(['hash-object', '-w', '--stdin'], b)).toString().trim()}\t${n}\n`);
    const tree = (await this.git(['mktree'], rows.join(''))).toString().trim();
    const who = ['-c', 'user.name=github-actions[bot]', '-c', 'user.email=41898282+github-actions[bot]@users.noreply.github.com'];
    const c = (await this.git([...who, 'commit-tree', tree, ...(this.head ? ['-p', this.head] : []), '-m', msg])).toString().trim();
    await this.git(['push', '-q', this.remote, `${c}:refs/heads/${this.name}`]);
    this.head = c;
  }
}
