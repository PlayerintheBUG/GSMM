// ═══════════════════════════════════════════════════════════════════
// GSMM Web UI — console: log in diretta, log salvati, filtri, ricerca,
// colori in stile Minecraft e suggerimenti dei comandi.
// ═══════════════════════════════════════════════════════════════════
'use strict';

const CONSOLE_MAX_LINES = 3000;
const cmdHistory = []; let cmdHistoryPos = -1;

// ── Categorie dei messaggi ───────────────────────────────────────────
const LOG_CATS = ['cmd', 'join', 'chat', 'event', 'info', 'warn', 'error'];
const DEATH_RE = /\b(was (slain|shot|killed|blown up|fireballed|pummeled|squashed|impaled|stung|poked|pricked|frozen|struck|squished|skewered|obliterated|doomed)|drowned|burned to death|went up in flames|walked into fire|tried to swim in lava|hit the ground too hard|fell (from|off|out|into|while)|starved to death|suffocated|blew up|experienced kinetic energy|withered away|died|discovered the floor was lava|froze to death|was killed)\b/;
const ADV_RE = /has (made the advancement|completed the challenge|reached the goal) \[/;

function classifyLine(line) {
  if (/\b(ERROR|SEVERE|FATAL)\]|\/(ERROR|FATAL)\]|Exception|^\s+at [\w.$]+\(/.test(line)) return 'error';
  if (/\bWARN\]|\/WARN\]/.test(line)) return 'warn';
  if (line.startsWith('> ') || /issued server command: |\[Rcon\]|Rcon issued/.test(line)) return 'cmd';
  if (/ (joined|left) the game|lost connection:/.test(line)) return 'join';
  if (/\]: (\[Not Secure\] )?(<[^>]+>|\[Server\]|\* \w+)/.test(line)) return 'chat';
  if (ADV_RE.test(line) || (/\]: \w{1,16} /.test(line) && DEATH_RE.test(line))) return 'event';
  return 'info';
}

// ── Rendering in stile Minecraft ─────────────────────────────────────
// Codici colore § di Minecraft
const MC_COLORS = { 0: '#000000', 1: '#0000AA', 2: '#00AA00', 3: '#00AAAA', 4: '#AA0000', 5: '#AA00AA', 6: '#FFAA00', 7: '#AAAAAA', 8: '#555555', 9: '#5555FF', a: '#55FF55', b: '#55FFFF', c: '#FF5555', d: '#FF55FF', e: '#FFFF55', f: '#FFFFFF' };

/** Divide un messaggio con codici § in segmenti colorati. */
function parseSection(text, base) {
  const segs = [];
  let style = { ...base };
  const parts = text.split(/§([0-9a-fk-or])/i);
  for (let i = 0; i < parts.length; i++) {
    if (i % 2 === 1) {
      const c = parts[i].toLowerCase();
      if (MC_COLORS[c]) style = { color: MC_COLORS[c] };
      else if (c === 'l') style = { ...style, bold: true };
      else if (c === 'o') style = { ...style, italic: true };
      else if (c === 'n') style = { ...style, underline: true };
      else if (c === 'm') style = { ...style, strike: true };
      else if (c === 'r') style = { ...base };
    } else if (parts[i]) segs.push({ text: parts[i], ...style });
  }
  return segs;
}

/** Scompone una riga di log in segmenti {text, cls|color}. */
function lineSegments(line, cat) {
  // Formati: "[10:21:03 INFO]: msg" (Paper) e "[10:21:03] [Server thread/INFO]: msg" (Vanilla)
  let m = line.match(/^\[(\d{2}:\d{2}:\d{2})\] \[([^\]]*?)\/([A-Z]+)\]: ?(.*)$/)
    || line.match(/^\[(\d{2}:\d{2}:\d{2}) ([A-Z]+)\]: ?(.*)$/);
  const segs = [];
  let msg = line;
  if (m) {
    const time = m[1], level = m.length === 5 ? m[3] : m[2];
    msg = m.length === 5 ? m[4] : m[3];
    segs.push({ text: time + ' ', cls: 'lg-time' });
    if (level !== 'INFO') segs.push({ text: level + ' ', cls: 'lg-lvl lg-' + level.toLowerCase() });
  } else if (line.startsWith('> ')) {
    segs.push({ text: '> ', cls: 'lg-time' });
    msg = line.slice(2);
    return [...segs, { text: msg, cls: 'lg-cmdtext' }];
  }
  if (msg.includes('§')) return [...segs, ...parseSection(msg, {})];

  let mm;
  if (cat === 'chat' && (mm = msg.match(/^((?:\[Not Secure\] )?)<([^>]+)> (.*)$/))) {
    if (mm[1]) segs.push({ text: mm[1], cls: 'lg-muted' });
    segs.push({ text: '<' }, { text: mm[2], cls: 'lg-player' }, { text: '> ' }, { text: mm[3], cls: 'lg-chat' });
  } else if (cat === 'chat' && (mm = msg.match(/^\[Server\] (.*)$/))) {
    segs.push({ text: '[Server] ', cls: 'lg-server' }, { text: mm[1], cls: 'lg-chat' });
  } else if (cat === 'cmd' && (mm = msg.match(/^(\S+) issued server command: (\/?)(\S+)(.*)$/))) {
    segs.push({ text: mm[1], cls: 'lg-player' }, { text: ' issued server command: ', cls: 'lg-muted' }, { text: (mm[2] || '/') + mm[3], cls: 'lg-cmdname' }, { text: mm[4], cls: 'lg-cmdtext' });
  } else if (cat === 'join') {
    segs.push({ text: msg, cls: 'lg-join' });
  } else if (cat === 'event' && (mm = msg.match(/^(.+?) (has (?:made the advancement|completed the challenge|reached the goal)) \[(.+)\]$/))) {
    segs.push({ text: mm[1], cls: 'lg-player' }, { text: ' ' + mm[2] + ' ' }, { text: '[' + mm[3] + ']', cls: mm[2].includes('challenge') ? 'lg-challenge' : 'lg-adv' });
  } else if (cat === 'event') {
    segs.push({ text: msg, cls: 'lg-death' });
  } else {
    segs.push({ text: msg, cls: cat === 'error' ? 'lg-error' : cat === 'warn' ? 'lg-warn' : '' });
  }
  return segs;
}

/** Crea l'elemento DOM di una riga, con evidenziazione della ricerca. */
function renderLine(el, raw, query) {
  const cat = el.dataset.cat;
  el.textContent = '';
  const q = query ? query.toLowerCase() : '';
  for (const s of lineSegments(raw, cat)) {
    const span = document.createElement('span');
    if (s.cls) span.className = s.cls;
    if (s.color) span.style.color = s.color;
    if (s.bold) span.style.fontWeight = '700';
    if (s.italic) span.style.fontStyle = 'italic';
    if (s.underline || s.strike) span.style.textDecoration = (s.underline ? 'underline ' : '') + (s.strike ? 'line-through' : '');
    if (q) {
      const lower = s.text.toLowerCase();
      let pos = 0, idx;
      while ((idx = lower.indexOf(q, pos)) >= 0) {
        if (idx > pos) span.appendChild(document.createTextNode(s.text.slice(pos, idx)));
        const mark = document.createElement('mark');
        mark.textContent = s.text.slice(idx, idx + q.length);
        span.appendChild(mark);
        pos = idx + q.length;
      }
      if (pos < s.text.length) span.appendChild(document.createTextNode(s.text.slice(pos)));
    } else span.textContent = s.text;
    el.appendChild(span);
  }
}

function makeLine(raw, lineNo) {
  const div = document.createElement('div');
  const cat = classifyLine(raw);
  div.className = 'line c-' + cat;
  div.dataset.cat = cat;
  div._raw = raw;
  if (lineNo) div.dataset.ln = lineNo;
  const q = currentQuery();
  if (q && !raw.toLowerCase().includes(q.toLowerCase())) div.classList.add('nomatch');
  renderLine(div, raw, q);
  return div;
}

// ── Filtri ───────────────────────────────────────────────────────────
let enabledCats = new Set(LOG_CATS);
try {
  const saved = JSON.parse(localStorage.getItem('gsmm-log-filters') || 'null');
  if (Array.isArray(saved) && saved.length) enabledCats = new Set(saved.filter(c => LOG_CATS.includes(c)));
} catch (e) {}

function renderFilters() {
  const bar = $('log-filters');
  const allOn = enabledCats.size === LOG_CATS.length;
  bar.innerHTML = `<span class="fb-label">${esc(t('con.show'))}</span>`
    + `<button class="fchip all${allOn ? ' on' : ''}" data-all="1">${esc(t('con.f_all'))}</button>`
    + LOG_CATS.map(c => `<button class="fchip f-${c}${enabledCats.has(c) ? ' on' : ''}" data-cat="${c}" title="${esc(t('con.f_tip'))}"><i></i>${esc(t('con.cat_' + c))}<span class="fcount" id="fcount-${c}"></span></button>`).join('')
    + `<span class="fb-presets"><button class="btn sm ghost" data-preset="cmd">${esc(t('con.p_cmd'))}</button><button class="btn sm ghost" data-preset="cmd,join">${esc(t('con.p_cmdjoin'))}</button><button class="btn sm ghost" data-preset="chat,join">${esc(t('con.p_chat'))}</button></span>`;
  bar.querySelectorAll('[data-cat]').forEach(b => {
    b.addEventListener('click', () => toggleCat(b.dataset.cat));
    b.addEventListener('dblclick', () => setCats([b.dataset.cat]));
  });
  bar.querySelector('[data-all]').addEventListener('click', () => setCats(LOG_CATS));
  bar.querySelectorAll('[data-preset]').forEach(b => b.addEventListener('click', () => setCats(b.dataset.preset.split(','))));
  applyFilters();
}
function toggleCat(c) {
  if (enabledCats.has(c)) enabledCats.delete(c); else enabledCats.add(c);
  if (!enabledCats.size) enabledCats.add(c);
  saveCats(); renderFilters();
}
function setCats(list) { enabledCats = new Set(list); saveCats(); renderFilters(); }
function saveCats() { try { localStorage.setItem('gsmm-log-filters', JSON.stringify([...enabledCats])); } catch (e) {} }

function applyFilters() {
  for (const id of ['console-log', 'archive-log']) {
    const el = $(id);
    LOG_CATS.forEach(c => el.classList.toggle('hide-' + c, !enabledCats.has(c)));
  }
  updateCounts();
}

function activeLogEl() { return conView === 'live' ? $('console-log') : $('archive-log'); }

function updateCounts() {
  const el = activeLogEl();
  const counts = Object.fromEntries(LOG_CATS.map(c => [c, 0]));
  let matches = 0;
  el.querySelectorAll('.line').forEach(l => {
    counts[l.dataset.cat]++;
    if (!l.classList.contains('nomatch') && enabledCats.has(l.dataset.cat)) matches++;
  });
  LOG_CATS.forEach(c => { const f = $('fcount-' + c); if (f) f.textContent = counts[c] ? counts[c] : ''; });
  const q = currentQuery();
  $('search-count').textContent = q ? t('con.matches', { n: matches }) : '';
}

// ── Ricerca ──────────────────────────────────────────────────────────
function currentQuery() { return ($('log-search').value || '').trim(); }
let searchTimer;
$('log-search').addEventListener('input', () => { clearTimeout(searchTimer); searchTimer = setTimeout(applyLogSearch, 120); });
$('log-search').addEventListener('keydown', e => { if (e.key === 'Enter') jumpToMatch(e.shiftKey ? -1 : 1); });

function applyLogSearch() {
  const q = currentQuery();
  const ql = q.toLowerCase();
  for (const id of ['console-log', 'archive-log']) {
    $(id).querySelectorAll('.line').forEach(l => {
      l.classList.toggle('nomatch', !!q && !l._raw.toLowerCase().includes(ql));
      renderLine(l, l._raw, q);
    });
  }
  updateCounts();
  matchCursor = -1;
}
let matchCursor = -1;
function jumpToMatch(dir) {
  const lines = [...activeLogEl().querySelectorAll('.line')].filter(l => l.offsetParent !== null && l.querySelector('mark'));
  if (!lines.length) return;
  matchCursor = (matchCursor + dir + lines.length) % lines.length;
  lines.forEach(l => l.classList.remove('current'));
  lines[matchCursor].classList.add('current');
  lines[matchCursor].scrollIntoView({ block: 'center' });
  $('autoscroll').checked = false;
}

// ── Console in diretta (WebSocket) ───────────────────────────────────
function resetConsole() {
  $('console-log').innerHTML = `<div class="console-empty" id="console-empty">${t('con.empty')}</div>`;
  $('mini-console').innerHTML = '';
  logFiles = null; archiveName = null;
  $('archive-log').innerHTML = ''; $('archive-head').innerHTML = '';
  updateCounts();
}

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

let countTimer;
function appendLog(raw) {
  const empty = $('console-empty'); if (empty) empty.remove();
  const log = $('console-log');
  const div = makeLine(raw);
  log.appendChild(div);
  while (log.childElementCount > CONSOLE_MAX_LINES) log.removeChild(log.firstElementChild);
  if ($('autoscroll').checked && conView === 'live') log.scrollTop = log.scrollHeight;
  // Mini console della panoramica: ultime 40 righe, senza filtri
  const mini = $('mini-console');
  if (mini.firstElementChild && !mini.firstElementChild.classList.contains('line')) mini.innerHTML = '';
  const m = div.cloneNode(true); m.classList.remove('nomatch'); renderLine(m, raw, '');
  mini.appendChild(m);
  while (mini.childElementCount > 40) mini.removeChild(mini.firstElementChild);
  mini.scrollTop = mini.scrollHeight;
  clearTimeout(countTimer); countTimer = setTimeout(updateCounts, 300);
  if (div.dataset.cat === 'join') { clearTimeout(appendLog._pl); appendLog._pl = setTimeout(() => loadPlayers(true), 800); }
}

function clearConsole() { $('console-log').querySelectorAll('.line').forEach(n => n.remove()); updateCounts(); }

// Scorrere in su mette in pausa lo scorrimento automatico, tornare in fondo lo riattiva
$('console-log').addEventListener('scroll', () => {
  const l = $('console-log');
  const atBottom = l.scrollHeight - l.scrollTop - l.clientHeight < 30;
  if ($('autoscroll').checked !== atBottom) $('autoscroll').checked = atBottom;
});

// ── Vista: in diretta / log salvati ──────────────────────────────────
let conView = 'live';
let logFiles = null, archiveName = null;
document.querySelectorAll('#con-view button').forEach(b => b.addEventListener('click', () => setConView(b.dataset.v)));

function setConView(v) {
  conView = v;
  document.querySelectorAll('#con-view button').forEach(b => b.classList.toggle('active', b.dataset.v === v));
  const page = $('page-console');
  page.classList.toggle('archive-mode', v === 'archive');
  $('console-log').classList.toggle('hidden', v !== 'live');
  $('archive-log').classList.toggle('hidden', v === 'live');
  if (v === 'archive' && !logFiles) loadLogFiles();
  updateCounts();
}

function logLabel(name) {
  if (name === 'latest.log') return t('con.latest');
  const m = name.match(/^(\d{4})-(\d{2})-(\d{2})-(\d+)\.log(\.gz)?$/);
  if (m) {
    const d = new Date(+m[1], +m[2] - 1, +m[3]);
    return `${d.toLocaleDateString(LANG, { day: 'numeric', month: 'short', year: 'numeric' })} · ${t('con.boot_n', { n: m[4] })}`;
  }
  return name;
}

async function loadLogFiles() {
  const el = $('log-file-list');
  el.innerHTML = `<div class="empty"><p>${esc(t('ui.loading'))}</p></div>`;
  try {
    const r = await api('GET', `/api/logs?${qs()}`);
    if (!r.ok) { el.innerHTML = emptyState('archive', t('ui.not_available')); return; }
    logFiles = await r.json();
  } catch (e) { return; }
  if (!logFiles.length) { el.innerHTML = emptyState('archive', t('con.no_logs_t'), t('con.no_logs_d')); return; }
  renderLogFiles();
  if (!archiveName) openLogFile(logFiles[0].name);
}

/** "18:02 → 19:30 · " (avvio → ultimo messaggio), con ripiego sull'ora del file. */
function logTimes(f) {
  const hm = s => s ? s.slice(0, 5) : '';
  if (f.start) return `<span class="lf-time">${esc(hm(f.start))}${f.end && f.end !== f.start ? ' → ' + esc(hm(f.end)) : ''}</span> · `;
  return f.modified ? esc(new Date(f.modified).toLocaleTimeString(LANG, { hour: '2-digit', minute: '2-digit' })) + ' · ' : '';
}

function renderLogFiles() {
  const el = $('log-file-list');
  let lastDay = '';
  el.innerHTML = logFiles.map(f => {
    const day = f.name.slice(0, 7);
    const sep = day !== lastDay && /^\d{4}-\d{2}/.test(day) ? `<div class="lf-month">${esc(new Date(day + '-01T00:00:00').toLocaleDateString(LANG, { month: 'long', year: 'numeric' }))}</div>` : '';
    if (/^\d{4}-\d{2}/.test(day)) lastDay = day;
    return `${sep}<button class="lf-item${f.name === archiveName ? ' active' : ''}" data-name="${esc(f.name)}">
      <span class="lf-name">${esc(logLabel(f.name))}</span>
      <span class="lf-meta">${logTimes(f)}${esc(f.size_kb < 1024 ? Math.max(1, Math.round(f.size_kb)) + ' KB' : (f.size_kb / 1024).toFixed(1) + ' MB')}</span>
    </button>`;
  }).join('');
  el.querySelectorAll('.lf-item').forEach(b => b.addEventListener('click', () => openLogFile(b.dataset.name)));
}

async function openLogFile(name, gotoLine) {
  archiveName = name;
  if (logFiles) renderLogFiles();
  const box = $('archive-log');
  box.innerHTML = `<div class="console-empty">${esc(t('ui.loading'))}</div>`;
  const d = await apiJson('GET', `/api/logs/read?${qs()}&name=${encodeURIComponent(name)}`);
  if (!d) { box.innerHTML = ''; return; }
  const offset = d.truncated ? 0 : 0;
  const frag = document.createDocumentFragment();
  d.lines.forEach((l, i) => frag.appendChild(makeLine(l, i + 1 + offset)));
  box.innerHTML = '';
  box.appendChild(frag);
  const f = (logFiles || []).find(x => x.name === name);
  $('archive-head').innerHTML = `<div><b>${esc(logLabel(name))}</b>${f && f.start ? ` <span class="ah-time">${esc(f.start.slice(0, 5))}${f.end ? ' → ' + esc(f.end.slice(0, 5)) : ''}</span>` : ''} <span class="mono">${esc(name)}</span></div>
    <span class="ah-meta">${esc(t('con.lines', { n: d.lines.length.toLocaleString(LANG) }))}${d.truncated ? ' · ' + esc(t('con.truncated')) : ''}</span>
    <button class="btn sm" onclick="downloadArchive()">${icon('download')}${esc(t('con.download'))}</button>`;
  updateCounts();
  if (gotoLine) {
    const target = box.querySelector(`[data-ln="${gotoLine}"]`);
    if (target) { target.classList.add('current'); setTimeout(() => target.scrollIntoView({ block: 'center' }), 30); }
  } else box.scrollTop = box.scrollHeight;
}

function downloadArchive() {
  const lines = [...$('archive-log').querySelectorAll('.line')].map(l => l._raw);
  const blob = new Blob([lines.join('\n') + '\n'], { type: 'text/plain' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = `${currentServer}-${(archiveName || 'log').replace(/\.gz$/, '')}`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

/** Cerca in tutti i log salvati (lato server) e mostra i risultati. */
async function searchAllLogs() {
  const q = $('log-global-search').value.trim();
  if (q.length < 2) { toast(t('con.search_min'), 'info'); return; }
  const box = $('archive-log');
  box.innerHTML = `<div class="console-empty">${esc(t('ui.loading'))}</div>`;
  const d = await apiJson('GET', `/api/logs/search?${qs()}&q=${encodeURIComponent(q)}`);
  if (!d) { box.innerHTML = ''; return; }
  archiveName = null; renderLogFiles();
  $('archive-head').innerHTML = `<div><b>${esc(t('con.results_for', { q }))}</b></div>
    <span class="ah-meta">${esc(t('con.results_meta', { n: d.hits.length, f: d.files_scanned }))}${d.truncated ? ' · ' + esc(t('con.results_more')) : ''}</span>`;
  if (!d.hits.length) { box.innerHTML = `<div class="console-empty">${esc(t('con.no_results'))}</div>`; return; }
  box.innerHTML = '';
  // La ricerca globale evidenzia il termine cercato
  $('log-search').value = q;
  let lastFile = null;
  for (const h of d.hits) {
    if (h.file !== lastFile) {
      const head = document.createElement('div');
      head.className = 'hit-file';
      head.textContent = `${logLabel(h.file)} — ${h.file}`;
      box.appendChild(head);
      lastFile = h.file;
    }
    const line = makeLine(h.text, h.line_no);
    line.classList.add('hit');
    line.title = t('con.open_at', { n: h.line_no });
    line.addEventListener('click', () => openLogFile(h.file, h.line_no));
    box.appendChild(line);
  }
  updateCounts();
}

// ── Invio comandi e suggerimenti ─────────────────────────────────────
async function sendCmd(cmdArg) {
  const input = $('cmd-input');
  const cmd = (cmdArg ?? input.value).trim().replace(/^\//, '');
  if (!cmd) return;
  if (cmdArg === undefined) { input.value = ''; cmdHistory.push(cmd); cmdHistoryPos = cmdHistory.length; updateSuggest(); }
  return apiJson('POST', '/api/command', { command: cmd, server: currentServer });
}

let sug = { items: [], sel: 0, replaceFrom: 0, open: false };

function updateSuggest() {
  const input = $('cmd-input');
  const val = input.value;
  const atEnd = input.selectionStart === val.length;
  const res = atEnd ? computeSuggestions(val) : { items: [], hints: [], replaceFrom: 0 };
  sug = { items: res.items, sel: 0, replaceFrom: res.replaceFrom, open: res.items.length > 0 && val.length > 0 };
  // Un solo suggerimento già scritto per intero: niente popup
  if (sug.items.length === 1 && val.slice(sug.replaceFrom) === sug.items[0].value) sug.open = false;
  renderSuggest();
  const cmd = MC_COMMANDS[val.replace(/^\//, '').split(' ')[0].toLowerCase()];
  $('syntax-hint').innerHTML = res.hints.length
    ? res.hints.map(h => `<div><span class="sh-slash">/</span>${h}</div>`).join('') + (cmd ? `<div class="sh-desc">${esc(cmd[LANG] || cmd.it)}</div>` : '')
    : '';
}

function renderSuggest() {
  const box = $('suggest');
  const input = $('cmd-input');
  box.classList.toggle('hidden', !sug.open);
  if (sug.open) {
    box.innerHTML = sug.items.map((it, i) => `<div class="sg-item${i === sug.sel ? ' sel' : ''}" data-i="${i}"><span class="sg-val">${esc(it.label)}</span>${it.desc ? `<span class="sg-desc">${esc(it.desc)}</span>` : ''}</div>`).join('');
    box.querySelectorAll('.sg-item').forEach(el => el.addEventListener('mousedown', e => { e.preventDefault(); sug.sel = +el.dataset.i; acceptSuggestion(); }));
    const selEl = box.querySelector('.sel'); if (selEl) selEl.scrollIntoView({ block: 'nearest' });
  }
  // Testo "fantasma" come in gioco: il completamento appare in grigio
  const ghost = $('cmd-ghost');
  const it = sug.open ? sug.items[sug.sel] : null;
  const typed = input.value.slice(sug.replaceFrom);
  if (it && it.value.toLowerCase().startsWith(typed.toLowerCase()) && it.value.length > typed.length) {
    ghost.innerHTML = `<span class="gh-typed"></span><span class="gh-rest"></span>`;
    ghost.firstChild.textContent = input.value;
    ghost.lastChild.textContent = it.value.slice(typed.length);
  } else ghost.textContent = '';
  ghost.scrollLeft = input.scrollLeft;
}

function acceptSuggestion() {
  const it = sug.items[sug.sel];
  if (!it) return;
  const input = $('cmd-input');
  const addSpace = !it.value.endsWith('~') || it.value.includes(' ');
  input.value = input.value.slice(0, sug.replaceFrom) + it.value + (addSpace ? ' ' : '');
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
  updateSuggest();
}

const cmdInput = $('cmd-input');
cmdInput.addEventListener('input', updateSuggest);
cmdInput.addEventListener('scroll', () => { $('cmd-ghost').scrollLeft = cmdInput.scrollLeft; });
cmdInput.addEventListener('blur', () => setTimeout(() => { sug.open = false; renderSuggest(); }, 100));
cmdInput.addEventListener('focus', updateSuggest);
cmdInput.addEventListener('keydown', e => {
  if (e.key === 'Tab') {
    if (sug.items.length) { e.preventDefault(); if (!sug.open) { sug.open = true; } acceptSuggestion(); }
    else e.preventDefault();
  } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    const dir = e.key === 'ArrowUp' ? -1 : 1;
    e.preventDefault();
    if (sug.open) { sug.sel = (sug.sel + dir + sug.items.length) % sug.items.length; renderSuggest(); }
    else if (cmdHistory.length) {
      cmdHistoryPos = Math.max(0, Math.min(cmdHistory.length, cmdHistoryPos + dir));
      cmdInput.value = cmdHistory[cmdHistoryPos] || '';
      updateSuggest(); sug.open = false; renderSuggest();
    }
  } else if (e.key === 'Escape') { sug.open = false; renderSuggest(); e.stopPropagation(); }
  else if (e.key === 'Enter') { sug.open = false; sendCmd(); }
});

function renderQuickCmds() {
  const cmds = [
    ['users', 'con.q_list', () => sendCmd('list')],
    ['zap', 'con.q_day', () => sendCmd('time set day')],
    ['globe', 'con.q_clear', () => sendCmd('weather clear')],
    ['save', 'con.q_save', () => sendCmd('save-all')],
    ['send', 'con.q_say', () => { cmdInput.value = 'say '; cmdInput.focus(); updateSuggest(); }],
  ];
  const el = $('quick-cmds');
  el.innerHTML = '';
  cmds.forEach(([ic, key, fn]) => {
    const b = document.createElement('button');
    b.className = 'chip'; b.innerHTML = icon(ic) + esc(t(key)); b.onclick = fn;
    el.appendChild(b);
  });
  renderFilters();
}
