// 签名和 CNB 的代码只在插件仓库里改，这里放一份固定的副本：node tools/release/sync.mjs 插件仓库的路径
// 不带路径时只核对副本有没有被改过。发布时不会去下载任何代码
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';

const FILES = ['util.mjs', 'seal.mjs', 'net.mjs', 'cnb.mjs', 'github.mjs'], lib = path.join(import.meta.dirname, 'lib'), list = path.join(lib, 'SOURCE.json');
// 换行符不算差别：Windows 上检出时可能会变
const sum = f => createHash('sha256').update(fs.readFileSync(f, 'utf8').replaceAll('\r\n', '\n')).digest('hex');
export function changed(from = lib) { const s = JSON.parse(fs.readFileSync(list, 'utf8')); return FILES.filter(f => s.files[f] !== sum(path.join(from, f))); }
if (process.argv[1] && path.resolve(process.argv[1]) === import.meta.filename) {
  const d = process.argv[2];
  if (d) {
    const git = (...a) => execFileSync('git', ['-C', d, ...a]).toString().trim();
    fs.mkdirSync(lib, { recursive: true });
    for (const f of FILES) fs.writeFileSync(path.join(lib, f), fs.readFileSync(path.join(d, 'tools/lib', f), 'utf8').replaceAll('\r\n', '\n'));
    // 还没提交的记不下提交号
    fs.writeFileSync(list, JSON.stringify({ repo: 'perfree/deskglaze-plugins', commit: git('status', '--porcelain', 'tools/lib') ? null : git('rev-parse', 'HEAD'), files: Object.fromEntries(FILES.map(f => [f, sum(path.join(lib, f))])) }, null, 2) + '\n');
  }
  const bad = changed();
  console.log(bad.length ? `✗ 被改过：${bad.join('、')}` : '✓ 与插件仓库的一致');
  process.exitCode = bad.length ? 1 : 0;
}
