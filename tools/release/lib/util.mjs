// 各工具共用的小函数。tools/lib/ 会原样同步一份到主程序仓库的 tools/release/lib/，改了要一起更新（见 docs/maintain.md）
import { createHash } from 'node:crypto';

export const sha = b => createHash('sha256').update(b).digest('hex');
export const HEX = /^[0-9a-f]{64}$/, COMMIT = /^[0-9a-f]{40}$/, REPO = /^(?!\.)[A-Za-z0-9_.-]{1,100}\/(?!\.)[A-Za-z0-9_.-]{1,100}$/;
export const ID = /^[a-z0-9][a-z0-9-]{1,31}$/, NAME = /^(?!\.)[A-Za-z0-9_.-]{1,64}(?<!\.)$/;

/** 三段版本号 → [主, 次, 修]；写法不严格的返回 null */
export function ver(s) { return /^(0|[1-9]\d{0,5})(\.(0|[1-9]\d{0,5})){2}$/.test(s ?? '') ? s.split('.').map(Number) : null; }
export function cmp(a, b) { const x = ver(a), y = ver(b); for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i]; return 0; }
export const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** 写进 Actions 摘要、日志的外来文字：去掉控制符和 Markdown、HTML 会用到的字符 */
export const quiet = s => String(s).replace(/[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/g, ' ').replace(/[<>&`|[\]!*_#\\$]/g, '·').slice(0, 200);

/** --a b --c → { a: 'b', c: true }；没见过的参数直接报错，免得打错字时按默认的去做 */
export function args(argv, known) {
  const o = {};
  for (let i = 0; i < argv.length; i++) {
    const k = argv[i].replace(/^--/, '');
    if (!argv[i].startsWith('--') || !(k in known)) throw new Error(`不认识的参数 ${argv[i]}，可用 ${Object.keys(known).map(k => '--' + k).join(' ')}`);
    o[k] = known[k] ? argv[++i] : true;
    if (o[k] === undefined) throw new Error(`--${k} 后面要写值`);
  }
  return o;
}

/** 够用的 JSON Schema 校验：只认 schemas/ 里用到的关键字，遇到别的直接报错 */
const KEYS = ['$schema', '$id', '$defs', '$ref', 'title', 'description', 'type', 'const', 'enum', 'pattern', 'minimum', 'maximum', 'maxLength', 'minItems', 'maxItems', 'items', 'properties', 'required', 'additionalProperties', 'anyOf'];
export function validate(s, v, root = s, at = '') {
  for (const k in s) if (!KEYS.includes(k)) throw new Error(`校验器不支持 ${k}`);
  if (s.$ref) return validate(s.$ref.split('/').slice(1).reduce((o, k) => o[k], root), v, root, at);
  const e = m => [`${at || '/'}: ${m}`];
  if (s.anyOf) return s.anyOf.some(x => !validate(x, v, root, at).length) ? [] : e('哪一种写法都不符合');
  if ('const' in s && v !== s.const) return e(`要是 ${s.const}`);
  if (s.enum && !s.enum.includes(v)) return e(`只能是 ${s.enum.join('、')}`);
  const t = v === null ? 'null' : Array.isArray(v) ? 'array' : Number.isSafeInteger(v) ? 'integer' : typeof v;
  if (s.type && ![s.type].flat().includes(t)) return e(`类型应为 ${s.type}，现在是 ${t}`);
  const o = [];
  if (t === 'string') { if (s.pattern && !new RegExp(s.pattern, 'u').test(v)) o.push(...e('格式不对')); if ([...v].length > (s.maxLength ?? Infinity)) o.push(...e('太长')); }
  if (t === 'integer' && (v < (s.minimum ?? -Infinity) || v > (s.maximum ?? Infinity))) o.push(...e('超出范围'));
  if (t === 'array') { if (v.length < (s.minItems ?? 0) || v.length > (s.maxItems ?? Infinity)) o.push(...e('个数不对')); if (s.items) v.forEach((x, i) => o.push(...validate(s.items, x, root, `${at}/${i}`))); }
  if (t === 'object') {
    for (const k of s.required ?? []) if (!Object.hasOwn(v, k)) o.push(...e(`缺少 ${k}`));
    for (const k in v) if (s.properties && Object.hasOwn(s.properties, k)) o.push(...validate(s.properties[k], v[k], root, `${at}/${k}`)); else if (s.additionalProperties === false) o.push(...e(`不认识 ${k}`));
  }
  return o;
}
