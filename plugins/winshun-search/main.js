// 聚焦搜索（DeskGlaze api=7）：居中悬浮面板 + 顶栏入口 + 启动台搜索联动
const WS = '"D:\\software\\WinShun\\bin\\ws.exe"';
const MODES = [
  { id: 'find', label: '文件名' },
  { id: 'grep', label: '全文' },
  { id: 'recent', label: '最近' },
  { id: 'clip', label: '剪贴板' },
];
const NOISE_RE = /(\\User Data\\|\\IndexedDB\\|\\EBWebView\\|\\db_storage\\|\\msg\\attach\\|Cache\\|\\AppData\\Local\\Temp\\|\\\.git\\|\.(tmp|ldb|wal|shm|log|db|db-wal|db-shm|material|journal|dat|rfidx)$)/i;
const DOC_EXTS = 'pdf,docx,xlsx,pptx,doc,xls,ppt,md,txt,png,jpg,jpeg,zip,7z,exe,rs,py,ts,js';

let mode = desk.settings.mode || 'find';
let query = '';
let rows = [];
let status = '';
let reqSeq = 0;
let busy = false;

const limit = () => Math.max(6, Math.min(20, Number(desk.settings.limit) || 12));
const modeLabel = id => (MODES.find(m => m.id === id) || MODES[0]).label;
const modeByLabel = lbl => (MODES.find(m => m.label === lbl) || MODES[0]).id;

function cleanArg(s) {
  return String(s || '').replace(/[\r\n\t\0"]/g, ' ').trim();
}

function baseName(p) {
  const parts = String(p || '').split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

function dirName(p) {
  const s = String(p || '');
  const idx = Math.max(s.lastIndexOf('\\'), s.lastIndexOf('/'));
  return idx > 0 ? s.slice(0, idx) : '';
}

function fmtSize(n) {
  if (typeof n !== 'number' || !Number.isFinite(n) || n < 0) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1048576).toFixed(1)} MB`;
  return `${(n / 1073741824).toFixed(2)} GB`;
}

function fmtTime(iso) {
  if (!iso) return '';
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(String(iso));
  return m ? `${m[2]}-${m[3]} ${m[4]}:${m[5]}` : '';
}

function fileIcon(p, isFolder) {
  if (isFolder) return 'E8B7';
  const ext = (baseName(p).split('.').pop() || '').toLowerCase();
  if (['exe', 'lnk', 'msi', 'bat', 'cmd'].includes(ext)) return 'E74C';
  if (['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'md', 'txt', 'csv'].includes(ext)) return 'E8A5';
  if (['png', 'jpg', 'jpeg', 'webp', 'gif', 'svg', 'bmp', 'ico'].includes(ext)) return 'EB9F';
  if (['zip', '7z', 'rar', 'tar', 'gz'].includes(ext)) return 'F012';
  if (['rs', 'ts', 'tsx', 'js', 'mjs', 'py', 'c', 'cpp', 'h', 'cs', 'go', 'java', 'json', 'yaml', 'yml', 'toml', 'ini'].includes(ext)) return 'E943';
  if (['mp4', 'mkv', 'mov', 'avi', 'mp3', 'wav', 'flac'].includes(ext)) return 'E8B2';
  return 'E7C3';
}

function parseJsonArray(out) {
  for (const line of String(out || '').split(/\r?\n/)) {
    const t = line.trim();
    if (t.startsWith('[') && t.endsWith(']')) {
      try {
        const arr = JSON.parse(t);
        if (Array.isArray(arr)) return arr;
      } catch {}
    }
  }
  return [];
}

async function runWs(args, timeout = 5) {
  try {
    const out = await desk.run(`${WS} --encoding utf8 --json --no-start --wait 0 ${args}`, { timeout });
    return parseJsonArray(out);
  } catch (e) {
    const msg = String(e && e.message ? e.message : e);
    if (/exit\s*1\b|code\s*1\b|退出.*1\b/i.test(msg)) return [];
    throw e;
  }
}

function updateBar() {
  if (desk.settings.style === 'box') {
    desk.bar({ text: '聚焦搜索…', icon: 'E721', box: 144 });
  } else {
    desk.bar({ text: '', icon: 'E721' });
  }
}

function renderPanel() {
  const ph =
    mode === 'grep'
      ? '输入关键词检索文档与代码全文（Word / Excel / PPT / PDF）…'
      : mode === 'recent'
        ? '过滤最近修改的文件（支持拼音）…'
        : mode === 'clip'
          ? '过滤剪贴板历史…'
          : '搜索文件名、拼音或 ext:pdf（/ 开头搜全文，>clip 看剪贴板）…';

  const ui = [
    { tag: 'input', text: ph, act: 'q', live: true },
    {
      tag: 'select',
      options: MODES.map(m => m.label),
      value: modeLabel(mode),
      act: 'mode',
    },
  ];

  if (status) {
    ui.push({ tag: 'text', text: status, dim: true });
  }
  if (rows.length === 0) {
    ui.push({
      tag: 'row',
      text: busy ? '正在检索…' : query ? '没有找到匹配项' : '暂无最近文件',
      sub: query ? '可切换「全文」或使用拼音 / ext:扩展名 筛选' : '直接输入文件名、拼音或 /关键词 搜文档全文',
      icon: 'E721',
      dim: true,
    });
  } else {
    for (const r of rows) ui.push(r);
  }
  desk.panel(ui);
}

function toFileRow(item) {
  const p = item.path || '';
  const isDir = item.type === 'folder';
  const name = baseName(p);
  const loc = item.location
    ? item.location.kind === 'line'
      ? `第 ${item.location.line} 行`
      : item.location.kind === 'page'
        ? `第 ${item.location.page} 页`
        : ''
    : '';
  const snip = item.snippet ? String(item.snippet).replace(/[\r\n\t]+/g, ' ').trim() : '';
  const sub = snip ? `${loc ? loc + ' · ' : ''}${snip}` : dirName(p);
  const right = isDir ? '文件夹' : fmtSize(item.size) || fmtTime(item.modified);
  return {
    tag: 'row',
    text: name,
    sub: sub.slice(0, 80),
    right,
    icon: fileIcon(p, isDir),
    open: p,
    aux_icon: 'E838',
    aux_open: 'explorer.exe',
    aux_args: `/select,"${p}"`,
  };
}

function toClipRow(item) {
  const kind = item.kind || 'text';
  const raw = String(item.text || '').trim();
  const preview = raw ? raw.replace(/[\r\n\t]+/g, ' ').slice(0, 72) : kind === 'image' ? `[图片 ${item.width || ''}×${item.height || ''}]` : `[${kind}]`;
  const sub = `${item.source || '剪贴板'} · ${fmtTime(item.copied)}`;
  const row = {
    tag: 'row',
    text: preview,
    sub,
    right: item.pinned ? '置顶' : item.chars ? `${item.chars}字` : '',
    icon: kind === 'image' ? 'EB9F' : kind === 'files' ? 'E8B7' : 'E77F',
  };
  if (raw) row.copy = raw;
  return row;
}

async function doQuery() {
  const seq = ++reqSeq;
  const rawQ = query.trim();
  let effMode = mode;
  let q = rawQ;

  if (effMode === 'find' && q.startsWith('/')) {
    effMode = 'grep';
    q = q.slice(1).trim();
  } else if (q.toLowerCase() === '>clip') {
    effMode = 'clip';
    q = '';
  }

  busy = true;
  const n = limit();
  try {
    let data = [];
    if (effMode === 'clip') {
      data = await runWs(`-n ${n * 2} clip`, 4);
      if (q) {
        const low = q.toLowerCase();
        data = data.filter(x => String(x.text || '').toLowerCase().includes(low) || String(x.source || '').toLowerCase().includes(low));
      }
      if (seq !== reqSeq) return;
      rows = data.slice(0, n).map(toClipRow);
      status = rows.length ? `剪贴板 · ${rows.length} 条（回车复制）` : '';
    } else if (effMode === 'recent' || (!q && effMode === 'find')) {
      data = await runWs(`-l -n 150 recent`, 4);
      data = data.filter(x => x.path && !NOISE_RE.test(x.path));
      if (data.length < 6) {
        const docs = await runWs(`-l -n ${n * 2} --ext ${DOC_EXTS} recent`, 4);
        const seen = new Set(data.map(x => x.path));
        for (const d of docs) {
          if (d.path && !NOISE_RE.test(d.path) && !seen.has(d.path)) {
            seen.add(d.path);
            data.push(d);
          }
        }
      }
      if (q) {
        const low = q.toLowerCase();
        data = data.filter(x => x.path.toLowerCase().includes(low));
      }
      if (seq !== reqSeq) return;
      rows = data.slice(0, n).map(toFileRow);
      status = rows.length ? `最近文件 · ${rows.length} 项（回车打开 · Shift+回车定位）` : '';
    } else if (effMode === 'grep') {
      if (!q) {
        rows = [];
        status = '输入关键词检索文档与代码正文';
      } else {
        const safe = cleanArg(q);
        data = await runWs(`-n ${n} grep -- "${safe}"`, 8);
        if (seq !== reqSeq) return;
        rows = data.slice(0, n).map(toFileRow);
        status = rows.length ? `全文命中 · ${rows.length} 条（回车打开 · Shift+回车定位）` : '';
      }
    } else {
      const safe = cleanArg(q);
      data = await runWs(`-l -n ${n} find -- "${safe}"`, 5);
      if (seq !== reqSeq) return;
      rows = data.slice(0, n).map(toFileRow);
      status = rows.length ? `${rows.length} 项（回车打开 · Shift+回车定位）` : '';
    }
  } catch (e) {
    if (seq !== reqSeq) return;
    rows = [];
    status = `索引服务暂不可用：${String(e && e.message ? e.message : e).slice(0, 50)}`;
  } finally {
    if (seq === reqSeq) {
      busy = false;
      renderPanel();
    }
  }
}

// 启动台 / 应用面板搜索框联动文件检索
desk.on('search', async ({ q }) => {
  const s = cleanArg(q);
  if (s.length < 2) return [];
  try {
    const items = await runWs(`-l -n 6 find -- "${s}"`, 3);
    return items.slice(0, 6).map(it => ({
      text: baseName(it.path),
      sub: dirName(it.path),
      icon: fileIcon(it.path, it.type === 'folder'),
      open: it.path,
    }));
  } catch {
    return [];
  }
});

desk.on('show', () => {
  doQuery();
});

desk.on('input', ({ act, text }) => {
  if (act === 'q') {
    query = String(text || '');
    doQuery();
  }
});

desk.on('act', ({ act, text }) => {
  if (act === 'mode') {
    mode = modeByLabel(text);
    doQuery();
  } else if (act === 'refresh' || act === 'q') {
    if (act === 'q' && typeof text === 'string') query = text;
    doQuery();
  }
});

desk.on('set', () => {
  if (desk.settings.mode) mode = desk.settings.mode;
  updateBar();
  renderPanel();
});

updateBar();
renderPanel();
