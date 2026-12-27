// 清单的签名与验签。协议：docs/protocol.md；程序里对应的是 DeskGlaze 的 src/dist.rs，两边共用 tests/vectors.json
import { sign, verify, createPrivateKey, createPublicKey, generateKeyPairSync } from 'node:crypto';
import { sha } from './util.mjs';

/** 角色 → 外层最大字节数、最长有效期、剩多少时续签（天） */
export const ROLES = { app: { kind: 'app', schema: 1, max: 256 << 10, days: 90, renew: 45 }, store: { kind: 'store', schema: 2, max: 8 << 20, days: 14, renew: 7 } };
const KID = /^[A-Za-z0-9-]{1,32}$/, B64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
const head = (role, kid) => Buffer.from(`DeskGlaze/1\n${role}\n${kid}\n`, 'utf8');
const spki = hex => createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), Buffer.from(hex, 'hex')]), format: 'der', type: 'spki' });

/** 环境变量里的私钥：PKCS#8 PEM 再做一次 Base64 */
export function loadKey(b64) {
  const k = createPrivateKey(Buffer.from(b64, 'base64').toString('utf8'));
  if (k.asymmetricKeyType !== 'ed25519') throw new Error('签名私钥不是 Ed25519');
  return k;
}
export const pubHex = key => createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex');
export function newKey() { const { privateKey: k } = generateKeyPairSync('ed25519'); return { b64: Buffer.from(k.export({ format: 'pem', type: 'pkcs8' })).toString('base64'), hex: pubHex(k) }; }

/** 返回已签名的文件内容 */
export function seal(role, kid, payload, key) {
  if (!ROLES[role] || !KID.test(kid)) throw new Error('签名角色或密钥编号不对');
  const b = Buffer.from(JSON.stringify(payload), 'utf8');
  const text = JSON.stringify({ kid, payload: b.toString('base64'), signature: sign(null, Buffer.concat([head(role, kid), b]), key).toString('base64') });
  if (Buffer.byteLength(text) > ROLES[role].max) throw new Error(`清单太大：${text.length} 字节`);
  return text;
}

/** 验签并核对通用字段，返回 { doc, sha, late }；keys 是 { 编号: 公钥十六进制 }。late：过期了，只能看不能据此安装 */
export function open(role, keys, text, now) {
  const r = ROLES[role], no = m => { throw new Error('清单不可用：' + m); };
  if (Buffer.byteLength(text) > r.max) no('太大');
  let o; try { o = JSON.parse(text); } catch { no('不是 JSON'); }
  if (!o || Object.keys(o).sort().join() !== 'kid,payload,signature' || Object.values(o).some(v => typeof v !== 'string')) no('外层格式不对');
  if (!KID.test(o.kid) || !Object.hasOwn(keys, o.kid)) no('不认识的密钥编号');
  if (!B64.test(o.payload) || !B64.test(o.signature)) no('编码不对');
  const b = Buffer.from(o.payload, 'base64'), s = Buffer.from(o.signature, 'base64');
  if (s.length !== 64 || !verify(null, Buffer.concat([head(role, o.kid), b]), spki(keys[o.kid]), s)) no('签名不对');
  const d = JSON.parse(b.toString('utf8'));
  // 我们自己写出的一定是紧凑格式。对不上说明有重复字段之类的歧义
  if (JSON.stringify(d) !== b.toString('utf8')) no('内层格式有歧义');
  if (d.kind !== r.kind || d.schema !== r.schema || d.channel !== 'stable') no('种类或版本不对');
  if (!Number.isSafeInteger(d.serial) || d.serial < 1 || ![d.issuedAt, d.expiresAt].every(Number.isSafeInteger)) no('序号或时间不对');
  if (d.issuedAt > now + 600) no('签发时间在未来');
  if (d.expiresAt <= d.issuedAt || d.expiresAt - d.issuedAt > r.days * 86400) no('有效期不对');
  return { doc: d, sha: sha(b), late: d.expiresAt <= now };
}

/** 去掉每次签发都会变的字段，用来判断内容有没有变 */
export const body = d => { const { serial, issuedAt, expiresAt, ...x } = d; return x; };
/** 接着上一份签发下一份；内容没变、离过期还远时返回 null */
export function next(role, prev, content, now, serial, force = false) {
  const r = ROLES[role];
  if (prev && !force && JSON.stringify(body(prev)) === JSON.stringify(body({ kind: r.kind, schema: r.schema, channel: 'stable', ...content })) && prev.expiresAt - now > r.renew * 86400) return null;
  return { kind: r.kind, schema: r.schema, channel: 'stable', serial, issuedAt: now, expiresAt: now + r.days * 86400, ...content };
}
