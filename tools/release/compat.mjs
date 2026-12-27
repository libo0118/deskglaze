// 用每个已发布版本自己的代码，读将要发布的东西：旧版打不开商店、收不到更新的，不能发布
// node tools/release/compat.mjs --index index.txt [--dir 压缩包所在的文件夹 --tag v0.2.4] [--arch x64,arm64]
// 在 target/compat 里检出各个标签，只在那份副本里加一段测试；不联网，不启动程序，不碰配置和桌面
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { args, sha } from './lib/util.mjs';

const TAGS = ['v0.1.0', 'v0.2.0', 'v0.2.1', 'v0.2.2', 'v0.2.3'];
const root = path.resolve(import.meta.dirname, '../..'), work = path.join(root, 'target/compat');
const STORE = `
#[cfg(test)]
mod compat {
    #[test]
    fn index() {
        let x = super::parse(&std::fs::read_to_string(std::env::var("DG_INDEX").unwrap()).unwrap()).expect("旧程序读不了 index.txt");
        println!("\\nDG ref {} {}", x.tag, x.time);
        for e in &x.list { println!("DG [{}]", e.id); for f in e.files.iter().chain(&e.icon).chain(&e.preview) { println!("DG {}|{}|{}", f.name, f.sha, f.size); } }
    }
}
`;
const UPDATE = `
#[cfg(test)]
mod compat {
    #[test]
    fn release() {
        let v = |k: &str| std::env::var(k).unwrap();
        let r = super::parse(&std::fs::read_to_string(v("DG_RELEASE")).unwrap(), true).expect("旧程序读不了发布信息");
        let z = std::fs::read(v("DG_ZIP")).unwrap();
        assert_eq!(r.file, Some((z.len(), crate::store::sha(&z))), "旧程序不会自动安装");
        assert!(super::urls(&r.tag, 0, "").contains(&super::link(&r.tag)));
        let f = super::unpack(&z).expect("旧程序解不开压缩包");
        for n in [super::EXE, "LICENSE", "恢复系统任务栏.cmd"] { assert!(f.iter().any(|x| x.0 == n && !x.1.is_empty()), "没有 {n}"); }
        println!("\\nDG 更新 {} {}", r.tag, f.len());
    }
}
`;
const a = args(process.argv.slice(2), { index: 1, dir: 1, tag: 1, arch: 1, only: 1 });
if (!a.index || !!a.dir !== !!a.tag) { console.error('用法见文件开头'); process.exit(1); }
const git = (...v) => execFileSync('git', ['-C', root, ...v], { stdio: ['ignore', 'pipe', 'inherit'] }).toString();
// 清单里该有的每一行，照原文数，不用新代码解析
const text = fs.readFileSync(a.index, 'utf8'), want = text.split(/\r?\n/).flatMap(l => /^\[.+\]$/.test(l) ? [l] : l.match(/^(?:file|icon|preview)=(.+)$/)?.slice(1) ?? []).sort();
fs.mkdirSync(work, { recursive: true });
let bad = 0;
for (const t of a.only ? [a.only] : TAGS) for (const arch of (a.arch ?? 'x64').split(',')) {
  const d = path.join(work, t), up = path.join(d, 'src/update.rs'), start = Date.now();
  try {
    if (!fs.existsSync(d)) git('worktree', 'add', '--detach', '-q', d, t);
    const src = f => git('show', `${t}:src/${f}`), put = (f, s) => { if (fs.readFileSync(f, 'utf8') !== s) fs.writeFileSync(f, s); };
    put(path.join(d, 'src/store.rs'), src('store.rs') + STORE);
    const env = { ...process.env, CARGO_TARGET_DIR: path.join(work, 'build'), DG_INDEX: path.resolve(a.index) };
    const has = fs.existsSync(up) && a.dir;
    if (fs.existsSync(up)) {
      // 架构是编译时定的：在这台机器上改这一处，就能用旧代码检查另一种架构的包
      const s = src('update.rs'), k = 'if cfg!(target_arch = "aarch64")';
      if (s.split(k).length !== 2) throw new Error('旧代码与预想的不同');
      put(up, s.replace(k, `if ${arch === 'arm64'}`) + UPDATE);
    } else if (arch !== 'x64') continue;
    if (has) {
      const n = `DeskGlaze-${a.tag}-${arch}.zip`, z = path.resolve(a.dir, n), b = fs.readFileSync(z), j = path.join(work, `${arch}.json`);
      const asset = m => ({ name: m, size: fs.statSync(path.resolve(a.dir, m)).size, digest: `sha256:${sha(fs.readFileSync(path.resolve(a.dir, m)))}`, browser_download_url: `https://github.com/perfree/deskglaze/releases/download/${a.tag}/${m}` });
      fs.writeFileSync(j, JSON.stringify({ tag_name: a.tag, draft: false, prerelease: false, assets: ['x64', 'arm64'].map(x => asset(`DeskGlaze-${a.tag}-${x}.zip`)), body: '## x\n- y' }));
      Object.assign(env, { DG_RELEASE: j, DG_ZIP: z });
    }
    const r = spawnSync('cargo', ['test', '--locked', '--bins', '--', '--nocapture', '--test-threads=1', 'store::compat::', ...(has ? ['update::compat::'] : [])], { cwd: d, env, encoding: 'utf8', maxBuffer: 64 << 20 });
    if (r.status) throw new Error((r.stdout + r.stderr).slice(-3000));
    const out = r.stdout.split(/\r?\n/).filter(l => l.startsWith('DG ')).map(l => l.slice(3)), got = out.filter(l => /^\[|\|/.test(l)).sort();
    if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error(`读出来 ${got.length} 行，应该是 ${want.length} 行`);
    if (has && !out.some(l => l.startsWith('更新 '))) throw new Error('更新的测试没有运行');
    console.log(`✓ ${t} ${arch}：商店 ${want.filter(l => l[0] === '[').length} 个插件、${want.filter(l => l[0] !== '[').length} 个文件${has ? `，能更新到 ${a.tag}` : ''}（${Math.round((Date.now() - start) / 1000)} 秒）`);
  } catch (e) { bad++; console.log(`✗ ${t} ${arch}：${e.message}`); }
}
process.exitCode = bad ? 1 : 0;
