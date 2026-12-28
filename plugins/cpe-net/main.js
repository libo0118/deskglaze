'use strict';

// CPE Monitor (long-poll data-saving subscription) + AX6000 MaoFan (on-demand host traffic)
// Auto-shows only when attached to the office 192.168.6.0/24 network; hides & pauses elsewhere.

let cfg = Object.assign({}, desk.settings || {});
let inOffice = false;
let panelOpen = false;
let activeTab = 'overview'; // 'overview' | 'hosts' | 'sms'
let hostRange = 'today';    // 'today' | 'week'
let smsFilter = 'otp';      // 'otp' | 'all'

let summary = null;
let lastRev = 0;
let initialized = false;
let lastOtpId = Number(desk.storage.get('lastOtpId', 0)) || 0;
let dismissedOtpId = Number(desk.storage.get('dismissedOtpId', 0)) || 0;
let otpHighlightUntil = 0;
let otpHighlightCode = '';
let otpHighlightId = 0;
let otpTimer = null;
let dismissTimer = null;

let maofan = null;
let maofanAt = 0;
let maofanBusy = false;
let maofanErr = '';

let smsItems = [];
let smsAt = 0;
let smsBusy = false;
let smsErr = '';

let copiedTag = '';
let copiedTimer = null;
let subRunning = false;
let subGen = 0;
let backOffMs = 5000;
let panelTimer = null;

function cfgStr(key, def) {
  const v = cfg[key];
  return (v == null || String(v).trim() === '') ? def : String(v).trim();
}
function cfgBool(key, def) {
  const v = cfg[key];
  if (v == null || v === '') return def;
  const s = String(v).trim().toLowerCase();
  return s === '1' || s === 'true' || s === 'yes';
}
function cfgBarStyle() {
  const v = String(cfg.bar_style ?? '0').trim();
  if (v === '1' || v === '余量+尾号') return 1;
  if (v === '2' || v === '余量+速率') return 2;
  return 0;
}
function cfgOtpTtlSec() {
  const n = Number(cfg.otp_ttl_min);
  const mins = (Number.isFinite(n) && n >= 1 && n <= 60) ? n : 5;
  return mins * 60;
}
function isOtpActive(otp) {
  if (!otp || !otp.id || !otp.code) return false;
  if (Number(otp.id) <= dismissedOtpId) return false;
  const rxAt = Number(otp.received_at) || 0;
  if (rxAt <= 0) return false;
  const ageSec = Math.floor(Date.now() / 1000) - rxAt;
  return ageSec >= -60 && ageSec <= cfgOtpTtlSec();
}
function dismissOtp(otpId) {
  const id = Number(otpId) || 0;
  if (id > dismissedOtpId) {
    dismissedOtpId = id;
    desk.storage.set('dismissedOtpId', dismissedOtpId);
  }
  if (id > 0 && id >= otpHighlightId) {
    otpHighlightUntil = 0;
    otpHighlightCode = '';
    otpHighlightId = 0;
    if (otpTimer) { clearTimeout(otpTimer); otpTimer = null; }
    renderBar();
  }
}
function cleanUrl(u, def) {
  const s = cfgStr(u, def).replace(/[\r\n"'`\\|&;<>^$]/g, '').replace(/\/+$/, '');
  return /^https?:\/\/[A-Za-z0-9._:\-\[\]]+/.test(s) ? s : def;
}
function cleanHost(key, def) {
  const s = cfgStr(key, def).replace(/[^A-Za-z0-9._@-]/g, '');
  return s || def;
}

function fmtBytes(n, compact) {
  const v = Number(n) || 0;
  if (v <= 0) return compact ? '0M' : '0 B';
  const GB = 1024 * 1024 * 1024;
  const MB = 1024 * 1024;
  const KB = 1024;
  if (v >= GB) {
    const g = v / GB;
    if (compact) return (g >= 100 ? g.toFixed(0) : g.toFixed(1)) + 'G';
    return (g >= 100 ? g.toFixed(1) : g.toFixed(2)) + ' GB';
  }
  if (v >= MB) {
    const m = v / MB;
    if (compact) return (m >= 10 ? m.toFixed(0) : m.toFixed(1)) + 'M';
    return (m >= 100 ? m.toFixed(0) : m.toFixed(1)) + ' MB';
  }
  if (v >= KB) {
    const k = v / KB;
    return compact ? k.toFixed(0) + 'K' : k.toFixed(0) + ' KB';
  }
  return v + ' B';
}

function fmtSpeed(bps, compact) {
  const v = Number(bps) || 0;
  if (v < 1024) return compact ? '0K' : (v > 0 ? v + ' B/s' : '0 K/s');
  const MB = 1024 * 1024;
  if (v >= MB) return (v / MB).toFixed(1) + (compact ? 'M' : ' MB/s');
  const k = v / 1024;
  return (k >= 100 ? k.toFixed(0) : k.toFixed(1)) + (compact ? 'K' : ' KB/s');
}

function shortTime(t) {
  if (!t) return '';
  // "2026/12/23 11:08:23" -> "12/23 11:08"
  const m = String(t).match(/(\d{2})[\/-](\d{2})\s+(\d{2}:\d{2})/);
  return m ? `${m[1]}/${m[2]} ${m[3]}` : String(t).slice(0, 16);
}

function shortAccess(a) {
  if (!a) return '未知';
  if (a.includes('5 GHz')) return 'Wi-Fi 5G';
  if (a.includes('2.4')) return 'Wi-Fi 2.4G';
  if (a.includes('有线')) return '有线';
  return a.slice(0, 10);
}

function trimText(s, max) {
  const clean = String(s || '').replace(/\s+/g, ' ').trim();
  return clean.length > max ? clean.slice(0, max) + '…' : clean;
}

function signalGlyph(level) {
  switch (String(level || '')) {
    case '5': case '4': return 'E870';
    case '3': return 'E86F';
    case '2': return 'E86E';
    case '1': return 'E86D';
    default: return 'E870';
  }
}

function hostIcon(ic) {
  switch (String(ic || '').toLowerCase()) {
    case 'laptop': return 'E7F8';
    case 'phone': return 'E8EA';
    case 'desktop': return 'E977';
    case 'docker': case 'server': return 'E753';
    case 'router': return 'E968';
    case 'camera': return 'E722';
    default: return 'E839';
  }
}

function setCopiedFeedback(tag) {
  copiedTag = tag;
  if (copiedTimer) clearTimeout(copiedTimer);
  copiedTimer = setTimeout(() => {
    copiedTag = '';
    if (panelOpen) renderPanel();
  }, 2400);
  if (panelOpen) renderPanel();
}

async function copyAscii(val, tag) {
  const safe = String(val || '').trim();
  if (!safe || !/^[0-9A-Za-z+*._ -]+$/.test(safe)) return;
  try {
    // Pure ASCII safe copy without trailing newline
    const clean = safe.replace(/[^0-9A-Za-z+*._-]/g, '');
    await desk.run(`cmd.exe /c "<nul set /p=${clean}|clip.exe"`, { timeout: 4 });
    if (tag) setCopiedFeedback(tag);
  } catch {}
}

// Stage 1 zero-traffic local kernel route table check (~15ms, 0 network packets)
async function checkOfficeSubnet() {
  const prefix = (cfg.office_subnet == null ? '192.168.6.' : String(cfg.office_subnet)).trim();
  if (!prefix) return true;
  if (!/^[0-9.]+$/.test(prefix)) return false;
  const net = prefix.endsWith('.') ? prefix + '0' : prefix;
  try {
    const out = await desk.run(`route.exe print -4 ${net}`, { timeout: 4 });
    if (!out) return false;
    const esc = prefix.replace(/\./g, '\\.');
    const hostRe = new RegExp(`\\b${esc}(?!0\\b|255\\b)\\d{1,3}\\b`);
    const lines = out.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].includes(net) && hostRe.test(lines[i])) return true;
    }
    return false;
  } catch {
    return false;
  }
}

async function curlJson(url, timeoutSec) {
  const maxT = Math.max(3, Math.min(52, timeoutSec || 8));
  const cmd = `curl.exe -sS --connect-timeout 3 --max-time ${maxT} -w "\\n__CODE__%{http_code}" "${url}"`;
  const raw = await desk.run(cmd, { timeout: maxT + 5 });
  const marker = '\n__CODE__';
  const idx = raw.lastIndexOf(marker);
  if (idx < 0) throw new Error('bad curl response');
  const body = raw.slice(0, idx).trim();
  const code = parseInt(raw.slice(idx + marker.length).trim(), 10) || 0;
  if (code === 204) return { code: 204, data: null };
  if (code < 200 || code >= 300) throw new Error('HTTP ' + code);
  return { code, data: body ? JSON.parse(body) : null };
}

function handleSummaryUpdate(data) {
  if (!data || typeof data !== 'object') return;
  summary = data;
  if (data.rev) lastRev = Number(data.rev) || lastRev;

  const otp = data.latest_otp;
  if (otp && otp.id && otp.code) {
    if (!initialized) {
      // First load after boot: only trigger alert if OTP is genuinely brand new (<90s old and > stored id)
      const ageSec = Math.floor(Date.now() / 1000) - (Number(otp.received_at) || 0);
      if (otp.id > lastOtpId && ageSec >= 0 && ageSec <= 90) {
        triggerNewOtp(otp);
      } else if (otp.id > lastOtpId) {
        lastOtpId = otp.id;
        desk.storage.set('lastOtpId', lastOtpId);
      }
    } else if (otp.id > lastOtpId) {
      triggerNewOtp(otp);
    }
  }
  initialized = true;
  renderBar();
  if (panelOpen) renderPanel();
}

function triggerNewOtp(otp) {
  lastOtpId = otp.id;
  desk.storage.set('lastOtpId', lastOtpId);
  otpHighlightCode = String(otp.code || '').trim();
  otpHighlightId = Number(otp.id) || 0;
  const ttlMs = Math.min(cfgOtpTtlSec(), 300) * 1000;
  const rxMs = (Number(otp.received_at) || Math.floor(Date.now() / 1000)) * 1000;
  const remainMs = Math.max(10000, Math.min(ttlMs, (rxMs + cfgOtpTtlSec() * 1000) - Date.now()));
  otpHighlightUntil = Date.now() + remainMs;
  if (otpTimer) clearTimeout(otpTimer);
  otpTimer = setTimeout(() => {
    otpHighlightUntil = 0;
    otpHighlightCode = '';
    otpHighlightId = 0;
    renderBar();
    if (panelOpen) renderPanel();
  }, remainMs + 500);

  const autoCopy = cfgBool('auto_copy_otp', true);
  if (autoCopy && otpHighlightCode) {
    copyAscii(otpHighlightCode, '');
  }
  if (cfgBool('otp_notify', true) && otpHighlightCode) {
    const sender = otp.sender || otp.phone || 'CPE 短信';
    desk.notify({
      title: `验证码 ${otpHighlightCode}`,
      sub: autoCopy ? `${sender} · 已自动复制` : `${sender} · 点击顶栏面板复制`,
      icon: 'E8D7',
    });
  }
}

function renderBar() {
  if (!inOffice || !summary) {
    desk.bar(null);
    return;
  }
  const now = Date.now();
  if (otpHighlightCode && now < otpHighlightUntil) {
    desk.bar({
      text: otpHighlightCode,
      icon: 'E8D7',
      color: '34C759',
    });
    return;
  }

  let text = '';
  if (summary.quota_bytes > 0) {
    const rem = fmtBytes(summary.remain_bytes, true);
    const style = cfgBarStyle();
    if (style === 1 && summary.phone_tail) {
      text = `${summary.phone_tail} · 余${rem}`;
    } else if (style === 2) {
      text = `余${rem} ↓${fmtSpeed(summary.speed_rx, true)}`;
    } else {
      text = `余${rem}`;
    }
  } else if (summary.today_bytes > 0) {
    text = `今${fmtBytes(summary.today_bytes, true)}`;
  } else {
    text = summary.state === 'watching' ? '5G' : 'CPE';
  }

  const barObj = {
    text,
    icon: signalGlyph(summary.signal_level),
  };
  if (summary.quota_exceeded) barObj.color = 'FF453A';
  else if (summary.reserve_warn || (summary.used_pct >= 85 && summary.quota_bytes > 0)) barObj.color = 'FF9F0A';

  desk.bar(barObj);
}

function buildDailyChart() {
  const W = 348, H = 78;
  if (!maofan || !Array.isArray(maofan.daily) || maofan.daily.length === 0) return null;
  const vals = maofan.daily.map(p => (Number(p[0]) || 0) + (Number(p[1]) || 0));
  const dates = Array.isArray(maofan.dates) ? maofan.dates : [];
  const maxV = Math.max(1, ...vals);
  const n = vals.length;
  const step = W / n;
  const barW = Math.min(26, Math.max(14, step * 0.5));
  const topY = 18, botY = 60, span = botY - topY;
  const labelW = Math.floor(step);
  const draw = [];
  draw.push(`line 0 ${botY} ${W} ${botY} 1 track`);
  for (let i = 0; i < n; i++) {
    const cx = (i + 0.5) * step;
    const bh = Math.max(3, Math.round((vals[i] / maxV) * span));
    const y = botY - bh;
    const isLast = i === n - 1;
    draw.push(`rect ${Math.round(cx - barW / 2)} ${y} ${Math.round(barW)} ${bh} 4 ${isLast ? 'accent' : 'fg2'}`);
    draw.push(`text ${Math.round(cx - labelW / 2)} ${Math.max(0, y - 15)} ${labelW} 13 9.5 c ${isLast ? 'accent' : 'fg2'} ${fmtBytes(vals[i], true)}`);
    const d = dates[i] ? String(dates[i]).slice(5).replace('-', '/') : '';
    if (d) draw.push(`text ${Math.round(cx - labelW / 2)} ${botY + 3} ${labelW} 13 9.5 c fg2 ${d}`);
  }
  return { tag: 'canvas', size: H, w: W, draw };
}

function renderPanel() {
  if (!inOffice) {
    desk.panel([{ tag: 'text', text: '当前不在办公室 6.1 网段，已自动休眠省流量', dim: true }]);
    return;
  }
  const s = summary;
  const cpeUrl = cleanUrl('cpe_url', 'http://10.89.89.101:8090');
  const routerUrl = cleanUrl('router_url', 'http://192.168.6.1');
  const ui = [];

  // 1. Header: Active SIM Phone Number & Carrier/5G badge
  const phoneLabel = s && s.phone ? s.phone : '未读取号码';
  const netBadge = s ? [s.carrier, s.rat, s.band].filter(Boolean).join(' ') : '连接中…';
  ui.push({ tag: 'title', text: '5G CPE · 局域网流量', right: netBadge });

  if (s) {
    const rfParts = [];
    if (s.alias) rfParts.push(s.alias);
    if (s.has_rsrp) rfParts.push(`RSRP ${Math.round(s.rsrp)}dBm`);
    if (s.has_sinr) rfParts.push(`SINR ${Math.round(s.sinr)}dB`);
    ui.push({
      tag: 'row',
      icon: 'E8EA',
      text: `当前卡号  ${phoneLabel}`,
      sub: rfParts.join(' · ') || '点击复制卡号',
      right: copiedTag === 'phone' ? '✓ 已复制' : (s.phone ? '复制' : ''),
      act: s.phone ? 'copy_phone' : '',
      bold: true,
    });
  }

  // 2. Segmented Tab Switcher
  const tabMap = { overview: '概览', hosts: '主机流量', sms: '验证码' };
  ui.push({
    tag: 'select',
    options: ['概览', '主机流量', '验证码'],
    value: tabMap[activeTab],
    act: 'tab',
  });

  if (activeTab === 'overview') {
    // Latest OTP card row: show ONLY while unexpired AND not manually copied/dismissed
    if (s && s.latest_otp && isOtpActive(s.latest_otp)) {
      const otp = s.latest_otp;
      const fresh = otpHighlightCode === otp.code && Date.now() < otpHighlightUntil;
      const justCopied = copiedTag === 'otp_ov:' + otp.id;
      ui.push({
        tag: 'row',
        icon: 'E8D7',
        text: `最新验证码  ${otp.code}`,
        sub: `${otp.sender || otp.phone || '短信'} · ${shortTime(otp.time)}`,
        right: justCopied ? '✓ 已复制' : '点击复制',
        act: `copy_ov_otp:${otp.id}:${otp.code}`,
        color: fresh ? '34C759' : undefined,
        bold: true,
      });
    }

    // Monthly Quota Progress Bar
    if (s && s.quota_bytes > 0) {
      const pct = Math.min(100, Math.max(0, Math.round(Number(s.used_pct) || 0)));
      const barItem = {
        tag: 'bar',
        text: `剩余 ${fmtBytes(s.remain_bytes)}`,
        right: `已用 ${s.used_pct}%${s.days_left ? ` · 剩${s.days_left}天` : ''}`,
        value: pct,
      };
      if (s.quota_exceeded) barItem.color = 'FF453A';
      else if (s.reserve_warn || pct >= 85) barItem.color = 'FF9F0A';
      ui.push(barItem);

      const meta = [
        `已用 ${fmtBytes(s.used_bytes)} / ${fmtBytes(s.quota_bytes)}`,
        s.daily_avg > 0 ? `日均 ${fmtBytes(s.daily_avg)}` : '',
        s.next_reset ? `${s.next_reset}重置` : '',
      ].filter(Boolean).join(' · ');
      ui.push({ tag: 'text', text: meta, dim: true });
    } else if (s) {
      ui.push({ tag: 'text', text: `本月已用 ${fmtBytes(s.used_bytes)}（尚未在 CPE Monitor 校准套餐上限）`, dim: true });
    }

    // Dual-column real-time stats (CPE + 6.1 AX6000)
    const cpeCol = [
      { tag: 'text', text: `CPE 今日  ${s ? fmtBytes(s.today_bytes) : '--'}`, bold: true },
      { tag: 'text', text: s ? `↓${fmtSpeed(s.speed_rx)}  ↑${fmtSpeed(s.speed_tx)}` : '--', dim: true },
    ];
    const rCol = maofan
      ? [
          { tag: 'text', text: `6.1 主机  ${maofan.online} 台在线`, bold: true },
          { tag: 'text', text: `${maofan.conns} 连接 · ${Math.round(maofan.temp || 0)}°C · ${Number(maofan.cpu || 0).toFixed(0)}%`, dim: true },
        ]
      : [
          { tag: 'text', text: '6.1 主机', bold: true },
          { tag: 'text', text: maofanBusy ? '正在同步…' : (maofanErr || '点击刷新'), dim: true },
        ];
    ui.push({ tag: 'columns', items: [cpeCol, rCol] });

    // 7-day LAN traffic chart from 6.1 MaoFan
    const chart = buildDailyChart();
    if (chart) {
      ui.push({ tag: 'text', text: '6.1 近 7 天全网流量', dim: true });
      ui.push(chart);
    }

    // Bottom quick buttons
    ui.push({
      tag: 'columns',
      items: [
        [{ tag: 'button', text: '立即刷新', icon: 'E72C', act: 'refresh_all' }],
        [{ tag: 'button', text: 'CPE 面板', icon: 'E8A7', open: cpeUrl }],
        [{ tag: 'button', text: '6.1 毛饭', icon: 'E968', open: routerUrl }],
      ],
    });
  } else if (activeTab === 'hosts') {
    const rLabel = hostRange === 'week' ? '近 7 天' : '今日流量';
    ui.push({
      tag: 'select',
      options: ['今日流量', '近 7 天'],
      value: rLabel,
      act: 'host_range',
    });

    if (!maofan) {
      ui.push({ tag: 'text', text: maofanBusy ? '正在通过 6.1 毛饭获取各主机流量…' : (maofanErr || '暂无 6.1 数据，点下方刷新重试'), dim: true });
    } else {
      const list = (maofan.hosts || []).slice().sort((a, b) => {
        const ta = hostRange === 'week' ? (a.wrx + a.wtx) : (a.trx + a.ttx);
        const tb = hostRange === 'week' ? (b.wrx + b.wtx) : (b.trx + b.ttx);
        if (tb !== ta) return tb - ta;
        if (a.online !== b.online) return a.online ? -1 : 1;
        return (b.conns || 0) - (a.conns || 0);
      });
      const totalBytes = list.reduce((acc, h) => acc + (hostRange === 'week' ? (h.wrx + h.wtx) : (h.trx + h.ttx)), 0);
      ui.push({
        tag: 'text',
        text: `在线 ${maofan.online} 台 · 离线 ${maofan.offline} 台 · ${rLabel}合计 ${fmtBytes(totalBytes)}`,
        dim: true,
      });

      const shown = list.filter(h => h.online || (hostRange === 'week' ? (h.wrx + h.wtx) : (h.trx + h.ttx)) > 0).slice(0, 8);
      for (const h of shown) {
        const rx = hostRange === 'week' ? h.wrx : h.trx;
        const tx = hostRange === 'week' ? h.wtx : h.ttx;
        const tot = rx + tx;
        const subParts = [h.ip || '-', shortAccess(h.access)];
        if (h.online && h.conns > 0) subParts.push(`${h.conns}连接`);
        else if (!h.online) subParts.push('离线');
        if (tot > 0) subParts.push(`↓${fmtBytes(rx, true)} ↑${fmtBytes(tx, true)}`);
        ui.push({
          tag: 'row',
          icon: hostIcon(h.icon),
          text: `${h.online ? '● ' : '○ '}${h.name}`,
          sub: subParts.join(' · '),
          right: tot > 0 ? fmtBytes(tot) : (h.online ? '在线' : '0 B'),
          dim: !h.online && tot === 0,
          open: routerUrl,
        });
      }
      if (shown.length === 0) {
        ui.push({ tag: 'text', text: '暂无活跃主机流量记录', dim: true });
      }
    }

    ui.push({
      tag: 'columns',
      items: [
        [{ tag: 'button', text: maofanBusy ? '刷新中…' : '刷新主机', icon: 'E72C', act: 'refresh_hosts' }],
        [{ tag: 'button', text: '打开 6.1 后台', icon: 'E8A7', open: routerUrl }],
      ],
    });
  } else if (activeTab === 'sms') {
    const fLabel = smsFilter === 'all' ? '全部短信' : '仅验证码';
    ui.push({
      tag: 'select',
      options: ['仅验证码', '全部短信'],
      value: fLabel,
      act: 'sms_filter',
    });

    if (smsBusy && smsItems.length === 0) {
      ui.push({ tag: 'text', text: '正在加载短信列表…', dim: true });
    } else if (smsErr && smsItems.length === 0) {
      ui.push({ tag: 'text', text: smsErr, dim: true });
    } else if (smsItems.length === 0) {
      ui.push({ tag: 'text', text: '暂无短信记录', dim: true });
    } else {
      for (const m of smsItems.slice(0, 6)) {
        const hasOtp = !!(m.otp_code && String(m.otp_code).trim());
        const code = hasOtp ? String(m.otp_code).trim() : '';
        ui.push({
          tag: 'row',
          icon: hasOtp ? 'E8D7' : 'E8BD',
          text: hasOtp ? `${code}  ·  ${m.sender || m.phone || '验证码'}` : (m.sender || m.phone || '短信通知'),
          sub: `${shortTime(m.sms_time)} · ${trimText(m.content, 44)}`,
          right: hasOtp ? (copiedTag === 'otp:' + code ? '✓ 已复制' : '复制') : (m.phone || ''),
          act: hasOtp ? `copy_sms_otp:${m.id || 0}:${code}` : '',
          bold: hasOtp,
        });
      }
    }

    ui.push({
      tag: 'columns',
      items: [
        [{ tag: 'button', text: smsBusy ? '刷新中…' : '刷新短信', icon: 'E72C', act: 'refresh_sms' }],
        [{ tag: 'button', text: '打开 CPE 面板', icon: 'E8A7', open: cpeUrl }],
      ],
    });
  }

  desk.panel(ui);
}

async function fetchSummaryNow() {
  const cpeUrl = cleanUrl('cpe_url', 'http://10.89.89.101:8090');
  const mask = cfgBool('mask_phone', true) ? '1' : '0';
  const r = await curlJson(`${cpeUrl}/api/widget/summary?mask=${mask}`, 6);
  if (r.data) handleSummaryUpdate(r.data);
}

async function fetchMaofan(force) {
  if (!inOffice || maofanBusy) return;
  if (!force && maofan && Date.now() - maofanAt < 10000) return;
  maofanBusy = true;
  maofanErr = '';
  if (panelOpen) renderPanel();
  try {
    const sshAlias = cleanHost('router_ssh', 'ax6000');
    const ucodeExpr = "import * as u from 'ubus';let s=u.connect().call('maofan','snapshot',{history:false});let a=s.accounting||{},td=a.today||{},wt=a.totals||{},hs=[],sn={};let f=(l,o)=>{for(let x in(l||[])){let m=lc(x.mac||'');if(!m||sn[m])continue;sn[m]=1;let t=td[m]||{},w=wt[m]||{};push(hs,{name:x.name||x.hostname||x.ip||m,ip:x.ip||'',icon:x.icon||'',access:x.access||'',online:!!o,conns:x.conns||0,trx:t.rx||0,ttx:t.tx||0,wrx:w.rx||0,wtx:w.tx||0});}};f(s.clients,1);f(s.offline_clients,0);let ts=s.traffic_stats||{};print(sprintf('%J', {cpu:s.cpu_percent,temp:s.temperature,conns:(s.connections||{}).count||0,rate:s.latest_rate||{},online:length(s.clients||[]),offline:length(s.offline_clients||[]),dates:ts.dates||[],daily:ts.daily||[],hosts:hs}));";
    const out = await desk.run(`ssh.exe -o BatchMode=yes -o ConnectTimeout=3 ${sshAlias} "ucode -e \\"${ucodeExpr}\\""`, { timeout: 8 });
    const parsed = JSON.parse(String(out || '').trim());
    maofan = parsed;
    maofanAt = Date.now();
    maofanErr = '';
  } catch (e) {
    maofanErr = '6.1 获取失败（检查 ssh ax6000）';
  } finally {
    maofanBusy = false;
    if (panelOpen) renderPanel();
  }
}

async function fetchSms(force) {
  if (!inOffice || smsBusy) return;
  if (!force && smsItems.length > 0 && Date.now() - smsAt < 8000) return;
  smsBusy = true;
  smsErr = '';
  if (panelOpen) renderPanel();
  try {
    const cpeUrl = cleanUrl('cpe_url', 'http://10.89.89.101:8090');
    const q = smsFilter === 'all' ? '' : 'filter=otp&';
    const r = await curlJson(`${cpeUrl}/api/sms?${q}page_size=8`, 6);
    if (r.data && Array.isArray(r.data.items)) {
      smsItems = r.data.items;
      smsAt = Date.now();
      smsErr = '';
    }
  } catch {
    smsErr = '短信拉取失败';
  } finally {
    smsBusy = false;
    if (panelOpen) renderPanel();
  }
}

function enterOfflineState() {
  if (!inOffice && !summary) return;
  inOffice = false;
  summary = null;
  lastRev = 0;
  otpHighlightUntil = 0;
  otpHighlightCode = '';
  stopPanelTimer();
  desk.bar(null);
  if (panelOpen) renderPanel();
}

// Main data-saving subscription loop:
// - Outside 192.168.6.0/24: purely local route check every 10s (0 network bytes, hidden on top bar)
// - Inside 192.168.6.0/24: long-poll /api/widget/wait?since=<rev>&wait=45 (0 bytes on 204 idle, <100ms push on OTP)
async function subscriptionLoop(gen) {
  while (gen === subGen) {
    const onLan = await checkOfficeSubnet();
    if (gen !== subGen) return;

    if (!onLan) {
      enterOfflineState();
      backOffMs = 5000;
      await sleep(10000);
      continue;
    }

    const cpeUrl = cleanUrl('cpe_url', 'http://10.89.89.101:8090');
    const mask = cfgBool('mask_phone', true) ? '1' : '0';

    try {
      if (!inOffice || lastRev === 0) {
        const r = await curlJson(`${cpeUrl}/api/widget/summary?mask=${mask}`, 5);
        if (gen !== subGen) return;
        if (r.data) {
          inOffice = true;
          backOffMs = 5000;
          handleSummaryUpdate(r.data);
          continue;
        }
      } else {
        // Long-poll wait up to 45s (returns 204 zero-body if nothing changed; instant 200 on OTP / >=100 MiB delta)
        const r = await curlJson(`${cpeUrl}/api/widget/wait?since=${lastRev}&wait=45&mask=${mask}`, 50);
        if (gen !== subGen) return;
        backOffMs = 5000;
        if (r.code === 200 && r.data) {
          handleSummaryUpdate(r.data);
        }
      }
    } catch {
      if (gen !== subGen) return;
      // Re-check immediately whether we left the office network
      const stillOnLan = await checkOfficeSubnet();
      if (gen !== subGen) return;
      if (!stillOnLan) {
        enterOfflineState();
        backOffMs = 5000;
        await sleep(8000);
        continue;
      }
      // Still on 192.168.6.x (or cafe sharing 192.168.6.x): hide if never verified, or back off cleanly
      if (!inOffice) {
        desk.bar(null);
      }
      await sleep(backOffMs);
      backOffMs = Math.min(30000, backOffMs * 2);
    }
  }
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms));
}

function startSubscription() {
  subGen++;
  subRunning = true;
  subscriptionLoop(subGen);
}

function startPanelTimer() {
  stopPanelTimer();
  panelTimer = setInterval(() => {
    if (!panelOpen || !inOffice) return;
    fetchSummaryNow().catch(() => {});
    if (activeTab === 'overview' || activeTab === 'hosts') fetchMaofan(false);
    if (activeTab === 'sms') fetchSms(false);
  }, 15000);
}

function stopPanelTimer() {
  if (panelTimer) {
    clearInterval(panelTimer);
    panelTimer = null;
  }
}

// Fast office-exit detector while idle inside long-poll (pure local check every 15s, 0 network traffic)
setInterval(async () => {
  if (!inOffice) return;
  const ok = await checkOfficeSubnet();
  if (!ok) {
    enterOfflineState();
    startSubscription();
  }
}, 15000);

desk.on('show', () => {
  panelOpen = true;
  renderPanel();
  if (!inOffice) return;
  // On-demand refresh only when panel is opened
  fetchSummaryNow().catch(() => {});
  fetchMaofan(false);
  if (activeTab === 'sms') fetchSms(false);
  startPanelTimer();
});

desk.on('hide', () => {
  panelOpen = false;
  stopPanelTimer();
});

desk.on('act', ({ act, text }) => {
  if (act === 'tab') {
    if (text === '主机流量') activeTab = 'hosts';
    else if (text === '验证码') activeTab = 'sms';
    else activeTab = 'overview';
    renderPanel();
    if (activeTab === 'hosts') fetchMaofan(false);
    if (activeTab === 'sms') fetchSms(false);
    return;
  }
  if (act === 'host_range') {
    hostRange = text === '近 7 天' ? 'week' : 'today';
    renderPanel();
    return;
  }
  if (act === 'sms_filter') {
    const next = text === '全部短信' ? 'all' : 'otp';
    if (next !== smsFilter) {
      smsFilter = next;
      smsItems = [];
      fetchSms(true);
    }
    renderPanel();
    return;
  }
  if (act === 'copy_phone' && summary && summary.phone) {
    copyAscii(summary.phone, 'phone');
    return;
  }
  if (act && act.startsWith('copy_ov_otp:')) {
    const rest = act.slice('copy_ov_otp:'.length);
    const sep = rest.indexOf(':');
    const id = sep > 0 ? Number(rest.slice(0, sep)) : 0;
    const code = sep > 0 ? rest.slice(sep + 1) : rest;
    copyAscii(code, 'otp_ov:' + id);
    if (dismissTimer) clearTimeout(dismissTimer);
    dismissTimer = setTimeout(() => {
      dismissOtp(id);
      if (panelOpen) renderPanel();
    }, 1000);
    return;
  }
  if (act && act.startsWith('copy_sms_otp:')) {
    const rest = act.slice('copy_sms_otp:'.length);
    const sep = rest.indexOf(':');
    const id = sep > 0 ? Number(rest.slice(0, sep)) : 0;
    const code = sep > 0 ? rest.slice(sep + 1) : rest;
    copyAscii(code, 'otp:' + code);
    if (id > 0) dismissOtp(id);
    return;
  }
  if (act && act.startsWith('copy_otp:')) {
    const code = act.slice('copy_otp:'.length);
    copyAscii(code, 'otp:' + code);
    return;
  }
  if (act === 'refresh_all') {
    fetchSummaryNow().catch(() => {});
    fetchMaofan(true);
    if (activeTab === 'sms') fetchSms(true);
    return;
  }
  if (act === 'refresh_hosts') {
    fetchMaofan(true);
    return;
  }
  if (act === 'refresh_sms') {
    fetchSms(true);
    return;
  }
});

desk.on('settings', next => {
  cfg = Object.assign({}, next || {});
  lastRev = 0; // force re-fetch with new mask_phone / url / subnet
  renderBar();
  if (panelOpen) renderPanel();
  startSubscription();
});

// Start hidden until office subnet & CPE Monitor are verified
desk.bar(null);
startSubscription();
