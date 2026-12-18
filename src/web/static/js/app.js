// ═══════════════════════════════════════════════════════════════════
// GSMM Web UI — logica dell'applicazione (nessun framework, nessuna build)
// ═══════════════════════════════════════════════════════════════════
'use strict';

// ── Stato ────────────────────────────────────────────────────────────
const THEMES = ['dark', 'light', 'minecraft', 'ocean', 'contrast'];
const LS = { theme: 'gsmm-theme', lang: 'gsmm-lang', expert: 'gsmm-expert', page: 'gsmm-page', server: 'gsmm-server' };

let TOKEN = '';
let currentServer = null;   // nome del server selezionato
let serverList = [];
let serverConfig = null;    // /api/config del server selezionato
let isRunning = false;
let lastStats = null;
let players = null;         // ultimo /api/players
let props = {};             // server.properties caricato
let propsDirty = {};        // modifiche non salvate
let lastDiag = null;
let ws = null, wsIntentionalClose = false, wsAttempts = 0;
const cmdHistory = []; let cmdHistoryPos = -1;
const CONSOLE_MAX_LINES = 2000;

// ── Utilità ──────────────────────────────────────────────────────────
const $ = id => document.getElementById(id);

/** Escape HTML: tutto ciò che arriva da fonti esterne passa da qui. */
function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}
function icon(name, cls = 'sm') { return `<svg class="icon ${cls}"><use href="#i-${name}"/></svg>`; }
function fmtGB(mb) { const g = mb / 1024; return (Number.isInteger(g) ? g : g.toFixed(1)) + ' GB'; }
function fmtUptime(s) {
  if (s < 60) return t('time.s', { n: s });
  if (s < 3600) return t('time.m', { m: Math.floor(s / 60), s: s % 60 });
  if (s < 86400) return t('time.h', { h: Math.floor(s / 3600), m: Math.floor((s % 3600) / 60) });
  return t('time.d', { d: Math.floor(s / 86400), h: Math.floor((s % 86400) / 3600) });
}
function emptyState(ic, title, desc) {
  return `<div class="empty">${icon(ic, '')}<b>${esc(title)}</b>${desc ? `<p>${esc(desc)}</p>` : ''}</div>`;
}
/** Colore stabile per l'avatar di un giocatore (dal nome). */
function avatarColor(name) {
  let h = 0; for (const c of name) h = (h * 31 + c.charCodeAt(0)) % 360;
  return `hsl(${h} 55% 45%)`;
}
function avatar(name) { return `<div class="avatar" style="background:${avatarColor(name)}">${esc(name.charAt(0).toUpperCase())}</div>`; }
const qs = () => `server=${encodeURIComponent(currentServer || '')}`;

// ── Preferenze: tema, lingua, modalità esperto ───────────────────────
function setTheme(name) {
  if (!THEMES.includes(name)) name = 'dark';
  document.body.dataset.theme = name;
  try { localStorage.setItem(LS.theme, name); } catch (e) {}
  document.querySelectorAll('.theme-select').forEach(s => { s.value = name; });
  if (lastHistory) drawChart(lastHistory);
}
function fillPrefSelects() {
  document.querySelectorAll('.theme-select').forEach(s => {
    s.innerHTML = THEMES.map(th => `<option value="${th}">${esc(t('theme.' + th))}</option>`).join('');
    s.value = document.body.dataset.theme;
  });
  document.querySelectorAll('.lang-select').forEach(s => {
    s.innerHTML = Object.entries(LANGS).map(([k, v]) => `<option value="${k}">${esc(v)}</option>`).join('');
    s.value = LANG;
  });
}
function setLang(l) {
  LANG = LANGS[l] ? l : 'it';
  try { localStorage.setItem(LS.lang, LANG); } catch (e) {}
  applyI18n();
  fillPrefSelects();
  renderAll();
}
function setExpert(on) {
  document.body.classList.toggle('expert', on);
  $('expert-toggle').checked = on;
  try { localStorage.setItem(LS.expert, on ? '1' : '0'); } catch (e) {}
  renderQuickCmds();
}

// ── Toast e dialog ───────────────────────────────────────────────────
function toast(msg, type = 'ok') {
  const el = document.createElement('div');
  el.className = 'toast ' + type;
  const ic = type === 'err' ? 'alert' : type === 'info' ? 'info' : 'check';
  el.innerHTML = icon(ic) + '<span></span>';
  el.querySelector('span').textContent = msg;
  $('toasts').appendChild(el);
  setTimeout(() => el.remove(), type === 'err' ? 6000 : 3800);
}
function openModal(id) { $(id).classList.add('show'); closeServerMenu(); }
function closeModal(id) { $(id).classList.remove('show'); }
/** Sostituisce confirm(): restituisce una Promise<boolean>. */
function confirmDialog(title, text, okLabel, danger = true) {
  return new Promise(resolve => {
    $('confirm-title').textContent = title;
    $('confirm-text').textContent = text;
    const ok = $('confirm-ok');
    ok.textContent = okLabel || t('ui.confirm');
    ok.className = 'btn ' + (danger ? 'danger' : 'primary');
    const done = v => { closeModal('confirm-modal'); ok.onclick = null; $('confirm-cancel').onclick = null; resolve(v); };
    ok.onclick = () => done(true);
    $('confirm-cancel').onclick = () => done(false);
    openModal('confirm-modal');
  });
}
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') document.querySelectorAll('.modal-overlay.show').forEach(m => m.classList.remove('show'));
});
document.querySelectorAll('.modal-overlay').forEach(m => m.addEventListener('mousedown', e => { if (e.target === m) m.classList.remove('show'); }));

async function copyText(id) {
  const txt = $(id).textContent.trim();
  if (!txt || txt === '—') return;
  try { await navigator.clipboard.writeText(txt); }
  catch (e) {
    // Fallback per http:// non-localhost, dove la Clipboard API non è disponibile
    const ta = document.createElement('textarea'); ta.value = txt; document.body.appendChild(ta); ta.select();
    try { document.execCommand('copy'); } catch (_) {} ta.remove();
  }
  toast(t('ui.copied'), 'ok');
}

// ── Login / sessione ─────────────────────────────────────────────────
function showLoginError(msg) { const e = $('login-error'); e.textContent = msg; e.style.display = 'block'; }

async function doLogin() {
  const tok = $('token-input').value.trim();
  if (!tok) return;
  $('login-btn').disabled = true;
  try {
    const r = await fetch('/api/login', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ token: tok }) });
    const d = await r.json();
    if (d.ok) {
      TOKEN = tok;
      $('login-error').style.display = 'none';
      $('login-screen').style.display = 'none';
      $('app').classList.add('show');
      let page = 'overview';
      try { page = localStorage.getItem(LS.page) || 'overview'; } catch (e) {}
      go(page, true);
      loadServerList();
    } else showLoginError(d.message);
  } catch (e) { showLoginError(t('login.conn_error')); }
  finally { $('login-btn').disabled = false; }
}
$('token-input').addEventListener('keydown', e => { if (e.key === 'Enter') doLogin(); });

function backToLogin(msg) {
  TOKEN = ''; currentServer = null;
  if (ws) { wsIntentionalClose = true; ws.close(); }
  $('app').classList.remove('show');
  $('login-screen').style.display = 'flex';
  $('token-input').value = '';
  if (msg) showLoginError(msg);
}
function doLogout() {
  if (TOKEN) api('POST', '/api/logout').catch(() => {});
  backToLogin();
}

/** Chiamata API autenticata. 401 → torna al login. */
async function api(method, path, body) {
  const opts = { method, headers: { 'X-GSMM-Token': TOKEN, 'Content-Type': 'application/json' } };
  if (body) opts.body = JSON.stringify(body);
  const r = await fetch(path, opts);
  if (r.status === 401 && TOKEN) { backToLogin(t('login.expired')); throw new Error('401'); }
  return r;
}
/** Chiamata API che mostra l'errore in un toast; restituisce i dati o null. */
async function apiJson(method, path, body) {
  try {
    const r = await api(method, path, body);
    let d = null; try { d = await r.json(); } catch (e) {}
    if (r.status === 404 || r.status === 405) { if (!d || !d.error) { toast(t('ui.not_available'), 'info'); return null; } }
    if (!r.ok) { toast((d && (d.error || d.message)) || `${t('ui.error')} ${r.status}`, 'err'); return null; }
    return d ?? {};
  } catch (e) { if (e.message !== '401') toast(t('login.conn_error'), 'err'); return null; }
}

// ── Navigazione ──────────────────────────────────────────────────────
const PAGES = ['overview', 'console', 'players', 'mods', 'backups', 'properties', 'network', 'settings', 'guide'];
let currentPage = 'overview';

function go(page, silent) {
  if (!PAGES.includes(page)) page = 'overview';
  currentPage = page;
  document.querySelectorAll('.nav-item').forEach(n => n.classList.toggle('active', n.dataset.page === page));
  document.querySelectorAll('.page').forEach(p => p.classList.toggle('active', p.id === 'page-' + page));
  try { localStorage.setItem(LS.page, page); } catch (e) {}
  $('sidebar').classList.remove('open');
  if (silent || !currentServer) return;
  onPageEnter(page);
}
function onPageEnter(page) {
  if (page === 'players') loadPlayers();
  if (page === 'mods') loadInstalledMods();
  if (page === 'backups') loadBackups();
  if (page === 'properties') loadProperties();
  if (page === 'settings') loadConfig();
  if (page === 'overview') { fetchHistory(); if (!lastDiag) loadDiagnostics(true); }
  if (page === 'console') { const l = $('console-log'); l.scrollTop = l.scrollHeight; $('cmd-input').focus(); }
}
document.querySelectorAll('.nav-item').forEach(n => n.addEventListener('click', () => go(n.dataset.page)));
function toggleSidebar() { $('sidebar').classList.toggle('open'); }

// ── Server: elenco e selezione ───────────────────────────────────────
function toggleServerMenu() { $('server-menu').classList.toggle('open'); }
function closeServerMenu() { $('server-menu').classList.remove('open'); }
document.addEventListener('click', e => { if (!$('server-picker').contains(e.target)) closeServerMenu(); });

async function loadServerList() {
  try {
    const r = await api('GET', '/api/servers');
    serverList = await r.json();
    renderServerList();
    if (!currentServer && serverList.length) {
      let saved = null; try { saved = localStorage.getItem(LS.server); } catch (e) {}
      selectServer(serverList.some(s => s.name === saved) ? saved : serverList[0].name);
    }
    if (!serverList.length) renderAll();
  } catch (e) { console.error(e); }
}

function serverSub(s) {
  const parts = [];
  if (s.mc_version) parts.push(s.mc_version);
  if (s.loader) parts.push(s.loader);
  if (s.external) parts.push(t('server.managed_elsewhere'));
  return parts.join(' · ');
}

function renderServerList() {
  const el = $('server-menu-list');
  if (!serverList.length) { el.innerHTML = `<div class="sm-label" style="text-transform:none">${esc(t('server.empty_list'))}</div>`; }
  else el.innerHTML = serverList.map((s, i) => `
    <button class="sm-item${s.name === currentServer ? ' active' : ''}" data-i="${i}">
      <span class="dot ${s.running ? 'on' : 'off'}"></span>
      <span class="sm-name">${esc(s.name)}</span>
      <span class="sm-meta">${esc(serverSub(s))}</span>
    </button>`).join('');
  el.querySelectorAll('.sm-item').forEach(b => b.addEventListener('click', () => { selectServer(serverList[+b.dataset.i].name); closeServerMenu(); }));
  const s = serverList.find(x => x.name === currentServer);
  $('sp-name').textContent = s ? s.name : t('server.none');
  $('sp-sub').textContent = s ? serverSub(s) : '';
  $('sp-dot').className = 'dot ' + (s ? (s.running ? 'on' : 'off') : '');
}

function selectServer(name) {
  currentServer = name;
  try { localStorage.setItem(LS.server, name); } catch (e) {}
  const s = serverList.find(x => x.name === name);
  isRunning = !!(s && s.running);
  serverConfig = null; players = null; props = {}; propsDirty = {}; lastDiag = null; lastStats = null; lastHistory = null;
  $('console-log').innerHTML = `<div class="console-empty" id="console-empty">${t('con.empty')}</div>`;
  $('mini-console').innerHTML = '';
  $('mod-results').innerHTML = emptyState('search', t('mods.search_hint_t'), t('mods.search_hint_d'));
  renderServerList();
  renderAll();
  connectWS();
  loadConfig();
  pollStats();
  fetchHistory();
  loadPlayers(true);
  loadDiagnostics(true);
  onPageEnter(currentPage);
}

// ── Rendering globale (header, panoramica) ───────────────────────────
function renderAll() {
  renderHeader();
  renderOverview();
  renderQuickCmds();
  renderInfo();
  renderLoaderPicker();
  if (players) renderPlayers();
  if (Object.keys(props).length) renderProperties();
}

function renderHeader() {
  const s = serverList.find(x => x.name === currentServer);
  $('tb-name').textContent = currentServer || t('server.none');
  const st = $('tb-status');
  const label = s && s.external ? t('status.external') : (isRunning ? t('status.online') : t('status.offline'));
  st.className = 'pill ' + (isRunning ? 'on' : 'off');
  st.innerHTML = `<span class="dot ${isRunning ? 'on' : 'off'}"></span>${esc(label)}`;
  const meta = [];
  const v = serverConfig?.mc_version || s?.mc_version, l = serverConfig?.loader || s?.loader;
  if (v) meta.push(`<span class="pill">${icon('package')}${esc(v)}</span>`);
  if (l) meta.push(`<span class="pill accent">${esc(l)}</span>`);
  if (serverConfig?.port) meta.push(`<span class="pill">${icon('globe')}${esc(serverConfig.port)}</span>`);
  $('tb-meta').innerHTML = meta.join('');
  const has = !!currentServer;
  $('btn-start').disabled = !has || isRunning;
  $('btn-stop').disabled = !has || !isRunning;
  $('btn-restart').disabled = !has || !isRunning;
}

function setBar(id, pct) {
  const b = $(id); pct = Math.max(0, Math.min(100, pct || 0));
  b.style.width = pct + '%';
  b.style.background = pct > 85 ? 'var(--red)' : pct > 70 ? 'var(--yellow)' : 'var(--accent2)';
}

function renderOverview() {
  const d = lastStats;
  $('ov-status').innerHTML = isRunning ? `<span class="ok-text">${esc(t('status.online'))}</span>` : `<span class="fail-text">${esc(t('status.offline'))}</span>`;
  $('ov-uptime').textContent = isRunning && d ? t('ov.uptime', { t: fmtUptime(d.uptime_seconds || 0) }) : t('ov.offline_hint');
  if (isRunning && d) {
    $('ov-cpu').textContent = `${(d.cpu_percent || 0).toFixed(1)}%`;
    setBar('ov-cpu-bar', d.cpu_percent);
    $('ov-ram').innerHTML = d.memory_limit_mb
      ? `${(d.memory_mb / 1024).toFixed(1)} <small>/ ${(d.memory_limit_mb / 1024).toFixed(1)} GB</small>`
      : `${d.memory_mb} <small>MB</small>`;
    setBar('ov-ram-bar', d.memory_percent);
  } else {
    $('ov-cpu').textContent = '—'; $('ov-ram').textContent = '—';
    setBar('ov-cpu-bar', 0); setBar('ov-ram-bar', 0);
  }
  if (isRunning && players && Array.isArray(players.online)) {
    $('ov-players').innerHTML = `${players.online.length} <small>/ ${esc(players.max ?? '?')}</small>`;
    $('ov-players-names').textContent = players.online.length ? players.online.slice(0, 4).join(', ') + (players.online.length > 4 ? '…' : '') : t('ov.nobody');
  } else { $('ov-players').textContent = '—'; $('ov-players-names').textContent = '\u00a0'; }
  const badge = $('nav-players-badge');
  const n = isRunning && players?.online ? players.online.length : 0;
  badge.textContent = n; badge.classList.toggle('hidden', !n);
  $('chart-empty').classList.toggle('hidden', isRunning);
  $('metrics-chart').classList.toggle('hidden', !isRunning);
  if (!$('mini-console').childElementCount) $('mini-console').innerHTML = `<div style="color:#8590a6">${esc(t('ov.no_log'))}</div>`;
}

function renderInfo() {
  const c = serverConfig || {};
  const s = serverList.find(x => x.name === currentServer) || {};
  const rows = [
    [t('info.name'), c.name || currentServer || '—'],
    [t('info.version'), c.mc_version || s.mc_version || '—'],
    [t('info.loader'), c.loader || s.loader || '—'],
    [t('info.port'), c.port || '—'],
    [t('info.ram'), c.ram_max_mb ? fmtGB(c.ram_max_mb) : '—'],
  ];
  const html = rows.map(([k, v]) => `<div class="kv"><span class="k">${esc(k)}</span><span class="v">${esc(v)}</span></div>`).join('')
    + (s.path ? `<div class="kv adv"><span class="k">${esc(t('info.path'))}</span><span class="v mono" style="font-size:12px" title="${esc(s.path)}">${esc(s.path)}</span></div>` : '');
  $('ov-info').innerHTML = html;
  $('set-info').innerHTML = html;
}

// ── Stato e metriche ─────────────────────────────────────────────────
function updateRunning(running) {
  if (running === isRunning) return;
  isRunning = running;
  const s = serverList.find(x => x.name === currentServer); if (s) s.running = running;
  renderServerList(); renderHeader(); renderOverview();
  if (running) setTimeout(() => loadPlayers(true), 4000); else { players = players ? { ...players, online: [] } : null; if (players) renderPlayers(); }
}

async function pollStats() {
  if (!currentServer || !TOKEN) return;
  try {
    const r = await api('GET', `/api/stats?${qs()}`);
    if (!r.ok) return;
    const d = await r.json();
    lastStats = d.running ? d : null;
    updateRunning(!!d.running);
    renderOverview();
  } catch (e) {}
}
setInterval(pollStats, 2000);

async function pollStatus() {
  if (!TOKEN) return;
  try {
    const r = await api('GET', '/api/servers');
    if (!r.ok) return;
    const list = await r.json();
    serverList = list;
    renderServerList();
  } catch (e) {}
}
setInterval(pollStatus, 10000);
setInterval(() => { if (isRunning && (currentPage === 'players' || currentPage === 'overview')) loadPlayers(true); }, 15000);

let lastHistory = null;
async function fetchHistory() {
  if (!currentServer || !TOKEN || !isRunning) return;
  try {
    const r = await api('GET', `/api/stats/history?${qs()}`);
    if (r.ok) { lastHistory = await r.json(); drawChart(lastHistory); }
  } catch (e) {}
}
setInterval(() => { if (currentPage === 'overview') fetchHistory(); }, 5000);
window.addEventListener('resize', () => { if (lastHistory) drawChart(lastHistory); });

function drawChart(samples) {
  const canvas = $('metrics-chart');
  if (!canvas || canvas.classList.contains('hidden')) return;
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight || 230;
  if (!w) return;
  canvas.width = w * dpr; canvas.height = h * dpr;
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const css = getComputedStyle(document.body);
  const cA = css.getPropertyValue('--accent').trim(), cB = css.getPropertyValue('--accent2').trim();
  const cBorder = css.getPropertyValue('--border').trim(), cMuted = css.getPropertyValue('--muted').trim();
  const top = 8, bottom = h - 18;
  ctx.strokeStyle = cBorder; ctx.lineWidth = 1;
  ctx.fillStyle = cMuted; ctx.font = '11px system-ui, sans-serif';
  [0, .5, 1].forEach(f => {
    const y = Math.round(bottom - f * (bottom - top)) + .5;
    ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(w, y); ctx.stroke();
  });
  if (!samples || !samples.length) return;
  const peak = Math.max(256, ...samples.map(s => s.memory_mb || 0));
  const limit = lastStats?.memory_limit_mb || serverConfig?.ram_max_mb || 0;
  const maxMem = limit >= peak ? limit : peak * 1.1;
  const xAt = i => samples.length > 1 ? (i / (samples.length - 1)) * (w - 2) + 1 : w / 2;
  const yCpu = v => bottom - (Math.min(100, v) / 100) * (bottom - top);
  const yMem = v => bottom - (v / maxMem) * (bottom - top);
  const area = (getV, yFn, color) => {
    ctx.beginPath();
    samples.forEach((s, i) => { const x = xAt(i), y = yFn(getV(s) || 0); i ? ctx.lineTo(x, y) : ctx.moveTo(x, y); });
    ctx.strokeStyle = color; ctx.lineWidth = 2; ctx.lineJoin = 'round'; ctx.stroke();
    ctx.lineTo(xAt(samples.length - 1), bottom); ctx.lineTo(xAt(0), bottom); ctx.closePath();
    const g = ctx.createLinearGradient(0, top, 0, bottom);
    g.addColorStop(0, color + '33'); g.addColorStop(1, color + '00');
    ctx.fillStyle = g; ctx.fill();
  };
  area(s => s.memory_mb, yMem, cA.length === 7 ? cA : '#7c6cff');
  area(s => s.cpu_percent, yCpu, cB.length === 7 ? cB : '#2dd4bf');
  ctx.fillStyle = cMuted;
  ctx.fillText(`${Math.round(maxMem)} MB`, 4, top + 10);
  ctx.fillText('100%', w - 34, top + 10);
}

// ── Console (WebSocket) ──────────────────────────────────────────────
function connectWS() {
  if (ws) { wsIntentionalClose = true; ws.close(); }
  if (!TOKEN || !currentServer) return;
  wsIntentionalClose = false;
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  ws = new WebSocket(`${proto}://${location.host}/ws?${qs()}`);
  ws.onopen = () => {
    wsAttempts = 0;
    $('console-log').querySelectorAll('.line').forEach(n => n.remove());
    $('mini-console').innerHTML = '';
    ws.send(JSON.stringify({ token: TOKEN }));
  };
  ws.onmessage = e => {
    if (typeof e.data === 'string' && e.data.startsWith('{"error"')) {
      try { toast(JSON.parse(e.data).error, 'err'); } catch (_) {}
      wsIntentionalClose = true; return;
    }
    appendLog(e.data);
  };
  ws.onclose = () => {
    if (wsIntentionalClose || !TOKEN) return;
    wsAttempts++;
    setTimeout(() => { if (!wsIntentionalClose && TOKEN) connectWS(); }, Math.min(30000, 3000 * wsAttempts));
  };
}

function classifyLine(line) {
  const l = line.toLowerCase();
  if (l.includes('error') || l.includes('exception') || l.includes('severe')) return 'error';
  if (l.includes('warn')) return 'warn';
  if (l.includes('joined the game') || l.includes('left the game')) return 'join';
  if (line.startsWith('> ')) return 'cmd';
  return '';
}

function appendLog(line) {
  const empty = $('console-empty'); if (empty) empty.remove();
  const cls = classifyLine(line);
  const log = $('console-log');
  const div = document.createElement('div');
  div.className = 'line' + (cls ? ' ' + cls : '');
  div.textContent = line;
  const q = $('log-search').value.trim().toLowerCase();
  if (q && !line.toLowerCase().includes(q)) div.classList.add('nomatch');
  log.appendChild(div);
  while (log.childElementCount > CONSOLE_MAX_LINES) log.removeChild(log.firstElementChild);
  if ($('autoscroll').checked) log.scrollTop = log.scrollHeight;
  // Mini console della panoramica: ultime 40 righe
  const mini = $('mini-console');
  if (mini.firstElementChild && !mini.firstElementChild.classList.contains('line')) mini.innerHTML = '';
  const m = div.cloneNode(true); m.classList.remove('nomatch');
  mini.appendChild(m);
  while (mini.childElementCount > 40) mini.removeChild(mini.firstElementChild);
  mini.scrollTop = mini.scrollHeight;
  // Un giocatore entra/esce: aggiorna l'elenco
  if (cls === 'join') { clearTimeout(appendLog._pl); appendLog._pl = setTimeout(() => loadPlayers(true), 800); }
}

document.querySelectorAll('#log-filter button').forEach(b => b.addEventListener('click', () => {
  document.querySelectorAll('#log-filter button').forEach(x => x.classList.toggle('active', x === b));
  const log = $('console-log');
  log.classList.remove('f-warn', 'f-error');
  if (b.dataset.f !== 'all') log.classList.add('f-' + b.dataset.f);
}));
function applyLogSearch() {
  const q = $('log-search').value.trim().toLowerCase();
  $('console-log').querySelectorAll('.line').forEach(l => l.classList.toggle('nomatch', !!q && !l.textContent.toLowerCase().includes(q)));
}
function clearConsole() {
  $('console-log').querySelectorAll('.line').forEach(n => n.remove());
}

async function sendCmd(cmdArg) {
  const input = $('cmd-input');
  const cmd = (cmdArg ?? input.value).trim().replace(/^\//, '');
  if (!cmd) return;
  if (cmdArg === undefined) { input.value = ''; cmdHistory.push(cmd); cmdHistoryPos = cmdHistory.length; }
  const r = await apiJson('POST', '/api/command', { command: cmd, server: currentServer });
  return r;
}
$('cmd-input').addEventListener('keydown', e => {
  if (e.key === 'Enter') sendCmd();
  else if (e.key === 'ArrowUp' && cmdHistory.length) { cmdHistoryPos = Math.max(0, cmdHistoryPos - 1); e.target.value = cmdHistory[cmdHistoryPos]; e.preventDefault(); }
  else if (e.key === 'ArrowDown' && cmdHistory.length) { cmdHistoryPos = Math.min(cmdHistory.length, cmdHistoryPos + 1); e.target.value = cmdHistory[cmdHistoryPos] || ''; e.preventDefault(); }
});

function renderQuickCmds() {
  const cmds = [
    ['users', 'con.q_list', () => sendCmd('list')],
    ['zap', 'con.q_day', () => sendCmd('time set day')],
    ['globe', 'con.q_clear', () => sendCmd('weather clear')],
    ['save', 'con.q_save', () => sendCmd('save-all')],
    ['send', 'con.q_say', () => { const m = prompt(t('con.say_prompt')); if (m) sendCmd('say ' + m); }],
  ];
  const el = $('quick-cmds');
  el.innerHTML = '';
  cmds.forEach(([ic, key, fn]) => {
    const b = document.createElement('button');
    b.className = 'chip'; b.innerHTML = icon(ic) + esc(t(key)); b.onclick = fn;
    el.appendChild(b);
  });
}

// ── Avvio / arresto / backup ─────────────────────────────────────────
async function startServer() {
  $('btn-start').disabled = true;
  const d = await apiJson('POST', '/api/start', { server: currentServer });
  if (d) { updateRunning(true); toast(t('action.started'), 'ok'); go('console'); }
  else renderHeader();
}
async function stopServer(skipConfirm) {
  const n = players?.online?.length || 0;
  if (!skipConfirm && n > 0 && !(await confirmDialog(t('action.stop_confirm_t'), t('action.stop_confirm', { n }), t('action.stop')))) return false;
  $('btn-stop').disabled = true;
  const d = await apiJson('POST', '/api/stop', { server: currentServer });
  if (d) { updateRunning(false); toast(t('action.stopped'), 'ok'); return true; }
  renderHeader(); return false;
}
async function restartServer() {
  toast(t('action.restarting'), 'info');
  if (await stopServer(false)) setTimeout(startServer, 1500);
}
async function triggerBackup() {
  toast(t('action.backup_running'), 'info');
  const d = await apiJson('POST', '/api/server/backup', { server: currentServer });
  if (d) { toast(d.message || 'OK', 'ok'); if (currentPage === 'backups') loadBackups(); }
}

// ── Giocatori ────────────────────────────────────────────────────────
async function loadPlayers(quiet) {
  if (!currentServer) return;
  try {
    const r = await api('GET', `/api/players?${qs()}`);
    if (!r.ok) { if (!quiet) { const d = await r.json().catch(() => ({})); toast(d.error || t('ui.not_available'), r.status === 404 ? 'info' : 'err'); } return; }
    players = await r.json();
    renderPlayers(); renderOverview();
  } catch (e) {}
}

function playerRow(name, actions) {
  return `<div class="row">${avatar(name)}<div class="r-main"><div class="r-title">${esc(name)}</div></div><div class="r-actions">${actions}</div></div>`;
}
function actBtn(action, name, ic, key, danger) {
  return `<button class="btn sm ${danger ? 'danger-ghost' : ''} icon-only" title="${esc(t(key))}" data-act="${action}" data-player="${esc(name)}">${icon(ic)}</button>`;
}

function renderPlayers() {
  const p = players || {};
  const online = isRunning ? (p.online || []) : [];
  const ops = new Set((p.ops || []).map(x => x.toLowerCase()));
  $('pl-count').textContent = isRunning ? `${online.length} / ${p.max ?? '?'}` : '—';
  $('pl-online').innerHTML = !isRunning ? emptyState('users', t('pl.offline_t'), t('pl.offline_d'))
    : online.length ? online.map(n => playerRow(n,
      (ops.has(n.toLowerCase()) ? actBtn('deop', n, 'crown', 'pl.deop') : actBtn('op', n, 'crown', 'pl.make_op'))
      + actBtn('kick', n, 'kick', 'pl.kick') + actBtn('ban', n, 'ban', 'pl.ban', true))).join('')
      : emptyState('users', t('pl.none_online'));
  $('pl-wl-toggle').checked = !!p.whitelist_enabled;
  $('pl-whitelist').innerHTML = (p.whitelist || []).length ? p.whitelist.map(n => playerRow(n, actBtn('whitelist_remove', n, 'x', 'ui.remove', true))).join('') : emptyState('shield', t('pl.none_wl'));
  $('pl-ops').innerHTML = (p.ops || []).length ? p.ops.map(n => playerRow(n, actBtn('deop', n, 'x', 'pl.deop', true))).join('') : emptyState('crown', t('pl.none_ops'));
  $('pl-banned').innerHTML = (p.banned || []).length ? p.banned.map(n => playerRow(n, actBtn('pardon', n, 'check', 'pl.pardon'))).join('') : emptyState('ban', t('pl.none_banned'));
  document.querySelectorAll('#page-players [data-act]').forEach(b => b.addEventListener('click', () => playerAction(b.dataset.act, b.dataset.player)));
}

async function playerAction(action, name) {
  name = (name || '').trim();
  if (!name && !action.startsWith('whitelist_o')) return;
  if (name && !/^[A-Za-z0-9_]{1,16}$/.test(name)) { toast(t('pl.player_name_ph') + ': A-Z, 0-9, _', 'err'); return; }
  if (action === 'ban' && !(await confirmDialog(t('pl.ban_confirm_t', { p: name }), t('pl.ban_confirm', { p: name }), t('pl.ban')))) return;
  const d = await apiJson('POST', '/api/players/action', { server: currentServer, action, player: name });
  if (d) {
    toast(d.message || t('pl.done', { a: action, p: name }), 'ok');
    ['pl-wl-input', 'pl-op-input'].forEach(id => { $(id).value = ''; });
    setTimeout(() => loadPlayers(true), 400);
  } else if (action.startsWith('whitelist_o')) $('pl-wl-toggle').checked = !!players?.whitelist_enabled;
}
function toggleWhitelist(on) { playerAction(on ? 'whitelist_on' : 'whitelist_off', ''); }

// ── Mod / plugin ─────────────────────────────────────────────────────
function isVanilla() { return (serverConfig?.loader || '').toLowerCase() === 'vanilla'; }

async function searchMods() {
  const q = $('mod-search-input').value.trim();
  if (!q) return;
  const el = $('mod-results');
  el.innerHTML = `<div class="empty"><p>${esc(t('ui.loading'))}</p></div>`;
  const hits = await apiJson('GET', `/api/mods/search?q=${encodeURIComponent(q)}&${qs()}`);
  if (!hits) { el.innerHTML = ''; return; }
  if (!hits.length) { el.innerHTML = emptyState('search', t('mods.no_results')); return; }
  el.innerHTML = '';
  hits.forEach(h => {
    const row = document.createElement('div');
    row.className = 'row';
    row.innerHTML = `<div class="mod-ico">${h.icon_url ? '' : icon('package', '')}</div>
      <div class="r-main"><div class="r-title"></div><div class="r-sub"></div><div class="r-sub" style="color:var(--accent2)">${icon('download')} ${esc(t('mods.downloads', { n: Number(h.downloads || 0).toLocaleString(LANG) }))}</div></div>
      <div class="r-actions"><button class="btn sm primary">${icon('download')}${esc(t('mods.install'))}</button></div>`;
    row.querySelector('.r-title').textContent = h.title;
    row.querySelector('.r-sub').textContent = h.description;
    if (h.icon_url && /^https:\/\//.test(h.icon_url)) {
      const img = document.createElement('img');
      img.src = h.icon_url; img.alt = ''; img.style.cssText = 'width:100%;height:100%;border-radius:9px;object-fit:cover';
      img.onerror = () => { img.remove(); row.querySelector('.mod-ico').innerHTML = icon('package', ''); };
      row.querySelector('.mod-ico').appendChild(img);
    }
    row.querySelector('button').addEventListener('click', e => installMod(h.slug, h.title, e.currentTarget));
    el.appendChild(row);
  });
}

async function installMod(slug, title, btn) {
  if (btn) btn.disabled = true;
  toast(t('mods.installing', { t: title }), 'info');
  const d = await apiJson('POST', '/api/mods/install', { slug, server: currentServer });
  if (btn) btn.disabled = false;
  if (d) { toast(t('mods.installed_ok', { t: Array.isArray(d) ? d.join(', ') : title }), 'ok'); loadInstalledMods(); }
}

async function loadInstalledMods() {
  if (!currentServer) return;
  const el = $('installed-mods');
  if (isVanilla()) { el.innerHTML = emptyState('package', t('mods.vanilla_t'), t('mods.vanilla_d')); $('mods-count').textContent = '0'; return; }
  try {
    const r = await api('GET', `/api/mods/list?${qs()}`);
    const mods = r.ok ? await r.json() : [];
    $('mods-count').textContent = mods.length;
    if (!mods.length) { el.innerHTML = emptyState('package', t('mods.none_t'), t('mods.none_d')); return; }
    el.innerHTML = '';
    mods.forEach(m => {
      const row = document.createElement('div');
      row.className = 'row';
      row.innerHTML = `<div class="mod-ico">${icon('package', '')}</div><div class="r-main"><div class="r-title mono" style="font-size:12.5px"></div></div>
        <div class="r-actions"><button class="btn sm danger-ghost icon-only" title="${esc(t('ui.remove'))}">${icon('trash')}</button></div>`;
      row.querySelector('.r-title').textContent = m;
      row.querySelector('button').addEventListener('click', () => removeMod(m));
      el.appendChild(row);
    });
  } catch (e) {}
}

async function removeMod(filename) {
  if (!(await confirmDialog(t('mods.remove_confirm_t', { f: filename }), t('mods.remove_confirm'), t('ui.remove')))) return;
  const d = await apiJson('POST', '/api/mods/remove', { filename, server: currentServer });
  if (d) { toast(t('mods.removed'), 'ok'); loadInstalledMods(); }
}

// ── Backup ───────────────────────────────────────────────────────────
async function loadBackups() {
  if (!currentServer) return;
  const el = $('bk-list');
  try {
    const r = await api('GET', `/api/backups?${qs()}`);
    if (!r.ok) { el.innerHTML = `<tr><td colspan="4">${emptyState('archive', t('ui.not_available'))}</td></tr>`; return; }
    const list = await r.json();
    if (!list.length) { el.innerHTML = `<tr><td colspan="4">${emptyState('archive', t('bk.none_t'), t('bk.none_d'))}</td></tr>`; return; }
    list.sort((a, b) => (b.created || b.name).localeCompare(a.created || a.name));
    el.innerHTML = list.map((b, i) => `<tr>
      <td><span class="mono" style="font-size:12.5px">${esc(b.name)}</span>${i === 0 ? `<span class="tag">${esc(t('bk.latest'))}</span>` : ''}</td>
      <td>${b.created ? esc(new Date(b.created).toLocaleString(LANG)) : '—'}</td>
      <td>${esc((b.size_mb ?? 0).toFixed(1))} MB</td>
      <td class="actions">
        <button class="btn sm" data-restore="${esc(b.name)}">${icon('restart')}${esc(t('bk.restore'))}</button>
        <button class="btn sm danger-ghost icon-only" title="${esc(t('bk.delete'))}" data-delete="${esc(b.name)}">${icon('trash')}</button>
      </td></tr>`).join('');
    el.querySelectorAll('[data-restore]').forEach(b => b.addEventListener('click', () => restoreBackup(b.dataset.restore)));
    el.querySelectorAll('[data-delete]').forEach(b => b.addEventListener('click', () => deleteBackup(b.dataset.delete)));
  } catch (e) {}
}
async function restoreBackup(name) {
  if (isRunning) { toast(t('bk.must_stop'), 'err'); return; }
  if (!(await confirmDialog(t('bk.restore_confirm_t'), t('bk.restore_confirm', { f: name }), t('bk.restore')))) return;
  const d = await apiJson('POST', '/api/backups/restore', { server: currentServer, name });
  if (d) toast(d.message || t('bk.restored'), 'ok');
}
async function deleteBackup(name) {
  if (!(await confirmDialog(t('bk.delete_confirm_t'), t('bk.delete_confirm', { f: name }), t('bk.delete')))) return;
  const d = await apiJson('POST', '/api/backups/delete', { server: currentServer, name });
  if (d) { toast(t('bk.deleted'), 'ok'); loadBackups(); }
}

// ── Proprietà (server.properties) ────────────────────────────────────
// Le proprietà "amichevoli" mostrate a tutti; il resto è nella tabella esperti.
const PROP_GROUPS = [
  ['pr.g_general', [
    ['motd', 'text'], ['max-players', 'number'], ['gamemode', ['survival', 'creative', 'adventure', 'spectator']],
    ['difficulty', ['peaceful', 'easy', 'normal', 'hard']],
  ]],
  ['pr.g_gameplay', [['pvp', 'bool'], ['hardcore', 'bool'], ['spawn-monsters', 'bool'], ['allow-flight', 'bool'], ['enable-command-block', 'bool']]],
  ['pr.g_world', [
    ['level-seed', 'text'], ['level-type', ['minecraft:normal', 'minecraft:flat', 'minecraft:large_biomes', 'minecraft:amplified']],
    ['view-distance', 'number'], ['simulation-distance', 'number'], ['spawn-protection', 'number'], ['allow-nether', 'bool'],
  ]],
  ['pr.g_access', [['white-list', 'bool'], ['online-mode', 'bool']]],
];
const FRIENDLY_KEYS = new Set(PROP_GROUPS.flatMap(g => g[1].map(f => f[0])));

async function loadProperties() {
  if (!currentServer) return;
  propsDirty = {}; updateSaveBar();
  try {
    const r = await api('GET', `/api/properties?${qs()}`);
    if (!r.ok) {
      props = {};
      $('pr-groups').innerHTML = `<div class="card" style="grid-column:1/-1">${r.status === 404 ? emptyState('sliders', t('pr.missing_t'), t('pr.missing_d')) : emptyState('sliders', t('ui.not_available'))}</div>`;
      $('pr-raw').innerHTML = '';
      return;
    }
    const d = await r.json();
    props = d.properties || d;
    renderProperties();
  } catch (e) {}
}

function propVal(k) { return k in propsDirty ? propsDirty[k] : (props[k] ?? ''); }
function setProp(k, v) {
  if (String(props[k] ?? '') === String(v)) delete propsDirty[k]; else propsDirty[k] = String(v);
  updateSaveBar();
}
function updateSaveBar() {
  const n = Object.keys(propsDirty).length;
  $('pr-save-bar').classList.toggle('show', n > 0);
  $('pr-save-text').textContent = t('pr.unsaved', { n });
}

function propControl(key, type) {
  const v = propVal(key);
  const hasDesc = I18N.it['pr.' + key + '_d'];
  const label = `<div class="fi-text"><b>${esc(t('pr.' + key))}</b>${hasDesc ? `<span>${esc(t('pr.' + key + '_d'))}</span>` : ''}</div>`;
  let ctrl;
  if (type === 'bool') ctrl = `<span class="switch"><input type="checkbox" data-prop="${key}" ${v === 'true' ? 'checked' : ''}><span class="slider"></span></span>`;
  else if (Array.isArray(type)) {
    const opts = type.includes(v) || !v ? type : [v, ...type];
    ctrl = `<select class="select" data-prop="${key}">${opts.map(o => `<option value="${esc(o)}" ${o === v ? 'selected' : ''}>${esc(I18N.it['pr.opt.' + o] ? t('pr.opt.' + o) : o)}</option>`).join('')}</select>`;
  } else ctrl = `<input class="input" data-prop="${key}" type="${type === 'number' ? 'number' : 'text'}" value="${esc(v)}" ${type === 'number' ? 'style="max-width:110px" min="0"' : ''}>`;
  return `<div class="field-inline">${label}<div class="fi-ctrl">${ctrl}</div></div>`;
}

function renderProperties() {
  $('pr-groups').innerHTML = PROP_GROUPS.map(([gk, fields]) => `
    <div class="card"><div class="card-head"><h4>${esc(t(gk))}</h4></div>
    <div class="card-body" style="padding-top:4px;padding-bottom:4px">${fields.map(([k, ty]) => propControl(k, ty)).join('')}</div></div>`).join('');
  bindPropInputs($('pr-groups'));
  renderRawProps();
}

function renderRawProps() {
  const f = ($('pr-filter').value || '').toLowerCase();
  const keys = Object.keys(props).filter(k => !FRIENDLY_KEYS.has(k) && (!f || k.includes(f))).sort();
  $('pr-raw').innerHTML = keys.map(k => `<tr><td class="mono" style="font-size:12.5px;width:45%">${esc(k)}</td>
    <td><input class="input mono" style="height:32px;font-size:12.5px" data-prop="${esc(k)}" value="${esc(propVal(k))}"></td></tr>`).join('');
  bindPropInputs($('pr-raw'));
}

function bindPropInputs(root) {
  root.querySelectorAll('[data-prop]').forEach(el => {
    const ev = el.type === 'checkbox' || el.tagName === 'SELECT' ? 'change' : 'input';
    el.addEventListener(ev, () => setProp(el.dataset.prop, el.type === 'checkbox' ? (el.checked ? 'true' : 'false') : el.value));
  });
}

async function saveProperties() {
  const d = await apiJson('POST', '/api/properties', { server: currentServer, updates: propsDirty });
  if (d) { toast(d.message || t('pr.saved'), 'ok'); Object.assign(props, propsDirty); propsDirty = {}; updateSaveBar(); renderProperties(); }
}

// ── Rete ─────────────────────────────────────────────────────────────
async function loadDiagnostics(quiet) {
  if (!currentServer) return;
  const el = $('net-rows');
  if (!quiet) el.innerHTML = `<div class="empty"><p>${esc(t('ui.loading'))}</p></div>`;
  try {
    const r = await api('GET', `/api/diagnostics?${qs()}`);
    if (!r.ok) return;
    const d = await r.json();
    lastDiag = d;
    const net = d.network_info || {};
    const lan = net.local_ip ? `${net.local_ip}:${d.port}` : '—';
    const pub = net.public_ip ? `${net.public_ip}:${d.port}` : '—';
    ['ov-addr-lan', 'share-lan'].forEach(id => { $(id).textContent = lan; });
    ['ov-addr-pub', 'share-pub'].forEach(id => { $(id).textContent = pub; });
    const kv = (k, v, cls = '') => `<div class="kv"><span class="k">${esc(k)}</span><span class="v ${cls}">${v}</span></div>`;
    el.innerHTML = kv(t('net.local_ip'), esc(net.local_ip || '—'), 'mono')
      + kv(t('net.public_ip'), esc(net.public_ip || '—'), 'mono')
      + kv(t('net.port'), esc(d.port), 'mono')
      + kv(t('net.listening'), esc(d.is_listening_locally ? t('net.listening_yes') : t('net.listening_no')), d.is_listening_locally ? 'ok-text' : 'fail-text')
      + `<div class="kv" style="flex-direction:column;align-items:flex-start;gap:4px"><span class="k">${esc(t('net.external'))}</span><span style="color:var(--text2);font-size:13px">${esc(d.port_forwarding_status || '—')}</span></div>`;
  } catch (e) { if (!quiet) el.innerHTML = emptyState('alert', t('ui.error')); }
}

// ── Impostazioni ─────────────────────────────────────────────────────
async function loadConfig() {
  if (!currentServer) return;
  try {
    const r = await api('GET', `/api/config?${qs()}`);
    if (!r.ok) return;
    serverConfig = await r.json();
    if (serverConfig.ram_max_mb) setRam(serverConfig.ram_max_mb);
    renderHeader(); renderInfo();
    if (currentPage === 'mods') loadInstalledMods();
  } catch (e) {}
}
function setRam(mb) {
  const r = $('ram-range');
  if (mb > +r.max) r.max = mb;
  r.value = mb; onRamInput();
}
function onRamInput() {
  const mb = +$('ram-range').value;
  $('ram-value').textContent = fmtGB(mb).replace(' GB', '');
  $('ram-mb').textContent = mb + ' MB';
}
async function updateRam() {
  const val = +$('ram-range').value;
  if (!val || val < 512) { toast(t('set.ram_invalid'), 'err'); return; }
  const d = await apiJson('POST', '/api/server/ram', { ram_mb: val, server: currentServer });
  if (d) { toast(d.message || 'OK', 'ok'); loadConfig(); }
}
async function upgradeServer() {
  const version = $('upg-version').value.trim();
  if (!version) { toast(t('set.version_required'), 'err'); return; }
  toast(t('set.upgrading'), 'info');
  const d = await apiJson('POST', '/api/server/upgrade', {
    version, loader: $('upg-loader').value || null, backup: $('upg-backup').checked,
    allow_downgrade: $('upg-downgrade').checked, ignore_incompatible: $('upg-ignore').checked, server: currentServer,
  });
  if (d) { toast(d.message || 'OK', 'ok'); loadConfig(); loadServerList(); }
}
async function unregisterCurrentServer() {
  if (!currentServer) return;
  if (!(await confirmDialog(t('set.unregister_confirm_t', { s: currentServer }), t('set.unregister_confirm'), t('set.unregister_btn')))) return;
  const d = await apiJson('POST', '/api/servers/unregister', { name: currentServer });
  if (d) { toast(d.message || 'OK', 'ok'); currentServer = null; try { localStorage.removeItem(LS.server); } catch (e) {} loadServerList(); }
}

// ── Nuovo server / server esistente ──────────────────────────────────
const LOADERS = ['paper', 'vanilla', 'fabric', 'neoforge', 'purpur', 'forge'];
let crLoader = 'paper';
function renderLoaderPicker() {
  const el = $('cr-loaders');
  el.innerHTML = LOADERS.map(l => `<button type="button" class="loader-opt${l === crLoader ? ' active' : ''}" data-l="${l}"><b>${l === 'neoforge' ? 'NeoForge' : l.charAt(0).toUpperCase() + l.slice(1)}</b><span>${esc(t('cr.l_' + l))}</span></button>`).join('');
  el.querySelectorAll('.loader-opt').forEach(b => b.addEventListener('click', () => { crLoader = b.dataset.l; renderLoaderPicker(); }));
}
function openCreateModal() { renderLoaderPicker(); openModal('create-modal'); setTimeout(() => $('cr-name').focus(), 50); }
let crPathTouched = false;
$('cr-path').addEventListener('input', () => { crPathTouched = true; });
function crSuggestPath() {
  if (crPathTouched) return;
  const name = $('cr-name').value.trim().replace(/[^A-Za-z0-9_-]/g, '-');
  // Suggerisce una cartella accanto a quella di un server esistente
  const base = serverList[0]?.path ? serverList[0].path.replace(/[\\/][^\\/]+[\\/]?$/, '') : '';
  const sep = base.includes('\\') ? '\\' : '/';
  $('cr-path').value = base && name ? base + sep + name : '';
}
async function createServer() {
  const name = $('cr-name').value.trim(), path = $('cr-path').value.trim();
  if (!name || !path) { toast(t('cr.need_name'), 'err'); return; }
  if (!$('cr-eula').checked) { toast(t('cr.need_eula'), 'err'); return; }
  const btn = $('cr-submit'); btn.disabled = true;
  toast(t('cr.creating'), 'info');
  const d = await apiJson('POST', '/api/servers/create', {
    name, path, version: $('cr-version').value.trim() || null, loader: crLoader,
    ram_mb: +$('cr-ram').value, port: +$('cr-port').value || 25565, accept_eula: true,
  });
  btn.disabled = false;
  if (d) {
    toast(t('cr.done', { s: name }), 'ok');
    closeModal('create-modal');
    await loadServerList();
    selectServer(name);
  }
}
async function addServer() {
  const name = $('add-name').value.trim(), path = $('add-path').value.trim();
  if (!name || !path) { toast(t('add.need'), 'err'); return; }
  const d = await apiJson('POST', '/api/servers/register', { name, path });
  if (d) { toast(d.message || 'OK', 'ok'); closeModal('add-modal'); await loadServerList(); selectServer(name); }
}

// ── Avvio ────────────────────────────────────────────────────────────
(function init() {
  let theme = 'dark', lang = null, expert = false;
  try {
    theme = localStorage.getItem(LS.theme) || 'dark';
    lang = localStorage.getItem(LS.lang);
    expert = localStorage.getItem(LS.expert) === '1';
  } catch (e) {}
  if (!lang) lang = (navigator.language || 'it').toLowerCase().startsWith('it') ? 'it' : 'en';
  LANG = LANGS[lang] ? lang : 'it';
  document.body.dataset.theme = THEMES.includes(theme) ? theme : 'dark';
  applyI18n();
  fillPrefSelects();
  setExpert(expert);
  renderAll();
  $('mod-results').innerHTML = emptyState('search', t('mods.search_hint_t'), t('mods.search_hint_d'));
})();
